//! Live PayPal sandbox check. Run with
//! `PAYPAL_CLIENT_ID=.. PAYPAL_CLIENT_SECRET=.. PAYPAL_MERCHANT_ID=.. cargo test -p orderable-paypal --features reqwest -- --ignored`.

#![cfg(feature = "reqwest")]

use std::time::Duration;

use orderable::lifecycle::{AttemptMode, ExpectedPayment, ProviderOutcome};
use orderable::{Currency, Money};
use orderable_paypal::{Environment, PayPal, PayPalConfig};
use orderable_provider::http::ReqwestClient;
use orderable_provider::{LookupRequest, NextAction, Provider, StartRequest};

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

#[tokio::test]
#[ignore = "talks to the PayPal sandbox; needs PAYPAL_CLIENT_ID, PAYPAL_CLIENT_SECRET and PAYPAL_MERCHANT_ID"]
async fn sandbox_order_waits_for_the_payer() {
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
    let expected = ExpectedPayment {
        amount: Money::new(1_250, Currency::new("EUR", 2).unwrap()),
        account: merchant_id,
        reference: "sandbox-order-1".into(),
    };
    let key = format!("sandbox-{}", std::process::id());

    let started = paypal
        .start(&StartRequest {
            mode: AttemptMode::Immediate,
            expected: expected.clone(),
            idempotency_key: key,
            return_url: "https://example.com/return".into(),
            cancel_url: "https://example.com/cancel".into(),
            description: Some("orderable sandbox test".into()),
            payment_token: None,
        })
        .await
        .unwrap();
    assert!(matches!(started.next, NextAction::Redirect { .. }));

    let evidence = paypal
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
