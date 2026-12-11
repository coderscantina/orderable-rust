//! Live PayPal sandbox checks. Run with
//! `PAYPAL_CLIENT_ID=.. PAYPAL_CLIENT_SECRET=.. PAYPAL_MERCHANT_ID=.. cargo test -p orderable-paypal --features reqwest -- --ignored --nocapture`.
//!
//! `sandbox_payer_approves` also needs `PAYPAL_PAYER_APPROVES=1`: it prints
//! three approve links, waits up to 15 minutes for a sandbox buyer to approve
//! them, then confirms, captures, voids and refunds.

#![cfg(feature = "reqwest")]

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use orderable::lifecycle::{AttemptMode, ExpectedPayment, OperationKind, ProviderOutcome};
use orderable::{Currency, Money};
use orderable_paypal::{Environment, PayPal, PayPalConfig};
use orderable_provider::http::ReqwestClient;
use orderable_provider::{
    CaptureRequest, ConfirmRequest, LookupRequest, NextAction, OperationLookup, OperationOutcome,
    OperationResult, Provider, RefundRequest, StartRequest, Started, VerifiedEvidence, VoidRequest,
};

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

struct Sandbox {
    paypal: PayPal<ReqwestClient>,
    merchant_id: String,
    run: u128,
}

impl Sandbox {
    fn new() -> Self {
        let merchant_id = env("PAYPAL_MERCHANT_ID");
        let paypal = PayPal::new(
            PayPalConfig {
                client_id: env("PAYPAL_CLIENT_ID"),
                client_secret: env("PAYPAL_CLIENT_SECRET"),
                webhook_id: String::new(),
                merchant_id: merchant_id.clone(),
                environment: Environment::Sandbox,
            },
            ReqwestClient::new(Duration::from_secs(30)).unwrap(),
        );
        let run = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        Self {
            paypal,
            merchant_id,
            run,
        }
    }

    fn eur(minor: i64) -> Money {
        Money::new(minor, Currency::new("EUR", 2).unwrap())
    }

    fn expected(&self, name: &str) -> ExpectedPayment {
        ExpectedPayment {
            amount: Self::eur(1_250),
            account: self.merchant_id.clone(),
            reference: format!("orderable-{name}-{}", self.run),
        }
    }

    fn key(&self, name: &str, step: &str) -> String {
        format!("orderable-{name}-{step}-{}", self.run)
    }

    async fn start(&self, name: &str, mode: AttemptMode) -> Started {
        self.paypal
            .start(&StartRequest {
                mode,
                expected: self.expected(name),
                idempotency_key: self.key(name, "start"),
                return_url: "https://example.com/return".into(),
                cancel_url: "https://example.com/cancel".into(),
                description: Some("orderable sandbox test".into()),
                payment_token: None,
            })
            .await
            .unwrap()
    }

    /// Confirms until the payer approved, the way a return page that
    /// arrives early would.
    async fn confirm_once_approved(&self, name: &str, provider_ref: &str) -> VerifiedEvidence {
        let deadline = Instant::now() + Duration::from_secs(15 * 60);
        loop {
            let evidence = self
                .paypal
                .confirm(&ConfirmRequest {
                    expected: self.expected(name),
                    provider_ref: provider_ref.into(),
                    idempotency_key: self.key(name, "confirm"),
                })
                .await
                .unwrap();
            if evidence.outcome != ProviderOutcome::RequiresAction {
                return evidence;
            }
            assert!(Instant::now() < deadline, "{name} was not approved in time");
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    async fn lookup_operation(
        &self,
        kind: OperationKind,
        provider_tx_id: &str,
        provider_op_ref: Option<String>,
    ) -> Option<OperationResult> {
        self.paypal
            .lookup_operation(&OperationLookup {
                kind,
                provider_tx_id: provider_tx_id.into(),
                idempotency_key: format!("orderable-lookup-{}", self.run),
                provider_op_ref,
                currency: Self::eur(0).currency(),
            })
            .await
            .unwrap()
    }
}

fn approve_url(started: &Started) -> &str {
    match &started.next {
        NextAction::Redirect { url } => url,
        other => panic!("expected a redirect, got {other:?}"),
    }
}

#[tokio::test]
#[ignore = "talks to the PayPal sandbox; needs PAYPAL_CLIENT_ID, PAYPAL_CLIENT_SECRET and PAYPAL_MERCHANT_ID"]
async fn sandbox_order_waits_for_the_payer() {
    let sandbox = Sandbox::new();
    let started = sandbox.start("waits", AttemptMode::Immediate).await;
    approve_url(&started);

    let expected = sandbox.expected("waits");
    let evidence = sandbox
        .paypal
        .lookup(&LookupRequest {
            expected: expected.clone(),
            provider_ref: started.provider_ref,
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(evidence.outcome, ProviderOutcome::RequiresAction);
    assert_eq!(evidence.amount, expected.amount);
    assert_eq!(evidence.reference, expected.reference);
}

#[tokio::test]
#[ignore = "needs a sandbox buyer to approve three orders; set PAYPAL_PAYER_APPROVES=1 and use --nocapture"]
async fn sandbox_payer_approves() {
    if std::env::var("PAYPAL_PAYER_APPROVES").as_deref() != Ok("1") {
        eprintln!("skipped: set PAYPAL_PAYER_APPROVES=1 to run the approval flow");
        return;
    }
    let sandbox = Sandbox::new();
    let pay = sandbox.start("pay", AttemptMode::Immediate).await;
    let capture = sandbox.start("capture", AttemptMode::Authorize).await;
    let void = sandbox.start("void", AttemptMode::Authorize).await;
    for (name, started) in [("pay", &pay), ("capture", &capture), ("void", &void)] {
        eprintln!("APPROVE {name}: {}", approve_url(started));
    }

    // Immediate: confirm captures, then a partial refund.
    let paid = sandbox
        .confirm_once_approved("pay", &pay.provider_ref)
        .await;
    assert_eq!(paid.outcome, ProviderOutcome::Paid);
    assert_eq!(paid.amount, Sandbox::eur(1_250));
    let refunded = sandbox
        .paypal
        .refund(&RefundRequest {
            provider_tx_id: paid.provider_tx_id.clone(),
            amount: Sandbox::eur(400),
            idempotency_key: sandbox.key("pay", "refund"),
        })
        .await
        .unwrap();
    assert_ne!(refunded.outcome, OperationOutcome::Failed);
    assert_eq!(refunded.amount, Some(Sandbox::eur(400)));
    let refund = sandbox
        .lookup_operation(
            OperationKind::Refund,
            &paid.provider_tx_id,
            refunded.provider_op_ref.clone(),
        )
        .await
        .unwrap();
    assert_eq!(refund.provider_op_ref, refunded.provider_op_ref);
    eprintln!("pay: paid, refunded 4.00");

    // Authorize: partial capture, lookups, refund through the authorization id.
    let authorized = sandbox
        .confirm_once_approved("capture", &capture.provider_ref)
        .await;
    assert_eq!(authorized.outcome, ProviderOutcome::Authorized);
    let tx = authorized.provider_tx_id;
    assert_eq!(
        sandbox
            .lookup_operation(OperationKind::Capture, &tx, None)
            .await,
        None,
        "nothing captured yet"
    );
    let captured = sandbox
        .paypal
        .capture(&CaptureRequest {
            provider_tx_id: tx.clone(),
            amount: Sandbox::eur(1_000),
            idempotency_key: sandbox.key("capture", "capture"),
        })
        .await
        .unwrap();
    assert_eq!(captured.outcome, OperationOutcome::Succeeded);
    assert_eq!(captured.amount, Some(Sandbox::eur(1_000)));
    let found = sandbox
        .lookup_operation(OperationKind::Capture, &tx, None)
        .await
        .unwrap();
    assert_eq!(found, captured);
    let void_of_captured = sandbox
        .lookup_operation(OperationKind::Void, &tx, None)
        .await
        .unwrap();
    assert_eq!(void_of_captured.outcome, OperationOutcome::Failed);
    let refunded = sandbox
        .paypal
        .refund(&RefundRequest {
            provider_tx_id: tx.clone(),
            amount: Sandbox::eur(300),
            idempotency_key: sandbox.key("capture", "refund"),
        })
        .await
        .unwrap();
    assert_ne!(refunded.outcome, OperationOutcome::Failed);
    assert_eq!(refunded.amount, Some(Sandbox::eur(300)));
    eprintln!("capture: authorized, captured 10.00, refunded 3.00");

    // Authorize, then void.
    let authorized = sandbox
        .confirm_once_approved("void", &void.provider_ref)
        .await;
    assert_eq!(authorized.outcome, ProviderOutcome::Authorized);
    let tx = authorized.provider_tx_id;
    assert_eq!(
        sandbox
            .lookup_operation(OperationKind::Void, &tx, None)
            .await,
        None,
        "nothing voided yet"
    );
    let voided = sandbox
        .paypal
        .void(&VoidRequest {
            provider_tx_id: tx.clone(),
            idempotency_key: sandbox.key("void", "void"),
        })
        .await
        .unwrap();
    assert_eq!(voided.outcome, OperationOutcome::Succeeded);
    let found = sandbox
        .lookup_operation(OperationKind::Void, &tx, None)
        .await
        .unwrap();
    assert_eq!(found.outcome, OperationOutcome::Succeeded);
    let lookup = sandbox
        .paypal
        .lookup(&LookupRequest {
            expected: sandbox.expected("void"),
            provider_ref: void.provider_ref.clone(),
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lookup.outcome, ProviderOutcome::Cancelled);
    eprintln!("void: authorized, voided");
}
