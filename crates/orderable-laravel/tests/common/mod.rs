//! The fake provider, the recording hooks and the scenarios both database
//! suites run.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use laravel::foundation::ApplicationBuilder;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use orderable::lifecycle::{
    AttemptEffect, AttemptMode, AttemptState, CancellationEffect, CancellationState, OperationKind,
    ProviderOutcome, VerifiedEvidence,
};
use orderable::session::{SessionEffect, SessionEvent, SessionStage, SessionState};
use orderable::{Currency, Line, Money, Quote, Rate, Rounding, TaxMethod, TaxPolicy, TaxRule};
use orderable_laravel::{
    AppEffect, Checkout, CheckoutError, CheckoutHooks, ExpireSessions, OrderableServiceProvider,
    Payment, PaymentRequest, PaymentStart, Providers, Reconcile, RunEffects,
};
use orderable_provider::{
    BoxFuture, CancelStartRequest, CaptureRequest, ConfirmRequest, LookupRequest, NextAction,
    OperationLookup, OperationOutcome, OperationResult, PaymentForm, PaymentFormRequest,
    PaymentToken, Provider, ProviderError, RefundRequest, StartRequest, Started, VoidRequest,
    Wallet, WalletRequest, WalletSession, Webhook, WebhookRef,
};

/// The test application on top of the database `DATABASE_URL` names. The
/// fake provider's state and the hooks are registered too, so tests resolve
/// them.
pub fn configure() -> ApplicationBuilder {
    let fake = Arc::new(FakeState::default());
    let hooks = Arc::new(Recorder::default());
    let reports = Arc::new(Reports::default());
    let reporter = Arc::clone(&reports);
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("CACHE_STORE", "memory"),
            ("QUEUE_CONNECTION", "sync"),
            ("ORDERABLE_RETURN_REDIRECT", "/checkout/{session}"),
        ])
        .with_providers(|providers| {
            providers.add(OrderableServiceProvider);
        })
        .with_errors(move |errors, _| {
            errors.report_all(move |error| reporter.0.lock().unwrap().push(error.to_string()));
        })
        .with_services(move |app| {
            app.instance(Providers::new().with(Box::new(Fake(Arc::clone(&fake)))));
            app.instance_as(fake);
            app.instance_as::<dyn CheckoutHooks>(hooks.clone());
            app.instance_as(hooks);
            app.instance_as(reports);
        })
        .refresh_database()
}

/// What the fake provider answers, and what it was asked.
#[derive(Default)]
pub struct FakeState {
    /// Amount of every wallet session asked for.
    pub wallet_amounts: Mutex<Vec<Money>>,
    /// What a payment lookup finds; `None` is "not found yet".
    pub outcome: Mutex<Option<ProviderOutcome>>,
    /// Overrides the amount returned by `lookup` when set.
    pub lookup_amount: Mutex<Option<Money>>,
    /// Fails lookups whose reference starts with this prefix as `Ambiguous`.
    pub fail_lookup_prefix: Mutex<Option<String>>,
    /// Errors for the next starts; empty means the start answers.
    pub start_errors: Mutex<VecDeque<ProviderError>>,
    /// Answers for the next refunds; empty means `Succeeded`.
    pub refund_answers: Mutex<VecDeque<Result<OperationOutcome, ProviderError>>>,
    /// Answers for the next voids; empty means `Succeeded`.
    pub void_answers: Mutex<VecDeque<Result<OperationOutcome, ProviderError>>>,
    /// What an operation lookup finds.
    pub operation_lookup: Mutex<Option<OperationOutcome>>,
    /// What a capture lookup finds; without it, `operation_lookup` answers.
    pub capture_lookup: Mutex<Option<OperationResult>>,
    /// The amount of every refund sent.
    pub refunded: Mutex<Vec<Money>>,
    /// Errors for the next confirms; empty means `confirm_outcome` or `InvalidRequest`.
    pub confirm_errors: Mutex<VecDeque<ProviderError>>,
    /// Outcome returned by `confirm` when `confirm_errors` is empty.
    pub confirm_outcome: Mutex<Option<ProviderOutcome>>,
    /// Errors for the next cancels; empty means the cancel answers.
    pub cancel_errors: Mutex<VecDeque<ProviderError>>,
    /// Runs inside the next start, before it answers.
    pub during_start: Mutex<Option<BoxFuture<'static, ()>>>,
    /// Runs inside the next lookup, before it answers.
    pub during_lookup: Mutex<Option<BoxFuture<'static, ()>>>,
    /// The payment token of every start, `None` for a start without one.
    pub start_tokens: Mutex<Vec<Option<String>>>,
    pub forms: AtomicUsize,
    pub starts: AtomicUsize,
    pub confirms: AtomicUsize,
    pub cancels: AtomicUsize,
    pub captures: AtomicUsize,
    pub voids: AtomicUsize,
    pub refunds: AtomicUsize,
}

impl FakeState {
    pub fn set_outcome(&self, outcome: ProviderOutcome) {
        *self.outcome.lock().unwrap() = Some(outcome);
    }
}

/// A provider that starts redirect payments `pay_{reference}`, creates card
/// forms `https://pay.test/form/{reference}` with tokens `tok_{n}`, and
/// verifies webhooks that carry `x-fake-signature: valid` and the payment in
/// the body.
struct Fake(Arc<FakeState>);

impl Provider for Fake {
    fn id(&self) -> &str {
        "fake"
    }

    fn payment_form<'a>(
        &'a self,
        request: &'a PaymentFormRequest,
    ) -> BoxFuture<'a, Result<Option<PaymentForm>, ProviderError>> {
        let n = self.0.forms.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            Ok(Some(PaymentForm {
                url: format!("https://pay.test/form/{}", request.reference),
                token: PaymentToken(format!("tok_{n}")),
            }))
        })
    }

    fn wallet_session<'a>(
        &'a self,
        request: &'a WalletRequest,
    ) -> BoxFuture<'a, Result<Option<WalletSession>, ProviderError>> {
        let n = self.0.forms.fetch_add(1, Ordering::SeqCst) + 1;
        self.0.wallet_amounts.lock().unwrap().push(request.amount);
        Box::pin(async move {
            Ok(Some(WalletSession {
                client_key: format!("key_{}", request.reference),
                token: PaymentToken(format!("wallet_tok_{n}")),
            }))
        })
    }

    fn start<'a>(
        &'a self,
        request: &'a StartRequest,
    ) -> BoxFuture<'a, Result<Started, ProviderError>> {
        self.0.starts.fetch_add(1, Ordering::SeqCst);
        let token = request.payment_token.as_ref().map(|token| token.0.clone());
        self.0.start_tokens.lock().unwrap().push(token);
        let provider_ref = format!("pay_{}", request.expected.reference);
        let error = self.0.start_errors.lock().unwrap().pop_front();
        let during = self.0.during_start.lock().unwrap().take();
        Box::pin(async move {
            if let Some(during) = during {
                during.await;
            }
            if let Some(error) = error {
                return Err(error);
            }
            Ok(Started {
                provider_ref,
                next: NextAction::Redirect {
                    url: "https://pay.test/approve".into(),
                },
                evidence: None,
            })
        })
    }

    fn confirm<'a>(
        &'a self,
        request: &'a ConfirmRequest,
    ) -> BoxFuture<'a, Result<VerifiedEvidence, ProviderError>> {
        self.0.confirms.fetch_add(1, Ordering::SeqCst);
        let error = self.0.confirm_errors.lock().unwrap().pop_front();
        let outcome = *self.0.confirm_outcome.lock().unwrap();
        Box::pin(async move {
            if let Some(error) = error {
                return Err(error);
            }
            match outcome {
                Some(outcome) => Ok(VerifiedEvidence {
                    amount: request.expected.amount,
                    account: request.expected.account.clone(),
                    reference: request.expected.reference.clone(),
                    provider_tx_id: request.provider_ref.clone(),
                    outcome,
                }),
                None => Err(ProviderError::InvalidRequest),
            }
        })
    }

    fn capture<'a>(
        &'a self,
        _: &'a CaptureRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        self.0.captures.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(operation(OperationOutcome::Succeeded)) })
    }

    fn void<'a>(
        &'a self,
        _: &'a VoidRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        self.0.voids.fetch_add(1, Ordering::SeqCst);
        let answer = self
            .0
            .void_answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok(OperationOutcome::Succeeded));
        Box::pin(async move { answer.map(operation) })
    }

    fn refund<'a>(
        &'a self,
        request: &'a RefundRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        self.0.refunds.fetch_add(1, Ordering::SeqCst);
        self.0.refunded.lock().unwrap().push(request.amount);
        let answer = self
            .0
            .refund_answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok(OperationOutcome::Succeeded));
        Box::pin(async move { answer.map(operation) })
    }

    fn lookup<'a>(
        &'a self,
        request: &'a LookupRequest,
    ) -> BoxFuture<'a, Result<Option<VerifiedEvidence>, ProviderError>> {
        let during = self.0.during_lookup.lock().unwrap().take();
        let state = Arc::clone(&self.0);
        Box::pin(async move {
            if let Some(during) = during {
                during.await;
            }
            if state
                .fail_lookup_prefix
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|prefix| request.expected.reference.starts_with(prefix))
            {
                return Err(ProviderError::Ambiguous);
            }
            let outcome = *state.outcome.lock().unwrap();
            let amount = state
                .lookup_amount
                .lock()
                .unwrap()
                .unwrap_or(request.expected.amount);
            Ok(outcome.map(|outcome| VerifiedEvidence {
                amount,
                account: request.expected.account.clone(),
                reference: request.expected.reference.clone(),
                provider_tx_id: request.provider_ref.clone(),
                outcome,
            }))
        })
    }

    /// Cancels like Stripe: a lookup reports the payment cancelled after.
    fn cancel_start<'a>(
        &'a self,
        _: &'a CancelStartRequest,
    ) -> BoxFuture<'a, Result<(), ProviderError>> {
        self.0.cancels.fetch_add(1, Ordering::SeqCst);
        let error = self.0.cancel_errors.lock().unwrap().pop_front();
        if error.is_none() {
            self.0.set_outcome(ProviderOutcome::Cancelled);
        }
        Box::pin(async move { error.map_or(Ok(()), Err) })
    }

    fn lookup_operation<'a>(
        &'a self,
        request: &'a OperationLookup,
    ) -> BoxFuture<'a, Result<Option<OperationResult>, ProviderError>> {
        let captured = self.0.capture_lookup.lock().unwrap().clone();
        if request.kind == OperationKind::Capture && captured.is_some() {
            return Box::pin(async move { Ok(captured) });
        }
        let found = *self.0.operation_lookup.lock().unwrap();
        Box::pin(async move { Ok(found.map(operation)) })
    }

    fn verify_webhook<'a>(
        &'a self,
        webhook: &'a Webhook,
    ) -> BoxFuture<'a, Result<Option<WebhookRef>, ProviderError>> {
        Box::pin(async move {
            let signed = webhook
                .headers
                .iter()
                .any(|(name, value)| name == "x-fake-signature" && value == "valid");
            if !signed {
                return Err(ProviderError::InvalidWebhook);
            }
            let provider_ref = String::from_utf8(webhook.body.clone())
                .map_err(|_| ProviderError::InvalidWebhook)?;
            Ok(Some(WebhookRef { provider_ref }))
        })
    }
}

fn operation(outcome: OperationOutcome) -> OperationResult {
    OperationResult {
        outcome,
        provider_op_ref: Some("re_1".into()),
        amount: None,
    }
}

/// Every error the application reported, as text.
#[derive(Default)]
pub struct Reports(Mutex<Vec<String>>);

impl Reports {
    pub fn mention(&self, text: &str) -> usize {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|report| report.contains(text))
            .count()
    }
}

/// Hooks that record every effect they ran.
#[derive(Default)]
pub struct Recorder(Mutex<Vec<SessionEffect>>);

impl Recorder {
    pub fn count(&self, matches: impl Fn(&SessionEffect) -> bool) -> usize {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|effect| matches(effect))
            .count()
    }
}

impl CheckoutHooks for Recorder {
    fn run<'a>(&'a self, effect: &'a AppEffect) -> BoxFuture<'a, laravel::Result<()>> {
        self.0.lock().unwrap().push(effect.effect.clone());
        Box::pin(async { Ok(()) })
    }
}

fn finalized(effect: &SessionEffect) -> bool {
    matches!(
        effect,
        SessionEffect::Attempt {
            effect: AttemptEffect::FinalizeOrder,
            ..
        }
    )
}

/// Two tours at 50.00 and one lunch at 15.00, VAT included.
fn priced() -> Quote {
    priced_at(5_000)
}

/// Two tours at `tour` each and one lunch at 15.00, VAT included.
fn priced_at(tour: i64) -> Quote {
    let eur = Currency::new("EUR", 2).unwrap();
    let vat = TaxRule {
        id: "vat_20".into(),
        rate: Rate::percent("20").unwrap(),
        method: TaxMethod::Extract,
        label: "20% VAT".into(),
    };
    let line = |key: &str, quantity, unit| Line {
        key: key.into(),
        quantity,
        unit_gross: Money::new(unit, eur),
        tax: TaxPolicy::Inclusive(vat.clone()),
        discount_base_cap: None,
    };
    orderable::quote(
        eur,
        Rounding::PerUnit,
        &[line("tour", 2, tour), line("lunch", 1, 1_500)],
        &[],
    )
    .unwrap()
}

async fn session(checkout: &Checkout, id: &str) -> SessionState {
    checkout
        .session(id)
        .await
        .unwrap()
        .expect("the session exists")
}

/// Opens session `id` and starts a fake payment for it.
async fn begin(checkout: &Checkout, id: &str, mode: AttemptMode) -> Payment {
    checkout.open(id, priced()).await.unwrap();
    let request = PaymentRequest {
        mode,
        provider: Some("fake".into()),
        account: "acct_1".into(),
        quote: priced(),
        description: None,
    };
    let PaymentStart::Started(payment) = checkout.start_payment(id, request).await.unwrap() else {
        panic!("the quote did not change");
    };
    *payment
}

/// Opens session `id` and starts an immediate fake payment for it. Returns
/// the provider payment.
async fn start(checkout: &Checkout, id: &str) -> String {
    let payment = begin(checkout, id, AttemptMode::Immediate).await;
    assert_eq!(
        payment.redirect_url.as_deref(),
        Some("https://pay.test/approve")
    );
    payment.provider_ref.expect("the start answered")
}

/// Opens session `id` and authorizes it through a webhook.
async fn authorized(app: &Application, id: &str) {
    let checkout = app.resolve::<Checkout>().await;
    let payment = begin(&checkout, id, AttemptMode::Authorize).await;
    app.resolve::<FakeState>()
        .await
        .set_outcome(ProviderOutcome::Authorized);
    webhook(app, &payment.provider_ref.unwrap())
        .await
        .assert_ok();
    let session = session(&checkout, id).await;
    assert!(matches!(
        session.attempts[0],
        AttemptState::Authorized { .. }
    ));
}

async fn webhook(app: &Application, provider_ref: &str) -> TestResponse {
    app.post("/orderable/webhooks/fake")
        .header("x-fake-signature", "valid")
        .body(provider_ref.to_owned())
        .await
}

/// Starts and pays session `id` through a webhook.
async fn paid(app: &Application, id: &str) {
    let checkout = app.resolve::<Checkout>().await;
    let provider_ref = start(&checkout, id).await;
    app.resolve::<FakeState>()
        .await
        .set_outcome(ProviderOutcome::Paid);
    webhook(app, &provider_ref).await.assert_ok();
}

pub async fn a_webhook_pays_the_session(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let hooks = app.resolve::<Recorder>().await;
    let provider_ref = start(&checkout, "checkout-17").await;
    assert_eq!(provider_ref, "pay_checkout-17-1");
    assert_eq!(
        hooks.count(|effect| matches!(effect, SessionEffect::AcquireHolds { .. })),
        1
    );

    app.post("/orderable/webhooks/fake")
        .body(provider_ref.clone())
        .await
        .assert_bad_request();
    assert_eq!(
        session(&checkout, "checkout-17").await.stage,
        SessionStage::Paying
    );

    app.resolve::<FakeState>()
        .await
        .set_outcome(ProviderOutcome::Paid);
    webhook(&app, &provider_ref).await.assert_ok();

    assert!(matches!(
        session(&checkout, "checkout-17").await.stage,
        SessionStage::Paid { .. }
    ));
    assert_eq!(hooks.count(finalized), 1);
    assert_eq!(
        hooks.count(|effect| matches!(effect, SessionEffect::ConvertHolds { .. })),
        1
    );
    app.get("/orderable/return/fake?session=checkout-17")
        .await
        .assert_redirect_to("/checkout/checkout-17");
}

pub async fn a_duplicate_webhook_changes_nothing(app: Application) {
    paid(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let before = session(&checkout, "checkout-17").await;

    webhook(&app, "pay_checkout-17-1").await.assert_ok();

    assert_eq!(session(&checkout, "checkout-17").await, before);
    assert_eq!(app.resolve::<Recorder>().await.count(finalized), 1);
    assert_eq!(
        app.resolve::<FakeState>()
            .await
            .starts
            .load(Ordering::SeqCst),
        1
    );
    app.assert_database_count("orderable_operations", 1).await;
}

pub async fn an_ambiguous_refund_reconciles(app: Application) {
    paid(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    fake.refund_answers
        .lock()
        .unwrap()
        .push_back(Err(ProviderError::Ambiguous));

    let lines = BTreeMap::from([("tour".to_owned(), 1)]);
    checkout
        .cancel_lines("checkout-17", "cancel-1", lines)
        .await
        .unwrap();
    app.assert_database_has(
        "orderable_operations",
        json!({ "kind": "refund", "state": "unknown" }),
    )
    .await;

    *fake.operation_lookup.lock().unwrap() = Some(OperationOutcome::Succeeded);
    app.job(Reconcile).await.assert_succeeded();

    app.assert_database_has(
        "orderable_operations",
        json!({ "kind": "refund", "state": "succeeded" }),
    )
    .await;
    let SessionStage::Paid { cancellations, .. } = session(&checkout, "checkout-17").await.stage
    else {
        panic!("the session stays paid");
    };
    assert!(matches!(
        cancellations["cancel-1"].state,
        CancellationState::Settled { .. }
    ));
    assert_eq!(fake.refunds.load(Ordering::SeqCst), 1);
}

pub async fn a_late_payment_is_refunded_once(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let provider_ref = start(&checkout, "checkout-17").await;
    fake.set_outcome(ProviderOutcome::Failed);
    webhook(&app, &provider_ref).await.assert_ok();

    fake.set_outcome(ProviderOutcome::Paid);
    webhook(&app, &provider_ref).await.assert_ok();
    webhook(&app, &provider_ref).await.assert_ok();

    app.assert_database_count("orderable_compensations", 1)
        .await;
    app.assert_database_has(
        "orderable_operations",
        json!({ "kind": "refund", "state": "succeeded" }),
    )
    .await;
    assert_eq!(fake.refunds.load(Ordering::SeqCst), 1);
    assert_eq!(app.resolve::<Recorder>().await.count(finalized), 0);
}

pub async fn expiry_waits_for_an_active_attempt(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    authorized(&app, "paying").await;
    checkout.open("quoted", priced()).await.unwrap();

    app.travel(2.hours());
    app.job(ExpireSessions).await.assert_succeeded();

    assert_eq!(
        session(&checkout, "paying").await.stage,
        SessionStage::Paying
    );
    let fake = app.resolve::<FakeState>().await;
    assert_eq!(fake.cancels.load(Ordering::SeqCst), 0);
    assert_eq!(
        session(&checkout, "quoted").await.stage,
        SessionStage::Expired
    );
}

pub async fn an_ambiguous_start_is_sent_again(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    fake.start_errors
        .lock()
        .unwrap()
        .push_back(ProviderError::Ambiguous);

    let payment = begin(&checkout, "checkout-17", AttemptMode::Immediate).await;
    assert_eq!(payment.provider_ref, None);
    assert!(matches!(payment.state, AttemptState::Pending { .. }));
    app.assert_database_has(
        "orderable_operations",
        json!({ "kind": "payment", "state": "unknown" }),
    )
    .await;

    app.job(Reconcile).await.assert_succeeded();
    assert_eq!(fake.starts.load(Ordering::SeqCst), 2);
    let payment = checkout.payment("checkout-17").await.unwrap().unwrap();
    assert_eq!(payment.provider_ref.as_deref(), Some("pay_checkout-17-1"));
    assert!(matches!(payment.state, AttemptState::Pending { .. }));

    fake.set_outcome(ProviderOutcome::Paid);
    webhook(&app, "pay_checkout-17-1").await.assert_ok();
    assert!(matches!(
        session(&checkout, "checkout-17").await.stage,
        SessionStage::Paid { .. }
    ));
}

pub async fn an_authorization_is_captured(app: Application) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;

    checkout
        .capture("checkout-17", priced().total())
        .await
        .unwrap();

    let session = session(&checkout, "checkout-17").await;
    assert!(matches!(session.stage, SessionStage::Paid { .. }));
    assert!(matches!(
        session.attempts[0],
        AttemptState::Paid { captured, .. } if captured == priced().total()
    ));
    assert_eq!(
        app.resolve::<FakeState>()
            .await
            .captures
            .load(Ordering::SeqCst),
        1
    );
    assert_eq!(app.resolve::<Recorder>().await.count(finalized), 1);
}

pub async fn an_authorization_is_voided(app: Application) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;

    checkout.void("checkout-17").await.unwrap();

    let session = session(&checkout, "checkout-17").await;
    assert!(matches!(
        session.attempts[0],
        AttemptState::Cancelled { .. }
    ));
    assert_eq!(session.stage, SessionStage::Quoted { offered: None });
    assert_eq!(
        app.resolve::<FakeState>()
            .await
            .voids
            .load(Ordering::SeqCst),
        1
    );
    let unwound = |effect: &SessionEffect| {
        matches!(
            effect,
            SessionEffect::Attempt {
                effect: AttemptEffect::UnwindProvisionalOrder,
                ..
            }
        )
    };
    assert_eq!(app.resolve::<Recorder>().await.count(unwound), 1);

    let cancelled = checkout.cancel("checkout-17").await.unwrap();
    assert_eq!(cancelled.stage, SessionStage::Cancelled);
}

pub async fn a_failed_refund_is_retried(app: Application) {
    paid(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    fake.refund_answers
        .lock()
        .unwrap()
        .push_back(Ok(OperationOutcome::Failed));
    let lines = BTreeMap::from([("tour".to_owned(), 1)]);
    checkout
        .cancel_lines("checkout-17", "cancel-1", lines)
        .await
        .unwrap();
    app.assert_database_has(
        "orderable_operations",
        json!({ "kind": "refund", "state": "failed" }),
    )
    .await;

    checkout
        .retry_refund("checkout-17", "cancel-1")
        .await
        .unwrap();

    let SessionStage::Paid { cancellations, .. } = session(&checkout, "checkout-17").await.stage
    else {
        panic!("the session stays paid");
    };
    assert!(matches!(
        cancellations["cancel-1"].state,
        CancellationState::Settled { .. }
    ));
    assert_eq!(fake.refunds.load(Ordering::SeqCst), 2);
    let settled = checkout.retry_refund("checkout-17", "cancel-1").await;
    assert_eq!(settled.expect_err("nothing is left").status(), 409);
}

pub async fn a_requote_refunds_a_lower_total_and_records_a_higher_one(app: Application) {
    paid(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let hooks = app.resolve::<Recorder>().await;
    let applied = |effect: &SessionEffect| matches!(effect, SessionEffect::ApplyRequote { .. });

    // 115.00 paid and the order now costs 105.00: the provider refunds
    // 10.00 under the requote's id, and a failed refund is retried.
    fake.refund_answers
        .lock()
        .unwrap()
        .push_back(Ok(OperationOutcome::Failed));
    checkout
        .requote("checkout-17", "change-1", priced_at(4_500), false)
        .await
        .unwrap();
    app.assert_database_has(
        "orderable_operations",
        json!({ "kind": "refund", "state": "failed", "cancellation_id": "change-1" }),
    )
    .await;
    checkout
        .retry_refund("checkout-17", "change-1")
        .await
        .unwrap();
    // A replay changes nothing.
    checkout
        .requote("checkout-17", "change-1", priced_at(4_500), false)
        .await
        .unwrap();

    let state = session(&checkout, "checkout-17").await;
    assert_eq!(state.quote, priced_at(4_500));
    let SessionStage::Paid { cancellations, .. } = state.stage else {
        panic!("the session stays paid");
    };
    assert!(matches!(
        cancellations["change-1"].state,
        CancellationState::Settled { .. }
    ));
    let refund = Money::new(1_000, state.quote.total().currency());
    assert_eq!(*fake.refunded.lock().unwrap(), [refund, refund]);
    assert_eq!(hooks.count(applied), 1);

    // Now it costs 125.00, 20.00 more than the quote in force: due by
    // hand, nothing goes to the provider.
    let state = checkout
        .requote("checkout-17", "change-2", priced_at(5_500), false)
        .await
        .unwrap();
    assert!(matches!(
        state.stage,
        SessionStage::Paid { due, .. } if due.minor() == 2_000
    ));
    assert_eq!(fake.refunds.load(Ordering::SeqCst), 2);
    assert_eq!(hooks.count(applied), 2);

    // Office lowers it to 95.00 and refunds by hand: 20.00 of the 30.00
    // decrease was still due, the other 10.00 goes to the hooks.
    let by_hand = |effect: &SessionEffect| {
        matches!(
            effect,
            SessionEffect::Cancellation { cancellation_id, effect: CancellationEffect::QueueObligationOperations }
                if cancellation_id == "change-3"
        )
    };
    checkout
        .requote("checkout-17", "change-3", priced_at(4_000), true)
        .await
        .unwrap();
    assert_eq!(hooks.count(by_hand), 1);
    assert_eq!(fake.refunds.load(Ordering::SeqCst), 2);
    let retried = checkout.retry_refund("checkout-17", "change-3").await;
    assert_eq!(retried.expect_err("refunded by hand").status(), 409);
    let refund = Money::new(1_000, state.quote.total().currency());
    let state = checkout
        .apply(
            "checkout-17",
            SessionEvent::RefundSucceeded {
                cancellation_id: "change-3".into(),
                operation_id: "office-refund-1".into(),
                amount: refund,
            },
        )
        .await
        .unwrap();
    let SessionStage::Paid {
        cancellations, due, ..
    } = state.stage
    else {
        panic!("the session stays paid");
    };
    assert!(due.is_zero());
    assert!(matches!(
        cancellations["change-3"].state,
        CancellationState::Settled { .. }
    ));
}

/// The id of the only operation of `kind`.
async fn operation_id(kind: &str) -> String {
    laravel::db::query!("SELECT id FROM orderable_operations WHERE kind = {kind}")
        .select_one_as::<String>()
        .await
        .unwrap()
        .expect("the operation exists")
}

pub async fn a_requeued_start_keeps_its_outbox_row(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    fake.start_errors
        .lock()
        .unwrap()
        .push_back(ProviderError::NotSent);
    *fake.during_start.lock().unwrap() = Some(Box::pin(async {
        let rival = RunEffects {
            session_id: "checkout-17".into(),
        };
        rival.dispatch().await.unwrap();
    }));

    let payment = begin(&checkout, "checkout-17", AttemptMode::Immediate).await;

    assert_eq!(fake.starts.load(Ordering::SeqCst), 2);
    assert_eq!(payment.provider_ref.as_deref(), Some("pay_checkout-17-1"));
    app.assert_database_has(
        "orderable_operations",
        json!({ "kind": "payment", "state": "succeeded" }),
    )
    .await;
    app.assert_database_missing("orderable_effects", json!({ "status": "pending" }))
        .await;
}

pub async fn an_unknown_operation_is_resolved_by_an_operator(app: Application) {
    paid(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    fake.refund_answers
        .lock()
        .unwrap()
        .push_back(Err(ProviderError::Ambiguous));
    let lines = BTreeMap::from([("tour".to_owned(), 1)]);
    checkout
        .cancel_lines("checkout-17", "cancel-1", lines)
        .await
        .unwrap();

    app.travel(11.minutes());
    app.job(Reconcile).await.assert_succeeded();
    app.assert_database_has(
        "orderable_operations",
        json!({ "kind": "refund", "state": "unknown" }),
    )
    .await;

    let refund = operation_id("refund").await;
    checkout.resolve_operation(&refund, true).await.unwrap();

    let SessionStage::Paid { cancellations, .. } = session(&checkout, "checkout-17").await.stage
    else {
        panic!("the session stays paid");
    };
    assert!(matches!(
        cancellations["cancel-1"].state,
        CancellationState::Settled { .. }
    ));
    assert_eq!(fake.refunds.load(Ordering::SeqCst), 1);
    let again = checkout.resolve_operation(&refund, true).await;
    assert_eq!(again.expect_err("it is resolved").status(), 409);
    let missing = checkout.resolve_operation("missing", true).await;
    assert_eq!(missing.expect_err("no such operation").status(), 404);
}

pub async fn a_stale_lookup_never_confirms_twice(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    fake.set_outcome(ProviderOutcome::RequiresAction);
    start(&checkout, "checkout-17").await;
    checkout.refresh("checkout-17").await.unwrap();
    fake.confirm_errors
        .lock()
        .unwrap()
        .push_back(ProviderError::Ambiguous);

    for _ in 0..3 {
        app.get("/orderable/return/fake?session=checkout-17")
            .await
            .assert_redirect_to("/checkout/checkout-17");
    }

    assert_eq!(fake.confirms.load(Ordering::SeqCst), 1);
    app.assert_database_count("orderable_operations", 2).await;
    assert!(matches!(
        session(&checkout, "checkout-17").await.attempts[0],
        AttemptState::Unknown { .. }
    ));
}

pub async fn an_abandoned_attempt_expires(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let hooks = app.resolve::<Recorder>().await;
    let provider_ref = start(&checkout, "checkout-17").await;

    app.travel(2.hours());
    app.job(ExpireSessions).await.assert_succeeded();

    assert_eq!(fake.cancels.load(Ordering::SeqCst), 1);
    app.assert_database_has(
        "orderable_operations",
        json!({ "kind": "cancel_attempt", "state": "succeeded" }),
    )
    .await;
    let expired = session(&checkout, "checkout-17").await;
    assert_eq!(expired.stage, SessionStage::Expired);
    assert!(matches!(
        expired.attempts[0],
        AttemptState::Cancelled { .. }
    ));
    assert_eq!(
        hooks.count(|effect| matches!(effect, SessionEffect::ReleaseHolds { .. })),
        1
    );

    fake.set_outcome(ProviderOutcome::Paid);
    webhook(&app, &provider_ref).await.assert_ok();
    webhook(&app, &provider_ref).await.assert_ok();

    assert_eq!(fake.refunds.load(Ordering::SeqCst), 1);
    app.assert_database_count("orderable_compensations", 1)
        .await;
    assert_eq!(hooks.count(finalized), 0);
}

pub async fn the_return_route_is_rate_limited(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    start(&checkout, "checkout-17").await;

    for _ in 0..30 {
        app.get("/orderable/return/fake?session=checkout-17")
            .await
            .assert_redirect_to("/checkout/checkout-17");
    }
    app.get("/orderable/return/fake?session=checkout-17")
        .await
        .assert_status(429);
}

pub async fn capture_refuses_invalid_or_excess_amounts_without_claiming(app: Application) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let eur = Currency::new("EUR", 2).unwrap();
    let usd = Currency::new("USD", 2).unwrap();
    let total = priced().total().minor();

    for (amount, expected_err) in [
        (
            Money::new(0, eur),
            orderable::lifecycle::TransitionError::InvalidTransition,
        ),
        (
            Money::new(-100, eur),
            orderable::lifecycle::TransitionError::InvalidTransition,
        ),
        (
            Money::new(1_000, usd),
            orderable::lifecycle::TransitionError::InvalidTransition,
        ),
        (
            Money::new(total + 1, eur),
            orderable::lifecycle::TransitionError::OverSettlement,
        ),
    ] {
        let error = checkout
            .capture("checkout-17", amount)
            .await
            .expect_err("invalid capture amount must be refused");
        assert_eq!(error.status(), 409);
        assert_eq!(
            error.downcast_ref::<orderable::lifecycle::TransitionError>(),
            Some(&expected_err)
        );
    }

    assert_eq!(
        app.resolve::<FakeState>()
            .await
            .captures
            .load(Ordering::SeqCst),
        0
    );
    assert!(matches!(
        session(&checkout, "checkout-17").await.attempts[0],
        AttemptState::Authorized { claim: None, .. }
    ));
}

pub async fn retry_refund_refuses_when_a_succeeded_refund_is_uncounted(app: Application) {
    paid(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    fake.refund_answers
        .lock()
        .unwrap()
        .push_back(Ok(OperationOutcome::Failed));
    fake.refund_answers
        .lock()
        .unwrap()
        .push_back(Err(ProviderError::Ambiguous));

    let lines = BTreeMap::from([("tour".to_owned(), 1)]);
    checkout
        .cancel_lines("checkout-17", "cancel-1", lines)
        .await
        .unwrap();
    checkout
        .retry_refund("checkout-17", "cancel-1")
        .await
        .unwrap();
    assert_eq!(fake.refunds.load(Ordering::SeqCst), 2);

    // Simulate a refund that succeeded at the provider while the session
    // update failed to record it in settled_obligations.
    laravel::db::query!(
        "UPDATE orderable_operations SET state = 'succeeded' WHERE kind = 'refund' AND state = 'unknown'"
    )
    .update()
    .await
    .unwrap();

    let error = checkout
        .retry_refund("checkout-17", "cancel-1")
        .await
        .expect_err("an uncounted succeeded refund must block a retry");
    assert_eq!(error.status(), 409);
    assert_eq!(
        error.downcast_ref::<orderable::lifecycle::TransitionError>(),
        Some(&orderable::lifecycle::TransitionError::InvalidTransition)
    );
    assert_eq!(fake.refunds.load(Ordering::SeqCst), 2);
}

pub async fn customer_return_confirms_a_pending_attempt_and_rejects_mismatched_evidence(
    app: Application,
) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    *fake.confirm_outcome.lock().unwrap() = Some(ProviderOutcome::Paid);

    // A RequiresAction attempt must reject mismatched lookup evidence before confirming.
    start(&checkout, "checkout-bad").await;
    fake.set_outcome(ProviderOutcome::RequiresAction);
    checkout.refresh("checkout-bad").await.unwrap();
    *fake.lookup_amount.lock().unwrap() = Some(Money::new(100, Currency::new("EUR", 2).unwrap()));
    app.get("/orderable/return/fake?session=checkout-bad")
        .await
        .assert_redirect_to("/checkout/checkout-bad");
    assert_eq!(fake.confirms.load(Ordering::SeqCst), 0);
    let reports = app.resolve::<Reports>().await;
    assert_eq!(reports.mention("evidence does not match"), 1);

    // A fresh Pending redirect attempt that returns RequiresAction confirms on return.
    *fake.lookup_amount.lock().unwrap() = None;
    start(&checkout, "checkout-ok").await;
    app.get("/orderable/return/fake?session=checkout-ok")
        .await
        .assert_redirect_to("/checkout/checkout-ok");
    assert_eq!(fake.confirms.load(Ordering::SeqCst), 1);
    assert!(matches!(
        session(&checkout, "checkout-ok").await.stage,
        SessionStage::Paid { .. }
    ));
}

pub async fn unexpirable_paying_sessions_do_not_starve_expiry(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let quote = priced();

    // Fill an entire 100-row expiry batch with unpaid invoice sessions.
    for index in 0..100 {
        let id = format!("invoice-{index:03}");
        checkout.open(&id, quote.clone()).await.unwrap();
        checkout
            .start_payment(
                &id,
                PaymentRequest {
                    mode: AttemptMode::Invoice,
                    provider: None,
                    account: "acct_1".into(),
                    quote: quote.clone(),
                    description: None,
                },
            )
            .await
            .unwrap();
    }

    app.travel(1.second());
    checkout.open("z-quoted", quote).await.unwrap();
    start(&checkout, "z-abandoned").await;

    app.travel(2.hours());
    app.job(ExpireSessions).await.assert_succeeded();
    app.travel(1.minute());
    app.job(ExpireSessions).await.assert_succeeded();

    assert_eq!(
        session(&checkout, "z-quoted").await.stage,
        SessionStage::Expired
    );
    assert_eq!(
        session(&checkout, "z-abandoned").await.stage,
        SessionStage::Expired
    );
}

pub async fn unsettled_confirms_and_cancels_are_reported(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let reports = app.resolve::<Reports>().await;
    fake.set_outcome(ProviderOutcome::RequiresAction);
    start(&checkout, "abandoned").await;
    fake.cancel_errors
        .lock()
        .unwrap()
        .push_back(ProviderError::Ambiguous);
    app.travel(2.hours());
    app.job(ExpireSessions).await.assert_succeeded();
    start(&checkout, "confirming").await;
    checkout.refresh("confirming").await.unwrap();
    fake.confirm_errors
        .lock()
        .unwrap()
        .push_back(ProviderError::Ambiguous);
    app.get("/orderable/return/fake?session=confirming")
        .await
        .assert_redirect_to("/checkout/confirming");
    let confirm = operation_id("confirm").await;
    let cancel = operation_id("cancel_attempt").await;
    app.assert_database_missing("orderable_operations", json!({ "state": "sending" }))
        .await;

    app.job(Reconcile).await.assert_succeeded();
    assert_eq!(reports.mention(&confirm), 0);
    assert_eq!(reports.mention(&cancel), 0);

    app.travel(11.minutes());
    app.job(Reconcile).await.assert_succeeded();

    assert_eq!(reports.mention(&confirm), 1);
    assert_eq!(reports.mention(&cancel), 1);
    app.assert_database_count("orderable_operations", 4).await;
    assert_eq!(fake.confirms.load(Ordering::SeqCst), 1);
    assert_eq!(fake.cancels.load(Ordering::SeqCst), 1);
}

/// `lose_version_checks(true)` makes every session write lose its version
/// check, `false` lets them win again. Only the SQLite suite has a way to
/// do that.
#[allow(dead_code)]
pub async fn a_webhook_that_keeps_losing_the_version_check_asks_for_a_retry(
    app: Application,
    lose_version_checks: impl AsyncFn(bool),
) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let provider_ref = start(&checkout, "checkout-17").await;
    fake.set_outcome(ProviderOutcome::Paid);
    lose_version_checks(true).await;

    webhook(&app, &provider_ref).await.assert_status(503);
    assert_eq!(
        session(&checkout, "checkout-17").await.stage,
        SessionStage::Paying
    );

    lose_version_checks(false).await;
    webhook(&app, &provider_ref).await.assert_ok();
    assert!(matches!(
        session(&checkout, "checkout-17").await.stage,
        SessionStage::Paid { .. }
    ));
}

pub async fn an_old_authorization_is_voided(app: Application) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let hooks = app.resolve::<Recorder>().await;

    app.travel(2.hours());
    app.job(ExpireSessions).await.assert_succeeded();
    assert_eq!(fake.voids.load(Ordering::SeqCst), 0);

    app.travel(3.days());
    app.job(ExpireSessions).await.assert_succeeded();

    assert_eq!(fake.voids.load(Ordering::SeqCst), 1);
    let expired = session(&checkout, "checkout-17").await;
    assert_eq!(expired.stage, SessionStage::Expired);
    assert!(matches!(
        expired.attempts[0],
        AttemptState::Cancelled { .. }
    ));
    let unwound = |effect: &SessionEffect| {
        matches!(
            effect,
            SessionEffect::Attempt {
                effect: AttemptEffect::UnwindProvisionalOrder,
                ..
            }
        )
    };
    assert_eq!(hooks.count(unwound), 1);
    assert_eq!(
        hooks.count(|effect| matches!(effect, SessionEffect::ReleaseHolds { .. })),
        1
    );
}

pub async fn an_old_authorization_already_captured_is_paid(app: Application) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let hooks = app.resolve::<Recorder>().await;
    fake.set_outcome(ProviderOutcome::Paid);

    app.travel(3.days());
    app.job(ExpireSessions).await.assert_succeeded();

    assert_eq!(fake.voids.load(Ordering::SeqCst), 0);
    let paid = session(&checkout, "checkout-17").await;
    assert!(matches!(paid.stage, SessionStage::Paid { .. }));
    assert!(matches!(
        paid.attempts[0],
        AttemptState::Paid { captured, .. } if captured == priced().total()
    ));
    assert_eq!(hooks.count(finalized), 1);
    assert_eq!(
        hooks.count(|effect| matches!(effect, SessionEffect::ConvertHolds { .. })),
        1
    );
}

fn unwound(effect: &SessionEffect) -> bool {
    matches!(
        effect,
        SessionEffect::Attempt {
            effect: AttemptEffect::UnwindProvisionalOrder,
            ..
        }
    )
}

fn released(effect: &SessionEffect) -> bool {
    matches!(effect, SessionEffect::ReleaseHolds { .. })
}

pub async fn an_authorized_session_is_cancelled_in_one_step(app: Application) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let hooks = app.resolve::<Recorder>().await;

    checkout.cancel("checkout-17").await.unwrap();

    let cancelled = session(&checkout, "checkout-17").await;
    assert_eq!(cancelled.stage, SessionStage::Cancelled);
    assert!(matches!(
        cancelled.attempts[0],
        AttemptState::Cancelled { .. }
    ));
    let fake = app.resolve::<FakeState>().await;
    assert_eq!(fake.voids.load(Ordering::SeqCst), 1);
    assert_eq!(hooks.count(unwound), 1);
    assert_eq!(hooks.count(released), 1);
}

pub async fn a_failed_cancellation_void_is_retried(app: Application) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let early = checkout.retry_cancel("checkout-17").await;
    assert_eq!(early.expect_err("nothing was cancelled").status(), 409);
    fake.void_answers
        .lock()
        .unwrap()
        .push_back(Ok(OperationOutcome::Failed));

    checkout.cancel("checkout-17").await.unwrap();
    let paying = session(&checkout, "checkout-17").await;
    assert_eq!(paying.stage, SessionStage::Paying);
    assert!(matches!(
        paying.attempts[0],
        AttemptState::Authorized { claim: Some(_), .. }
    ));

    checkout.retry_cancel("checkout-17").await.unwrap();

    assert_eq!(
        session(&checkout, "checkout-17").await.stage,
        SessionStage::Cancelled
    );
    assert_eq!(fake.voids.load(Ordering::SeqCst), 2);
    app.assert_database_count("orderable_operations", 3).await;
    let again = checkout.retry_cancel("checkout-17").await;
    assert_eq!(again.expect_err("the session is cancelled").status(), 409);
    assert_eq!(app.resolve::<Recorder>().await.count(released), 1);
}

pub async fn a_cancellation_void_that_finds_a_capture_refunds_it(app: Application) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    fake.void_answers
        .lock()
        .unwrap()
        .push_back(Ok(OperationOutcome::Failed));
    fake.set_outcome(ProviderOutcome::Paid);

    checkout.cancel("checkout-17").await.unwrap();

    let cancelled = session(&checkout, "checkout-17").await;
    assert_eq!(cancelled.stage, SessionStage::Cancelled);
    assert!(matches!(
        cancelled.attempts[0],
        AttemptState::Cancelled { .. }
    ));
    assert_eq!(fake.refunds.load(Ordering::SeqCst), 1);
    app.assert_database_has(
        "orderable_compensations",
        json!({ "kind": "refund", "provider_tx_id": "pay_checkout-17-1" }),
    )
    .await;
    let hooks = app.resolve::<Recorder>().await;
    assert_eq!(hooks.count(unwound), 1);
    assert_eq!(hooks.count(released), 1);
}

/// An authorization someone captured in part outside orderable: the lookup
/// still says `Authorized`, the capture lookup says what was captured.
fn partly_captured(fake: &FakeState) -> Money {
    let captured = Money::new(4_000, Currency::new("EUR", 2).unwrap());
    *fake.capture_lookup.lock().unwrap() = Some(OperationResult {
        outcome: OperationOutcome::Succeeded,
        provider_op_ref: Some("cap_1".into()),
        amount: Some(captured),
    });
    captured
}

pub async fn an_old_authorization_captured_in_part_is_paid_once(app: Application) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let captured = partly_captured(&fake);

    app.travel(3.days());
    app.job(ExpireSessions).await.assert_succeeded();
    app.travel(1.minute());
    app.job(ExpireSessions).await.assert_succeeded();

    let paid = session(&checkout, "checkout-17").await;
    assert!(matches!(paid.stage, SessionStage::Paid { .. }));
    assert!(matches!(
        paid.attempts[0],
        AttemptState::Paid { captured: amount, .. } if amount == captured
    ));
    assert_eq!(fake.voids.load(Ordering::SeqCst), 0);
    app.assert_database_count("orderable_operations", 1).await;
}

pub async fn a_cancellation_void_that_finds_a_partial_capture_refunds_what_was_captured(
    app: Application,
) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    fake.void_answers
        .lock()
        .unwrap()
        .push_back(Ok(OperationOutcome::Failed));
    let captured = partly_captured(&fake);

    checkout.cancel("checkout-17").await.unwrap();

    assert_eq!(
        session(&checkout, "checkout-17").await.stage,
        SessionStage::Cancelled
    );
    assert_eq!(*fake.refunded.lock().unwrap(), vec![captured]);
}

pub async fn an_old_authorization_the_provider_released_expires(app: Application) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    fake.set_outcome(ProviderOutcome::Cancelled);
    fake.void_answers
        .lock()
        .unwrap()
        .push_back(Ok(OperationOutcome::Failed));

    app.travel(3.days());
    app.job(ExpireSessions).await.assert_succeeded();
    app.travel(1.minute());
    app.job(ExpireSessions).await.assert_succeeded();

    let expired = session(&checkout, "checkout-17").await;
    assert_eq!(expired.stage, SessionStage::Expired);
    assert!(matches!(
        expired.attempts[0],
        AttemptState::Cancelled { .. }
    ));
    assert_eq!(fake.voids.load(Ordering::SeqCst), 1);
    assert_eq!(app.resolve::<Recorder>().await.count(released), 1);
}

pub async fn authorization_expiry_does_not_void_a_newer_attempt(app: Application) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let reports = app.resolve::<Reports>().await;

    // While the expiry job looks up the old attempt 1, staff voids attempt 1
    // and the customer authorizes a brand-new attempt 2.
    let during_checkout = app.resolve::<Checkout>().await;
    let during_fake = app.resolve::<FakeState>().await;
    *fake.during_lookup.lock().unwrap() = Some(Box::pin(async move {
        during_checkout.void("checkout-17").await.unwrap();
        during_checkout
            .start_payment(
                "checkout-17",
                PaymentRequest {
                    mode: AttemptMode::Authorize,
                    provider: Some("fake".into()),
                    account: "acct_1".into(),
                    quote: priced(),
                    description: None,
                },
            )
            .await
            .unwrap();
        during_fake.set_outcome(ProviderOutcome::Authorized);
        during_checkout.refresh("checkout-17").await.unwrap();
    }));

    app.travel(3.days());
    app.job(ExpireSessions).await.assert_succeeded();

    let state = session(&checkout, "checkout-17").await;
    assert_eq!(state.stage, SessionStage::Paying);
    assert_eq!(state.attempts.len(), 2);
    assert!(matches!(
        state.attempts[1],
        AttemptState::Authorized { claim: None, .. }
    ));
    // Only the staff void of attempt 1 ran; the fresh attempt 2 was not voided.
    assert_eq!(fake.voids.load(Ordering::SeqCst), 1);
    assert_eq!(reports.mention("checkout-17"), 0);
}

pub async fn failing_authorization_expiries_do_not_starve_later_ones(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let quote = priced();

    // Fill the paying-expiry batch with older unpaid invoices so step 3 does
    // not mask an untouched authorization failure in step 1.
    for index in 0..100 {
        let id = format!("invoice-{index:03}");
        checkout.open(&id, quote.clone()).await.unwrap();
        checkout
            .start_payment(
                &id,
                PaymentRequest {
                    mode: AttemptMode::Invoice,
                    provider: None,
                    account: "acct_1".into(),
                    quote: quote.clone(),
                    description: None,
                },
            )
            .await
            .unwrap();
    }

    // Fill the authorization-expiry batch with 100 authorizations whose lookup
    // fails, then add one healthy authorization right behind them.
    app.travel(1.second());
    for index in 0..100 {
        authorized(&app, &format!("bad-auth-{index:03}")).await;
    }
    app.travel(1.second());
    authorized(&app, "z-good-auth").await;
    *fake.fail_lookup_prefix.lock().unwrap() = Some("bad-auth-".into());

    app.travel(3.days());
    app.job(ExpireSessions).await.assert_succeeded();
    app.travel(1.minute());
    app.job(ExpireSessions).await.assert_succeeded();

    assert_eq!(
        session(&checkout, "z-good-auth").await.stage,
        SessionStage::Expired
    );
    assert_eq!(fake.voids.load(Ordering::SeqCst), 1);
}

pub async fn a_staff_void_that_finds_a_capture_pays_the_session(app: Application) {
    authorized(&app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let hooks = app.resolve::<Recorder>().await;
    fake.void_answers
        .lock()
        .unwrap()
        .push_back(Ok(OperationOutcome::Failed));
    fake.set_outcome(ProviderOutcome::Paid);

    checkout.void("checkout-17").await.unwrap();

    let paid = session(&checkout, "checkout-17").await;
    assert!(matches!(paid.stage, SessionStage::Paid { .. }));
    assert!(matches!(
        paid.attempts[0],
        AttemptState::Paid { captured, .. } if captured == priced().total()
    ));
    assert_eq!(hooks.count(finalized), 1);
    assert_eq!(
        hooks.count(|effect| matches!(effect, SessionEffect::ConvertHolds { .. })),
        1
    );
    assert_eq!(fake.refunds.load(Ordering::SeqCst), 0);
}

/// Cancels authorized session `checkout-17` with a void the provider
/// refuses, so the session keeps paying under its cancellation claim.
async fn cancel_with_a_failed_void(app: &Application) {
    authorized(app, "checkout-17").await;
    let checkout = app.resolve::<Checkout>().await;
    app.resolve::<FakeState>()
        .await
        .void_answers
        .lock()
        .unwrap()
        .push_back(Ok(OperationOutcome::Failed));
    checkout.cancel("checkout-17").await.unwrap();
    assert_eq!(
        session(&checkout, "checkout-17").await.stage,
        SessionStage::Paying
    );
}

pub async fn reconcile_ends_a_failed_cancellation_the_provider_released(app: Application) {
    cancel_with_a_failed_void(&app).await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    fake.set_outcome(ProviderOutcome::Cancelled);

    app.job(Reconcile).await.assert_succeeded();

    let cancelled = session(&checkout, "checkout-17").await;
    assert_eq!(cancelled.stage, SessionStage::Cancelled);
    assert!(matches!(
        cancelled.attempts[0],
        AttemptState::Cancelled { .. }
    ));
    assert_eq!(fake.voids.load(Ordering::SeqCst), 1);
    app.assert_database_count("orderable_operations", 2).await;
    let hooks = app.resolve::<Recorder>().await;
    assert_eq!(hooks.count(unwound), 1);
    assert_eq!(hooks.count(released), 1);
}

pub async fn reconcile_refunds_a_failed_cancellation_the_provider_captured(app: Application) {
    cancel_with_a_failed_void(&app).await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    fake.set_outcome(ProviderOutcome::Paid);

    app.job(Reconcile).await.assert_succeeded();
    app.travel(1.minute());
    app.job(Reconcile).await.assert_succeeded();

    assert_eq!(
        session(&checkout, "checkout-17").await.stage,
        SessionStage::Cancelled
    );
    assert_eq!(*fake.refunded.lock().unwrap(), vec![priced().total()]);
    assert_eq!(fake.voids.load(Ordering::SeqCst), 1);
    assert_eq!(app.resolve::<Recorder>().await.count(released), 1);
}

pub async fn reconcile_reports_a_failed_cancellation_still_open(app: Application) {
    cancel_with_a_failed_void(&app).await;
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let reports = app.resolve::<Reports>().await;
    let failed = "the void of cancelled checkout session checkout-17 failed";
    assert_eq!(reports.mention(failed), 1);

    app.job(Reconcile).await.assert_succeeded();

    let paying = session(&checkout, "checkout-17").await;
    assert_eq!(paying.stage, SessionStage::Paying);
    assert!(matches!(
        paying.attempts[0],
        AttemptState::Authorized { claim: Some(_), .. }
    ));
    assert_eq!(reports.mention(failed), 2);
    assert_eq!(fake.voids.load(Ordering::SeqCst), 1);
    app.assert_database_count("orderable_operations", 2).await;
}

pub async fn a_payment_form_token_pays_the_next_attempt(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    checkout.open("checkout-17", priced()).await.unwrap();

    let url = checkout
        .payment_form("checkout-17", "fake", Some("de"))
        .await
        .unwrap();
    assert_eq!(url.as_deref(), Some("https://pay.test/form/checkout-17-1"));
    // A reloaded page gets a new form, which replaces the stored one.
    checkout
        .payment_form("checkout-17", "fake", Some("de"))
        .await
        .unwrap();
    app.assert_database_count("orderable_payment_forms", 1)
        .await;

    let request = PaymentRequest {
        mode: AttemptMode::Immediate,
        provider: Some("fake".into()),
        account: "acct_1".into(),
        quote: priced(),
        description: None,
    };
    checkout
        .start_payment("checkout-17", request)
        .await
        .unwrap();
    assert_eq!(
        *fake.start_tokens.lock().unwrap(),
        [Some("tok_2".to_owned())]
    );
    app.assert_database_count("orderable_payment_forms", 0)
        .await;

    // Without a form, the start carries no token.
    begin(&checkout, "checkout-18", AttemptMode::Immediate).await;
    assert_eq!(fake.start_tokens.lock().unwrap()[1], None);
}

pub async fn a_wallet_session_token_pays_the_next_attempt(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    checkout.open("checkout-17", priced()).await.unwrap();

    let key = checkout
        .wallet_session("checkout-17", "fake", Wallet::GooglePay, None, Some("de"))
        .await
        .unwrap();
    assert_eq!(key.as_deref(), Some("key_checkout-17-1"));
    assert_eq!(*fake.wallet_amounts.lock().unwrap(), [priced().total()]);

    let request = PaymentRequest {
        mode: AttemptMode::Immediate,
        provider: Some("fake".into()),
        account: "acct_1".into(),
        quote: priced(),
        description: None,
    };
    checkout
        .start_payment("checkout-17", request)
        .await
        .unwrap();
    assert_eq!(
        *fake.start_tokens.lock().unwrap(),
        [Some("wallet_tok_1".to_owned())]
    );

    let paying = checkout
        .wallet_session("checkout-17", "fake", Wallet::GooglePay, None, None)
        .await;
    assert_eq!(paying.expect_err("an attempt is running").status(), 409);
}

pub async fn a_payment_form_needs_a_quoted_session(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    start(&checkout, "checkout-17").await;

    let paying = checkout.payment_form("checkout-17", "fake", None).await;
    assert_eq!(paying.expect_err("an attempt is running").status(), 409);
    let missing = checkout.payment_form("checkout-18", "fake", None).await;
    assert_eq!(missing.expect_err("no such session").status(), 404);
    let unknown = checkout.payment_form("checkout-17", "other", None).await;
    assert_eq!(unknown.expect_err("no such provider").status(), 422);

    assert_eq!(fake.forms.load(Ordering::SeqCst), 0);
    app.assert_database_count("orderable_payment_forms", 0)
        .await;
}

pub async fn a_webhook_confirms_an_approval_the_payer_never_returned_from(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let hooks = app.resolve::<Recorder>().await;
    let provider_ref = start(&checkout, "checkout-17").await;
    // The payer approved at the provider and closed the tab.
    fake.set_outcome(ProviderOutcome::RequiresAction);
    *fake.confirm_outcome.lock().unwrap() = Some(ProviderOutcome::Paid);

    webhook(&app, &provider_ref).await.assert_ok();
    assert!(matches!(
        session(&checkout, "checkout-17").await.stage,
        SessionStage::Paid { .. }
    ));

    // A late return and a second webhook confirm nothing again.
    app.get("/orderable/return/fake?session=checkout-17")
        .await
        .assert_redirect_to("/checkout/checkout-17");
    webhook(&app, &provider_ref).await.assert_ok();
    assert_eq!(fake.confirms.load(Ordering::SeqCst), 1);
    assert_eq!(hooks.count(finalized), 1);
}

pub async fn an_open_attempt_is_cancelled_so_the_cart_can_pay_another_way(app: Application) {
    let checkout = app.resolve::<Checkout>().await;
    let fake = app.resolve::<FakeState>().await;
    let hooks = app.resolve::<Recorder>().await;
    let first = start(&checkout, "checkout-17").await;
    fake.set_outcome(ProviderOutcome::RequiresAction);

    let state = checkout.cancel_attempt("checkout-17").await.unwrap();
    assert_eq!(state.stage, SessionStage::Quoted { offered: None });
    assert!(matches!(state.attempts[0], AttemptState::Cancelled { .. }));
    assert_eq!(fake.cancels.load(Ordering::SeqCst), 1);
    let released = |effect: &SessionEffect| matches!(effect, SessionEffect::ReleaseHolds { .. });
    assert_eq!(hooks.count(released), 0);
    // With nothing open it answers the session as it is.
    checkout.cancel_attempt("checkout-17").await.unwrap();

    let request = PaymentRequest {
        mode: AttemptMode::Immediate,
        provider: Some("fake".into()),
        account: "acct_1".into(),
        quote: priced(),
        description: None,
    };
    let PaymentStart::Started(_) = checkout
        .start_payment("checkout-17", request)
        .await
        .unwrap()
    else {
        panic!("the quote did not change");
    };
    // The fake reports every payment cancelled after a cancel.
    fake.set_outcome(ProviderOutcome::RequiresAction);
    // The cancelled attempt's approval comes in late: it is never confirmed.
    *fake.confirm_outcome.lock().unwrap() = Some(ProviderOutcome::Paid);
    webhook(&app, &first).await.assert_ok();
    assert_eq!(fake.confirms.load(Ordering::SeqCst), 0);

    // A confirm in flight on the new attempt refuses the cancel.
    checkout.refresh("checkout-17").await.unwrap();
    fake.confirm_errors
        .lock()
        .unwrap()
        .push_back(ProviderError::Ambiguous);
    app.get("/orderable/return/fake?session=checkout-17")
        .await
        .assert_redirect_to("/checkout/checkout-17");
    let refused = checkout.cancel_attempt("checkout-17").await;
    assert_eq!(
        refused
            .expect_err("money may be moving")
            .downcast_ref::<CheckoutError>(),
        Some(&CheckoutError::AttemptNotCancellable)
    );
}
