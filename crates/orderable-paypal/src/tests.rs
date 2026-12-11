//! Recorded PayPal fixtures through a fake transport that records every
//! request it gets.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orderable::lifecycle::{
    AttemptMode, ExpectedPayment, OperationKind, ProviderOutcome, VerifiedEvidence,
};
use orderable::{Currency, Money};
use orderable_provider::http::{HttpClient, HttpRequest, HttpResponse, Method};
use orderable_provider::{
    BoxFuture, CancelStartRequest, CaptureRequest, ConfirmRequest, LookupRequest, NextAction,
    OperationLookup, OperationOutcome, OperationResult, Provider, ProviderError, RefundRequest,
    StartRequest, VoidRequest, Webhook, WebhookRef,
};
use serde_json::{Value, json};

use crate::api::Amount;
use crate::{Environment, PayPal, PayPalConfig, amount, base64};

type Answer = Result<HttpResponse, ProviderError>;

/// Answers requests in order and records them.
#[derive(Default)]
struct Fake {
    answers: Mutex<VecDeque<Answer>>,
    sent: Mutex<Vec<HttpRequest>>,
}

impl HttpClient for Fake {
    fn send<'a>(&'a self, request: HttpRequest) -> BoxFuture<'a, Answer> {
        self.sent.lock().unwrap().push(request);
        let answer = self.answers.lock().unwrap().pop_front();
        Box::pin(async move { answer.expect("an unexpected request") })
    }
}

fn paypal(answers: Vec<Answer>) -> PayPal<Fake> {
    let config = PayPalConfig {
        client_id: "client".into(),
        client_secret: "secret".into(),
        webhook_id: "WH-ID-1".into(),
        merchant_id: "MERCHANT1".into(),
        environment: Environment::Sandbox,
    };
    let fake = Fake {
        answers: Mutex::new(answers.into()),
        ..Fake::default()
    };
    PayPal::new(config, fake)
}

impl PayPal<Fake> {
    /// Every request sent so far, asserting all answers were used.
    fn sent(&self) -> Vec<HttpRequest> {
        assert!(
            self.http.answers.lock().unwrap().is_empty(),
            "unused answers"
        );
        self.http.sent.lock().unwrap().clone()
    }

    /// The sent API calls, without token requests.
    fn calls(&self) -> Vec<HttpRequest> {
        let sent = self.sent();
        sent.into_iter()
            .filter(|request| !request.url.ends_with("/v1/oauth2/token"))
            .collect()
    }
}

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|_| panic!("missing fixture {path}"))
}

fn fixture_json(name: &str) -> Value {
    serde_json::from_slice(&fixture(name)).unwrap()
}

fn answer(status: u16, body: impl Into<Vec<u8>>) -> Answer {
    Ok(HttpResponse {
        status,
        headers: vec![],
        body: body.into(),
    })
}

fn ok(name: &str) -> Answer {
    answer(200, fixture(name))
}

fn ok_json(value: &Value) -> Answer {
    answer(200, value.to_string())
}

fn token() -> Answer {
    ok("token.json")
}

fn issue(name: &str) -> Answer {
    answer(
        422,
        json!({ "name": "UNPROCESSABLE_ENTITY", "details": [{ "issue": name }] }).to_string(),
    )
}

fn header<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn body(request: &HttpRequest) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

fn path(request: &HttpRequest) -> &str {
    request
        .url
        .strip_prefix("https://api-m.sandbox.paypal.com")
        .unwrap()
}

fn eur(minor: i64) -> Money {
    Money::new(minor, Currency::new("EUR", 2).unwrap())
}

fn expected() -> ExpectedPayment {
    ExpectedPayment {
        amount: eur(10_000),
        account: "MERCHANT1".into(),
        reference: "order-17".into(),
    }
}

fn start_request(mode: AttemptMode, amount: Money) -> StartRequest {
    StartRequest {
        mode,
        expected: ExpectedPayment {
            amount,
            ..expected()
        },
        idempotency_key: "attempt-1".into(),
        return_url: "https://shop.test/return".into(),
        cancel_url: "https://shop.test/cancel".into(),
        description: Some("Tour tickets".into()),
        payment_token: None,
    }
}

fn confirm_request() -> ConfirmRequest {
    ConfirmRequest {
        expected: expected(),
        provider_ref: "5O190127TN364715T".into(),
        idempotency_key: "op-1".into(),
    }
}

fn lookup_request() -> LookupRequest {
    LookupRequest {
        expected: expected(),
        provider_ref: "5O190127TN364715T".into(),
    }
}

fn evidence(tx: &str, outcome: ProviderOutcome) -> VerifiedEvidence {
    VerifiedEvidence {
        amount: eur(10_000),
        account: "MERCHANT1".into(),
        reference: "order-17".into(),
        provider_tx_id: tx.into(),
        outcome,
    }
}

#[tokio::test]
async fn start_creates_an_order_and_redirects_to_paypal() {
    let paypal = paypal(vec![token(), ok("order_created.json")]);

    let started = paypal
        .start(&start_request(AttemptMode::Immediate, eur(10_000)))
        .await
        .unwrap();

    assert_eq!(started.provider_ref, "5O190127TN364715T");
    assert_eq!(
        started.next,
        NextAction::Redirect {
            url: "https://www.sandbox.paypal.com/checkoutnow?token=5O190127TN364715T".into()
        }
    );
    assert_eq!(started.evidence, None);

    let sent = paypal.sent();
    assert_eq!(path(&sent[0]), "/v1/oauth2/token");
    assert_eq!(
        header(&sent[0], "Authorization"),
        Some("Basic Y2xpZW50OnNlY3JldA==")
    );
    assert_eq!(sent[0].body, b"grant_type=client_credentials");

    let create = &sent[1];
    assert_eq!(
        (create.method, path(create)),
        (Method::Post, "/v2/checkout/orders")
    );
    assert_eq!(header(create, "PayPal-Request-Id"), Some("attempt-1"));
    assert_eq!(
        header(create, "Authorization"),
        Some("Bearer A21AAFakeAccessToken")
    );
    let body = body(create);
    assert_eq!(body["intent"], "CAPTURE");
    let unit = &body["purchase_units"][0];
    assert_eq!(
        unit["amount"],
        json!({ "currency_code": "EUR", "value": "100.00" })
    );
    assert_eq!(unit["custom_id"], "order-17");
    assert_eq!(unit["payee"]["merchant_id"], "MERCHANT1");
    assert_eq!(unit["description"], "Tour tickets");
    let context = &body["payment_source"]["paypal"]["experience_context"];
    assert_eq!(context["return_url"], "https://shop.test/return");
    assert_eq!(context["cancel_url"], "https://shop.test/cancel");
}

#[tokio::test]
async fn start_in_authorize_mode_uses_the_authorize_intent() {
    let jpy = Currency::new("JPY", 0).unwrap();
    let paypal = paypal(vec![token(), ok("order_created.json")]);

    paypal
        .start(&start_request(
            AttemptMode::Authorize,
            Money::new(5_000, jpy),
        ))
        .await
        .unwrap();

    let body = body(&paypal.calls()[0]);
    assert_eq!(body["intent"], "AUTHORIZE");
    assert_eq!(body["purchase_units"][0]["amount"]["value"], "5000");
}

#[tokio::test]
async fn start_refuses_what_paypal_cannot_take_without_sending() {
    let bhd = Currency::new("BHD", 3).unwrap();
    let jpy_with_cents = Currency::new("JPY", 2).unwrap();
    let mut other_account = start_request(AttemptMode::Immediate, eur(10_000));
    other_account.expected.account = "SOMEONE_ELSE".into();
    let requests = [
        start_request(AttemptMode::Invoice, eur(10_000)),
        start_request(AttemptMode::Immediate, Money::new(1_000, bhd)),
        start_request(AttemptMode::Immediate, Money::new(1_000, jpy_with_cents)),
        start_request(AttemptMode::Immediate, eur(0)),
        other_account,
    ];
    let paypal = paypal(vec![]);

    for request in &requests {
        assert_eq!(
            paypal.start(request).await,
            Err(ProviderError::InvalidRequest)
        );
    }
    assert!(paypal.sent().is_empty());
}

#[test]
fn amounts_convert_exactly() {
    let money = |minor, code, exponent| Money::new(minor, Currency::new(code, exponent).unwrap());
    let paypal_amount = |code: &str, value: &str| Amount {
        currency_code: code.into(),
        value: value.into(),
    };

    for (minor, code, exponent, value) in [
        (12_345, "EUR", 2, "123.45"),
        (5, "EUR", 2, "0.05"),
        (100, "USD", 2, "1.00"),
        (1_000, "JPY", 0, "1000"),
        (1_500, "HUF", 0, "1500"),
    ] {
        let formatted = amount::format(money(minor, code, exponent)).unwrap();
        assert_eq!(formatted, paypal_amount(code, value));
        assert_eq!(amount::parse(&formatted), Ok(money(minor, code, exponent)));
    }

    assert_eq!(amount::parse(&paypal_amount("EUR", "10.5")), Ok(eur(1_050)));
    assert_eq!(amount::parse(&paypal_amount("EUR", "100")), Ok(eur(10_000)));
    for (code, value) in [
        ("EUR", "10.123"),
        ("JPY", "1000.0"),
        ("BHD", "1.000"),
        ("EUR", "1e3"),
        ("EUR", "-1.00"),
        ("EUR", ".50"),
        ("EUR", "10."),
        ("EUR", ""),
        ("EUR", "92233720368547758.08"),
    ] {
        assert_eq!(
            amount::parse(&paypal_amount(code, value)),
            Err(ProviderError::Mismatch),
            "{code} {value}"
        );
    }
}

#[tokio::test]
async fn confirm_captures_an_approved_order() {
    let paypal = paypal(vec![
        token(),
        ok("order_approved.json"),
        ok("order_captured.json"),
    ]);

    let evidence_got = paypal.confirm(&confirm_request()).await.unwrap();

    assert_eq!(
        evidence_got,
        evidence("3C679366HH908993F", ProviderOutcome::Paid)
    );
    let calls = paypal.calls();
    assert_eq!(
        (calls[0].method, path(&calls[0])),
        (Method::Get, "/v2/checkout/orders/5O190127TN364715T")
    );
    assert_eq!(
        path(&calls[1]),
        "/v2/checkout/orders/5O190127TN364715T/capture"
    );
    assert_eq!(header(&calls[1], "PayPal-Request-Id"), Some("op-1"));
}

#[tokio::test]
async fn confirm_authorizes_an_approved_authorize_order() {
    let mut approved = fixture_json("order_approved.json");
    approved["intent"] = json!("AUTHORIZE");
    let paypal = paypal(vec![
        token(),
        ok_json(&approved),
        ok("order_authorized.json"),
    ]);

    let evidence_got = paypal.confirm(&confirm_request()).await.unwrap();

    assert_eq!(
        evidence_got,
        evidence("0AW2184448108334S", ProviderOutcome::Authorized)
    );
    assert!(paypal.calls()[1].url.ends_with("/authorize"));
}

#[tokio::test]
async fn confirm_of_a_completed_order_reads_it_without_capturing_again() {
    let paypal = paypal(vec![token(), ok("order_captured.json")]);

    let evidence_got = paypal.confirm(&confirm_request()).await.unwrap();

    assert_eq!(evidence_got.outcome, ProviderOutcome::Paid);
    assert_eq!(paypal.calls().len(), 1);
}

#[tokio::test]
async fn confirm_reads_the_order_again_when_paypal_says_it_is_captured() {
    let paypal = paypal(vec![
        token(),
        ok("order_approved.json"),
        issue("ORDER_ALREADY_CAPTURED"),
        ok("order_captured.json"),
    ]);

    let evidence_got = paypal.confirm(&confirm_request()).await.unwrap();

    assert_eq!(
        evidence_got,
        evidence("3C679366HH908993F", ProviderOutcome::Paid)
    );
}

#[tokio::test]
async fn confirm_maps_a_declined_instrument() {
    let paypal = paypal(vec![
        token(),
        ok("order_approved.json"),
        answer(422, fixture("instrument_declined.json")),
    ]);

    assert_eq!(
        paypal.confirm(&confirm_request()).await,
        Err(ProviderError::Declined {
            code: "INSTRUMENT_DECLINED".into()
        })
    );
}

#[tokio::test]
async fn confirm_refuses_another_order_before_capturing_it() {
    let mut approved = fixture_json("order_approved.json");
    approved["purchase_units"][0]["custom_id"] = json!("order-99");
    let paypal = paypal(vec![token(), ok_json(&approved)]);

    assert_eq!(
        paypal.confirm(&confirm_request()).await,
        Err(ProviderError::Mismatch)
    );
    assert_eq!(paypal.calls().len(), 1);
}

#[tokio::test]
async fn confirm_refuses_wrong_amount_or_account_before_capturing() {
    let mut wrong_amount = fixture_json("order_approved.json");
    wrong_amount["purchase_units"][0]["amount"]["value"] = json!("200.00");
    let paypal_amount = paypal(vec![token(), ok_json(&wrong_amount)]);

    assert_eq!(
        paypal_amount.confirm(&confirm_request()).await,
        Err(ProviderError::Mismatch)
    );
    assert_eq!(paypal_amount.calls().len(), 1);

    let mut wrong_account = confirm_request();
    wrong_account.expected.account = "OTHER_MERCHANT".into();
    let paypal_account = paypal(vec![]);
    assert_eq!(
        paypal_account.confirm(&wrong_account).await,
        Err(ProviderError::InvalidRequest)
    );
    assert!(paypal_account.sent().is_empty());
}

#[tokio::test]
async fn lookup_maps_order_and_payment_statuses() {
    let order = |intent: &str, status: &str, payments: Value| {
        let mut order = fixture_json("order_approved.json");
        order["intent"] = json!(intent);
        order["status"] = json!(status);
        order["purchase_units"][0]["payments"] = payments;
        order
    };
    let payment = |kind: &str, status: &str| json!({ kind: [{ "id": "PAY1", "status": status, "amount": { "currency_code": "EUR", "value": "100.00" } }] });
    use ProviderOutcome::*;
    let cases = [
        (
            order("CAPTURE", "CREATED", json!({})),
            RequiresAction,
            "5O190127TN364715T",
        ),
        (
            order("CAPTURE", "PAYER_ACTION_REQUIRED", json!({})),
            RequiresAction,
            "5O190127TN364715T",
        ),
        (
            order("CAPTURE", "APPROVED", json!({})),
            RequiresAction,
            "5O190127TN364715T",
        ),
        (
            order("CAPTURE", "VOIDED", json!({})),
            Cancelled,
            "5O190127TN364715T",
        ),
        (
            order("CAPTURE", "COMPLETED", payment("captures", "COMPLETED")),
            Paid,
            "PAY1",
        ),
        (
            order("CAPTURE", "COMPLETED", payment("captures", "PENDING")),
            Pending,
            "PAY1",
        ),
        (
            order("CAPTURE", "COMPLETED", payment("captures", "DECLINED")),
            Failed,
            "PAY1",
        ),
        (
            order("CAPTURE", "COMPLETED", payment("captures", "REFUNDED")),
            Paid,
            "PAY1",
        ),
        (
            order(
                "AUTHORIZE",
                "COMPLETED",
                payment("authorizations", "CREATED"),
            ),
            Authorized,
            "PAY1",
        ),
        // A captured authorization stays `Authorized`; captures are operations.
        (
            order(
                "AUTHORIZE",
                "COMPLETED",
                payment("authorizations", "CAPTURED"),
            ),
            Authorized,
            "PAY1",
        ),
        (
            order(
                "AUTHORIZE",
                "COMPLETED",
                payment("authorizations", "PENDING"),
            ),
            Pending,
            "PAY1",
        ),
        (
            order(
                "AUTHORIZE",
                "COMPLETED",
                payment("authorizations", "DENIED"),
            ),
            Failed,
            "PAY1",
        ),
        (
            order(
                "AUTHORIZE",
                "COMPLETED",
                payment("authorizations", "VOIDED"),
            ),
            Cancelled,
            "PAY1",
        ),
    ];
    let mut answers = vec![token()];
    answers.extend(cases.iter().map(|(order, ..)| ok_json(order)));
    answers.push(answer(404, fixture("not_found.json")));
    let paypal = paypal(answers);

    for (_, outcome, tx) in &cases {
        let found = paypal.lookup(&lookup_request()).await.unwrap();
        assert_eq!(found, Some(evidence(tx, *outcome)));
    }
    assert_eq!(paypal.lookup(&lookup_request()).await, Ok(None));
}

#[tokio::test]
async fn lookup_reports_orders_that_are_not_ours() {
    let order = |change: &dyn Fn(&mut Value)| {
        let mut order = fixture_json("order_captured.json");
        change(&mut order);
        order
    };
    let unit = "/purchase_units/0";
    let mismatched = [
        order(&|o| {
            o.pointer_mut(&format!("{unit}/custom_id"))
                .map(|v| *v = json!("order-99"))
                .unwrap()
        }),
        order(&|o| {
            o.pointer_mut(&format!("{unit}/payee/merchant_id"))
                .map(|v| *v = json!("OTHER"))
                .unwrap()
        }),
        order(&|o| {
            o["purchase_units"][0]
                .as_object_mut()
                .map(|u| u.remove("payee"))
                .map(drop)
                .unwrap()
        }),
        order(&|o| {
            o["purchase_units"][0]["payments"]["captures"][0]["amount"] =
                json!({ "currency_code": "USD", "value": "100.00" })
        }),
        order(&|o| {
            o["purchase_units"][0]["payments"]["captures"][0]["amount"]["value"] = json!("100.001")
        }),
        order(&|o| {
            let unit = o["purchase_units"][0].clone();
            o["purchase_units"] = json!([unit.clone(), unit]);
        }),
    ];
    let mut answers = vec![token()];
    answers.extend(mismatched.iter().map(ok_json));
    let wrong_amount = order(&|o| {
        o["purchase_units"][0]["payments"]["captures"][0]["amount"]["value"] = json!("90.00")
    });
    answers.push(ok_json(&wrong_amount));
    let paypal = paypal(answers);

    for _ in &mismatched {
        assert_eq!(
            paypal.lookup(&lookup_request()).await,
            Err(ProviderError::Mismatch)
        );
    }
    // A representable wrong amount is reported as it is: the lifecycle
    // refuses it and the consumer keeps the capture id for a manual refund.
    let found = paypal.lookup(&lookup_request()).await.unwrap().unwrap();
    assert_eq!(found.amount, eur(9_000));
}

#[tokio::test]
async fn the_token_is_cached_until_shortly_before_it_expires() {
    let now = Arc::new(Mutex::new(Instant::now()));
    let mut paypal = paypal(vec![
        token(),
        ok("order_captured.json"),
        ok("order_captured.json"),
        token(),
        ok("order_captured.json"),
    ]);
    let clock = Arc::clone(&now);
    paypal.clock = Box::new(move || *clock.lock().unwrap());

    paypal.lookup(&lookup_request()).await.unwrap();
    *now.lock().unwrap() += Duration::from_secs(32_400 - 301);
    paypal.lookup(&lookup_request()).await.unwrap();
    *now.lock().unwrap() += Duration::from_secs(1);
    paypal.lookup(&lookup_request()).await.unwrap();

    let tokens = paypal
        .sent()
        .iter()
        .filter(|request| path(request) == "/v1/oauth2/token")
        .count();
    assert_eq!(tokens, 2);
}

#[tokio::test]
async fn a_hostile_token_lifetime_is_clamped_to_a_day() {
    let now = Arc::new(Mutex::new(Instant::now()));
    let hostile = || {
        answer(
            200,
            format!(r#"{{"access_token":"t","expires_in":{}}}"#, u64::MAX),
        )
    };
    let mut paypal = paypal(vec![
        hostile(),
        ok("order_captured.json"),
        ok("order_captured.json"),
        hostile(),
        ok("order_captured.json"),
    ]);
    let clock = Arc::clone(&now);
    paypal.clock = Box::new(move || *clock.lock().unwrap());

    paypal.lookup(&lookup_request()).await.unwrap();
    *now.lock().unwrap() += Duration::from_secs(86_400 - 301);
    paypal.lookup(&lookup_request()).await.unwrap();
    *now.lock().unwrap() += Duration::from_secs(1);
    paypal.lookup(&lookup_request()).await.unwrap();

    let tokens = paypal
        .sent()
        .iter()
        .filter(|request| path(request) == "/v1/oauth2/token")
        .count();
    assert_eq!(tokens, 2);
}

#[tokio::test]
async fn cancel_start_sends_nothing() {
    let paypal = paypal(vec![]);
    let request = CancelStartRequest {
        provider_ref: "ORDER1".into(),
        idempotency_key: "op-cancel".into(),
    };
    assert_eq!(paypal.cancel_start(&request).await, Ok(()));
    assert!(paypal.sent().is_empty());
}

#[tokio::test]
async fn a_401_refreshes_the_token_once() {
    let unauthorized = || answer(401, r#"{"error":"invalid_token"}"#);
    let paypal = paypal(vec![
        token(),
        unauthorized(),
        token(),
        ok("order_captured.json"),
        unauthorized(),
        token(),
        unauthorized(),
    ]);

    assert!(paypal.lookup(&lookup_request()).await.unwrap().is_some());
    assert_eq!(
        paypal.lookup(&lookup_request()).await,
        Err(ProviderError::Unauthorized)
    );
    assert_eq!(paypal.sent().len(), 7);
}

#[tokio::test]
async fn a_failed_token_request_means_the_call_was_not_sent() {
    let paypal = paypal(vec![
        answer(503, ""),
        Err(ProviderError::Ambiguous),
        answer(200, "not json"),
        answer(401, r#"{"error":"invalid_client"}"#),
    ]);

    for expected in [
        ProviderError::NotSent,
        ProviderError::NotSent,
        ProviderError::NotSent,
        ProviderError::Unauthorized,
    ] {
        assert_eq!(paypal.confirm(&confirm_request()).await, Err(expected));
    }
}

#[tokio::test]
async fn api_answers_map_to_provider_errors() {
    let cases = [
        (
            answer(400, r#"{"name":"INVALID_REQUEST"}"#),
            ProviderError::InvalidRequest,
        ),
        (
            answer(403, r#"{"name":"NOT_AUTHORIZED"}"#),
            ProviderError::Unauthorized,
        ),
        (answer(429, ""), ProviderError::Ambiguous),
        (answer(500, ""), ProviderError::Ambiguous),
        (answer(503, ""), ProviderError::Ambiguous),
        (answer(201, "<html>"), ProviderError::Ambiguous),
        (Err(ProviderError::Ambiguous), ProviderError::Ambiguous),
        (Err(ProviderError::NotSent), ProviderError::NotSent),
    ];
    let mut answers = vec![token()];
    answers.push(ok("order_approved.json"));
    answers.extend(cases.iter().map(|(answer, _)| answer.clone()));
    let paypal = paypal(answers);

    assert!(paypal.lookup(&lookup_request()).await.is_ok());
    for (_, expected) in cases {
        assert_eq!(paypal.lookup(&lookup_request()).await, Err(expected));
    }
}

#[tokio::test]
async fn capture_void_and_refund_target_the_payment() {
    let paypal = paypal(vec![
        token(),
        ok("capture.json"),
        answer(204, ""),
        ok("refund.json"),
    ]);

    let captured = paypal
        .capture(&CaptureRequest {
            provider_tx_id: "0AW2184448108334S".into(),
            amount: eur(10_000),
            idempotency_key: "op-capture".into(),
        })
        .await;
    let voided = paypal
        .void(&VoidRequest {
            provider_tx_id: "0AW2184448108334S".into(),
            idempotency_key: "op-void".into(),
        })
        .await;
    let refunded = paypal
        .refund(&RefundRequest {
            provider_tx_id: "3C679366HH908993F".into(),
            amount: eur(2_550),
            idempotency_key: "op-refund".into(),
        })
        .await;

    let result = |outcome, id: &str, amount| OperationResult {
        outcome,
        provider_op_ref: Some(id.into()),
        amount,
    };
    assert_eq!(
        captured,
        Ok(result(
            OperationOutcome::Succeeded,
            "2GG279541U471931P",
            Some(eur(10_000))
        ))
    );
    assert_eq!(
        voided,
        Ok(result(
            OperationOutcome::Succeeded,
            "0AW2184448108334S",
            None
        ))
    );
    assert_eq!(
        refunded,
        Ok(result(
            OperationOutcome::Succeeded,
            "1JU08902781691411",
            Some(eur(2_550))
        ))
    );

    let calls = paypal.calls();
    let summary: Vec<_> = calls
        .iter()
        .map(|call| (path(call), header(call, "PayPal-Request-Id")))
        .collect();
    assert_eq!(
        summary,
        [
            (
                "/v2/payments/authorizations/0AW2184448108334S/capture",
                Some("op-capture")
            ),
            (
                "/v2/payments/authorizations/0AW2184448108334S/void",
                Some("op-void")
            ),
            (
                "/v2/payments/captures/3C679366HH908993F/refund",
                Some("op-refund")
            ),
        ]
    );
    assert_eq!(
        body(&calls[0]),
        json!({ "amount": { "currency_code": "EUR", "value": "100.00" }, "final_capture": true })
    );
    assert_eq!(body(&calls[2])["amount"]["value"], "25.50");
}

#[tokio::test]
async fn a_refund_of_an_authorization_refunds_its_capture() {
    let mut order = fixture_json("order_authorized.json");
    order["purchase_units"][0]["payments"]["captures"] = json!([fixture_json("capture.json")]);
    let paypal = paypal(vec![
        token(),
        answer(404, fixture("not_found.json")),
        ok("authorization.json"),
        ok_json(&order),
        ok("refund.json"),
    ]);

    let refunded = paypal
        .refund(&RefundRequest {
            provider_tx_id: "0AW2184448108334S".into(),
            amount: eur(2_550),
            idempotency_key: "op-refund".into(),
        })
        .await
        .unwrap();

    assert_eq!(
        refunded.provider_op_ref.as_deref(),
        Some("1JU08902781691411")
    );
    let calls = paypal.calls();
    let paths: Vec<_> = calls.iter().map(path).collect();
    assert_eq!(
        paths,
        [
            "/v2/payments/captures/0AW2184448108334S/refund",
            "/v2/payments/authorizations/0AW2184448108334S",
            "/v2/checkout/orders/8AA831015G517922L",
            "/v2/payments/captures/2GG279541U471931P/refund",
        ]
    );
    assert_eq!(header(&calls[3], "PayPal-Request-Id"), Some("op-refund"));
}

#[tokio::test]
async fn refund_by_authorization_ignores_earlier_declined_captures() {
    let mut declined = fixture_json("capture.json");
    declined["id"] = json!("DECLINED_CAP_1");
    declined["status"] = json!("DECLINED");
    let mut order = fixture_json("order_authorized.json");
    order["purchase_units"][0]["payments"]["captures"] =
        json!([declined, fixture_json("capture.json")]);
    let paypal = paypal(vec![
        token(),
        answer(404, fixture("not_found.json")),
        ok("authorization.json"),
        ok_json(&order),
        ok("refund.json"),
    ]);

    let refunded = paypal
        .refund(&RefundRequest {
            provider_tx_id: "0AW2184448108334S".into(),
            amount: eur(2_550),
            idempotency_key: "op-refund".into(),
        })
        .await
        .unwrap();

    assert_eq!(
        refunded.provider_op_ref.as_deref(),
        Some("1JU08902781691411")
    );
    assert_eq!(
        path(&paypal.calls()[3]),
        "/v2/payments/captures/2GG279541U471931P/refund"
    );
}

#[tokio::test]
async fn operations_already_done_elsewhere_are_ambiguous() {
    let paypal = paypal(vec![
        token(),
        issue("AUTHORIZATION_ALREADY_CAPTURED"),
        issue("PREVIOUSLY_VOIDED"),
        issue("AUTHORIZATION_EXPIRED"),
    ]);
    let capture = CaptureRequest {
        provider_tx_id: "0AW2184448108334S".into(),
        amount: eur(10_000),
        idempotency_key: "op-capture".into(),
    };
    let void = VoidRequest {
        provider_tx_id: "0AW2184448108334S".into(),
        idempotency_key: "op-void".into(),
    };

    assert_eq!(
        paypal.capture(&capture).await,
        Err(ProviderError::Ambiguous)
    );
    assert_eq!(paypal.void(&void).await, Err(ProviderError::Ambiguous));
    assert_eq!(
        paypal.capture(&capture).await,
        Err(ProviderError::Declined {
            code: "AUTHORIZATION_EXPIRED".into()
        })
    );
}

#[tokio::test]
async fn operation_lookups_read_payments_and_authorizations() {
    let mut order = fixture_json("order_authorized.json");
    order["purchase_units"][0]["payments"]["captures"] = json!([fixture_json("capture.json")]);
    let mut voided = fixture_json("authorization.json");
    voided["status"] = json!("VOIDED");
    let paypal = paypal(vec![
        token(),
        ok("refund.json"),
        ok("authorization.json"),
        ok_json(&order),
        ok_json(&voided),
        ok("authorization.json"),
        answer(404, fixture("not_found.json")),
    ]);
    let lookup = |kind, provider_op_ref: Option<&str>| OperationLookup {
        kind,
        provider_tx_id: "0AW2184448108334S".into(),
        idempotency_key: "op-1".into(),
        provider_op_ref: provider_op_ref.map(Into::into),
        currency: Currency::new("EUR", 2).unwrap(),
    };
    let outcome = |result: Result<Option<OperationResult>, ProviderError>| {
        result
            .unwrap()
            .map(|found| (found.outcome, found.provider_op_ref.unwrap()))
    };

    let refund = paypal
        .lookup_operation(&lookup(OperationKind::Refund, Some("1JU08902781691411")))
        .await;
    let refund_amount = refund.as_ref().unwrap().as_ref().unwrap().amount;
    let unknown_refund = paypal
        .lookup_operation(&lookup(OperationKind::Refund, None))
        .await;
    let capture = paypal
        .lookup_operation(&lookup(OperationKind::Capture, None))
        .await;
    let void = paypal
        .lookup_operation(&lookup(OperationKind::Void, None))
        .await;
    let void_of_captured = paypal
        .lookup_operation(&lookup(OperationKind::Void, None))
        .await;
    let missing = paypal
        .lookup_operation(&lookup(OperationKind::Void, None))
        .await;
    let payment = paypal
        .lookup_operation(&lookup(OperationKind::Payment, None))
        .await;

    use OperationOutcome::*;
    assert_eq!(
        outcome(refund),
        Some((Succeeded, "1JU08902781691411".into()))
    );
    assert_eq!(outcome(unknown_refund), None);
    assert_eq!(refund_amount, Some(eur(2_550)));
    assert_eq!(
        outcome(capture),
        Some((Succeeded, "2GG279541U471931P".into()))
    );
    assert_eq!(outcome(void), Some((Succeeded, "0AW2184448108334S".into())));
    assert_eq!(
        outcome(void_of_captured),
        Some((Failed, "0AW2184448108334S".into()))
    );
    assert_eq!(outcome(missing), None);
    assert_eq!(payment, Err(ProviderError::InvalidRequest));
    assert_eq!(
        path(&paypal.calls()[0]),
        "/v2/payments/refunds/1JU08902781691411"
    );
}

fn webhook(body: Vec<u8>) -> Webhook {
    let headers = [
        ("paypal-auth-algo", "SHA256withRSA"),
        (
            "paypal-cert-url",
            "https://api-m.sandbox.paypal.com/v1/notifications/certs/CERT-1",
        ),
        (
            "paypal-transmission-id",
            "69cd13f0-d67a-11e5-baa3-778b53f4ae55",
        ),
        (
            "paypal-transmission-sig",
            "lmI95Jx3Y9nhR5SJWlHVIWpg4AgFk7n9bCHSRxbrd8A9zrhdu2rMyFrmz+Zjh3s3boXB07VXCXUZy/UFzUlnGJn0wDugt7FlSvdKeIJenLRemUxYCPVoEZzg9VFNqOa48gMkvF+XTpxBeUx/kWy6B5cp7GkT2+pOowfRK7OaynuxUoKW3JcMWw272VKjLTtTAShncla7tGF+55rxyt2KNZIIqxNMJ48RDZheGU5w1npu9dZHnPgTXB9iomeVRoD8O/jhRpnKsGrDschyNdkeh81BJJMH4Ctc6lnCCquoP/GzCzz33MMsNdid7vL/NIWaCsekQpW26FpWPi/tfj8nLA==",
        ),
        ("paypal-transmission-time", "2026-12-11T06:01:02Z"),
    ];
    Webhook {
        headers: headers
            .iter()
            .map(|(name, value)| ((*name).into(), (*value).into()))
            .collect(),
        body,
        query: String::new(),
        remote_addr: None,
    }
}

#[tokio::test]
async fn a_verified_webhook_names_the_order_to_look_up() {
    let capture_event = fixture("webhook_capture_completed.json");
    let paypal = paypal(vec![
        token(),
        ok("verify_success.json"),
        ok("verify_success.json"),
    ]);

    let from_capture = paypal.verify_webhook(&webhook(capture_event.clone())).await;
    let from_order = paypal
        .verify_webhook(&webhook(fixture("webhook_order_approved.json")))
        .await;

    let order = || {
        Ok(Some(WebhookRef {
            provider_ref: "5O190127TN364715T".into(),
        }))
    };
    assert_eq!(from_capture, order());
    assert_eq!(from_order, order());

    let verify = &paypal.calls()[0];
    assert_eq!(path(verify), "/v1/notifications/verify-webhook-signature");
    let sent = body(verify);
    assert_eq!(sent["webhook_id"], "WH-ID-1");
    assert_eq!(sent["auth_algo"], "SHA256withRSA");
    assert_eq!(
        sent["transmission_id"],
        "69cd13f0-d67a-11e5-baa3-778b53f4ae55"
    );
    assert_eq!(sent["transmission_time"], "2026-12-11T06:01:02Z");
    // The event is embedded byte for byte, including a number that a
    // round trip through `f64` would change.
    let embedded = format!(
        ",\"webhook_event\":{}}}",
        String::from_utf8(capture_event).unwrap()
    );
    assert!(
        String::from_utf8(verify.body.clone())
            .unwrap()
            .ends_with(&embedded)
    );
}

#[tokio::test]
async fn unverified_or_malformed_webhooks_are_rejected() {
    let event = fixture("webhook_capture_completed.json");
    let mut unsigned = webhook(event.clone());
    unsigned
        .headers
        .retain(|(name, _)| name != "paypal-transmission-sig");
    let paypal = paypal(vec![
        token(),
        ok("verify_failure.json"),
        answer(400, r#"{"name":"VALIDATION_ERROR"}"#),
    ]);

    for webhook in [
        webhook(event.clone()),
        webhook(event.clone()),
        unsigned,
        webhook(b"{\"event_type\": \"PAYMENT.CAPTURE.COMPLETED\"".to_vec()),
    ] {
        assert_eq!(
            paypal.verify_webhook(&webhook).await,
            Err(ProviderError::InvalidWebhook)
        );
    }
    assert_eq!(paypal.calls().len(), 2);
}

#[tokio::test]
async fn a_verified_event_without_an_order_is_ignorable() {
    let mut dispute: Value =
        serde_json::from_slice(&fixture("webhook_capture_completed.json")).unwrap();
    dispute["event_type"] = json!("CUSTOMER.DISPUTE.CREATED");
    dispute["resource"]["supplementary_data"] = Value::Null;
    let paypal = paypal(vec![token(), ok("verify_success.json")]);

    assert_eq!(
        paypal
            .verify_webhook(&webhook(dispute.to_string().into_bytes()))
            .await,
        Ok(None)
    );
}

#[tokio::test]
async fn debug_output_hides_the_secret_and_the_token() {
    let paypal = paypal(vec![token(), ok("order_captured.json")]);
    paypal.lookup(&lookup_request()).await.unwrap();

    let debug = format!("{paypal:?} {:?}", paypal.sent());
    assert!(!debug.contains("secret\""), "{debug}");
    assert!(!debug.contains("A21AAFakeAccessToken"), "{debug}");
    assert!(!debug.contains("Y2xpZW50OnNlY3JldA=="), "{debug}");
}

#[test]
fn base64_matches_known_vectors() {
    for (input, encoded) in [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foobar", "Zm9vYmFy"),
        ("client:secret", "Y2xpZW50OnNlY3JldA=="),
    ] {
        assert_eq!(base64(input.as_bytes()), encoded);
    }
}
