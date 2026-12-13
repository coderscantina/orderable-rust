//! The adapter against recorded Stripe responses through a fake transport
//! that also checks every outgoing request.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use hmac::{Hmac, Mac};
use orderable::lifecycle::ProviderOutcome;
use orderable_provider::http::{HttpClient, HttpRequest, HttpResponse, Method};
use orderable_provider::*;
use orderable_stripe::{STRIPE_VERSION, Stripe, StripeConfig};
use sha2::Sha256;

const NOW: u64 = 1_765_440_100;
const WEBHOOK_SECRET: &str = "whsec_test_secret";

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// The base PaymentIntent fixture with `status` swapped in.
fn intent(status: &str) -> String {
    fixture("payment_intent").replace(
        "\"status\": \"requires_payment_method\"",
        &format!("\"status\": \"{status}\""),
    )
}

/// Runs a future that never waits, as the fake transport is always ready.
fn ready<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("fake transport futures are always ready"),
    }
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<FakeState>>);

#[derive(Default)]
struct FakeState {
    answers: VecDeque<Result<HttpResponse, ProviderError>>,
    sent: Vec<HttpRequest>,
}

impl Fake {
    fn answer(self, status: u16, body: impl Into<String>) -> Self {
        self.0.lock().unwrap().answers.push_back(Ok(HttpResponse {
            status,
            headers: vec![],
            body: body.into().into_bytes(),
        }));
        self
    }

    fn fail(self, error: ProviderError) -> Self {
        self.0.lock().unwrap().answers.push_back(Err(error));
        self
    }

    fn sent(&self) -> Vec<HttpRequest> {
        self.0.lock().unwrap().sent.clone()
    }
}

impl HttpClient for Fake {
    fn send<'a>(
        &'a self,
        request: HttpRequest,
    ) -> BoxFuture<'a, Result<HttpResponse, ProviderError>> {
        let mut state = self.0.lock().unwrap();
        state.sent.push(request);
        let answer = state.answers.pop_front().expect("an answer is queued");
        Box::pin(async move { answer })
    }
}

fn stripe(fake: &Fake) -> Stripe<Fake> {
    Stripe::new(
        StripeConfig {
            secret_key: "sk_test_abc".into(),
            webhook_secret: WEBHOOK_SECRET.into(),
            account: "acct_1".into(),
        },
        fake.clone(),
    )
}

fn eur() -> Currency {
    Currency::new("EUR", 2).unwrap()
}

fn expected() -> ExpectedPayment {
    ExpectedPayment {
        amount: Money::new(10_000, eur()),
        account: "acct_1".into(),
        reference: "order-17".into(),
    }
}

fn start_request(mode: AttemptMode) -> StartRequest {
    StartRequest {
        mode,
        expected: expected(),
        idempotency_key: "attempt-1".into(),
        return_url: "https://shop.test/return".into(),
        cancel_url: "https://shop.test/cancel".into(),
        description: Some("Tour tickets".into()),
        payment_token: None,
    }
}

fn lookup_request() -> LookupRequest {
    LookupRequest {
        expected: expected(),
        provider_ref: "pi_3QabcEUR".into(),
    }
}

fn header<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Decodes a form body into name and value pairs.
fn form(request: &HttpRequest) -> Vec<(String, String)> {
    let decode = |text: &str| {
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%' {
                out.push(u8::from_str_radix(&text[index + 1..index + 3], 16).unwrap());
                index += 3;
            } else {
                out.push(bytes[index]);
                index += 1;
            }
        }
        String::from_utf8(out).unwrap()
    };
    let body = std::str::from_utf8(&request.body).unwrap();
    body.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap();
            (decode(name), decode(value))
        })
        .collect()
}

fn pairs(fields: &[(&str, &str)]) -> Vec<(String, String)> {
    fields
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

fn assert_request(request: &HttpRequest, method: Method, path: &str, key: Option<&str>) {
    assert_eq!(request.method, method);
    assert_eq!(request.url, format!("https://api.stripe.com/v1{path}"));
    assert_eq!(header(request, "Authorization"), Some("Bearer sk_test_abc"));
    assert_eq!(header(request, "Stripe-Version"), Some(STRIPE_VERSION));
    assert_eq!(header(request, "Idempotency-Key"), key);
}

#[test]
fn start_creates_an_automatic_capture_intent() {
    let fake = Fake::default().answer(200, fixture("payment_intent"));
    let started = ready(stripe(&fake).start(&start_request(AttemptMode::Immediate))).unwrap();

    assert_eq!(
        started,
        Started {
            provider_ref: "pi_3QabcEUR".into(),
            next: NextAction::None,
            evidence: None,
        }
    );
    let sent = fake.sent();
    assert_request(
        &sent[0],
        Method::Post,
        "/payment_intents",
        Some("attempt-1"),
    );
    assert_eq!(
        header(&sent[0], "Content-Type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(
        form(&sent[0]),
        pairs(&[
            ("amount", "10000"),
            ("currency", "eur"),
            ("capture_method", "automatic"),
            ("automatic_payment_methods[enabled]", "true"),
            ("metadata[orderable_reference]", "order-17"),
            ("description", "Tour tickets"),
        ])
    );
}

#[test]
fn start_leaves_out_excluded_payment_method_types() {
    let fake = Fake::default().answer(200, fixture("payment_intent"));
    let stripe = stripe(&fake).excluding(["paypal", "eps"]);
    ready(stripe.start(&start_request(AttemptMode::Immediate))).unwrap();
    let sent = form(&fake.sent()[0]);
    let excluded: Vec<&str> = sent
        .iter()
        .filter(|(name, _)| name == "excluded_payment_method_types[]")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(excluded, ["paypal", "eps"]);
}

#[test]
fn enabled_payment_method_types_reads_the_default_configuration() {
    let fake = Fake::default().answer(200, fixture("payment_method_configurations"));
    let types = ready(stripe(&fake).enabled_payment_method_types()).unwrap();
    assert_eq!(types, ["apple_pay", "card", "eps", "paypal"]);
    assert_request(
        &fake.sent()[0],
        Method::Get,
        "/payment_method_configurations?limit=100",
        None,
    );
}

#[test]
fn enabled_payment_method_types_without_a_default_is_ambiguous() {
    let fake = Fake::default().answer(200, r#"{"object":"list","data":[],"has_more":false}"#);
    assert_eq!(
        ready(stripe(&fake).enabled_payment_method_types()),
        Err(ProviderError::Ambiguous)
    );
}

#[test]
fn start_in_authorize_mode_captures_manually() {
    let fake = Fake::default().answer(200, fixture("payment_intent"));
    ready(stripe(&fake).start(&start_request(AttemptMode::Authorize))).unwrap();
    assert!(form(&fake.sent()[0]).contains(&("capture_method".into(), "manual".into())));
}

#[test]
fn start_returns_a_redirect_when_stripe_asks_for_one() {
    let fake = Fake::default().answer(200, fixture("payment_intent_redirect"));
    let started = ready(stripe(&fake).start(&start_request(AttemptMode::Immediate))).unwrap();
    assert_eq!(
        started.next,
        NextAction::Redirect {
            url: "https://hooks.stripe.com/3d_secure_2/hosted?merchant=acct_1&payment_intent=pi_3QabcEUR".into()
        }
    );
    assert_eq!(started.evidence, None);
}

#[test]
fn start_attaches_evidence_once_the_outcome_is_settled() {
    let fake = Fake::default().answer(200, intent("succeeded"));
    let started = ready(stripe(&fake).start(&start_request(AttemptMode::Immediate))).unwrap();
    let evidence = started.evidence.unwrap();
    assert_eq!(evidence.outcome, ProviderOutcome::Paid);
    assert_eq!(evidence.provider_tx_id, "pi_3QabcEUR");
    assert_eq!(evidence.account, "acct_1");
}

#[test]
fn start_refuses_other_modes_and_accounts_without_sending() {
    let fake = Fake::default();
    let stripe = stripe(&fake);
    for mode in [AttemptMode::Invoice, AttemptMode::Free] {
        assert_eq!(
            ready(stripe.start(&start_request(mode))),
            Err(ProviderError::InvalidRequest)
        );
    }
    let mut other_account = start_request(AttemptMode::Immediate);
    other_account.expected.account = "acct_2".into();
    assert_eq!(
        ready(stripe.start(&other_account)),
        Err(ProviderError::InvalidRequest)
    );
    assert!(fake.sent().is_empty());
}

#[test]
fn zero_decimal_currencies_send_whole_units() {
    let fake = Fake::default().answer(200, fixture("payment_intent_jpy"));
    let mut request = start_request(AttemptMode::Immediate);
    request.expected.amount = Money::new(5_000, Currency::new("JPY", 0).unwrap());
    let started = ready(stripe(&fake).start(&request)).unwrap();
    assert!(form(&fake.sent()[0]).contains(&("amount".into(), "5000".into())));
    assert_eq!(started.evidence.unwrap().amount, request.expected.amount);
}

#[test]
fn every_intent_status_maps_to_an_outcome() {
    let cases = [
        ("requires_payment_method", ProviderOutcome::Pending),
        ("requires_confirmation", ProviderOutcome::Pending),
        ("requires_action", ProviderOutcome::RequiresAction),
        ("processing", ProviderOutcome::Pending),
        ("requires_capture", ProviderOutcome::Authorized),
        ("succeeded", ProviderOutcome::Paid),
        ("canceled", ProviderOutcome::Cancelled),
    ];
    for (status, outcome) in cases {
        let fake = Fake::default().answer(200, intent(status));
        let evidence = ready(stripe(&fake).lookup(&lookup_request()))
            .unwrap()
            .unwrap();
        assert_eq!(evidence.outcome, outcome, "{status}");
        assert_eq!(evidence.amount, Money::new(10_000, eur()));
        assert_request(
            &fake.sent()[0],
            Method::Get,
            "/payment_intents/pi_3QabcEUR",
            None,
        );
    }
}

#[test]
fn a_declined_charge_leaves_the_intent_pending() {
    let fake = Fake::default().answer(200, fixture("payment_intent_failed"));
    let evidence = ready(stripe(&fake).lookup(&lookup_request()))
        .unwrap()
        .unwrap();
    assert_eq!(evidence.outcome, ProviderOutcome::Pending);
}

#[test]
fn evidence_that_does_not_belong_to_the_request_is_a_mismatch() {
    let cases = [
        intent("succeeded").replace("order-17", "order-18"),
        intent("succeeded").replace(
            "\"metadata\": { \"orderable_reference\": \"order-17\" }",
            "\"metadata\": {}",
        ),
        intent("succeeded").replace("\"eur\"", "\"usd\""),
        intent("succeeded").replace("\"livemode\": false", "\"livemode\": true"),
        intent("succeeded").replace("\"id\": \"pi_3QabcEUR\"", "\"id\": \"pi_other\""),
    ];
    for body in cases {
        let fake = Fake::default().answer(200, body);
        assert_eq!(
            ready(stripe(&fake).lookup(&lookup_request())),
            Err(ProviderError::Mismatch)
        );
    }

    // 5 ISK are sent as 500; 550 would be half a krona.
    let isk = Currency::new("ISK", 0).unwrap();
    let mut request = lookup_request();
    request.expected.amount = Money::new(5, isk);
    let body = intent("succeeded")
        .replace("\"eur\"", "\"isk\"")
        .replace("\"amount\": 10000", "\"amount\": 550");
    let fake = Fake::default().answer(200, body);
    assert_eq!(
        ready(stripe(&fake).lookup(&request)),
        Err(ProviderError::Mismatch)
    );
}

#[test]
fn confirm_only_reads_the_intent() {
    let request = ConfirmRequest {
        expected: expected(),
        provider_ref: "pi_3QabcEUR".into(),
        idempotency_key: "op-confirm-1".into(),
    };
    // Stripe.js confirms in the browser; an intent still waiting for it is
    // pending, and nothing is posted.
    for (status, outcome) in [
        ("requires_confirmation", ProviderOutcome::Pending),
        ("succeeded", ProviderOutcome::Paid),
    ] {
        let fake = Fake::default().answer(200, intent(status));
        let evidence = ready(stripe(&fake).confirm(&request)).unwrap();
        assert_eq!(evidence.outcome, outcome);
        let sent = fake.sent();
        assert_eq!(sent.len(), 1);
        assert_request(&sent[0], Method::Get, "/payment_intents/pi_3QabcEUR", None);
    }
}

#[test]
fn capture_sends_the_amount_and_reads_what_was_received() {
    let body = intent("succeeded").replace("\"amount_received\": 0", "\"amount_received\": 6000");
    let fake = Fake::default().answer(200, body);
    let request = CaptureRequest {
        provider_tx_id: "pi_3QabcEUR".into(),
        amount: Money::new(6_000, eur()),
        idempotency_key: "op-capture-1".into(),
    };
    let result = ready(stripe(&fake).capture(&request)).unwrap();
    assert_eq!(
        result,
        OperationResult {
            outcome: OperationOutcome::Succeeded,
            provider_op_ref: Some("pi_3QabcEUR".into()),
            amount: Some(Money::new(6_000, eur())),
        }
    );
    let sent = fake.sent();
    assert_request(
        &sent[0],
        Method::Post,
        "/payment_intents/pi_3QabcEUR/capture",
        Some("op-capture-1"),
    );
    assert_eq!(form(&sent[0]), pairs(&[("amount_to_capture", "6000")]));
}

#[test]
fn void_cancels_the_intent() {
    let fake = Fake::default().answer(200, intent("canceled"));
    let request = VoidRequest {
        provider_tx_id: "pi_3QabcEUR".into(),
        idempotency_key: "op-void-1".into(),
    };
    let result = ready(stripe(&fake).void(&request)).unwrap();
    assert_eq!(result.outcome, OperationOutcome::Succeeded);
    assert_request(
        &fake.sent()[0],
        Method::Post,
        "/payment_intents/pi_3QabcEUR/cancel",
        Some("op-void-1"),
    );
}

fn cancel_start_request() -> CancelStartRequest {
    CancelStartRequest {
        provider_ref: "pi_3QabcEUR".into(),
        idempotency_key: "op-cancel-1".into(),
    }
}

#[test]
fn cancel_start_cancels_an_unpaid_intent_and_accepts_an_already_canceled_one() {
    let fake = Fake::default()
        .answer(200, intent("requires_payment_method"))
        .answer(200, intent("canceled"));
    assert_eq!(
        ready(stripe(&fake).cancel_start(&cancel_start_request())),
        Ok(())
    );
    let sent = fake.sent();
    assert_request(&sent[0], Method::Get, "/payment_intents/pi_3QabcEUR", None);
    assert_request(
        &sent[1],
        Method::Post,
        "/payment_intents/pi_3QabcEUR/cancel",
        Some("op-cancel-1"),
    );

    let fake = Fake::default().answer(200, intent("canceled"));
    assert_eq!(
        ready(stripe(&fake).cancel_start(&cancel_start_request())),
        Ok(())
    );
    assert_eq!(fake.sent().len(), 1);
}

#[test]
fn cancel_start_refuses_an_intent_where_money_moved() {
    for status in ["succeeded", "requires_capture"] {
        let fake = Fake::default().answer(200, intent(status));
        assert_eq!(
            ready(stripe(&fake).cancel_start(&cancel_start_request())),
            Err(ProviderError::InvalidRequest),
            "{status}"
        );
        assert_eq!(fake.sent().len(), 1, "{status}");
    }
}

#[test]
fn refund_tags_the_operation_and_reads_the_refund() {
    let fake = Fake::default().answer(200, fixture("refund"));
    let request = RefundRequest {
        provider_tx_id: "pi_3QabcEUR".into(),
        amount: Money::new(2_500, eur()),
        idempotency_key: "op-refund-1".into(),
    };
    let result = ready(stripe(&fake).refund(&request)).unwrap();
    assert_eq!(
        result,
        OperationResult {
            outcome: OperationOutcome::Succeeded,
            provider_op_ref: Some("re_3QabcRef".into()),
            amount: Some(Money::new(2_500, eur())),
        }
    );
    let sent = fake.sent();
    assert_request(&sent[0], Method::Post, "/refunds", Some("op-refund-1"));
    assert_eq!(
        form(&sent[0]),
        pairs(&[
            ("payment_intent", "pi_3QabcEUR"),
            ("amount", "2500"),
            ("metadata[orderable_operation]", "op-refund-1"),
        ])
    );

    let other = fixture("refund").replace(
        "\"payment_intent\": \"pi_3QabcEUR\"",
        "\"payment_intent\": \"pi_other\"",
    );
    let fake = Fake::default().answer(200, other);
    assert_eq!(
        ready(stripe(&fake).refund(&request)),
        Err(ProviderError::Mismatch)
    );
}

#[test]
fn lookup_operation_finds_a_refund_by_its_operation_id() {
    let fake = Fake::default().answer(200, fixture("refund_list"));
    let lookup = OperationLookup {
        kind: OperationKind::Refund,
        provider_tx_id: "pi_3QabcEUR".into(),
        idempotency_key: "op-refund-1".into(),
        provider_op_ref: None,
        currency: eur(),
    };
    let result = ready(stripe(&fake).lookup_operation(&lookup))
        .unwrap()
        .unwrap();
    assert_eq!(result.outcome, OperationOutcome::Pending);
    assert_eq!(result.provider_op_ref.as_deref(), Some("re_3QabcRef"));
    assert_eq!(result.amount, Some(Money::new(2_500, eur())));
    assert_request(
        &fake.sent()[0],
        Method::Get,
        "/refunds?payment_intent=pi_3QabcEUR&limit=100",
        None,
    );

    let missing = OperationLookup {
        idempotency_key: "op-refund-9".into(),
        ..lookup.clone()
    };
    let fake = Fake::default().answer(200, fixture("refund_list"));
    assert_eq!(ready(stripe(&fake).lookup_operation(&missing)), Ok(None));

    let by_id = OperationLookup {
        provider_op_ref: Some("re_3QabcRef".into()),
        ..lookup
    };
    let fake = Fake::default().answer(200, fixture("refund"));
    let result = ready(stripe(&fake).lookup_operation(&by_id))
        .unwrap()
        .unwrap();
    assert_eq!(result.outcome, OperationOutcome::Succeeded);
    assert_request(&fake.sent()[0], Method::Get, "/refunds/re_3QabcRef", None);
}

#[test]
fn lookup_operation_reads_capture_and_void_from_the_intent() {
    let cases = [
        (
            OperationKind::Capture,
            "succeeded",
            Some(OperationOutcome::Succeeded),
        ),
        (
            OperationKind::Capture,
            "processing",
            Some(OperationOutcome::Pending),
        ),
        (OperationKind::Capture, "requires_capture", None),
        (
            OperationKind::Capture,
            "canceled",
            Some(OperationOutcome::Failed),
        ),
        (
            OperationKind::Void,
            "canceled",
            Some(OperationOutcome::Succeeded),
        ),
        (OperationKind::Void, "requires_capture", None),
        (
            OperationKind::Void,
            "succeeded",
            Some(OperationOutcome::Failed),
        ),
    ];
    for (kind, status, outcome) in cases {
        let fake = Fake::default().answer(200, intent(status));
        let lookup = OperationLookup {
            kind,
            provider_tx_id: "pi_3QabcEUR".into(),
            idempotency_key: "op-1".into(),
            provider_op_ref: None,
            currency: eur(),
        };
        let result = ready(stripe(&fake).lookup_operation(&lookup)).unwrap();
        assert_eq!(
            result.map(|result| result.outcome),
            outcome,
            "{kind:?} {status}"
        );
    }
}

#[test]
fn lookup_operation_reads_the_capture_amount_in_the_operation_currency() {
    let body = intent("succeeded").replace("\"amount_received\": 0", "\"amount_received\": 6000");
    let lookup = OperationLookup {
        kind: OperationKind::Capture,
        provider_tx_id: "pi_3QabcEUR".into(),
        idempotency_key: "op-capture-1".into(),
        provider_op_ref: None,
        currency: eur(),
    };
    let fake = Fake::default().answer(200, body.clone());
    let result = ready(stripe(&fake).lookup_operation(&lookup))
        .unwrap()
        .unwrap();
    assert_eq!(result.amount, Some(Money::new(6_000, eur())));

    let usd = OperationLookup {
        currency: Currency::new("USD", 2).unwrap(),
        ..lookup
    };
    let fake = Fake::default().answer(200, body);
    assert_eq!(
        ready(stripe(&fake).lookup_operation(&usd)),
        Err(ProviderError::Mismatch)
    );
}

#[test]
fn http_statuses_map_to_provider_errors() {
    let cases = [
        (
            402,
            fixture("error_card_declined"),
            ProviderError::Declined {
                code: "generic_decline".into(),
            },
        ),
        (
            400,
            fixture("error_card_declined"),
            ProviderError::Declined {
                code: "generic_decline".into(),
            },
        ),
        (
            400,
            fixture("error_invalid_request"),
            ProviderError::InvalidRequest,
        ),
        (401, "{}".into(), ProviderError::Unauthorized),
        (403, "{}".into(), ProviderError::Unauthorized),
        (404, "{}".into(), ProviderError::InvalidRequest),
        (409, fixture("error_idempotency"), ProviderError::Ambiguous),
        (429, "{}".into(), ProviderError::Ambiguous),
        (500, "{}".into(), ProviderError::Ambiguous),
        (503, "".into(), ProviderError::Ambiguous),
        (200, "<html>".into(), ProviderError::Ambiguous),
        (200, intent("some_future_status"), ProviderError::Ambiguous),
    ];
    for (status, body, error) in cases {
        let fake = Fake::default().answer(status, body);
        assert_eq!(
            ready(stripe(&fake).start(&start_request(AttemptMode::Immediate))),
            Err(error),
            "{status}"
        );
    }
}

#[test]
fn transport_failures_pass_through() {
    for error in [ProviderError::Ambiguous, ProviderError::NotSent] {
        let fake = Fake::default().fail(error.clone());
        let request = RefundRequest {
            provider_tx_id: "pi_3QabcEUR".into(),
            amount: Money::new(2_500, eur()),
            idempotency_key: "op-refund-1".into(),
        };
        assert_eq!(ready(stripe(&fake).refund(&request)), Err(error));
    }
}

#[test]
fn unsafe_ids_never_reach_the_url() {
    let fake = Fake::default();
    let request = LookupRequest {
        provider_ref: "pi_1/../../charges".into(),
        ..lookup_request()
    };
    assert_eq!(
        ready(stripe(&fake).lookup(&request)),
        Err(ProviderError::InvalidRequest)
    );
    assert!(fake.sent().is_empty());
}

#[test]
fn client_secret_comes_from_the_fetched_intent() {
    let fake = Fake::default().answer(200, fixture("payment_intent"));
    assert_eq!(
        ready(stripe(&fake).client_secret("pi_3QabcEUR")),
        Ok("pi_3QabcEUR_secret_k2Xy".into())
    );
    assert_request(
        &fake.sent()[0],
        Method::Get,
        "/payment_intents/pi_3QabcEUR",
        None,
    );
}

fn sign(body: &str, timestamp: u64, secret: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("{timestamp}.{body}").as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn webhook(body: &str, signature: Option<String>) -> Webhook {
    Webhook {
        headers: signature
            .map(|value| vec![("stripe-signature".into(), value)])
            .unwrap_or_default(),
        body: body.as_bytes().to_vec(),
        query: String::new(),
        remote_addr: None,
    }
}

#[test]
fn signed_webhooks_name_the_intent_to_look_up() {
    let fake = Fake::default();
    let stripe = stripe(&fake);

    let body = fixture("event_payment_intent_succeeded");
    let header = format!("t={NOW},v1={}", sign(&body, NOW, WEBHOOK_SECRET));
    assert_eq!(
        stripe.verify_webhook_at(&webhook(&body, Some(header)), NOW + 299),
        Ok(Some(WebhookRef {
            provider_ref: "pi_3QabcEUR".into()
        }))
    );

    // Any one of several v1 signatures may match, for example during a
    // secret roll on Stripe's side.
    let body = fixture("event_charge_refunded");
    let header = format!(
        "t={NOW},v1={},v1={},v0=ignored",
        sign(&body, NOW, "whsec_old"),
        sign(&body, NOW, WEBHOOK_SECRET)
    );
    assert_eq!(
        stripe.verify_webhook_at(&webhook(&body, Some(header)), NOW),
        Ok(Some(WebhookRef {
            provider_ref: "pi_3QabcEUR".into()
        }))
    );
    assert!(fake.sent().is_empty());
}

#[test]
fn bad_webhooks_are_rejected() {
    let fake = Fake::default();
    let stripe = stripe(&fake);
    let body = fixture("event_payment_intent_succeeded");
    let valid = sign(&body, NOW, WEBHOOK_SECRET);

    let cases = [
        ("missing header", webhook(&body, None), NOW),
        (
            "tampered body",
            webhook(
                &body.replace("10000", "1"),
                Some(format!("t={NOW},v1={valid}")),
            ),
            NOW,
        ),
        (
            "wrong secret",
            webhook(
                &body,
                Some(format!("t={NOW},v1={}", sign(&body, NOW, "whsec_other"))),
            ),
            NOW,
        ),
        (
            "stale",
            webhook(&body, Some(format!("t={NOW},v1={valid}"))),
            NOW + 301,
        ),
        (
            "from the future",
            webhook(&body, Some(format!("t={NOW},v1={valid}"))),
            NOW - 301,
        ),
        (
            "moved timestamp",
            webhook(&body, Some(format!("t={},v1={valid}", NOW + 1))),
            NOW,
        ),
        (
            "no v1",
            webhook(&body, Some(format!("t={NOW},v0={valid}"))),
            NOW,
        ),
        (
            "no timestamp",
            webhook(&body, Some(format!("v1={valid}"))),
            NOW,
        ),
        (
            "bad hex",
            webhook(&body, Some(format!("t={NOW},v1=zz"))),
            NOW,
        ),
    ];
    for (name, webhook, now) in cases {
        assert_eq!(
            stripe.verify_webhook_at(&webhook, now),
            Err(ProviderError::InvalidWebhook),
            "{name}"
        );
    }
}

#[test]
fn signed_events_about_other_objects_are_ignorable() {
    let fake = Fake::default();
    let body = fixture("event_customer_created");
    let header = format!("t={NOW},v1={}", sign(&body, NOW, WEBHOOK_SECRET));
    assert_eq!(
        stripe(&fake).verify_webhook_at(&webhook(&body, Some(header)), NOW),
        Ok(None)
    );
}

#[test]
fn a_signed_event_without_an_object_id_is_ignorable() {
    let fake = Fake::default();
    let body = r#"{"id":"evt_1","type":"balance.available","data":{"object":{"object":"balance","available":[]}}}"#;
    let header = format!("t={NOW},v1={}", sign(body, NOW, WEBHOOK_SECRET));
    assert_eq!(
        stripe(&fake).verify_webhook_at(&webhook(body, Some(header)), NOW),
        Ok(None)
    );
}

#[test]
fn empty_webhook_secret_rejects_forged_signatures() {
    let stripe = Stripe::new(
        StripeConfig {
            secret_key: "sk_test_abc".into(),
            webhook_secret: String::new(),
            account: "acct_1".into(),
        },
        Fake::default(),
    );
    let body = fixture("event_payment_intent_succeeded");
    let header = format!("t={NOW},v1={}", sign(&body, NOW, ""));
    assert_eq!(
        stripe.verify_webhook_at(&webhook(&body, Some(header)), NOW),
        Err(ProviderError::InvalidWebhook)
    );
}
