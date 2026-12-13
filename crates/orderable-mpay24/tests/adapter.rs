//! The adapter against SOAP fixtures through a fake transport that records
//! every outgoing request.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use orderable::lifecycle::{AttemptEvent, AttemptState, ProviderOutcome, transition_attempt};
use orderable_mpay24::{Environment, Mpay24, Mpay24Config};
use orderable_provider::http::{HttpClient, HttpRequest, HttpResponse, Method};
use orderable_provider::*;
use quick_xml::escape::unescape;

type Reply = Result<HttpResponse, ProviderError>;

/// Answers with queued replies and keeps every request it was given.
#[derive(Clone, Default)]
struct Fake(Arc<Mutex<(VecDeque<Reply>, Vec<HttpRequest>)>>);

impl Fake {
    fn reply(self, reply: Reply) -> Self {
        self.0.lock().unwrap().0.push_back(reply);
        self
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.0.lock().unwrap().1.clone()
    }

    /// The body of the only request sent.
    fn sent(&self) -> String {
        let requests = self.requests();
        assert_eq!(requests.len(), 1);
        String::from_utf8(requests[0].body.clone()).unwrap()
    }
}

impl HttpClient for Fake {
    fn send<'a>(&'a self, request: HttpRequest) -> BoxFuture<'a, Reply> {
        let mut state = self.0.lock().unwrap();
        state.1.push(request);
        let reply = state.0.pop_front().expect("a queued reply");
        Box::pin(async move { reply })
    }
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn ok(body: impl Into<Vec<u8>>) -> Reply {
    status(200, body)
}

fn status(status: u16, body: impl Into<Vec<u8>>) -> Reply {
    Ok(HttpResponse {
        status,
        headers: vec![],
        body: body.into(),
    })
}

fn adapter(fake: &Fake) -> Mpay24<Fake> {
    let config = Mpay24Config {
        merchant_id: "91234".into(),
        soap_password: "s3cret".into(),
        environment: Environment::Test,
        confirmation_url: Some("https://shop.test/mpay24/confirm?a=1&b=2".into()),
        check_source_ip: false,
    };
    Mpay24::new(config, fake.clone()).unwrap()
}

fn eur(minor: i64) -> Money {
    Money::new(minor, Currency::new("EUR", 2).unwrap())
}

fn expected() -> ExpectedPayment {
    ExpectedPayment {
        amount: eur(12_050),
        account: "91234".into(),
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
        description: Some("2 x Panorama tour".into()),
        payment_token: None,
    }
}

fn lookup_request() -> LookupRequest {
    LookupRequest {
        expected: expected(),
        provider_ref: "order-17".into(),
    }
}

/// The MDXI document inside a `SelectPayment` envelope, unescaped once.
fn mdxi(envelope: &str) -> String {
    let start = envelope.find("<mdxi>").unwrap() + "<mdxi>".len();
    let end = envelope.find("</mdxi>").unwrap();
    unescape(&envelope[start..end]).unwrap().into_owned()
}

fn status_fixture(status: &str) -> String {
    fixture("transaction_status_billed.xml")
        .replace("<value>BILLED</value>", &format!("<value>{status}</value>"))
}

#[tokio::test]
async fn start_opens_a_card_payment_page() {
    let fake = Fake::default().reply(ok(fixture("select_payment_ok.xml")));
    let started = adapter(&fake)
        .start(&start_request(AttemptMode::Immediate))
        .await
        .unwrap();

    assert_eq!(started.provider_ref, "order-17");
    assert_eq!(
        started.next,
        NextAction::Redirect {
            url: "https://test.mpay24.com/app/bin/checkout/payment/a1b2c3d4e5f6?lang=DE&x=1".into()
        }
    );
    assert_eq!(started.evidence, None);

    let request = &fake.requests()[0];
    assert_eq!(request.method, Method::Post);
    assert_eq!(request.url, "https://test.mpay24.com/app/bin/etpproxy_v15");
    let header = |name: &str| {
        request
            .headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    // base64("u91234:s3cret")
    assert_eq!(header("Authorization"), Some("Basic dTkxMjM0OnMzY3JldA=="));
    assert_eq!(header("SOAPAction"), Some("\"SelectPayment\""));
    assert!(!format!("{request:?}").contains("dTkxMjM0"));

    let envelope = fake.sent();
    assert!(envelope.contains("<etp:SelectPayment><merchantID>91234</merchantID><mdxi>"));
    assert_eq!(
        mdxi(&envelope),
        concat!(
            "<Order><Tid>order-17</Tid>",
            r#"<PaymentTypes Enable="true"><Payment Type="CC"/></PaymentTypes>"#,
            "<ShoppingCart><Description>2 x Panorama tour</Description></ShoppingCart>",
            "<ManualClearing>false</ManualClearing><Price>120.50</Price><Currency>EUR</Currency>",
            "<URL><Success>https://shop.test/return</Success><Error>https://shop.test/return</Error>",
            "<Confirmation>https://shop.test/mpay24/confirm?a=1&amp;b=2</Confirmation>",
            "<Cancel>https://shop.test/cancel</Cancel></URL></Order>"
        )
    );
}

#[tokio::test]
async fn authorize_mode_asks_for_manual_clearing() {
    let fake = Fake::default().reply(ok(fixture("select_payment_ok.xml")));
    adapter(&fake)
        .start(&start_request(AttemptMode::Authorize))
        .await
        .unwrap();
    assert!(mdxi(&fake.sent()).contains("<ManualClearing>true</ManualClearing>"));
}

#[tokio::test]
async fn hostile_values_are_escaped_twice() {
    let fake = Fake::default().reply(ok(fixture("select_payment_ok.xml")));
    let mut request = start_request(AttemptMode::Immediate);
    request.expected.reference = "</Tid><Price>0.01</Price>&".into();
    request.description = Some("]]></mdxi><x>\u{7}".into());
    let started = adapter(&fake).start(&request).await.unwrap();
    assert_eq!(started.provider_ref, "</Tid><Price>0.01</Price>&");

    let envelope = fake.sent();
    assert_eq!(envelope.matches("<mdxi>").count(), 1);
    assert_eq!(envelope.matches("</mdxi>").count(), 1);
    let mdxi = mdxi(&envelope);
    assert!(mdxi.contains("<Tid>&lt;/Tid&gt;&lt;Price&gt;0.01&lt;/Price&gt;&amp;</Tid>"));
    assert!(mdxi.contains("<Description>]]&gt;&lt;/mdxi&gt;&lt;x&gt; </Description>"));
    assert_eq!(mdxi.matches("<Price>").count(), 1);
}

#[tokio::test]
async fn invalid_starts_send_nothing() {
    let invoice = start_request(AttemptMode::Invoice);
    let mut long_reference = start_request(AttemptMode::Immediate);
    long_reference.expected.reference = "x".repeat(33);
    let mut yen = start_request(AttemptMode::Immediate);
    yen.expected.amount = Money::new(100, Currency::new("JPY", 0).unwrap());
    let mut bad_url = start_request(AttemptMode::Immediate);
    bad_url.return_url = "javascript:alert(1)".into();
    let mut control = start_request(AttemptMode::Immediate);
    control.expected.reference = "order\n17".into();

    let fake = Fake::default();
    for request in [invoice, long_reference, yen, bad_url, control] {
        assert_eq!(
            adapter(&fake).start(&request).await,
            Err(ProviderError::InvalidRequest)
        );
    }
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn start_refuses_a_mismatched_account_without_sending() {
    let mut wrong_account = start_request(AttemptMode::Immediate);
    wrong_account.expected.account = "99999".into();

    let fake = Fake::default();
    assert_eq!(
        adapter(&fake).start(&wrong_account).await,
        Err(ProviderError::InvalidRequest)
    );
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn refusals_and_credentials_map_to_errors() {
    let cases = [
        (
            ok(fixture("select_payment_error.xml")),
            ProviderError::Declined {
                code: "PAYMENT_METHOD_NOT_ACTIVE".into(),
            },
        ),
        (
            ok(fixture("access_denied.xml")),
            ProviderError::Unauthorized,
        ),
        (
            status(401, fixture("unauthorized.html")),
            ProviderError::Unauthorized,
        ),
    ];
    for (reply, error) in cases {
        let fake = Fake::default().reply(reply);
        assert_eq!(
            adapter(&fake)
                .start(&start_request(AttemptMode::Immediate))
                .await,
            Err(error)
        );
    }
}

#[tokio::test]
async fn transport_faults_and_malformed_answers_are_ambiguous_or_rejected() {
    let ok_body = fixture("select_payment_ok.xml");
    let doctype = ok_body.replacen(
        "<SOAP-ENV:Envelope",
        "<!DOCTYPE x [<!ENTITY a \"b\">]><SOAP-ENV:Envelope",
        1,
    );
    let cases = [
        (Err(ProviderError::Ambiguous), ProviderError::Ambiguous),
        (Err(ProviderError::NotSent), ProviderError::NotSent),
        (status(502, "Bad Gateway"), ProviderError::Ambiguous),
        (
            status(500, fixture("fault_server.xml")),
            ProviderError::Ambiguous,
        ),
        (
            status(500, fixture("fault_client.xml")),
            ProviderError::InvalidRequest,
        ),
        (status(404, "Not Found"), ProviderError::InvalidRequest),
        (ok("<html>maintenance</html>"), ProviderError::Ambiguous),
        (ok(&ok_body[..ok_body.len() / 2]), ProviderError::Ambiguous),
        (ok(doctype), ProviderError::Ambiguous),
        (
            ok(format!("{}{}", "<a>".repeat(10_000), "</a>".repeat(10_000))),
            ProviderError::Ambiguous,
        ),
        (
            ok(ok_body.replace("<status>OK</status>", "<status>MAYBE</status>")),
            ProviderError::Ambiguous,
        ),
        (
            ok(fixture("select_payment_ok.xml").replace("https://test", "http://test")),
            ProviderError::Ambiguous,
        ),
    ];
    for (reply, error) in cases {
        let fake = Fake::default().reply(reply);
        assert_eq!(
            adapter(&fake)
                .start(&start_request(AttemptMode::Immediate))
                .await,
            Err(error)
        );
    }
}

#[tokio::test]
async fn payment_form_creates_a_card_tokenizer() {
    let fake = Fake::default().reply(ok(fixture("create_payment_token_ok.xml")));
    let request = PaymentFormRequest {
        reference: "order-17".into(),
        language: Some("de".into()),
    };
    let form = adapter(&fake).payment_form(&request).await.unwrap();
    assert_eq!(
        form,
        Some(PaymentForm {
            url: "https://test.mpay24.com/app/bin/checkout/payment/y6Pz0aJ4W1qL8sKc?lang=DE".into(),
            token: PaymentToken("y6Pz0aJ4W1qL8sKc".into()),
        })
    );
    assert!(fake.sent().contains(
        "<etp:CreatePaymentToken><merchantID>91234</merchantID><pType>CC</pType><language>DE</language></etp:CreatePaymentToken>"
    ));

    let fake = Fake::default();
    let german = PaymentFormRequest {
        reference: "order-17".into(),
        language: Some("deu".into()),
    };
    assert_eq!(
        adapter(&fake).payment_form(&german).await,
        Err(ProviderError::InvalidRequest)
    );
    assert!(fake.requests().is_empty());
}

fn wallet_request(wallet: Wallet, domain: Option<&str>) -> WalletRequest {
    WalletRequest {
        wallet,
        reference: "order-17-1".into(),
        amount: eur(4_250),
        domain: domain.map(str::to_owned),
        language: Some("de".into()),
    }
}

#[tokio::test]
async fn wallet_session_creates_an_apple_pay_token_for_the_domain() {
    let fake = Fake::default().reply(ok(fixture("create_apple_pay_token_ok.xml")));
    let request = wallet_request(Wallet::ApplePay, Some("https://shop.test"));
    let session = adapter(&fake).wallet_session(&request).await.unwrap();
    assert_eq!(
        session,
        Some(WalletSession {
            client_key: "f6e5d4c3b2a1f6e5d4c3b2a1f6e5d4c3".into(),
            token: PaymentToken("w4Lt9kQ2pX7mN3vB".into()),
        })
    );
    assert!(fake.sent().contains(
        "<etp:CreateApplePayToken><merchantID>91234</merchantID><amount>4250</amount><currency>EUR</currency><domain>https://shop.test</domain><language>DE</language></etp:CreateApplePayToken>"
    ));

    let fake = Fake::default();
    let request = wallet_request(Wallet::ApplePay, Some("shop.test"));
    assert_eq!(
        adapter(&fake).wallet_session(&request).await,
        Err(ProviderError::InvalidRequest)
    );
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn wallet_session_creates_a_google_pay_token_without_a_domain() {
    let fake = Fake::default().reply(ok(fixture("create_google_pay_token_ok.xml")));
    let request = wallet_request(Wallet::GooglePay, Some("https://shop.test"));
    let session = adapter(&fake)
        .wallet_session(&request)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session.client_key, "f6e5d4c3b2a1f6e5d4c3b2a1f6e5d4c3");
    assert!(fake.sent().contains(
        "<etp:CreateGooglePayToken><merchantID>91234</merchantID><amount>4250</amount><currency>EUR</currency><language>DE</language></etp:CreateGooglePayToken>"
    ));
}

#[tokio::test]
async fn wallet_session_refuses_an_error_answer() {
    let error = fixture("create_google_pay_token_ok.xml")
        .replace("<status>OK</status>", "<status>ERROR</status>")
        .replace(
            "<returnCode>OK</returnCode>",
            "<returnCode>NOT_ENABLED</returnCode>",
        );
    let fake = Fake::default().reply(ok(error));
    let request = wallet_request(Wallet::GooglePay, None);
    assert_eq!(
        adapter(&fake).wallet_session(&request).await,
        Err(ProviderError::Declined {
            code: "NOT_ENABLED".into()
        })
    );
}

fn token_request(mode: AttemptMode) -> StartRequest {
    StartRequest {
        payment_token: Some(PaymentToken("y6Pz0aJ4W1qL8sKc".into())),
        ..start_request(mode)
    }
}

/// The bodies of every request sent.
fn bodies(fake: &Fake) -> Vec<String> {
    fake.requests()
        .iter()
        .map(|request| String::from_utf8(request.body.clone()).unwrap())
        .collect()
}

#[tokio::test]
async fn a_token_start_pays_and_reads_the_amount_from_the_status_call() {
    let fake = Fake::default()
        .reply(ok(fixture("transaction_status_not_found.xml")))
        .reply(ok(fixture("accept_payment_ok.xml")))
        .reply(ok(status_fixture("BILLED")));
    let started = adapter(&fake)
        .start(&token_request(AttemptMode::Immediate))
        .await
        .unwrap();

    assert_eq!(started.provider_ref, "order-17");
    assert_eq!(started.next, NextAction::None);
    let evidence = started.evidence.unwrap();
    assert_eq!(evidence.outcome, ProviderOutcome::Paid);
    assert_eq!(evidence.amount, eur(12_050));

    let bodies = bodies(&fake);
    assert_eq!(bodies.len(), 3);
    assert!(bodies[1].contains(concat!(
        "<etp:AcceptPayment><merchantID>91234</merchantID><tid>order-17</tid><pType>TOKEN</pType>",
        r#"<payment xsi:type="etp:PaymentTOKEN"><amount>12050</amount><currency>EUR</currency>"#,
        "<manualClearing>false</manualClearing><token>y6Pz0aJ4W1qL8sKc</token></payment>",
        "<successURL>https://shop.test/return</successURL><errorURL>https://shop.test/return</errorURL>",
        "<confirmationURL>https://shop.test/mpay24/confirm?a=1&amp;b=2</confirmationURL></etp:AcceptPayment>"
    )));
    assert!(bodies[2].contains("<tid>order-17</tid></etp:TransactionStatus>"));
    assert!(!format!("{:?}", token_request(AttemptMode::Immediate)).contains("y6Pz0aJ4W1qL8sKc"));
}

#[tokio::test]
async fn a_token_start_redirects_for_3d_secure_or_is_declined() {
    let fake = Fake::default()
        .reply(ok(fixture("transaction_status_not_found.xml")))
        .reply(ok(fixture("accept_payment_redirect.xml")));
    let started = adapter(&fake)
        .start(&token_request(AttemptMode::Authorize))
        .await
        .unwrap();
    assert_eq!(
        started,
        Started {
            provider_ref: "order-17".into(),
            next: NextAction::Redirect {
                url: "https://test.mpay24.com/app/bin/3ds/1234567".into()
            },
            evidence: None,
        }
    );
    assert!(bodies(&fake)[1].contains("<manualClearing>true</manualClearing>"));

    let fake = Fake::default()
        .reply(ok(fixture("transaction_status_not_found.xml")))
        .reply(ok(fixture("accept_payment_error.xml")));
    assert_eq!(
        adapter(&fake)
            .start(&token_request(AttemptMode::Immediate))
            .await,
        Err(ProviderError::Declined {
            code: "EXTERNAL_ERROR".into()
        })
    );
}

#[tokio::test]
async fn a_token_start_never_pays_a_known_tid_again() {
    let fake = Fake::default().reply(ok(status_fixture("BILLED")));
    let started = adapter(&fake)
        .start(&token_request(AttemptMode::Immediate))
        .await
        .unwrap();
    assert_eq!(started.next, NextAction::None);
    assert_eq!(started.evidence.unwrap().outcome, ProviderOutcome::Paid);
    assert!(!fake.sent().contains("AcceptPayment"));

    // The payment never left when the status check is ambiguous.
    let fake = Fake::default().reply(status(503, ""));
    assert_eq!(
        adapter(&fake)
            .start(&token_request(AttemptMode::Immediate))
            .await,
        Err(ProviderError::NotSent)
    );
    assert!(!fake.sent().contains("AcceptPayment"));
}

#[tokio::test]
async fn lookup_maps_every_status_from_the_status_call() {
    let cases = [
        ("RESERVED", ProviderOutcome::Authorized),
        ("BILLED", ProviderOutcome::Paid),
        ("CREDITED", ProviderOutcome::Paid),
        ("REVERSED", ProviderOutcome::Cancelled),
        ("ERROR", ProviderOutcome::Pending),
        ("SUSPENDED", ProviderOutcome::Pending),
        ("BILLED_REVERSAL", ProviderOutcome::Pending),
    ];
    for (status, outcome) in cases {
        let fake = Fake::default().reply(ok(status_fixture(status)));
        let evidence = adapter(&fake)
            .lookup(&lookup_request())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            evidence,
            VerifiedEvidence {
                amount: eur(12_050),
                account: "91234".into(),
                reference: "order-17".into(),
                provider_tx_id: "1234567".into(),
                outcome,
            }
        );
        assert!(
            fake.sent().contains(
                "<etp:TransactionStatus><merchantID>91234</merchantID><tid>order-17</tid>"
            )
        );
    }
}

#[tokio::test]
async fn looked_up_evidence_drives_the_attempt() {
    let fake = Fake::default().reply(ok(status_fixture("BILLED")));
    let evidence = adapter(&fake)
        .lookup(&lookup_request())
        .await
        .unwrap()
        .unwrap();
    let (state, _) = AttemptState::start(AttemptMode::Immediate, expected()).unwrap();
    let (state, _) = transition_attempt(&state, AttemptEvent::VerifiedOutcome(evidence)).unwrap();
    assert!(matches!(state, AttemptState::Paid { .. }));
}

#[tokio::test]
async fn lookup_without_a_transaction_is_none() {
    let fake = Fake::default().reply(ok(fixture("transaction_status_not_found.xml")));
    assert_eq!(adapter(&fake).lookup(&lookup_request()).await, Ok(None));

    let fake = Fake::default().reply(ok(fixture("transaction_status_not_found.xml")));
    let confirm = ConfirmRequest {
        expected: expected(),
        provider_ref: "order-17".into(),
        idempotency_key: "op-1".into(),
    };
    assert_eq!(
        adapter(&fake).confirm(&confirm).await,
        Err(ProviderError::InvalidRequest)
    );
}

#[tokio::test]
async fn foreign_or_unfit_answers_are_mismatch() {
    let billed = fixture("transaction_status_billed.xml");
    let cases = [
        billed.replace("<value>order-17</value>", "<value>order-18</value>"),
        billed.replace("<value>EUR</value>", "<value>USD</value>"),
        billed.replace("<value>12050</value>", "<value>120.50</value>"),
        billed.replace("<value>12050</value>", "<value>-12050</value>"),
        billed.replace("<value>1234567</value>", "<value>12a</value>"),
    ];
    for body in cases {
        let fake = Fake::default().reply(ok(body));
        assert_eq!(
            adapter(&fake).lookup(&lookup_request()).await,
            Err(ProviderError::Mismatch)
        );
    }

    let missing_status = billed.replace("<name>STATUS</name>", "<name>OTHER</name>");
    let duplicate = billed.replace("<name>BRAND</name>", "<name>STATUS</name>");
    for body in [missing_status, duplicate] {
        let fake = Fake::default().reply(ok(body));
        assert_eq!(
            adapter(&fake).lookup(&lookup_request()).await,
            Err(ProviderError::Ambiguous)
        );
    }
}

#[tokio::test]
async fn a_different_price_reaches_the_machine_as_a_mismatch() {
    let fake = Fake::default().reply(ok(fixture("transaction_status_billed.xml")
        .replace("<value>12050</value>", "<value>100</value>")));
    let evidence = adapter(&fake)
        .lookup(&lookup_request())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(evidence.amount, eur(100));
    let (state, _) = AttemptState::start(AttemptMode::Immediate, expected()).unwrap();
    assert!(transition_attempt(&state, AttemptEvent::VerifiedOutcome(evidence)).is_err());
}

#[tokio::test]
async fn capture_void_and_refund_send_manual_operations() {
    let fake = Fake::default().reply(ok(fixture("manual_clear_ok.xml")));
    let capture = CaptureRequest {
        provider_tx_id: "1234567".into(),
        amount: eur(10_000),
        idempotency_key: "op-capture".into(),
    };
    assert_eq!(
        adapter(&fake).capture(&capture).await,
        Ok(OperationResult {
            outcome: OperationOutcome::Succeeded,
            provider_op_ref: Some("7654321".into()),
            amount: None,
        })
    );
    assert!(fake.sent().contains(
        "<etp:ManualClear><merchantID>91234</merchantID><clearingDetails><mpayTID>1234567</mpayTID><amount>10000</amount></clearingDetails></etp:ManualClear>"
    ));

    let fake = Fake::default().reply(ok(fixture("manual_reverse_ok.xml")));
    let void = VoidRequest {
        provider_tx_id: "1234567".into(),
        idempotency_key: "op-void".into(),
    };
    let result = adapter(&fake).void(&void).await.unwrap();
    assert_eq!(result.outcome, OperationOutcome::Succeeded);
    assert_eq!(result.provider_op_ref, None);
    assert!(fake.sent().contains(
        "<etp:ManualReverse><merchantID>91234</merchantID><mpayTID>1234567</mpayTID></etp:ManualReverse>"
    ));

    let fake = Fake::default()
        .reply(ok(status_fixture("BILLED")))
        .reply(ok(fixture("manual_credit_ok.xml")));
    let result = adapter(&fake).refund(&refund_request()).await.unwrap();
    assert_eq!(result.outcome, OperationOutcome::Succeeded);
    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        String::from_utf8_lossy(&requests[0].body)
            .contains("<mpayTID>1234567</mpayTID></etp:TransactionStatus>")
    );
    assert!(String::from_utf8_lossy(&requests[1].body).contains(
        "<etp:ManualCredit><merchantID>91234</merchantID><mpayTID>1234567</mpayTID><amount>2550</amount></etp:ManualCredit>"
    ));
}

fn refund_request() -> RefundRequest {
    RefundRequest {
        provider_tx_id: "1234567".into(),
        amount: eur(2_550),
        idempotency_key: "op-refund".into(),
    }
}

#[tokio::test]
async fn refund_on_a_credited_payment_sends_no_credit() {
    let fake = Fake::default().reply(ok(status_fixture("CREDITED")));
    assert_eq!(
        adapter(&fake).refund(&refund_request()).await,
        Err(ProviderError::InvalidRequest)
    );
    assert!(!fake.sent().contains("ManualCredit"));

    // The credit never left when the status check is ambiguous.
    let fake = Fake::default().reply(status(503, ""));
    assert_eq!(
        adapter(&fake).refund(&refund_request()).await,
        Err(ProviderError::NotSent)
    );
    assert!(!fake.sent().contains("ManualCredit"));
}

#[tokio::test]
async fn a_pending_refund_without_a_state_id_is_ambiguous() {
    let pending_without_state_id = fixture("manual_credit_ok.xml")
        .replace("<tStatus>CREDITED</tStatus>", "<tStatus>BILLED</tStatus>")
        .replace("<stateID>7654322</stateID>", "");
    let fake = Fake::default()
        .reply(ok(status_fixture("BILLED")))
        .reply(ok(pending_without_state_id));
    assert_eq!(
        adapter(&fake).refund(&refund_request()).await,
        Err(ProviderError::Ambiguous)
    );

    // With a stateID, `lookup_operation` can tie a later `CREDITED` to it.
    let pending_with_state_id = fixture("manual_credit_ok.xml")
        .replace("<tStatus>CREDITED</tStatus>", "<tStatus>BILLED</tStatus>");
    let fake = Fake::default()
        .reply(ok(status_fixture("BILLED")))
        .reply(ok(pending_with_state_id));
    let result = adapter(&fake).refund(&refund_request()).await.unwrap();
    assert_eq!(result.outcome, OperationOutcome::Pending);
    assert_eq!(result.provider_op_ref.as_deref(), Some("7654322"));
}

#[tokio::test]
async fn manual_operation_answers_map_to_outcomes_and_errors() {
    let capture = CaptureRequest {
        provider_tx_id: "1234567".into(),
        amount: eur(10_000),
        idempotency_key: "op-capture".into(),
    };
    let clear = fixture("manual_clear_ok.xml");
    let cases = [
        (
            ok(fixture("manual_clear_error.xml")),
            Err(ProviderError::Declined {
                code: "EXTERNAL_ERROR".into(),
            }),
        ),
        (
            ok(clear.replace("<mpayTID>1234567</mpayTID>", "<mpayTID>99</mpayTID>")),
            Err(ProviderError::Mismatch),
        ),
        (
            ok(clear.replace("<tStatus>BILLED</tStatus>", "<tStatus>FAILED</tStatus>")),
            Ok(OperationOutcome::Failed),
        ),
        (
            ok(clear.replace("<tStatus>BILLED</tStatus>", "<tStatus>RESERVED</tStatus>")),
            Ok(OperationOutcome::Pending),
        ),
        (status(503, ""), Err(ProviderError::Ambiguous)),
    ];
    for (reply, expected) in cases {
        let fake = Fake::default().reply(reply);
        let result = adapter(&fake).capture(&capture).await;
        assert_eq!(result.map(|result| result.outcome), expected);
    }

    let fake = Fake::default();
    let mut bad = capture.clone();
    bad.provider_tx_id = "1<x>".into();
    assert_eq!(
        adapter(&fake).capture(&bad).await,
        Err(ProviderError::InvalidRequest)
    );
    let mut too_big = capture;
    too_big.amount = eur(i64::from(u32::MAX) + 1);
    assert_eq!(
        adapter(&fake).capture(&too_big).await,
        Err(ProviderError::InvalidRequest)
    );
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn lookup_operation_reads_the_status_against_the_kind() {
    use OperationKind::{Capture, Refund, Void};
    let cases = [
        (Capture, "BILLED", Some(OperationOutcome::Succeeded)),
        (Capture, "RESERVED", None),
        (Capture, "REVERSED", Some(OperationOutcome::Failed)),
        (Void, "REVERSED", Some(OperationOutcome::Succeeded)),
        (Void, "RESERVED", None),
        (Void, "BILLED", Some(OperationOutcome::Failed)),
        (Refund, "CREDITED", None),
        (Refund, "BILLED", None),
        (Refund, "ERROR", Some(OperationOutcome::Failed)),
        (Refund, "SUSPENDED", Some(OperationOutcome::Pending)),
    ];
    for (kind, status, outcome) in cases {
        let fake = Fake::default().reply(ok(status_fixture(status)));
        let lookup = OperationLookup {
            kind,
            provider_tx_id: "1234567".into(),
            idempotency_key: "op-1".into(),
            provider_op_ref: None,
            currency: Currency::new("EUR", 2).unwrap(),
        };
        let result = adapter(&fake).lookup_operation(&lookup).await.unwrap();
        assert_eq!(
            result.map(|result| result.outcome),
            outcome,
            "{kind:?} {status}"
        );
        assert!(
            fake.sent()
                .contains("<mpayTID>1234567</mpayTID></etp:TransactionStatus>")
        );
    }
}

#[tokio::test]
async fn a_refund_lookup_counts_a_credit_only_when_tied_to_the_operation() {
    let lookup = |provider_op_ref: Option<&str>| OperationLookup {
        kind: OperationKind::Refund,
        provider_tx_id: "1234567".into(),
        idempotency_key: "op-refund".into(),
        provider_op_ref: provider_op_ref.map(str::to_owned),
        currency: Currency::new("EUR", 2).unwrap(),
    };

    // A credit after an accepted `ManualCredit` of this operation is its own.
    let fake = Fake::default().reply(ok(status_fixture("CREDITED")));
    let result = adapter(&fake)
        .lookup_operation(&lookup(Some("7654322")))
        .await;
    assert_eq!(
        result.unwrap().map(|result| result.outcome),
        Some(OperationOutcome::Succeeded)
    );

    // Without one, the credit may belong to another operation.
    let fake = Fake::default().reply(ok(status_fixture("CREDITED")));
    assert_eq!(
        adapter(&fake).lookup_operation(&lookup(None)).await,
        Ok(None)
    );
}

#[tokio::test]
async fn webhook_yields_only_the_reference() {
    let fake = Fake::default();
    let mpay24 = adapter(&fake);
    let webhook = |body: &str| Webhook {
        headers: vec![],
        body: body.as_bytes().to_vec(),
        query: String::new(),
        remote_addr: None,
    };

    let valid = [
        "OPERATION=CONFIRMATION&TID=order-17&STATUS=BILLED&PRICE=1&CURRENCY=EUR&MPAYTID=1234567",
        "https://shop.test/mpay24/confirm?TID=order-17&STATUS=BILLED",
        "?TID=order%2D17&USER_FIELD=a+b",
    ];
    for body in valid {
        assert_eq!(
            mpay24.verify_webhook(&webhook(body)).await,
            Ok(Some(WebhookRef {
                provider_ref: "order-17".into()
            }))
        );
    }

    let invalid = [
        "",
        "STATUS=BILLED&MPAYTID=1234567",
        "TID=",
        "TID=a&TID=b",
        "TID=order-17&MPAYTID=12x",
        "TID=%ZZ",
        "TID=order%0A17",
        "{\"TID\":\"order-17\"}",
        &format!("TID={}", "x".repeat(33)),
    ];
    for body in invalid {
        assert_eq!(
            mpay24.verify_webhook(&webhook(body)).await,
            Err(ProviderError::InvalidWebhook),
            "{body}"
        );
    }
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn webhook_reads_the_tid_from_the_query_before_the_body() {
    let fake = Fake::default();
    let mpay24 = adapter(&fake);
    let webhook = |query: &str, body: &str| Webhook {
        headers: vec![],
        body: body.as_bytes().to_vec(),
        query: query.into(),
        remote_addr: None,
    };
    let reference = |tid: &str| {
        Ok(Some(WebhookRef {
            provider_ref: tid.into(),
        }))
    };

    assert_eq!(
        mpay24
            .verify_webhook(&webhook("TID=from-query&STATUS=BILLED", "TID=from-body"))
            .await,
        reference("from-query")
    );
    assert_eq!(
        mpay24.verify_webhook(&webhook("", "TID=from-body")).await,
        reference("from-body")
    );
    assert_eq!(
        mpay24.verify_webhook(&webhook("STATUS=BILLED", "")).await,
        Err(ProviderError::InvalidWebhook)
    );
}

#[tokio::test]
async fn webhook_source_ip_is_checked_only_when_configured() {
    let config = |check_source_ip| Mpay24Config {
        merchant_id: "91234".into(),
        soap_password: "s3cret".into(),
        environment: Environment::Test,
        confirmation_url: None,
        check_source_ip,
    };
    let from = |remote_addr: Option<&str>| Webhook {
        headers: vec![],
        body: vec![],
        query: "TID=order-17".into(),
        remote_addr: remote_addr.map(|addr| addr.parse().unwrap()),
    };
    let mpay24 = Mpay24::new(config(true), Fake::default()).unwrap();
    let ok = Ok(Some(WebhookRef {
        provider_ref: "order-17".into(),
    }));

    assert_eq!(
        mpay24.verify_webhook(&from(Some("18.192.138.119"))).await,
        ok
    );
    for remote_addr in [Some("203.0.113.9"), None] {
        assert_eq!(
            mpay24.verify_webhook(&from(remote_addr)).await,
            Err(ProviderError::InvalidWebhook),
            "{remote_addr:?}"
        );
    }

    let mpay24 = Mpay24::new(config(false), Fake::default()).unwrap();
    assert_eq!(mpay24.verify_webhook(&from(Some("203.0.113.9"))).await, ok);
    assert_eq!(mpay24.verify_webhook(&from(None)).await, ok);
}

#[test]
fn config_is_validated_and_redacted() {
    let config = Mpay24Config {
        merchant_id: "91234".into(),
        soap_password: "s3cret".into(),
        environment: Environment::Live,
        confirmation_url: Some("ftp://shop.test/x".into()),
        check_source_ip: false,
    };
    assert!(!format!("{config:?}").contains("s3cret"));
    assert!(Mpay24::new(config, Fake::default()).is_err());
}
