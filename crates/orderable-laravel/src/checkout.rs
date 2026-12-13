//! The `Checkout` service: every session transition in one database
//! transaction, with its effects recorded in the outbox.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use laravel::db::{self, Transaction};
use laravel::errors::Status;
use orderable::lifecycle::{
    AttemptEffect, AttemptEvent, AttemptMode, AttemptState, CancellationEffect, CancellationState,
    ClaimKind, ExpectedPayment, OperationEvent, OperationKind, OperationState, ProviderOutcome,
    TransitionError, VerifiedEvidence, transition_operation,
};
use orderable::session::{
    SessionEffect, SessionEvent, SessionStage, SessionState, transition_session,
};
use orderable::{Currency, Money, Quote};
use orderable_provider::{
    LookupRequest, PaymentFormRequest, Provider, ProviderError, Wallet, WalletRequest,
};

use crate::OrderableConfig;
use crate::hooks::{CheckoutHooks, Providers};
use crate::jobs::RunEffects;
use crate::store::{self, NewOperation, OperationRequest, OperationRow};

/// How often a transaction reruns after losing an optimistic version check.
const CONFLICT_TRIES: u32 = 3;

/// Checkout failures that are not lifecycle refusals.
///
/// They reach the caller inside a `laravel::Error` with the status noted on
/// each variant; find them with `error.downcast_ref::<CheckoutError>()`.
/// Refused transitions arrive the same way as a `409` wrapping
/// [`TransitionError`].
///
/// ```
/// use orderable_laravel::CheckoutError;
///
/// let error = laravel::Error::from(CheckoutError::SessionNotFound);
/// assert_eq!(error.status(), 404);
/// assert_eq!(error.downcast_ref::<CheckoutError>(), Some(&CheckoutError::SessionNotFound));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Status)]
#[non_exhaustive]
pub enum CheckoutError {
    /// No session has this id. `404`.
    #[status(404)]
    SessionNotFound,
    /// Another writer changed the session three times in a row while this
    /// transition ran. `409`.
    #[status(409)]
    VersionConflict,
    /// A provider payment named no registered provider. `422`.
    #[status(422)]
    UnknownProvider,
    /// No operation has this id. `404`.
    #[status(404)]
    OperationNotFound,
    /// The session's open attempt can't be cancelled now: money may be
    /// moving (a confirm in flight, an unknown outcome, an authorization)
    /// or it is paid, or it is an invoice. `409`.
    #[status(409)]
    AttemptNotCancellable,
}

impl fmt::Display for CheckoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SessionNotFound => "checkout session not found",
            Self::VersionConflict => "checkout session changed concurrently",
            Self::UnknownProvider => "no registered payment provider",
            Self::OperationNotFound => "payment operation not found",
            Self::AttemptNotCancellable => "the open payment attempt can't be cancelled now",
        })
    }
}

impl std::error::Error for CheckoutError {}

/// A refused transition as a `409` error.
#[track_caller]
pub(crate) fn refused(error: TransitionError) -> laravel::Error {
    laravel::Error::new(409, error)
}

/// Reports an error an operator must see. `laravel::report` skips every
/// status below 500, so a refusal (`409`) or a missing row (`404`) that
/// ends up here is reported as a `500` with the same message. A lost
/// version check stays silent: the next pass or the provider's resend
/// retries it.
#[track_caller]
pub(crate) fn report(error: laravel::Error) {
    if error.downcast_ref::<CheckoutError>() == Some(&CheckoutError::VersionConflict) {
        return;
    }
    if error.status().is_server_error() {
        laravel::report(error);
    } else {
        laravel::report(laravel::Error::msg(format!("{error:#}")));
    }
}

/// A provider that answered with an error, as a `502`.
#[track_caller]
pub(crate) fn provider_failed(error: ProviderError) -> laravel::Error {
    laravel::Error::new(502, error)
}

/// What the customer chose to pay with.
///
/// ```no_run
/// use orderable::lifecycle::AttemptMode;
/// use orderable_laravel::PaymentRequest;
/// # let quote: orderable::Quote = unimplemented!();
///
/// let request = PaymentRequest {
///     mode: AttemptMode::Immediate,
///     provider: Some("stripe".into()),
///     account: "acct_1".into(),
///     quote,
///     description: Some("Vienna city tour".into()),
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentRequest {
    /// How the attempt collects money.
    pub mode: AttemptMode,
    /// The registered provider id. Required for `Immediate` and `Authorize`,
    /// ignored for `Invoice` and `Free`.
    pub provider: Option<String>,
    /// The merchant account the provider reports in its evidence.
    pub account: String,
    /// The server's recomputation of the accepted quote at pay time.
    pub quote: Quote,
    /// Text the provider shows the customer, if it shows one.
    pub description: Option<String>,
}

/// The outcome of [`Checkout::start_payment`].
///
/// ```
/// use orderable_laravel::PaymentStart;
///
/// fn needs_acceptance(start: &PaymentStart) -> bool {
///     matches!(start, PaymentStart::QuoteChanged { .. })
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaymentStart {
    /// The re-quote differs from the accepted quote. Show the offered quote
    /// (`SessionStage::Quoted.offered`) and call
    /// [`Checkout::accept_quote`] with this revision.
    QuoteChanged {
        /// The revision to accept.
        revision: u32,
    },
    /// An attempt started. Boxed, since an attempt state is large.
    Started(Box<Payment>),
}

/// The last payment attempt of a session and its provider payment.
///
/// ```
/// use orderable_laravel::Payment;
///
/// fn redirect(payment: &Payment) -> Option<&str> {
///     payment.redirect_url.as_deref()
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payment {
    /// The 1-based attempt number.
    pub attempt: u32,
    /// The attempt's state.
    pub state: AttemptState,
    /// The provider id, `None` for invoice and free attempts.
    pub provider: Option<String>,
    /// The provider payment, once the start answered. Stripe pages fetch
    /// the client secret with it.
    pub provider_ref: Option<String>,
    /// Where to send the customer, when the provider asked for a redirect.
    pub redirect_url: Option<String>,
}

/// What `start_payment` adds to the provider operation it records.
pub(crate) struct StartContext<'a> {
    pub provider: &'a str,
    pub description: Option<&'a str>,
}

/// A committed transition.
pub(crate) struct Applied {
    pub state: SessionState,
    /// Outbox rows written.
    pub recorded: usize,
}

/// Where an effect goes.
enum Route {
    Hook,
    Operation(String),
    Skip,
}

/// The checkout service apps call from their own endpoints.
///
/// Every call runs one database transaction: lock the session row, run the
/// pure transition, write the state with an optimistic version check, record
/// the effects in the outbox, commit. Then a [`RunEffects`] job runs the
/// outbox. A refused transition rolls back and changes nothing. See
/// `docs/contracts/laravel.md`.
///
/// ```no_run
/// use laravel::container::Inject;
/// use orderable_laravel::Checkout;
/// # async fn quote_for(_: &str) -> laravel::Result<orderable::Quote> { unimplemented!() }
///
/// pub async fn open(checkout: Inject<Checkout>) -> laravel::Result<String> {
///     let quote = quote_for("cart-17").await?;
///     let session = checkout.open("checkout-17", quote).await?;
///     Ok(session.id)
/// }
/// ```
pub struct Checkout {
    pub(crate) providers: Arc<Providers>,
    pub(crate) hooks: Arc<dyn CheckoutHooks>,
    pub(crate) config: OrderableConfig,
}

impl fmt::Debug for Checkout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Checkout")
            .field("providers", &self.providers)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Checkout {
    /// A checkout over these providers and hooks. The service provider
    /// builds one from the container; call this only to wire it yourself.
    ///
    /// ```no_run
    /// use std::sync::Arc;
    /// use orderable_laravel::{Checkout, CheckoutHooks, OrderableConfig, Providers};
    /// # fn hooks() -> Arc<dyn CheckoutHooks> { unimplemented!() }
    ///
    /// let config = laravel::config().section::<OrderableConfig>().clone();
    /// let checkout = Checkout::new(Arc::new(Providers::new()), hooks(), config);
    /// ```
    pub fn new(
        providers: Arc<Providers>,
        hooks: Arc<dyn CheckoutHooks>,
        config: OrderableConfig,
    ) -> Self {
        Self {
            providers,
            hooks,
            config,
        }
    }

    /// Opens a session on the quote the customer accepted. An id that is
    /// already open is refused with `InvalidTransition`.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout, quote: orderable::Quote) -> laravel::Result<()> {
    /// let session = checkout.open("checkout-17", quote).await?;
    /// assert_eq!(session.revision, 1);
    /// # Ok(()) }
    /// ```
    pub async fn open(&self, session_id: &str, quote: Quote) -> laravel::Result<SessionState> {
        let (state, effects) = SessionState::open(session_id.to_owned(), quote).map_err(refused)?;
        let recorded = db::transaction(async |tx| {
            store::insert_session(tx, &state).await.map_err(|error| {
                if db::is_unique_violation(&error) {
                    refused(TransitionError::InvalidTransition)
                } else {
                    error
                }
            })?;
            self.record_effects(tx, &state, effects, None).await
        })
        .await?;
        if recorded > 0 {
            self.dispatch(session_id).await;
        }
        Ok(state)
    }

    /// Starts a payment attempt, or offers a changed re-quote for
    /// acceptance.
    ///
    /// The outbox runs inline here, because the customer waits for the
    /// provider's redirect; a failed run is reported and retried by a job.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout, request: orderable_laravel::PaymentRequest) -> laravel::Result<()> {
    /// use orderable_laravel::PaymentStart;
    ///
    /// match checkout.start_payment("checkout-17", request).await? {
    ///     PaymentStart::QuoteChanged { revision } => { /* ask the customer to accept */ }
    ///     PaymentStart::Started(payment) => { /* redirect to payment.redirect_url */ }
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn start_payment(
        &self,
        session_id: &str,
        request: PaymentRequest,
    ) -> laravel::Result<PaymentStart> {
        let PaymentRequest {
            mode,
            provider,
            account,
            quote,
            description,
        } = request;
        let provider = match mode {
            AttemptMode::Immediate | AttemptMode::Authorize => {
                let provider = provider.ok_or(CheckoutError::UnknownProvider)?;
                if self.providers.get(&provider).is_none() {
                    return Err(CheckoutError::UnknownProvider.into());
                }
                Some(provider)
            }
            AttemptMode::Invoice | AttemptMode::Free => None,
        };
        let start = provider.as_deref().map(|provider| StartContext {
            provider,
            description: description.as_deref(),
        });
        let event = SessionEvent::StartPayment {
            mode,
            account,
            quote,
        };
        let applied = self
            .transact(async |tx| {
                self.apply_with(tx, session_id, |_| Some(event.clone()), start.as_ref())
                    .await
            })
            .await?;

        if let SessionStage::Quoted { offered: Some(_) } = applied.state.stage {
            self.dispatch(session_id).await;
            return Ok(PaymentStart::QuoteChanged {
                revision: applied.state.revision,
            });
        }
        if let Err(error) = self.run_effects(session_id).await {
            report(error);
            self.dispatch(session_id).await;
        }
        let payment = self
            .payment(session_id)
            .await?
            .ok_or_else(|| laravel::Error::msg("the started attempt is missing"))?;
        Ok(PaymentStart::Started(Box::new(payment)))
    }

    /// Creates `provider`'s card form for the session's next attempt and
    /// returns the URL the page shows in an iframe, or `None` when the
    /// provider has no form and [`start_payment`](Self::start_payment)
    /// redirects instead. `language` is an ISO 639-1 code such as `"de"`.
    ///
    /// The form's token stays on the server, stored for the next attempt.
    /// `start_payment` on the same provider pays with it and removes it; the
    /// browser never sends it. Each call creates a new form and replaces the
    /// stored one, so a reloaded page shows a fresh form. orderable doesn't
    /// age tokens: the provider refuses an expired one, the attempt fails and
    /// the page asks for a new form.
    ///
    /// Refused with `InvalidTransition` unless the session is quoted, which
    /// is when a payment can start, and when an attempt started while the
    /// provider answered.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout) -> laravel::Result<()> {
    /// if let Some(url) = checkout.payment_form("checkout-17", "mpay24", Some("de")).await? {
    ///     println!("<iframe src=\"{url}\"></iframe>");
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn payment_form(
        &self,
        session_id: &str,
        provider: &str,
        language: Option<&str>,
    ) -> laravel::Result<Option<String>> {
        let provider_impl = self.provider(provider)?;
        let state = self
            .session(session_id)
            .await?
            .ok_or(CheckoutError::SessionNotFound)?;
        let number = next_attempt(&state)?;
        let request = PaymentFormRequest {
            reference: format!("{session_id}-{number}"),
            language: language.map(str::to_owned),
        };
        let Some(form) = provider_impl
            .payment_form(&request)
            .await
            .map_err(provider_failed)?
        else {
            return Ok(None);
        };
        self.keep_token(session_id, number, provider, &form.token.0)
            .await?;
        Ok(Some(form.url))
    }

    /// Creates `provider`'s Apple Pay or Google Pay session for the
    /// session's next attempt and returns the key the page initializes the
    /// provider's wallet script with, or `None` when the provider has no
    /// wallet session of its own. `domain` is the shop's web origin, which
    /// Apple Pay validates; `language` is an ISO 639-1 code.
    ///
    /// The amount is the total of the session's quote. Like a card form's,
    /// the wallet's token stays on the server and
    /// [`start_payment`](Self::start_payment) on the same provider pays with
    /// it. A re-quote that changes the total needs a new wallet session,
    /// since the provider refuses a token for another amount. Refused like
    /// [`payment_form`](Self::payment_form).
    ///
    /// ```no_run
    /// use orderable_provider::Wallet;
    ///
    /// # async fn example(checkout: &orderable_laravel::Checkout) -> laravel::Result<()> {
    /// let key = checkout
    ///     .wallet_session("checkout-17", "mpay24", Wallet::ApplePay, Some("https://shop.example"), Some("de"))
    ///     .await?;
    /// # Ok(()) }
    /// ```
    pub async fn wallet_session(
        &self,
        session_id: &str,
        provider: &str,
        wallet: Wallet,
        domain: Option<&str>,
        language: Option<&str>,
    ) -> laravel::Result<Option<String>> {
        let provider_impl = self.provider(provider)?;
        let state = self
            .session(session_id)
            .await?
            .ok_or(CheckoutError::SessionNotFound)?;
        let number = next_attempt(&state)?;
        let request = WalletRequest {
            wallet,
            reference: format!("{session_id}-{number}"),
            amount: state.quote.total(),
            domain: domain.map(str::to_owned),
            language: language.map(str::to_owned),
        };
        let Some(session) = provider_impl
            .wallet_session(&request)
            .await
            .map_err(provider_failed)?
        else {
            return Ok(None);
        };
        self.keep_token(session_id, number, provider, &session.token.0)
            .await?;
        Ok(Some(session.client_key))
    }

    /// Stores a form's or wallet's token for attempt `number`, unless
    /// another attempt started meanwhile.
    async fn keep_token(
        &self,
        session_id: &str,
        number: u32,
        provider: &str,
        token: &str,
    ) -> laravel::Result<()> {
        self.transact(async |tx| {
            let state = store::lock_session(tx, session_id).await?.state;
            if next_attempt(&state)? != number {
                return Err(refused(TransitionError::InvalidTransition));
            }
            store::put_payment_form(tx, session_id, number, provider, token).await
        })
        .await
    }

    /// Accepts the offered re-quote with this revision.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout) -> laravel::Result<()> {
    /// checkout.accept_quote("checkout-17", 2).await?;
    /// # Ok(()) }
    /// ```
    pub async fn accept_quote(
        &self,
        session_id: &str,
        revision: u32,
    ) -> laravel::Result<SessionState> {
        self.apply(session_id, SessionEvent::AcceptQuote { revision })
            .await
    }

    /// Cancels the checkout before payment and releases its holds.
    ///
    /// A session whose last attempt is `Authorized` cancels in one step: the
    /// session takes a `Cancellation` claim and this queues the void. The
    /// returned state is still `Paying`; once the provider confirms the void,
    /// the session ends `Cancelled` with the provisional order unwound and the
    /// holds released. When the provider captured after all, the capture is
    /// refunded and the session ends `Cancelled` too. A void that fails keeps
    /// the claim; [`retry_cancel`](Self::retry_cancel) sends it again, and
    /// every reconcile pass looks the payment up in case the provider
    /// released or captured it meanwhile. A held claim refuses with
    /// `ClaimConflict`.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout) -> laravel::Result<()> {
    /// checkout.cancel("checkout-17").await?;
    /// # Ok(()) }
    /// ```
    pub async fn cancel(&self, session_id: &str) -> laravel::Result<SessionState> {
        self.apply(session_id, SessionEvent::Cancel).await
    }

    /// Cancels the session's open payment attempt and keeps the session and
    /// its holds, so the customer can pay another way at once, for example
    /// with another provider. Ends the provider payment the way expiry ends
    /// an abandoned attempt: `cancel_start`, then a lookup. A late return or
    /// webhook for the cancelled attempt never confirms it, and a payment
    /// found anyway is refunded as a late payment.
    ///
    /// Answers the `Quoted` session, also when no attempt was open. Refuses
    /// with [`CheckoutError::AttemptNotCancellable`] while money may be
    /// moving (a confirm in flight, an `Unknown` or `Authorized` attempt),
    /// once paid, and for an invoice; with `InvalidTransition` on an
    /// expired or cancelled session.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout, request: orderable_laravel::PaymentRequest) -> laravel::Result<()> {
    /// checkout.cancel_attempt("checkout-17").await?;
    /// checkout.start_payment("checkout-17", request).await?;
    /// # Ok(()) }
    /// ```
    pub async fn cancel_attempt(&self, session_id: &str) -> laravel::Result<SessionState> {
        let ended = self.end_abandoned(session_id).await?;
        let state = self
            .session(session_id)
            .await?
            .ok_or(CheckoutError::SessionNotFound)?;
        match state.stage {
            SessionStage::Quoted { .. } if ended => Ok(state),
            SessionStage::Expired | SessionStage::Cancelled => {
                Err(refused(TransitionError::InvalidTransition))
            }
            _ => Err(CheckoutError::AttemptNotCancellable.into()),
        }
    }

    /// Cancels line quantities of a paid order. The refund runs against the
    /// paid attempt's provider, or goes to the hooks for invoice and free
    /// sessions.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout) -> laravel::Result<()> {
    /// use std::collections::BTreeMap;
    ///
    /// let lines = BTreeMap::from([("tour".to_owned(), 1)]);
    /// checkout.cancel_lines("checkout-17", "cancel-1", lines).await?;
    /// # Ok(()) }
    /// ```
    pub async fn cancel_lines(
        &self,
        session_id: &str,
        cancellation_id: &str,
        lines: BTreeMap<String, u32>,
    ) -> laravel::Result<SessionState> {
        let event = SessionEvent::CancelLines {
            cancellation_id: cancellation_id.to_owned(),
            lines,
        };
        self.apply(session_id, event).await
    }

    /// Replaces the quote of a paid session or a pending invoice with
    /// `quote`, the price of the whole order as it stands now, without the
    /// lines cancelled earlier.
    ///
    /// On a paid session a lower total takes the difference off `due`,
    /// then off `uncollected` (`SessionStage::Paid`), and refunds the rest
    /// under `requote_id`, against the paid attempt's provider or through
    /// the hooks like a cancellation's refund, and
    /// [`retry_refund`](Self::retry_refund) retries it. With
    /// `refund_by_hand` the refund always goes to the hooks as
    /// `QueueObligationOperations`, `retry_refund` refuses it, and the app
    /// reports it with `RefundSucceeded` once office refunded. A higher total is
    /// recorded as due (`SessionStage::Paid.due`) and collected by hand. On
    /// a pending invoice the new total is what the invoice is due for. A
    /// replay with the same id and quote changes nothing.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout, repriced: orderable::Quote) -> laravel::Result<()> {
    /// checkout.requote("checkout-17", "change-1", repriced, false).await?;
    /// # Ok(()) }
    /// ```
    pub async fn requote(
        &self,
        session_id: &str,
        requote_id: &str,
        quote: Quote,
        refund_by_hand: bool,
    ) -> laravel::Result<SessionState> {
        let event = SessionEvent::Requote {
            requote_id: requote_id.to_owned(),
            quote,
            refund_by_hand,
        };
        self.apply(session_id, event).await
    }

    /// Applies any session event, for staff actions such as an invoice
    /// settlement. Evidence events must carry evidence from a provider
    /// lookup, never from request fields. Provider attempts start only
    /// through [`start_payment`](Self::start_payment).
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout, amount: orderable::Money) -> laravel::Result<()> {
    /// use orderable::lifecycle::AttemptEvent;
    /// use orderable::session::SessionEvent;
    ///
    /// let settle = AttemptEvent::RecordSettlement { amount, reference: "bank-2026-0042".into() };
    /// checkout.apply("checkout-17", SessionEvent::Attempt { number: 1, event: settle }).await?;
    /// # Ok(()) }
    /// ```
    pub async fn apply(
        &self,
        session_id: &str,
        event: SessionEvent,
    ) -> laravel::Result<SessionState> {
        let applied = self
            .transact(async |tx| {
                self.apply_with(tx, session_id, |_| Some(event.clone()), None)
                    .await
            })
            .await?;
        if applied.recorded > 0 {
            self.dispatch(session_id).await;
        }
        Ok(applied.state)
    }

    /// Captures `amount` of an authorized payment, at most the authorized
    /// amount. Takes a `Capture` claim on the attempt and queues the capture
    /// in one transaction; the session is paid once the provider confirms.
    /// A held claim refuses with `ClaimConflict`.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout, amount: orderable::Money) -> laravel::Result<()> {
    /// checkout.capture("checkout-17", amount).await?;
    /// # Ok(()) }
    /// ```
    pub async fn capture(&self, session_id: &str, amount: Money) -> laravel::Result<SessionState> {
        self.claim(session_id, ClaimKind::Capture, |provider_tx_id, _, _| {
            OperationRequest::Capture {
                provider_tx_id,
                amount,
            }
        })
        .await
    }

    /// Voids an authorized payment and keeps the session open. Takes a
    /// `Void` claim and queues the void in one transaction. Once the provider
    /// confirms, the attempt is cancelled and the session is quoted again for
    /// another attempt. When the void fails because someone already captured
    /// the authorization, the session is paid with the captured amount; staff
    /// can refund it afterwards. To end the session, use
    /// [`cancel`](Self::cancel).
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout) -> laravel::Result<()> {
    /// checkout.void("checkout-17").await?;
    /// # Ok(()) }
    /// ```
    pub async fn void(&self, session_id: &str) -> laravel::Result<SessionState> {
        self.claim(
            session_id,
            ClaimKind::Void,
            |provider_tx_id, currency, claim| OperationRequest::Void {
                provider_tx_id,
                currency,
                claim: Some(claim),
            },
        )
        .await
    }

    /// Queues a new refund for the unsettled rest of a cancellation or
    /// requote whose refund failed. Refused while one of its refunds is still open, when
    /// none failed, or when the cancellation is settled.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout) -> laravel::Result<()> {
    /// checkout.retry_refund("checkout-17", "cancel-1").await?;
    /// # Ok(()) }
    /// ```
    pub async fn retry_refund(
        &self,
        session_id: &str,
        cancellation_id: &str,
    ) -> laravel::Result<SessionState> {
        let state = self
            .transact(async |tx| {
                let state = store::lock_session(tx, session_id).await?.state;
                let SessionStage::Paid { cancellations, .. } = &state.stage else {
                    return Err(refused(TransitionError::InvalidTransition));
                };
                let (rest, settled) = cancellations
                    .get(cancellation_id)
                    .and_then(|cancellation| match &cancellation.state {
                        CancellationState::Applied {
                            obligations_total,
                            settled_obligations,
                        } => obligations_total
                            .checked_sub(cancellation.state.obligations_settled()?)
                            .ok()
                            .filter(|rest| rest.minor() > 0)
                            .map(|rest| (rest, settled_obligations)),
                        _ => None,
                    })
                    .ok_or_else(|| refused(TransitionError::InvalidTransition))?;
                let refunds =
                    store::cancellation_operations(tx, session_id, cancellation_id).await?;
                let mut failed = false;
                for refund in &refunds {
                    match refund.state()? {
                        OperationState::Failed => failed = true,
                        OperationState::Succeeded if settled.contains_key(&refund.id) => {}
                        _ => return Err(refused(TransitionError::InvalidTransition)),
                    }
                }
                if !failed {
                    return Err(refused(TransitionError::InvalidTransition));
                }
                queue_refund(tx, &state, cancellation_id, rest).await?;
                Ok(state)
            })
            .await?;
        self.dispatch(session_id).await;
        Ok(state)
    }

    /// Sends the void of a one-step [`cancel`](Self::cancel) again after the
    /// provider refused it. The session keeps its `Cancellation` claim
    /// through a failed void, so it stays `Paying` with its holds until a
    /// void goes through. The new void has a fresh idempotency key and
    /// settles the same claim.
    ///
    /// Refused with `InvalidTransition` unless the last attempt is under a
    /// `Cancellation` claim and every void sent for it has failed, so at most
    /// one void per claim is ever open. Nothing sends a void on its own: a
    /// failed cancellation void is reported, and staff call this once the
    /// cause is fixed. Each reconcile pass only looks the payment up.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout) -> laravel::Result<()> {
    /// checkout.retry_cancel("checkout-17").await?;
    /// # Ok(()) }
    /// ```
    pub async fn retry_cancel(&self, session_id: &str) -> laravel::Result<SessionState> {
        let state = self
            .transact(async |tx| {
                let state = store::lock_session(tx, session_id).await?.state;
                let number = attempt_number(state.attempts.len())?;
                let Some(AttemptState::Authorized {
                    provider_tx_id,
                    claim: Some(claim),
                    ..
                }) = state.attempts.last()
                else {
                    return Err(refused(TransitionError::InvalidTransition));
                };
                if claim.kind != ClaimKind::Cancellation {
                    return Err(refused(TransitionError::InvalidTransition));
                }
                let voids = claim_voids(tx, session_id, number, &claim.operation_id).await?;
                let states = voids
                    .iter()
                    .map(OperationRow::state)
                    .collect::<laravel::Result<Vec<_>>>()?;
                if states.is_empty() || states.iter().any(|s| *s != OperationState::Failed) {
                    return Err(refused(TransitionError::InvalidTransition));
                }
                let id = insert_cancellation_void(
                    tx,
                    &state,
                    number,
                    &claim.operation_id,
                    provider_tx_id,
                )
                .await?;
                store::insert_effect(tx, session_id, None, Some(&id)).await?;
                Ok(state)
            })
            .await?;
        self.dispatch(session_id).await;
        Ok(state)
    }

    /// Takes a claim of `kind` on the authorized last attempt and queues the
    /// operation `request` builds from its transaction, currency and the
    /// claim's operation id, which is the new row's id.
    pub(crate) async fn claim(
        &self,
        session_id: &str,
        kind: ClaimKind,
        request: impl Fn(String, Currency, String) -> OperationRequest + Clone,
    ) -> laravel::Result<SessionState> {
        let state = self
            .transact(async |tx| {
                let state = store::lock_session(tx, session_id).await?.state;
                let number = attempt_number(state.attempts.len())?;
                let Some(AttemptState::Authorized {
                    expected,
                    provider_tx_id,
                    ..
                }) = state.attempts.last()
                else {
                    return Err(refused(TransitionError::InvalidTransition));
                };
                let payment = store::payment_operation(tx, session_id, number)
                    .await?
                    .ok_or_else(|| laravel::Error::msg("the attempt has no provider payment"))?;
                let id = store::new_operation_id();
                let event = SessionEvent::Attempt {
                    number,
                    event: AttemptEvent::AcquireClaim {
                        operation_id: id.clone(),
                        kind,
                    },
                };
                let applied = self
                    .apply_with(tx, session_id, |_| Some(event), None)
                    .await?;
                let operation_kind = if kind == ClaimKind::Capture {
                    OperationKind::Capture
                } else {
                    OperationKind::Void
                };
                let currency = expected.amount.currency();
                let op_request = request(provider_tx_id.clone(), currency, id.clone());
                if let OperationRequest::Capture { amount, .. } = op_request {
                    if amount.currency() != currency || amount.minor() <= 0 {
                        return Err(refused(TransitionError::InvalidTransition));
                    }
                    if amount.minor() > expected.amount.minor() {
                        return Err(refused(TransitionError::OverSettlement));
                    }
                }
                store::insert_operation(
                    tx,
                    &id,
                    NewOperation {
                        session_id,
                        attempt: Some(number),
                        cancellation_id: None,
                        kind: operation_kind,
                        provider: &payment.provider,
                        provider_tx_id: Some(provider_tx_id),
                        request: op_request,
                    },
                )
                .await?;
                store::insert_effect(tx, session_id, None, Some(&id)).await?;
                Ok(applied.state)
            })
            .await?;
        self.dispatch(session_id).await;
        Ok(state)
    }

    /// Looks the last attempt up with its provider and applies what the
    /// provider reports. Use it for a status page; the return route does the
    /// same. Sessions without a provider attempt come back unchanged.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout) -> laravel::Result<()> {
    /// let session = checkout.refresh("checkout-17").await?;
    /// # Ok(()) }
    /// ```
    pub async fn refresh(&self, session_id: &str) -> laravel::Result<SessionState> {
        self.refresh_last(session_id, false).await
    }

    /// The stored session, if there is one.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout) -> laravel::Result<()> {
    /// let paid = checkout.session("checkout-17").await?.is_some_and(|session| {
    ///     matches!(session.stage, orderable::session::SessionStage::Paid { .. })
    /// });
    /// # Ok(()) }
    /// ```
    pub async fn session(&self, session_id: &str) -> laravel::Result<Option<SessionState>> {
        db::transaction(async |tx| store::find_session(tx, session_id).await).await
    }

    /// The session's last attempt and its provider payment, `None` before
    /// the first attempt.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout) -> laravel::Result<()> {
    /// if let Some(payment) = checkout.payment("checkout-17").await? {
    ///     println!("attempt {} via {:?}", payment.attempt, payment.provider);
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn payment(&self, session_id: &str) -> laravel::Result<Option<Payment>> {
        db::transaction(async |tx| {
            let state = store::find_session(tx, session_id)
                .await?
                .ok_or(CheckoutError::SessionNotFound)?;
            let Some(attempt) = state.attempts.last() else {
                return Ok(None);
            };
            let number = attempt_number(state.attempts.len())?;
            let operation = store::payment_operation(tx, session_id, number).await?;
            Ok(Some(Payment {
                attempt: number,
                state: attempt.clone(),
                provider: operation.as_ref().map(|row| row.provider.clone()),
                provider_ref: operation
                    .as_ref()
                    .and_then(|row| row.provider_op_ref.clone()),
                redirect_url: operation.and_then(|row| row.redirect_url),
            }))
        })
        .await
    }

    /// Runs `work` in a transaction, rerunning a fresh clone of it when it
    /// loses the optimistic version check. A clone of an `AsyncFnOnce` keeps
    /// the future free of borrows into the closure, which handlers need to
    /// stay `Send`.
    pub(crate) async fn transact<T, F>(&self, work: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T> + Clone,
    {
        retry_conflicts(|| db::transaction(work.clone())).await
    }

    /// Locks the session, applies the event `decide` picks for its current
    /// state, and records the effects. `None` from `decide` changes nothing.
    pub(crate) async fn apply_with(
        &self,
        tx: &mut Transaction<'_>,
        session_id: &str,
        decide: impl FnOnce(&SessionState) -> Option<SessionEvent>,
        start: Option<&StartContext<'_>>,
    ) -> laravel::Result<Applied> {
        let row = store::lock_session(tx, session_id).await?;
        let Some(event) = decide(&row.state) else {
            return Ok(Applied {
                state: row.state,
                recorded: 0,
            });
        };
        let (next, effects) = transition_session(&row.state, event).map_err(refused)?;
        if next == row.state && effects.is_empty() {
            return Ok(Applied {
                state: next,
                recorded: 0,
            });
        }
        store::save_session(tx, row.version, &next).await?;
        match (authorized(&row.state), authorized(&next)) {
            (false, true) => store::set_authorized_at(tx, session_id, Some(laravel::now())).await?,
            (true, false) => store::set_authorized_at(tx, session_id, None).await?,
            _ => {}
        }
        let recorded = self.record_effects(tx, &next, effects, start).await?;
        Ok(Applied {
            state: next,
            recorded,
        })
    }

    /// Writes the effects to the outbox in order, creating the provider
    /// operations they start.
    async fn record_effects(
        &self,
        tx: &mut Transaction<'_>,
        state: &SessionState,
        effects: Vec<SessionEffect>,
        start: Option<&StartContext<'_>>,
    ) -> laravel::Result<usize> {
        let mut recorded = 0;
        for effect in effects {
            let route = match &effect {
                SessionEffect::Attempt { number, effect } => {
                    self.attempt_route(tx, state, *number, effect, start)
                        .await?
                }
                SessionEffect::Cancellation {
                    cancellation_id,
                    effect: CancellationEffect::QueueObligationOperations,
                } => obligation_route(tx, state, cancellation_id).await?,
                SessionEffect::StartCancellationVoid {
                    number,
                    operation_id,
                    provider_tx_id,
                } => {
                    let id =
                        insert_cancellation_void(tx, state, *number, operation_id, provider_tx_id)
                            .await?;
                    Route::Operation(id)
                }
                _ => Route::Hook,
            };
            let operation_id = match route {
                Route::Skip => continue,
                Route::Hook => None,
                Route::Operation(id) => Some(id),
            };
            store::insert_effect(tx, &state.id, Some(&effect), operation_id.as_deref()).await?;
            recorded += 1;
        }
        Ok(recorded)
    }

    async fn attempt_route(
        &self,
        tx: &mut Transaction<'_>,
        state: &SessionState,
        number: u32,
        effect: &AttemptEffect,
        start: Option<&StartContext<'_>>,
    ) -> laravel::Result<Route> {
        let attempt = attempt(state, number)?;
        let session_id = state.id.as_str();
        let (kind, provider, provider_tx_id, request) = match effect {
            AttemptEffect::ScheduleReconciliation => return Ok(Route::Skip),
            AttemptEffect::StartProviderOperation => {
                let start = start.ok_or(CheckoutError::UnknownProvider)?;
                let (mode, expected) = mode_and_expected(attempt);
                let kind = if mode == AttemptMode::Authorize {
                    OperationKind::Authorization
                } else {
                    OperationKind::Payment
                };
                let url = return_url(start.provider, session_id);
                let payment_token =
                    store::take_payment_form(tx, session_id, number, start.provider).await?;
                let request = OperationRequest::Start {
                    mode,
                    expected: expected.clone(),
                    return_url: url.clone(),
                    cancel_url: url,
                    description: start.description.map(str::to_owned),
                    payment_token,
                };
                (kind, start.provider.to_owned(), None, request)
            }
            AttemptEffect::StartConfirmOperation => {
                if confirming(tx, session_id, number).await? {
                    return Err(refused(TransitionError::InvalidTransition));
                }
                let payment = store::payment_operation(tx, session_id, number)
                    .await?
                    .ok_or_else(|| laravel::Error::msg("the attempt has no provider payment"))?;
                let provider_ref = payment
                    .provider_op_ref
                    .ok_or_else(|| laravel::Error::msg("the provider payment has no reference"))?;
                let request = OperationRequest::Confirm {
                    expected: mode_and_expected(attempt).1.clone(),
                    provider_ref,
                };
                (OperationKind::Confirm, payment.provider, None, request)
            }
            AttemptEffect::StartCompensationRefund {
                amount,
                provider_tx_id,
            } => {
                let request = OperationRequest::Refund {
                    provider_tx_id: provider_tx_id.clone(),
                    amount: *amount,
                };
                return compensate(
                    tx,
                    state,
                    number,
                    OperationKind::Refund,
                    provider_tx_id,
                    request,
                )
                .await;
            }
            AttemptEffect::StartCompensationVoid { provider_tx_id } => {
                let request = OperationRequest::Void {
                    provider_tx_id: provider_tx_id.clone(),
                    currency: state.quote.total().currency(),
                    claim: None,
                };
                return compensate(
                    tx,
                    state,
                    number,
                    OperationKind::Void,
                    provider_tx_id,
                    request,
                )
                .await;
            }
            _ => return Ok(Route::Hook),
        };
        let id = store::new_operation_id();
        store::insert_operation(
            tx,
            &id,
            NewOperation {
                session_id,
                attempt: Some(number),
                cancellation_id: None,
                kind,
                provider: &provider,
                provider_tx_id,
                request,
            },
        )
        .await?;
        Ok(Route::Operation(id))
    }

    /// Commits nothing: dispatches the outbox runner and reports a failed
    /// dispatch, since the outbox keeps the work for reconciliation.
    pub(crate) async fn dispatch(&self, session_id: &str) {
        let job = RunEffects {
            session_id: session_id.to_owned(),
        };
        if let Err(error) = job.dispatch().await {
            report(error);
        }
    }

    /// Refreshes the session's last attempt.
    pub(crate) async fn refresh_last(
        &self,
        session_id: &str,
        confirm: bool,
    ) -> laravel::Result<SessionState> {
        let state = self
            .session(session_id)
            .await?
            .ok_or(CheckoutError::SessionNotFound)?;
        if state.attempts.is_empty() {
            return Ok(state);
        }
        let number = attempt_number(state.attempts.len())?;
        self.refresh_attempt(session_id, number, None, confirm)
            .await
    }

    /// Looks attempt `number` up with its provider and applies the evidence.
    /// `provider_ref` overrides the stored provider payment, for a webhook
    /// that names it. With `confirm`, an attempt still waiting for approval
    /// gets `ConfirmApproval`, because the customer came back or the
    /// provider's webhook says so.
    pub(crate) async fn refresh_attempt(
        &self,
        session_id: &str,
        number: u32,
        provider_ref: Option<&str>,
        confirm: bool,
    ) -> laravel::Result<SessionState> {
        let (state, found) = self.look_up(session_id, number, provider_ref).await?;
        let Some((evidence, provider_ref)) = found else {
            return Ok(state);
        };
        let applied = self
            .transact(async |tx| {
                let outcome = evidence.outcome;
                let reference = evidence.reference.clone();
                let evidence = evidence.clone();
                store::lock_session(tx, session_id).await?;
                let confirming = confirming(tx, session_id, number).await?;
                let mut applied = self
                    .apply_with(
                        tx,
                        session_id,
                        |state| evidence_event(state, number, evidence, confirming),
                        None,
                    )
                    .await?;
                if confirm && !confirming && outcome == ProviderOutcome::RequiresAction {
                    let confirmed = self
                        .apply_with(
                            tx,
                            session_id,
                            |state| {
                                matches!(
                                    attempt(state, number).ok(),
                                    Some(AttemptState::RequiresAction { .. })
                                )
                                .then(|| SessionEvent::Attempt {
                                    number,
                                    event: AttemptEvent::ConfirmApproval { reference },
                                })
                            },
                            None,
                        )
                        .await?;
                    applied.state = confirmed.state;
                    applied.recorded += confirmed.recorded;
                }
                resolve_operations(tx, session_id, number, outcome, &provider_ref).await?;
                Ok(applied)
            })
            .await?;
        if applied.recorded > 0 {
            self.dispatch(session_id).await;
        }
        Ok(applied.state)
    }

    /// Looks attempt `number`'s provider payment up. Returns the session as
    /// read before the call, and the evidence with the payment it is about,
    /// or `None` when the attempt has no provider payment or the provider no
    /// record of it.
    pub(crate) async fn look_up(
        &self,
        session_id: &str,
        number: u32,
        provider_ref: Option<&str>,
    ) -> laravel::Result<(SessionState, Option<(VerifiedEvidence, String)>)> {
        let (state, payment) = db::transaction(async |tx| {
            let state = store::find_session(tx, session_id)
                .await?
                .ok_or(CheckoutError::SessionNotFound)?;
            let payment = store::payment_operation(tx, session_id, number).await?;
            Ok((state, payment))
        })
        .await?;
        let Some(payment) = payment else {
            return Ok((state, None));
        };
        let Some(provider_ref) = provider_ref
            .map(str::to_owned)
            .or(payment.provider_op_ref.clone())
        else {
            return Ok((state, None));
        };
        let lookup = LookupRequest {
            expected: mode_and_expected(attempt(&state, number)?).1.clone(),
            provider_ref: provider_ref.clone(),
        };
        let evidence = self
            .provider(&payment.provider)?
            .lookup(&lookup)
            .await
            .map_err(provider_failed)?;
        Ok((state, evidence.map(|evidence| (evidence, provider_ref))))
    }

    /// Finds the attempt a webhook's provider payment belongs to and
    /// refreshes it. A payment no attempt knows is ignored. Like the return
    /// route, it confirms an attempt still waiting for approval, so a payer
    /// who approves at PayPal but never comes back still pays; whichever of
    /// the two arrives first confirms, once.
    pub(crate) async fn refresh_payment(
        &self,
        provider: &str,
        provider_ref: &str,
    ) -> laravel::Result<()> {
        let target = db::transaction(async |tx| {
            if let Some(row) = store::operation_by_ref(tx, provider, provider_ref).await? {
                return Ok(row.attempt().map(|number| (row.session_id, number)));
            }
            let Some((session_id, number)) = parse_reference(provider_ref) else {
                return Ok(None);
            };
            let payment = store::payment_operation(tx, session_id, number).await?;
            Ok(payment
                .filter(|row| row.provider == provider)
                .map(|row| (row.session_id, number)))
        })
        .await?;
        if let Some((session_id, number)) = target {
            self.refresh_attempt(&session_id, number, Some(provider_ref), true)
                .await?;
        }
        Ok(())
    }

    pub(crate) fn provider(&self, id: &str) -> laravel::Result<&dyn Provider> {
        self.providers
            .get(id)
            .ok_or_else(|| CheckoutError::UnknownProvider.into())
    }
}

/// Reruns `run` while it fails with [`CheckoutError::VersionConflict`], up
/// to [`CONFLICT_TRIES`] runs in all.
pub(crate) async fn retry_conflicts<T, R>(mut run: impl FnMut() -> R) -> laravel::Result<T>
where
    R: Future<Output = laravel::Result<T>>,
{
    let mut tries = 1;
    loop {
        match run().await {
            Err(error)
                if tries < CONFLICT_TRIES
                    && error.downcast_ref::<CheckoutError>()
                        == Some(&CheckoutError::VersionConflict) =>
            {
                tries += 1;
            }
            result => return result,
        }
    }
}

/// The attempt event provider evidence becomes, by the attempt's state.
///
/// While a confirm of the attempt is open (`confirming`), `Pending` and
/// `RequiresAction` evidence is ignored: it predates the confirm, and
/// applying it would move the attempt back to `RequiresAction` and let a
/// second return confirm again.
pub(crate) fn evidence_event(
    state: &SessionState,
    number: u32,
    evidence: VerifiedEvidence,
    confirming: bool,
) -> Option<SessionEvent> {
    let index = usize::try_from(number).ok()?.checked_sub(1)?;
    let charged = matches!(
        evidence.outcome,
        ProviderOutcome::Paid | ProviderOutcome::Authorized
    );
    let waiting = matches!(
        evidence.outcome,
        ProviderOutcome::Pending | ProviderOutcome::RequiresAction
    );
    if confirming && waiting {
        return None;
    }
    let event = match state.attempts.get(index)? {
        AttemptState::Pending { .. }
        | AttemptState::RequiresAction { .. }
        | AttemptState::Unknown { .. } => AttemptEvent::VerifiedOutcome(evidence),
        AttemptState::Authorized { .. } | AttemptState::Paid { .. } if charged => {
            AttemptEvent::VerifiedOutcome(evidence)
        }
        AttemptState::Failed { .. } | AttemptState::Cancelled { .. } if charged => {
            AttemptEvent::VerifiedLatePayment(evidence)
        }
        _ => return None,
    };
    Some(SessionEvent::Attempt { number, event })
}

/// Whether attempt `number` has a confirm that is not final. Call it with the
/// session locked, since confirms are only created under that lock.
pub(crate) async fn confirming(
    tx: &mut Transaction<'_>,
    session_id: &str,
    number: u32,
) -> laravel::Result<bool> {
    let open = store::open_operations(tx, session_id, number, OperationKind::Confirm).await?;
    Ok(!open.is_empty())
}

/// Settles attempt `number`'s ambiguous operations with what a lookup found:
/// the payment exists, a confirm finished when the outcome is final, and a
/// cancel took effect when the payment is cancelled.
pub(crate) async fn resolve_operations(
    tx: &mut Transaction<'_>,
    session_id: &str,
    number: u32,
    outcome: ProviderOutcome,
    provider_ref: &str,
) -> laravel::Result<()> {
    for row in store::attempt_operations(tx, session_id, number, OperationState::Unknown).await? {
        let (event, reference) = match row.kind()? {
            OperationKind::Payment | OperationKind::Authorization => {
                (OperationEvent::ReconcileSucceeded, Some(provider_ref))
            }
            OperationKind::Confirm => match outcome {
                ProviderOutcome::Paid | ProviderOutcome::Authorized => {
                    (OperationEvent::ReconcileSucceeded, None)
                }
                ProviderOutcome::Failed | ProviderOutcome::Cancelled => {
                    (OperationEvent::ReconcileFailed, None)
                }
                _ => continue,
            },
            OperationKind::CancelAttempt => match outcome {
                ProviderOutcome::Cancelled => (OperationEvent::ReconcileSucceeded, None),
                ProviderOutcome::Paid | ProviderOutcome::Authorized => {
                    (OperationEvent::ReconcileFailed, None)
                }
                _ => continue,
            },
            _ => continue,
        };
        let (next, _) = transition_operation(&OperationState::Unknown, event).map_err(refused)?;
        store::update_operation(tx, &row.id, next, reference, None).await?;
    }
    Ok(())
}

/// A provider compensation: the unique compensation row first, then the
/// operation. An existing compensation records nothing.
async fn compensate(
    tx: &mut Transaction<'_>,
    state: &SessionState,
    number: u32,
    kind: OperationKind,
    provider_tx_id: &str,
    request: OperationRequest,
) -> laravel::Result<Route> {
    let Some(payment) = store::payment_operation(tx, &state.id, number).await? else {
        return Ok(Route::Hook);
    };
    let id = store::new_operation_id();
    let first =
        store::insert_compensation(tx, &payment.provider, provider_tx_id, kind, &id, &state.id)
            .await?;
    if !first {
        return Ok(Route::Skip);
    }
    store::insert_operation(
        tx,
        &id,
        NewOperation {
            session_id: &state.id,
            attempt: Some(number),
            cancellation_id: None,
            kind,
            provider: &payment.provider,
            provider_tx_id: Some(provider_tx_id),
            request,
        },
    )
    .await?;
    Ok(Route::Operation(id))
}

/// The `void` operations of attempt `number` sent under claim `claim_id`,
/// oldest first.
pub(crate) async fn claim_voids(
    tx: &mut Transaction<'_>,
    session_id: &str,
    number: u32,
    claim_id: &str,
) -> laravel::Result<Vec<OperationRow>> {
    let voids =
        store::attempt_operations_of_kind(tx, session_id, number, OperationKind::Void).await?;
    Ok(voids
        .into_iter()
        .filter(|void| {
            matches!(&void.request, OperationRequest::Void { claim: Some(id), .. } if id == claim_id)
        })
        .collect())
}

/// A `void` of attempt `number`'s authorization under the session's
/// `Cancellation` claim `claim`, on the attempt's provider. The row gets a
/// fresh id, which is also the provider idempotency key, so a retry after a
/// failed void is a new request; the follow-up names `claim`.
async fn insert_cancellation_void(
    tx: &mut Transaction<'_>,
    state: &SessionState,
    number: u32,
    claim: &str,
    provider_tx_id: &str,
) -> laravel::Result<String> {
    let payment = store::payment_operation(tx, &state.id, number)
        .await?
        .ok_or_else(|| laravel::Error::msg("the attempt has no provider payment"))?;
    let currency = mode_and_expected(attempt(state, number)?)
        .1
        .amount
        .currency();
    let id = store::new_operation_id();
    store::insert_operation(
        tx,
        &id,
        NewOperation {
            session_id: &state.id,
            attempt: Some(number),
            cancellation_id: None,
            kind: OperationKind::Void,
            provider: &payment.provider,
            provider_tx_id: Some(provider_tx_id),
            request: OperationRequest::Void {
                provider_tx_id: provider_tx_id.to_owned(),
                currency,
                claim: Some(claim.to_owned()),
            },
        },
    )
    .await?;
    Ok(id)
}

/// A cancellation's refund against the paid attempt's provider, or the
/// hooks when the session was paid without one.
async fn obligation_route(
    tx: &mut Transaction<'_>,
    state: &SessionState,
    cancellation_id: &str,
) -> laravel::Result<Route> {
    let SessionStage::Paid { cancellations, .. } = &state.stage else {
        return Err(refused(TransitionError::InvalidTransition));
    };
    let amount = cancellations
        .get(cancellation_id)
        .map(|cancellation| match &cancellation.state {
            CancellationState::Recorded { obligations_total }
            | CancellationState::Applied {
                obligations_total, ..
            }
            | CancellationState::Settled {
                obligations_total, ..
            } => *obligations_total,
        })
        .ok_or_else(|| refused(TransitionError::InvalidTransition))?;
    Ok(
        match insert_refund(tx, state, cancellation_id, amount).await? {
            Some(id) => Route::Operation(id),
            None => Route::Hook,
        },
    )
}

/// A retried cancellation refund with its outbox row. Sessions paid without
/// a provider refuse, since their hooks refund by hand.
async fn queue_refund(
    tx: &mut Transaction<'_>,
    state: &SessionState,
    cancellation_id: &str,
    amount: Money,
) -> laravel::Result<()> {
    let id = insert_refund(tx, state, cancellation_id, amount)
        .await?
        .ok_or_else(|| refused(TransitionError::InvalidTransition))?;
    store::insert_effect(tx, &state.id, None, Some(&id)).await
}

/// A refund operation of `amount` for a cancellation, against the paid
/// attempt's provider transaction. `None` when the session was paid without
/// a provider or the requote asked for a refund by hand.
async fn insert_refund(
    tx: &mut Transaction<'_>,
    state: &SessionState,
    cancellation_id: &str,
    amount: Money,
) -> laravel::Result<Option<String>> {
    if state
        .requotes
        .get(cancellation_id)
        .is_some_and(|requote| requote.refund_by_hand)
    {
        return Ok(None);
    }
    let number = attempt_number(state.attempts.len())?;
    let Some(AttemptState::Paid {
        provider_tx_id: Some(provider_tx_id),
        ..
    }) = state.attempts.last()
    else {
        return Ok(None);
    };
    let Some(payment) = store::payment_operation(tx, &state.id, number).await? else {
        return Ok(None);
    };
    let id = store::new_operation_id();
    store::insert_operation(
        tx,
        &id,
        NewOperation {
            session_id: &state.id,
            attempt: Some(number),
            cancellation_id: Some(cancellation_id),
            kind: OperationKind::Refund,
            provider: &payment.provider,
            provider_tx_id: Some(provider_tx_id),
            request: OperationRequest::Refund {
                provider_tx_id: provider_tx_id.clone(),
                amount,
            },
        },
    )
    .await?;
    Ok(Some(id))
}

pub(crate) fn attempt(state: &SessionState, number: u32) -> laravel::Result<&AttemptState> {
    usize::try_from(number)
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|index| state.attempts.get(index))
        .ok_or_else(|| refused(TransitionError::InvalidTransition))
}

/// The number of the attempt a quoted session starts next.
fn next_attempt(state: &SessionState) -> laravel::Result<u32> {
    if !matches!(state.stage, SessionStage::Quoted { .. }) {
        return Err(refused(TransitionError::InvalidTransition));
    }
    attempt_number(state.attempts.len() + 1)
}

/// Whether the session's last attempt is `Authorized`.
fn authorized(state: &SessionState) -> bool {
    matches!(state.attempts.last(), Some(AttemptState::Authorized { .. }))
}

pub(crate) fn attempt_number(count: usize) -> laravel::Result<u32> {
    u32::try_from(count).map_err(|_| refused(TransitionError::InvalidTransition))
}

pub(crate) fn mode_and_expected(attempt: &AttemptState) -> (AttemptMode, &ExpectedPayment) {
    match attempt {
        AttemptState::Authorized { expected, .. } => (AttemptMode::Authorize, expected),
        AttemptState::Pending { mode, expected, .. }
        | AttemptState::RequiresAction { mode, expected }
        | AttemptState::Unknown { mode, expected }
        | AttemptState::Paid { mode, expected, .. }
        | AttemptState::Failed { mode, expected }
        | AttemptState::Cancelled { mode, expected } => (*mode, expected),
    }
}

/// Splits an attempt reference `{session_id}-{n}` at its last `-`.
fn parse_reference(reference: &str) -> Option<(&str, u32)> {
    let (session_id, number) = reference.rsplit_once('-')?;
    let number = number.parse::<u32>().ok().filter(|number| *number > 0)?;
    (!session_id.is_empty()).then_some((session_id, number))
}

/// The absolute return route URL for a session's payment.
fn return_url(provider: &str, session_id: &str) -> String {
    laravel::url::to(&format!(
        "/orderable/return/{}?session={}",
        encode(provider),
        encode(session_id)
    ))
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
pub(crate) fn encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_split_at_the_last_dash() {
        assert_eq!(parse_reference("checkout-17-2"), Some(("checkout-17", 2)));
        assert_eq!(parse_reference("pi_3Nx"), None);
        assert_eq!(parse_reference("checkout-0"), None);
        assert_eq!(parse_reference("-1"), None);
    }

    #[test]
    fn session_ids_are_percent_encoded() {
        assert_eq!(encode("checkout 17/ä"), "checkout%2017%2F%C3%A4");
    }

    #[laravel::test]
    async fn a_lost_version_check_reruns_then_reports() {
        let mut runs = 0;
        let result = retry_conflicts(|| {
            runs += 1;
            let result = if runs == 1 {
                Err(CheckoutError::VersionConflict.into())
            } else {
                Ok(runs)
            };
            async move { result }
        })
        .await;
        assert_eq!(result.ok(), Some(2));

        let mut runs = 0;
        let result: laravel::Result<()> = retry_conflicts(|| {
            runs += 1;
            async { Err(CheckoutError::VersionConflict.into()) }
        })
        .await;
        assert_eq!(runs, CONFLICT_TRIES);
        let error = result.expect_err("every run conflicts");
        assert_eq!(error.status(), 409);
        assert_eq!(
            error.downcast_ref::<CheckoutError>(),
            Some(&CheckoutError::VersionConflict)
        );
    }
}
