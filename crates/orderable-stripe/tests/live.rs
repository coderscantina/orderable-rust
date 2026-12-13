//! Live Stripe sandbox round trips. Run with a test-mode key:
//! `STRIPE_SECRET_KEY=sk_test_... cargo test -p orderable-stripe --test live -- --ignored`

#![cfg(feature = "reqwest")]

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use orderable::lifecycle::{OperationKind, ProviderOutcome};
use orderable_provider::http::{HttpClient, HttpRequest, Method, ReqwestClient};
use orderable_provider::*;
use orderable_stripe::{Stripe, StripeConfig};

struct Sandbox {
    stripe: Stripe<ReqwestClient>,
    secret_key: String,
    run: u128,
    expected: ExpectedPayment,
}

impl Sandbox {
    fn new() -> Self {
        let secret_key = std::env::var("STRIPE_SECRET_KEY").expect("STRIPE_SECRET_KEY is set");
        assert!(secret_key.contains("_test_"), "use a test-mode key");
        let stripe = Stripe::new(
            StripeConfig {
                secret_key: secret_key.clone(),
                webhook_secret: "whsec_unused".into(),
                account: "sandbox".into(),
            },
            ReqwestClient::new(Duration::from_secs(30)).unwrap(),
        );
        let run = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let expected = ExpectedPayment {
            amount: Money::new(1_250, Currency::new("EUR", 2).unwrap()),
            account: "sandbox".into(),
            reference: format!("orderable-live-{run}"),
        };
        Self {
            stripe,
            secret_key,
            run,
            expected,
        }
    }

    fn key(&self, step: &str) -> String {
        format!("orderable-live-{step}-{}", self.run)
    }

    async fn start(&self, mode: AttemptMode) -> Started {
        self.stripe
            .start(&StartRequest {
                mode,
                expected: self.expected.clone(),
                idempotency_key: self.key("start"),
                return_url: "https://example.com/return".into(),
                cancel_url: "https://example.com/cancel".into(),
                description: Some("orderable sandbox test".into()),
                payment_token: None,
            })
            .await
            .unwrap()
    }

    async fn lookup(&self, provider_ref: &str) -> VerifiedEvidence {
        self.stripe
            .lookup(&LookupRequest {
                expected: self.expected.clone(),
                provider_ref: provider_ref.into(),
            })
            .await
            .unwrap()
            .unwrap()
    }

    async fn lookup_operation(
        &self,
        kind: OperationKind,
        provider_tx_id: &str,
        step: &str,
    ) -> Option<OperationResult> {
        self.stripe
            .lookup_operation(&OperationLookup {
                kind,
                provider_tx_id: provider_tx_id.into(),
                idempotency_key: self.key(step),
                provider_op_ref: None,
                currency: self.expected.amount.currency(),
            })
            .await
            .unwrap()
    }

    /// Confirms with Stripe's test Visa card, as Stripe.js does in the
    /// browser.
    async fn pay_with_test_card(&self, provider_ref: &str) {
        let request = HttpRequest::new(
            Method::Post,
            format!("https://api.stripe.com/v1/payment_intents/{provider_ref}/confirm"),
        )
        .header("Authorization", format!("Bearer {}", self.secret_key))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(
            b"payment_method=pm_card_visa&return_url=https%3A%2F%2Fexample.com%2Freturn".to_vec(),
        );
        let response = ReqwestClient::new(Duration::from_secs(30))
            .unwrap()
            .send(request)
            .await
            .unwrap();
        assert_eq!(response.status, 200, "paying with the test card");
    }
}

#[tokio::test]
#[ignore = "needs STRIPE_SECRET_KEY for a Stripe sandbox"]
async fn sandbox_start_lookup_and_void() {
    let sandbox = Sandbox::new();
    let started = sandbox.start(AttemptMode::Authorize).await;
    assert!(started.provider_ref.starts_with("pi_"));

    let secret = sandbox
        .stripe
        .client_secret(&started.provider_ref)
        .await
        .unwrap();
    assert!(secret.starts_with(&started.provider_ref));

    let evidence = sandbox.lookup(&started.provider_ref).await;
    assert_eq!(evidence.outcome, ProviderOutcome::Pending);
    assert_eq!(evidence.amount, sandbox.expected.amount);

    let voided = sandbox
        .stripe
        .void(&VoidRequest {
            provider_tx_id: started.provider_ref.clone(),
            idempotency_key: sandbox.key("void"),
        })
        .await
        .unwrap();
    assert_eq!(voided.outcome, OperationOutcome::Succeeded);

    let void = sandbox
        .lookup_operation(OperationKind::Void, &started.provider_ref, "void")
        .await
        .unwrap();
    assert_eq!(void.outcome, OperationOutcome::Succeeded);
    let evidence = sandbox.lookup(&started.provider_ref).await;
    assert_eq!(evidence.outcome, ProviderOutcome::Cancelled);
}

#[tokio::test]
#[ignore = "needs STRIPE_SECRET_KEY for a Stripe sandbox"]
async fn sandbox_confirm_capture_and_refund() {
    let sandbox = Sandbox::new();
    let eur = sandbox.expected.amount.currency();
    let started = sandbox.start(AttemptMode::Authorize).await;
    sandbox.pay_with_test_card(&started.provider_ref).await;

    let authorized = sandbox
        .stripe
        .confirm(&ConfirmRequest {
            expected: sandbox.expected.clone(),
            provider_ref: started.provider_ref.clone(),
            idempotency_key: sandbox.key("confirm"),
        })
        .await
        .unwrap();
    assert_eq!(authorized.outcome, ProviderOutcome::Authorized);
    assert_eq!(authorized.provider_tx_id, started.provider_ref);
    let tx = authorized.provider_tx_id;
    assert_eq!(
        sandbox
            .lookup_operation(OperationKind::Capture, &tx, "capture")
            .await,
        None,
        "nothing captured yet"
    );

    let captured = sandbox
        .stripe
        .capture(&CaptureRequest {
            provider_tx_id: tx.clone(),
            amount: Money::new(1_000, eur),
            idempotency_key: sandbox.key("capture"),
        })
        .await
        .unwrap();
    assert_eq!(captured.outcome, OperationOutcome::Succeeded);
    assert_eq!(captured.amount, Some(Money::new(1_000, eur)));
    let capture = sandbox
        .lookup_operation(OperationKind::Capture, &tx, "capture")
        .await
        .unwrap();
    assert_eq!(capture, captured);
    assert_eq!(sandbox.lookup(&tx).await.outcome, ProviderOutcome::Paid);

    let refunded = sandbox
        .stripe
        .refund(&RefundRequest {
            provider_tx_id: tx.clone(),
            amount: Money::new(400, eur),
            idempotency_key: sandbox.key("refund"),
        })
        .await
        .unwrap();
    assert_ne!(refunded.outcome, OperationOutcome::Failed);
    assert_eq!(refunded.amount, Some(Money::new(400, eur)));
    assert!(
        refunded
            .provider_op_ref
            .as_deref()
            .unwrap()
            .starts_with("re_")
    );
    let refund = sandbox
        .lookup_operation(OperationKind::Refund, &tx, "refund")
        .await
        .unwrap();
    assert_eq!(refund.provider_op_ref, refunded.provider_op_ref);
    assert_eq!(refund.amount, refunded.amount);
}

#[tokio::test]
#[ignore = "needs STRIPE_SECRET_KEY for a Stripe sandbox"]
async fn sandbox_card_only_intent_excludes_the_other_methods() {
    let sandbox = Sandbox::new();
    let enabled = sandbox.stripe.enabled_payment_method_types().await.unwrap();
    assert!(
        enabled.iter().any(|kind| kind == "card"),
        "card is on: {enabled:?}"
    );
    let others: Vec<String> = enabled
        .into_iter()
        .filter(|kind| !matches!(kind.as_str(), "card" | "apple_pay" | "google_pay" | "link"))
        .collect();
    let Sandbox {
        stripe,
        secret_key,
        run,
        expected,
    } = sandbox;
    let sandbox = Sandbox {
        stripe: stripe.excluding(others),
        secret_key,
        run,
        expected,
    };
    let started = sandbox.start(AttemptMode::Immediate).await;

    let request = HttpRequest::new(
        Method::Get,
        format!(
            "https://api.stripe.com/v1/payment_intents/{}",
            started.provider_ref
        ),
    )
    .header("Authorization", format!("Bearer {}", sandbox.secret_key));
    let response = ReqwestClient::new(Duration::from_secs(30))
        .unwrap()
        .send(request)
        .await
        .unwrap();
    let intent: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    let types: Vec<&str> = intent["payment_method_types"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .filter(|kind| *kind != "link")
        .collect();
    assert_eq!(types, ["card"]);
}
