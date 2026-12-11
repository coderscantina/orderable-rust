//! Live Stripe sandbox round trip. Run with a test-mode key:
//! `STRIPE_SECRET_KEY=sk_test_... cargo test -p orderable-stripe --test live -- --ignored`

#![cfg(feature = "reqwest")]

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use orderable::lifecycle::ProviderOutcome;
use orderable_provider::http::ReqwestClient;
use orderable_provider::*;
use orderable_stripe::{Stripe, StripeConfig};

#[tokio::test]
#[ignore = "needs STRIPE_SECRET_KEY for a Stripe sandbox"]
async fn sandbox_start_lookup_and_void() {
    let secret_key = std::env::var("STRIPE_SECRET_KEY").expect("STRIPE_SECRET_KEY is set");
    assert!(secret_key.contains("_test_"), "use a test-mode key");
    let stripe = Stripe::new(
        StripeConfig {
            secret_key,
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

    let started = stripe
        .start(&StartRequest {
            mode: AttemptMode::Authorize,
            expected: expected.clone(),
            idempotency_key: format!("orderable-live-start-{run}"),
            return_url: "https://example.com/return".into(),
            cancel_url: "https://example.com/cancel".into(),
            description: Some("orderable sandbox test".into()),
        })
        .await
        .unwrap();
    assert!(started.provider_ref.starts_with("pi_"));

    let secret = stripe.client_secret(&started.provider_ref).await.unwrap();
    assert!(secret.starts_with(&started.provider_ref));

    let evidence = stripe
        .lookup(&LookupRequest {
            expected: expected.clone(),
            provider_ref: started.provider_ref.clone(),
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(evidence.outcome, ProviderOutcome::Pending);
    assert_eq!(evidence.amount, expected.amount);

    let voided = stripe
        .void(&VoidRequest {
            provider_tx_id: started.provider_ref,
            idempotency_key: format!("orderable-live-void-{run}"),
        })
        .await
        .unwrap();
    assert_eq!(voided.outcome, OperationOutcome::Succeeded);
}
