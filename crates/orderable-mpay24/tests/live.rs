//! Against the mPAY24 test system. Run with
//! `MPAY24_MERCHANT_ID=9xxxx MPAY24_SOAP_PASSWORD=... cargo test -p orderable-mpay24 --test live -- --ignored`.

use std::time::Duration;

use orderable_mpay24::{Environment, Mpay24, Mpay24Config};
use orderable_provider::http::ReqwestClient;
use orderable_provider::*;

#[tokio::test]
#[ignore = "needs mPAY24 test credentials and network"]
async fn opens_a_test_payment_page_and_finds_no_payment_yet() {
    let merchant_id = std::env::var("MPAY24_MERCHANT_ID").expect("MPAY24_MERCHANT_ID");
    let config = Mpay24Config {
        merchant_id: merchant_id.clone(),
        soap_password: std::env::var("MPAY24_SOAP_PASSWORD").expect("MPAY24_SOAP_PASSWORD"),
        environment: Environment::Test,
        confirmation_url: None,
        check_source_ip: false,
    };
    let mpay24 = Mpay24::new(config, ReqwestClient::new(Duration::from_secs(30)).unwrap()).unwrap();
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
