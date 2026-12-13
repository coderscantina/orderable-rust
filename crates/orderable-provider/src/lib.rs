//! The payment provider trait for `orderable` adapters.
//!
//! An adapter (`orderable-stripe`, `orderable-paypal`, `orderable-mpay24`)
//! implements [`Provider`] and turns provider API responses into the pure
//! [`orderable::lifecycle`] events. The contract lives in
//! `docs/contracts/providers.md`; its two rules that matter most:
//!
//! - [`VerifiedEvidence`] comes only from a provider API response the adapter
//!   fetched itself, never from webhook or return-URL fields.
//! - A request that was sent but whose outcome is unknown is
//!   [`ProviderError::Ambiguous`], never a failure.
//!
//! ```
//! use orderable::lifecycle::OperationEvent;
//! use orderable_provider::{OperationOutcome, ProviderError};
//!
//! assert_eq!(OperationOutcome::Pending.send_event(), OperationEvent::ProviderAccepted);
//! assert_eq!(ProviderError::Ambiguous.send_event(), Some(OperationEvent::TimeoutOrAmbiguous));
//! assert_eq!(ProviderError::NotSent.send_event(), Some(OperationEvent::NotSent));
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod http;

use std::fmt;
use std::future::Future;
use std::pin::Pin;

pub use orderable::lifecycle::{
    AttemptMode, ExpectedPayment, OperationEvent, OperationKind, VerifiedEvidence,
};
pub use orderable::{Currency, Money};

/// A boxed, sendable future, so [`Provider`] works as `dyn Provider`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One payment provider. Every method does network I/O and returns a boxed
/// future.
///
/// ```
/// use orderable_provider::Provider;
///
/// fn accepts_any(_providers: &[Box<dyn Provider>]) {}
/// accepts_any(&[]);
/// ```
pub trait Provider: Send + Sync {
    /// Short stable id, for example `"stripe"`.
    fn id(&self) -> &str;

    /// Creates a card form the page embeds before the attempt starts, for
    /// providers that collect card details in their own iframe. The form's
    /// [`PaymentToken`] stays on the server and goes to
    /// [`start`](Provider::start) in [`StartRequest::payment_token`].
    /// Defaults to `Ok(None)`: the provider has no form and `start` works
    /// without a token.
    ///
    /// ```
    /// use orderable_provider::{BoxFuture, PaymentForm, PaymentFormRequest, PaymentToken, ProviderError};
    ///
    /// // Inside `impl Provider for Tokenizer`:
    /// fn payment_form<'a>(
    ///     request: &'a PaymentFormRequest,
    /// ) -> BoxFuture<'a, Result<Option<PaymentForm>, ProviderError>> {
    ///     Box::pin(async move {
    ///         Ok(Some(PaymentForm {
    ///             url: format!("https://pay.test/form/{}", request.reference),
    ///             token: PaymentToken("tok_1".into()),
    ///         }))
    ///     })
    /// }
    /// ```
    fn payment_form<'a>(
        &'a self,
        request: &'a PaymentFormRequest,
    ) -> BoxFuture<'a, Result<Option<PaymentForm>, ProviderError>> {
        let _ = request;
        Box::pin(async { Ok(None) })
    }

    /// Opens a wallet payment (Apple Pay, Google Pay) the page runs with the
    /// provider's own script, for providers whose wallets work like a card
    /// form: the page initializes the script with
    /// [`WalletSession::client_key`], the customer authorizes in the wallet,
    /// and [`start`](Provider::start) pays with
    /// [`WalletSession::token`] in [`StartRequest::payment_token`]. Defaults
    /// to `Ok(None)`: the provider has no such wallet step.
    ///
    /// ```
    /// use orderable_provider::{BoxFuture, PaymentToken, ProviderError, WalletRequest, WalletSession};
    ///
    /// // Inside `impl Provider for WalletProvider`:
    /// fn wallet_session<'a>(
    ///     request: &'a WalletRequest,
    /// ) -> BoxFuture<'a, Result<Option<WalletSession>, ProviderError>> {
    ///     Box::pin(async move {
    ///         Ok(Some(WalletSession {
    ///             client_key: format!("key-{}", request.reference),
    ///             token: PaymentToken("tok_1".into()),
    ///         }))
    ///     })
    /// }
    /// ```
    fn wallet_session<'a>(
        &'a self,
        request: &'a WalletRequest,
    ) -> BoxFuture<'a, Result<Option<WalletSession>, ProviderError>> {
        let _ = request;
        Box::pin(async { Ok(None) })
    }

    /// Creates the provider payment for an attempt.
    fn start<'a>(
        &'a self,
        request: &'a StartRequest,
    ) -> BoxFuture<'a, Result<Started, ProviderError>>;

    /// Confirms a payment after the customer approved it and returns the
    /// fetched evidence.
    fn confirm<'a>(
        &'a self,
        request: &'a ConfirmRequest,
    ) -> BoxFuture<'a, Result<VerifiedEvidence, ProviderError>>;

    /// Captures authorized funds.
    fn capture<'a>(
        &'a self,
        request: &'a CaptureRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>>;

    /// Voids an authorization.
    fn void<'a>(
        &'a self,
        request: &'a VoidRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>>;

    /// Refunds captured funds.
    fn refund<'a>(
        &'a self,
        request: &'a RefundRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>>;

    /// Makes a started, unpaid payment unpayable, so an abandoned attempt
    /// can end. After `Ok`, a lookup reports the payment cancelled, or the
    /// provider guarantees no money can move without the consumer's own
    /// [`confirm`](Provider::confirm) call. Providers where a late payment
    /// stays possible say so in their docs, and the consumer relies on
    /// late-payment compensation.
    fn cancel_start<'a>(
        &'a self,
        request: &'a CancelStartRequest,
    ) -> BoxFuture<'a, Result<(), ProviderError>>;

    /// Fetches the payment and builds evidence from the provider's answer.
    /// `Ok(None)` means the provider has no record yet, which is never
    /// failure evidence.
    fn lookup<'a>(
        &'a self,
        request: &'a LookupRequest,
    ) -> BoxFuture<'a, Result<Option<VerifiedEvidence>, ProviderError>>;

    /// Fetches the state of a capture, void or refund. `Ok(None)` means no
    /// record yet.
    fn lookup_operation<'a>(
        &'a self,
        request: &'a OperationLookup,
    ) -> BoxFuture<'a, Result<Option<OperationResult>, ProviderError>>;

    /// Authenticates a webhook where the provider signs them and returns
    /// the payment to look up. Never returns evidence. `Ok(None)` means the
    /// webhook is authentic but not about a payment or payment operation
    /// (a customer or dispute event, say); answer 2xx and ignore it.
    fn verify_webhook<'a>(
        &'a self,
        webhook: &'a Webhook,
    ) -> BoxFuture<'a, Result<Option<WebhookRef>, ProviderError>>;
}

/// Starts a provider payment for an attempt in `Immediate` or `Authorize`
/// mode.
///
/// ```
/// use orderable_provider::{AttemptMode, Currency, ExpectedPayment, Money, StartRequest};
///
/// let request = StartRequest {
///     mode: AttemptMode::Immediate,
///     expected: ExpectedPayment {
///         amount: Money::new(10_000, Currency::new("EUR", 2)?),
///         account: "acct_1".into(),
///         reference: "order-17".into(),
///     },
///     idempotency_key: "attempt-1".into(),
///     return_url: "https://shop.test/return".into(),
///     cancel_url: "https://shop.test/cancel".into(),
///     description: None,
///     payment_token: None,
/// };
/// assert_eq!(request.mode, AttemptMode::Immediate);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRequest {
    /// `Immediate` or `Authorize`.
    pub mode: AttemptMode,
    /// What the provider must collect.
    pub expected: ExpectedPayment,
    /// The consumer's key for this start, sent to the provider when it
    /// supports idempotency.
    pub idempotency_key: String,
    /// Where the provider sends the customer after approval.
    pub return_url: String,
    /// Where the provider sends the customer after cancelling.
    pub cancel_url: String,
    /// Text shown to the customer, if the provider shows one.
    pub description: Option<String>,
    /// The token of the [`PaymentForm`] the customer filled in for this
    /// attempt, if any. A provider pays with it instead of opening its
    /// payment page.
    pub payment_token: Option<PaymentToken>,
}

/// Asks for a card form for the next attempt.
///
/// ```
/// use orderable_provider::PaymentFormRequest;
///
/// let request = PaymentFormRequest { reference: "checkout-17-1".into(), language: Some("de".into()) };
/// assert_eq!(request.reference, "checkout-17-1");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentFormRequest {
    /// The reference the attempt will expect, `{session_id}-{n}`.
    pub reference: String,
    /// The form's language as an ISO 639-1 code, such as `"de"`. `None`
    /// leaves it to the provider.
    pub language: Option<String>,
}

/// A card form the page shows in an iframe. `Debug` hides the token.
///
/// ```
/// use orderable_provider::{PaymentForm, PaymentToken};
///
/// let form = PaymentForm { url: "https://pay.test/form/1".into(), token: PaymentToken("tok_1".into()) };
/// assert!(!format!("{form:?}").contains("tok_1"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentForm {
    /// The page to embed.
    pub url: String,
    /// What [`Provider::start`] pays with once the customer filled in the
    /// form. Keep it on the server; the browser never needs it.
    pub token: PaymentToken,
}

/// The provider's token for a filled-in [`PaymentForm`]. `Debug` prints
/// `PaymentToken(<redacted>)`.
///
/// ```
/// use orderable_provider::PaymentToken;
///
/// let token = PaymentToken("tok_1".into());
/// assert_eq!(token.0, "tok_1");
/// assert_eq!(format!("{token:?}"), "PaymentToken(<redacted>)");
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct PaymentToken(pub String);

impl fmt::Debug for PaymentToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PaymentToken(<redacted>)")
    }
}

/// A wallet a page shows as its own button.
///
/// ```
/// use orderable_provider::Wallet;
///
/// assert_ne!(Wallet::ApplePay, Wallet::GooglePay);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Wallet {
    /// Apple Pay.
    ApplePay,
    /// Google Pay.
    GooglePay,
}

/// Asks for a wallet payment for the next attempt.
///
/// ```
/// use orderable_provider::{Currency, Money, Wallet, WalletRequest};
///
/// let request = WalletRequest {
///     wallet: Wallet::ApplePay,
///     reference: "checkout-17-1".into(),
///     amount: Money::new(4_500, Currency::new("EUR", 2)?),
///     domain: Some("https://shop.example".into()),
///     language: Some("de".into()),
/// };
/// assert_eq!(request.wallet, Wallet::ApplePay);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalletRequest {
    /// Which wallet.
    pub wallet: Wallet,
    /// The reference the attempt will expect, `{session_id}-{n}`.
    pub reference: String,
    /// What the wallet sheet shows and the attempt must collect.
    pub amount: Money,
    /// The shop's web origin, such as `https://shop.example`, for wallets
    /// that validate the merchant per domain (Apple Pay). `None` leaves it
    /// to the provider.
    pub domain: Option<String>,
    /// The wallet's language as an ISO 639-1 code. `None` leaves it to the
    /// provider.
    pub language: Option<String>,
}

/// A wallet payment the page runs. `Debug` hides the token.
///
/// ```
/// use orderable_provider::{PaymentToken, WalletSession};
///
/// let session = WalletSession { client_key: "key_1".into(), token: PaymentToken("tok_1".into()) };
/// assert!(!format!("{session:?}").contains("tok_1"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalletSession {
    /// What the page initializes the provider's wallet script with. It is
    /// tied to this payment and safe to hand to the browser.
    pub client_key: String,
    /// What [`Provider::start`] pays with once the customer authorized in
    /// the wallet. Keep it on the server.
    pub token: PaymentToken,
}

/// The provider payment a start created.
///
/// ```
/// use orderable_provider::{NextAction, Started};
///
/// let started = Started { provider_ref: "pi_1".into(), next: NextAction::None, evidence: None };
/// assert_eq!(started.next, NextAction::None);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    /// The provider's payment object id.
    pub provider_ref: String,
    /// What the customer must do next.
    pub next: NextAction,
    /// Evidence, when the provider's API response already settles the
    /// outcome.
    pub evidence: Option<VerifiedEvidence>,
}

/// What the customer must do after a start.
///
/// ```
/// use orderable_provider::NextAction;
///
/// let next = NextAction::Redirect { url: "https://pay.test/approve".into() };
/// assert!(matches!(next, NextAction::Redirect { .. }));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextAction {
    /// Nothing; wait for the outcome.
    None,
    /// Send the customer to `url`.
    Redirect {
        /// Provider approval page.
        url: String,
    },
}

/// Confirms a payment the customer approved.
///
/// ```
/// use orderable_provider::{ConfirmRequest, Currency, ExpectedPayment, Money};
///
/// let request = ConfirmRequest {
///     expected: ExpectedPayment { amount: Money::new(100, Currency::new("EUR", 2)?), account: "a".into(), reference: "r".into() },
///     provider_ref: "order_1".into(),
///     idempotency_key: "op_1".into(),
/// };
/// assert_eq!(request.provider_ref, "order_1");
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmRequest {
    /// What the provider must have collected.
    pub expected: ExpectedPayment,
    /// The provider payment from [`Started`].
    pub provider_ref: String,
    /// The confirm operation id.
    pub idempotency_key: String,
}

/// Cancels a started payment nobody paid.
///
/// ```
/// use orderable_provider::CancelStartRequest;
///
/// let request = CancelStartRequest { provider_ref: "pi_1".into(), idempotency_key: "op_9".into() };
/// assert_eq!(request.provider_ref, "pi_1");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelStartRequest {
    /// The provider payment from [`Started`].
    pub provider_ref: String,
    /// The cancel operation id.
    pub idempotency_key: String,
}

/// Captures authorized funds.
///
/// ```
/// use orderable_provider::{CaptureRequest, Currency, Money};
///
/// let request = CaptureRequest { provider_tx_id: "auth_1".into(), amount: Money::new(500, Currency::new("EUR", 2)?), idempotency_key: "op_2".into() };
/// assert_eq!(request.amount.minor(), 500);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRequest {
    /// The authorizing transaction.
    pub provider_tx_id: String,
    /// Amount to capture, at most the authorized amount.
    pub amount: Money,
    /// The capture operation id.
    pub idempotency_key: String,
}

/// Voids an authorization.
///
/// ```
/// use orderable_provider::VoidRequest;
///
/// let request = VoidRequest { provider_tx_id: "auth_1".into(), idempotency_key: "op_3".into() };
/// assert_eq!(request.idempotency_key, "op_3");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoidRequest {
    /// The authorizing transaction.
    pub provider_tx_id: String,
    /// The void operation id.
    pub idempotency_key: String,
}

/// Refunds captured funds.
///
/// ```
/// use orderable_provider::{Currency, Money, RefundRequest};
///
/// let request = RefundRequest { provider_tx_id: "tx_1".into(), amount: Money::new(250, Currency::new("EUR", 2)?), idempotency_key: "op_4".into() };
/// assert_eq!(request.amount.minor(), 250);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundRequest {
    /// The paying or captured transaction. For `Authorize` payments it may
    /// be the authorization id; the adapter resolves the capture.
    pub provider_tx_id: String,
    /// Amount to refund.
    pub amount: Money,
    /// The refund operation id.
    pub idempotency_key: String,
}

/// What the provider answered for a capture, void or refund.
///
/// ```
/// use orderable_provider::{OperationOutcome, OperationResult};
///
/// let result = OperationResult { outcome: OperationOutcome::Succeeded, provider_op_ref: Some("re_1".into()), amount: None };
/// assert_eq!(result.outcome, OperationOutcome::Succeeded);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationResult {
    /// The outcome.
    pub outcome: OperationOutcome,
    /// The provider's id for the operation, when it has one.
    pub provider_op_ref: Option<String>,
    /// The amount the provider reports for the operation, when it reports
    /// one.
    pub amount: Option<Money>,
}

/// The outcome of a provider operation.
///
/// ```
/// use orderable::lifecycle::OperationEvent;
/// use orderable_provider::OperationOutcome;
///
/// assert_eq!(OperationOutcome::Failed.reconcile_event(), Some(OperationEvent::ReconcileFailed));
/// assert_eq!(OperationOutcome::Pending.reconcile_event(), None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OperationOutcome {
    /// Done.
    Succeeded,
    /// Accepted, outcome follows later.
    Pending,
    /// Definitely refused.
    Failed,
}

impl OperationOutcome {
    /// The `Operation` event for an answer to the send itself.
    pub fn send_event(self) -> OperationEvent {
        match self {
            Self::Succeeded => OperationEvent::ProviderSucceeded,
            Self::Pending => OperationEvent::ProviderAccepted,
            Self::Failed => OperationEvent::ProviderFailed,
        }
    }

    /// The `Operation` event for an answer to a lookup, or `None` while the
    /// operation is still pending.
    pub fn reconcile_event(self) -> Option<OperationEvent> {
        match self {
            Self::Succeeded => Some(OperationEvent::ReconcileSucceeded),
            Self::Pending => None,
            Self::Failed => Some(OperationEvent::ReconcileFailed),
        }
    }
}

/// Looks up a provider payment.
///
/// ```
/// use orderable_provider::{Currency, ExpectedPayment, LookupRequest, Money};
///
/// let request = LookupRequest {
///     expected: ExpectedPayment { amount: Money::new(100, Currency::new("EUR", 2)?), account: "a".into(), reference: "r".into() },
///     provider_ref: "pi_1".into(),
/// };
/// assert_eq!(request.provider_ref, "pi_1");
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupRequest {
    /// What the attempt expects; the adapter uses its currency to read
    /// provider amounts.
    pub expected: ExpectedPayment,
    /// The provider payment.
    pub provider_ref: String,
}

/// Looks up a capture, void or refund.
///
/// ```
/// use orderable_provider::{Currency, OperationKind, OperationLookup};
///
/// let lookup = OperationLookup {
///     kind: OperationKind::Refund,
///     provider_tx_id: "tx_1".into(),
///     idempotency_key: "op_4".into(),
///     provider_op_ref: None,
///     currency: Currency::new("EUR", 2)?,
/// };
/// assert_eq!(lookup.kind, OperationKind::Refund);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationLookup {
    /// `Capture`, `Void` or `Refund`.
    pub kind: OperationKind,
    /// The payment or authorization the operation acted on.
    pub provider_tx_id: String,
    /// The operation id sent as idempotency key.
    pub idempotency_key: String,
    /// The provider's id for the operation, if the send returned one.
    pub provider_op_ref: Option<String>,
    /// The operation's currency, which the adapter uses to read the
    /// provider's amount.
    pub currency: Currency,
}

/// An incoming webhook, as raw as the HTTP layer can give it.
///
/// `Debug` redacts sensitive headers like
/// [`HttpRequest`](http::HttpRequest), prints the body as `body_len` and the
/// query as its keys without values.
///
/// ```
/// use orderable_provider::Webhook;
///
/// let webhook = Webhook {
///     headers: vec![("stripe-signature".into(), "t=1,v1=ab".into())],
///     body: br#"{"card":"4242"}"#.to_vec(),
///     query: "TID=order-17&token=s3cret".into(),
///     remote_addr: None,
/// };
/// assert_eq!(webhook.header("Stripe-Signature"), Some("t=1,v1=ab"));
///
/// let shown = format!("{webhook:?}");
/// assert!(shown.contains(r#"query_keys: ["TID", "token"]"#));
/// for secret in ["v1=ab", "4242", "order-17", "s3cret"] {
///     assert!(!shown.contains(secret));
/// }
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Webhook {
    /// Header names and values.
    pub headers: Vec<(String, String)>,
    /// The exact body bytes, which signatures cover.
    pub body: Vec<u8>,
    /// The raw query string without the leading `?`, empty when there is
    /// none. Some providers (mPAY24) deliver their data there.
    pub query: String,
    /// The peer address of the request, when the HTTP layer knows it.
    pub remote_addr: Option<std::net::IpAddr>,
}

impl fmt::Debug for Webhook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let query_keys: Vec<&str> = self
            .query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| pair.split_once('=').map_or(pair, |(key, _)| key))
            .collect();
        f.debug_struct("Webhook")
            .field("headers", &http::redacted(&self.headers))
            .field("body_len", &self.body.len())
            .field("query_keys", &query_keys)
            .field("remote_addr", &self.remote_addr)
            .finish()
    }
}

impl Webhook {
    /// The first header named `name`, ignoring ASCII case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// The payment an authenticated webhook is about. Look it up to get
/// evidence.
///
/// ```
/// use orderable_provider::WebhookRef;
///
/// let reference = WebhookRef { provider_ref: "pi_1".into() };
/// assert_eq!(reference.provider_ref, "pi_1");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookRef {
    /// The provider payment to look up.
    pub provider_ref: String,
}

/// Why a provider call did not give an answer.
///
/// ```
/// use orderable_provider::ProviderError;
///
/// assert_eq!(ProviderError::Ambiguous.to_string(), "provider outcome unknown");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProviderError {
    /// The request never left; retry with the same idempotency key.
    NotSent,
    /// The request was sent and the outcome is unknown. Reconcile with a
    /// lookup, never treat it as a failure.
    Ambiguous,
    /// The provider definitely refused.
    Declined {
        /// The provider's reason code.
        code: String,
    },
    /// The request breaks the adapter's or provider's rules.
    InvalidRequest,
    /// The provider rejected the credentials.
    Unauthorized,
    /// A webhook signature is missing, wrong or stale, or its body does not
    /// parse.
    InvalidWebhook,
    /// The provider's answer does not belong to the request: another
    /// reference, account or currency, or an amount the currency can't hold.
    Mismatch,
}

impl ProviderError {
    /// The `Operation` event for a failed send: `NotSent` puts the operation
    /// back in the queue, `Ambiguous` makes it unknown, `Declined` fails it.
    /// `None` when the error says nothing about the outcome.
    pub fn send_event(&self) -> Option<OperationEvent> {
        match self {
            Self::Ambiguous => Some(OperationEvent::TimeoutOrAmbiguous),
            Self::Declined { .. } => Some(OperationEvent::ProviderFailed),
            Self::NotSent => Some(OperationEvent::NotSent),
            Self::InvalidRequest | Self::Unauthorized | Self::InvalidWebhook | Self::Mismatch => {
                None
            }
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSent => f.write_str("provider request not sent"),
            Self::Ambiguous => f.write_str("provider outcome unknown"),
            Self::Declined { code } => write!(f, "provider declined: {code}"),
            Self::InvalidRequest => f.write_str("invalid provider request"),
            Self::Unauthorized => f.write_str("provider credentials rejected"),
            Self::InvalidWebhook => f.write_str("invalid webhook"),
            Self::Mismatch => f.write_str("provider response does not match the request"),
        }
    }
}

impl std::error::Error for ProviderError {}
