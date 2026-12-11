//! Against the mPAY24 test system. Run with
//! `MPAY24_MERCHANT_ID=9xxxx MPAY24_SOAP_PASSWORD=... cargo test -p orderable-mpay24 --test live -- --ignored`.

use std::time::Duration;

use orderable_mpay24::{Environment, Mpay24, Mpay24Config};
use orderable_provider::http::ReqwestClient;
use orderable_provider::*;

/// The adapter on the test system, and its merchant id.
fn live() -> (Mpay24<ReqwestClient>, String) {
    let merchant_id = std::env::var("MPAY24_MERCHANT_ID").expect("MPAY24_MERCHANT_ID");
    let config = Mpay24Config {
        merchant_id: merchant_id.clone(),
        soap_password: std::env::var("MPAY24_SOAP_PASSWORD").expect("MPAY24_SOAP_PASSWORD"),
        environment: Environment::Test,
        confirmation_url: None,
        check_source_ip: false,
    };
    let client = ReqwestClient::new(Duration::from_secs(30)).unwrap();
    (Mpay24::new(config, client).unwrap(), merchant_id)
}

#[tokio::test]
#[ignore = "needs mPAY24 test credentials and network"]
async fn creates_a_card_tokenizer() {
    let (mpay24, _) = live();
    let request = PaymentFormRequest {
        reference: "orderable-live".into(),
        language: Some("de".into()),
    };
    let form = mpay24.payment_form(&request).await.unwrap().unwrap();
    assert!(form.url.starts_with("https://"));
    assert!(!form.token.0.is_empty());
}

#[tokio::test]
#[ignore = "needs mPAY24 test credentials and network"]
async fn opens_a_test_payment_page_and_finds_no_payment_yet() {
    let (mpay24, merchant_id) = live();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let expected = ExpectedPayment {
        amount: Money::new(100, Currency::new("EUR", 2).unwrap()),
        account: merchant_id,
        reference: format!("orderable-{nanos}"),
    };
    let request = StartRequest {
        mode: AttemptMode::Authorize,
        expected: expected.clone(),
        idempotency_key: "live-1".into(),
        return_url: "https://example.com/return".into(),
        cancel_url: "https://example.com/cancel".into(),
        description: Some("orderable live test".into()),
        payment_token: None,
    };

    let started = mpay24.start(&request).await.unwrap();
    assert!(
        matches!(started.next, NextAction::Redirect { ref url } if url.starts_with("https://"))
    );

    let lookup = LookupRequest {
        expected,
        provider_ref: started.provider_ref,
    };
    assert_eq!(mpay24.lookup(&lookup).await, Ok(None));
}
