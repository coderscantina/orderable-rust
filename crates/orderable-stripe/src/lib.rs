//! Stripe adapter for `orderable`: PaymentIntents behind the
//! [`orderable_provider::Provider`] trait.
//!
//! [`Stripe`] creates a PaymentIntent per attempt (automatic capture for
//! `Immediate`, manual capture for `Authorize`), keeps the order reference in
//! its metadata and builds [`VerifiedEvidence`] only from PaymentIntents it
//! fetched or changed itself. Webhooks are checked against their
//! `Stripe-Signature` and only name the PaymentIntent to look up.
//!
//! The browser collects the payment method with Stripe.js and the
//! PaymentIntent's client secret, which [`Stripe::client_secret`] returns.
//!
//! ```
//! use orderable_provider::{BoxFuture, Provider, ProviderError};
//! use orderable_provider::http::{HttpClient, HttpRequest, HttpResponse};
//! use orderable_stripe::{Stripe, StripeConfig};
//!
//! struct Offline;
//! impl HttpClient for Offline {
//!     fn send<'a>(&'a self, _: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, ProviderError>> {
//!         Box::pin(async { Err(ProviderError::NotSent) })
//!     }
//! }
//!
//! let config = StripeConfig {
//!     secret_key: "sk_test_123".into(),
//!     webhook_secret: "whsec_123".into(),
//!     account: "acct_123".into(),
//! };
//! let providers: Vec<Box<dyn Provider>> = vec![Box::new(Stripe::new(config, Offline))];
//! assert_eq!(providers[0].id(), "stripe");
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod amount;
mod webhook;
mod wire;

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use orderable::lifecycle::ProviderOutcome;
use orderable_provider::http::{HttpClient, HttpRequest, Method};
use orderable_provider::{
    AttemptMode, BoxFuture, CancelStartRequest, CaptureRequest, ConfirmRequest, ExpectedPayment,
    LookupRequest, NextAction, OperationKind, OperationLookup, OperationOutcome, OperationResult,
    Provider, ProviderError, RefundRequest, StartRequest, Started, VerifiedEvidence, VoidRequest,
    Webhook, WebhookRef,
};
use serde::de::DeserializeOwned;

use crate::amount::{from_stripe, stripe_currency, to_stripe};
use crate::wire::{
    Form, IntentStatus, OPERATION_KEY, PaymentIntent, PaymentMethodConfigurations, REFERENCE_KEY,
    Refund, RefundList, RefundStatus, object_id, status_error,
};

/// The Stripe API version every request pins in `Stripe-Version`, so
/// response shapes don't follow the account's dashboard default.
///
/// ```
/// assert!(orderable_stripe::STRIPE_VERSION.starts_with("2026-"));
/// ```
pub const STRIPE_VERSION: &str = "2026-11-18.endive";

const API_BASE: &str = "https://api.stripe.com/v1";

/// Credentials and identity for one Stripe account. `Debug` hides both
/// secrets.
///
/// ```
/// use orderable_stripe::StripeConfig;
///
/// let config = StripeConfig {
///     secret_key: "sk_test_123".into(),
///     webhook_secret: "whsec_123".into(),
///     account: "acct_123".into(),
/// };
/// let debug = format!("{config:?}");
/// assert!(!debug.contains("sk_test_123") && !debug.contains("whsec_123"));
/// assert!(debug.contains("acct_123"));
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct StripeConfig {
    /// Secret or restricted API key (`sk_...` or `rk_...`). Its `live` or
    /// `test` prefix decides which `livemode` responses must report.
    pub secret_key: String,
    /// Signing secret of the webhook endpoint (`whsec_...`).
    pub webhook_secret: String,
    /// The merchant account this adapter speaks for, usually the Stripe
    /// account id. It must equal `ExpectedPayment::account` and becomes
    /// `VerifiedEvidence::account`.
    pub account: String,
}

impl fmt::Debug for StripeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StripeConfig")
            .field("secret_key", &"<redacted>")
            .field("webhook_secret", &"<redacted>")
            .field("account", &self.account)
            .finish()
    }
}

/// Stripe PaymentIntents over any [`HttpClient`]. Use
/// `orderable_provider::http::ReqwestClient` (default `reqwest` feature) in
/// production and a fake transport in tests.
///
/// ```
/// use orderable_provider::{BoxFuture, Provider, ProviderError};
/// use orderable_provider::http::{HttpClient, HttpRequest, HttpResponse};
/// use orderable_stripe::{Stripe, StripeConfig};
///
/// struct Offline;
/// impl HttpClient for Offline {
///     fn send<'a>(&'a self, _: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, ProviderError>> {
///         Box::pin(async { Err(ProviderError::NotSent) })
///     }
/// }
///
/// let config = StripeConfig { secret_key: "sk_test_1".into(), webhook_secret: "whsec_1".into(), account: "acct_1".into() };
/// let stripe = Stripe::new(config, Offline);
/// assert_eq!(stripe.id(), "stripe");
/// ```
pub struct Stripe<C> {
    config: StripeConfig,
    client: C,
    livemode: bool,
    excluded: Vec<String>,
}

impl<C: HttpClient> Stripe<C> {
    /// An adapter for the account in `config`, sending through `client`.
    pub fn new(config: StripeConfig, client: C) -> Self {
        let livemode = ["sk_live_", "rk_live_"]
            .iter()
            .any(|prefix| config.secret_key.starts_with(prefix));
        Self {
            config,
            client,
            livemode,
            excluded: Vec::new(),
        }
    }

    /// Leaves these payment method types out of every PaymentIntent `start`
    /// creates, sent as `excluded_payment_method_types[]`. The intent still
    /// offers the account's other enabled methods, which the dashboard
    /// manages; Stripe dropped `payment_method_types` in API version
    /// `2026-09-30`. Stripe refuses to exclude the wallets `apple_pay`,
    /// `google_pay` and `link`: they ride on `card`, so hide them in
    /// Stripe.js (`wallets` on the Payment Element) or exclude `card`.
    ///
    /// ```
    /// use orderable_provider::{BoxFuture, ProviderError};
    /// use orderable_provider::http::{HttpClient, HttpRequest, HttpResponse};
    /// use orderable_stripe::{Stripe, StripeConfig};
    ///
    /// struct Offline;
    /// impl HttpClient for Offline {
    ///     fn send<'a>(&'a self, _: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, ProviderError>> {
    ///         Box::pin(async { Err(ProviderError::NotSent) })
    ///     }
    /// }
    ///
    /// let config = StripeConfig { secret_key: "sk_test_1".into(), webhook_secret: "whsec_1".into(), account: "acct_1".into() };
    /// let card_only = Stripe::new(config, Offline).excluding(["paypal", "klarna"]);
    /// # let _ = card_only;
    /// ```
    #[must_use]
    pub fn excluding<I, S>(mut self, types: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.excluded = types.into_iter().map(Into::into).collect();
        self
    }

    /// The payment method types the account's default payment method
    /// configuration turns on, such as `card`, `paypal` or `apple_pay`: what
    /// a PaymentIntent offers before [`excluding`](Self::excluding). Use it
    /// to exclude everything but the methods you offer.
    ///
    /// ```
    /// use orderable_provider::ProviderError;
    /// use orderable_provider::http::HttpClient;
    /// use orderable_stripe::Stripe;
    ///
    /// async fn card_only<C: HttpClient>(stripe: Stripe<C>) -> Result<Stripe<C>, ProviderError> {
    ///     let others: Vec<String> = stripe
    ///         .enabled_payment_method_types()
    ///         .await?
    ///         .into_iter()
    ///         .filter(|kind| !matches!(kind.as_str(), "card" | "apple_pay" | "google_pay" | "link"))
    ///         .collect();
    ///     Ok(stripe.excluding(others))
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Any [`ProviderError`] from the fetch; [`ProviderError::Ambiguous`]
    /// when the account has no default configuration in the first page.
    pub async fn enabled_payment_method_types(&self) -> Result<Vec<String>, ProviderError> {
        let list: PaymentMethodConfigurations = self
            .send(self.request(
                Method::Get,
                "/payment_method_configurations?limit=100",
                None,
            ))
            .await?;
        let default = list
            .data
            .into_iter()
            .find(|configuration| configuration.is_default)
            .ok_or(ProviderError::Ambiguous)?;
        Ok(default.enabled_types())
    }

    /// Fetches the client secret of a PaymentIntent, for Stripe.js to
    /// collect and confirm the payment method in the browser. Call it after
    /// `start` and again whenever the payment page reloads.
    ///
    /// ```
    /// use orderable_provider::ProviderError;
    /// use orderable_provider::http::HttpClient;
    /// use orderable_stripe::Stripe;
    ///
    /// async fn payment_page<C: HttpClient>(stripe: &Stripe<C>, provider_ref: &str) -> Result<String, ProviderError> {
    ///     stripe.client_secret(provider_ref).await
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Any [`ProviderError`] from the fetch; [`ProviderError::Mismatch`] when
    /// the PaymentIntent belongs to the other mode or has no client secret.
    pub async fn client_secret(&self, provider_ref: &str) -> Result<String, ProviderError> {
        let intent = self.get_intent(provider_ref).await?;
        if intent.livemode != self.livemode || intent.id != provider_ref {
            return Err(ProviderError::Mismatch);
        }
        intent.client_secret.ok_or(ProviderError::Mismatch)
    }

    /// Verifies a webhook against a given clock, in Unix seconds. The
    /// [`Provider::verify_webhook`] implementation calls this with the
    /// system clock. A signature more than 300 seconds from `now_unix_secs`
    /// is stale.
    ///
    /// ```
    /// use orderable_provider::{BoxFuture, ProviderError, Webhook};
    /// use orderable_provider::http::{HttpClient, HttpRequest, HttpResponse};
    /// use orderable_stripe::{Stripe, StripeConfig};
    ///
    /// struct Offline;
    /// impl HttpClient for Offline {
    ///     fn send<'a>(&'a self, _: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, ProviderError>> {
    ///         Box::pin(async { Err(ProviderError::NotSent) })
    ///     }
    /// }
    ///
    /// let config = StripeConfig { secret_key: "sk_test_1".into(), webhook_secret: "whsec_1".into(), account: "acct_1".into() };
    /// let stripe = Stripe::new(config, Offline);
    /// let unsigned = Webhook { headers: vec![], body: b"{}".to_vec(), query: String::new(), remote_addr: None };
    /// assert_eq!(stripe.verify_webhook_at(&unsigned, 1_700_000_000), Err(ProviderError::InvalidWebhook));
    /// ```
    ///
    /// # Errors
    ///
    /// [`ProviderError::InvalidWebhook`] when the signature is missing, wrong
    /// or stale, or the body does not parse. A signed event whose object is
    /// not a PaymentIntent, or a charge or refund with a PaymentIntent, gives
    /// `Ok(None)`.
    pub fn verify_webhook_at(
        &self,
        webhook: &Webhook,
        now_unix_secs: u64,
    ) -> Result<Option<WebhookRef>, ProviderError> {
        webhook::verify(webhook, &self.config.webhook_secret, now_unix_secs)
    }

    fn request(&self, method: Method, path: &str, idempotency_key: Option<&str>) -> HttpRequest {
        let mut request = HttpRequest::new(method, format!("{API_BASE}{path}"))
            .header(
                "Authorization",
                format!("Bearer {}", self.config.secret_key),
            )
            .header("Stripe-Version", STRIPE_VERSION);
        if let Some(key) = idempotency_key {
            request = request.header("Idempotency-Key", key);
        }
        request
    }

    async fn send<T: DeserializeOwned>(&self, request: HttpRequest) -> Result<T, ProviderError> {
        let response = self.client.send(request).await?;
        if !response.is_success() {
            return Err(status_error(response.status, &response.body));
        }
        // Stripe answered 2xx, so it acted; a body we can't read hides how.
        serde_json::from_slice(&response.body).map_err(|_| ProviderError::Ambiguous)
    }

    async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        idempotency_key: &str,
        form: Form,
    ) -> Result<T, ProviderError> {
        let key = idempotency_key_of(idempotency_key)?;
        let request = self
            .request(Method::Post, path, Some(key))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form.encode());
        self.send(request).await
    }

    async fn get_intent(&self, id: &str) -> Result<PaymentIntent, ProviderError> {
        let path = format!("/payment_intents/{}", object_id(id)?);
        self.send(self.request(Method::Get, &path, None)).await
    }

    fn check_account(&self, expected: &ExpectedPayment) -> Result<(), ProviderError> {
        if expected.account == self.config.account {
            Ok(())
        } else {
            Err(ProviderError::InvalidRequest)
        }
    }

    /// Evidence from a PaymentIntent this adapter fetched or changed.
    fn evidence(
        &self,
        intent: &PaymentIntent,
        expected: &ExpectedPayment,
    ) -> Result<VerifiedEvidence, ProviderError> {
        if intent.livemode != self.livemode
            || intent.metadata.get(REFERENCE_KEY) != Some(&expected.reference)
        {
            return Err(ProviderError::Mismatch);
        }
        let amount = from_stripe(intent.amount, &intent.currency, expected.amount.currency())?;
        let outcome = match intent.status {
            // After a failed charge the intent still takes a new payment method
            // with the same client secret, so it is not a failed attempt.
            IntentStatus::RequiresPaymentMethod
            | IntentStatus::RequiresConfirmation
            | IntentStatus::Processing => ProviderOutcome::Pending,
            IntentStatus::RequiresAction => ProviderOutcome::RequiresAction,
            IntentStatus::RequiresCapture => ProviderOutcome::Authorized,
            IntentStatus::Succeeded => ProviderOutcome::Paid,
            IntentStatus::Canceled => ProviderOutcome::Cancelled,
        };
        Ok(VerifiedEvidence {
            amount,
            account: self.config.account.clone(),
            reference: expected.reference.clone(),
            provider_tx_id: intent.id.clone(),
            outcome,
        })
    }

    /// Evidence for the PaymentIntent the request named.
    fn evidence_for(
        &self,
        intent: &PaymentIntent,
        provider_ref: &str,
        expected: &ExpectedPayment,
    ) -> Result<VerifiedEvidence, ProviderError> {
        if intent.id != provider_ref {
            return Err(ProviderError::Mismatch);
        }
        self.evidence(intent, expected)
    }

    async fn start_intent(&self, request: &StartRequest) -> Result<Started, ProviderError> {
        let capture_method = match request.mode {
            AttemptMode::Immediate => "automatic",
            AttemptMode::Authorize => "manual",
            AttemptMode::Invoice | AttemptMode::Free => return Err(ProviderError::InvalidRequest),
        };
        self.check_account(&request.expected)?;
        let amount = request.expected.amount;
        let mut form = Form::default()
            .field("amount", to_stripe(amount)?.to_string())
            .field("currency", stripe_currency(amount.currency()))
            .field("capture_method", capture_method)
            .field("automatic_payment_methods[enabled]", "true")
            .field(
                &format!("metadata[{REFERENCE_KEY}]"),
                request.expected.reference.as_str(),
            );
        for kind in &self.excluded {
            form = form.field("excluded_payment_method_types[]", kind.as_str());
        }
        if let Some(description) = &request.description {
            form = form.field("description", description.as_str());
        }
        let intent: PaymentIntent = self
            .post("/payment_intents", &request.idempotency_key, form)
            .await?;
        let evidence = self.evidence(&intent, &request.expected)?;
        let next = match &intent.next_action {
            Some(action) if intent.status == IntentStatus::RequiresAction => action
                .redirect_to_url
                .as_ref()
                .map_or(NextAction::None, |redirect| NextAction::Redirect {
                    url: redirect.url.clone(),
                }),
            _ => NextAction::None,
        };
        let settled = matches!(
            evidence.outcome,
            ProviderOutcome::Authorized
                | ProviderOutcome::Paid
                | ProviderOutcome::Failed
                | ProviderOutcome::Cancelled
        );
        Ok(Started {
            provider_ref: intent.id,
            next,
            evidence: settled.then_some(evidence),
        })
    }

    /// The page confirms through Stripe.js, which carries the `return_url`
    /// Stripe requires, so confirming here only reads the outcome.
    async fn confirm_intent(
        &self,
        request: &ConfirmRequest,
    ) -> Result<VerifiedEvidence, ProviderError> {
        self.check_account(&request.expected)?;
        let intent = self.get_intent(&request.provider_ref).await?;
        self.evidence_for(&intent, &request.provider_ref, &request.expected)
    }

    async fn capture_intent(
        &self,
        request: &CaptureRequest,
    ) -> Result<OperationResult, ProviderError> {
        let path = format!(
            "/payment_intents/{}/capture",
            object_id(&request.provider_tx_id)?
        );
        let form =
            Form::default().field("amount_to_capture", to_stripe(request.amount)?.to_string());
        let intent: PaymentIntent = self.post(&path, &request.idempotency_key, form).await?;
        self.check_intent(&intent, &request.provider_tx_id)?;
        let outcome = match intent.status {
            IntentStatus::Succeeded => OperationOutcome::Succeeded,
            IntentStatus::Processing => OperationOutcome::Pending,
            IntentStatus::Canceled => OperationOutcome::Failed,
            _ => return Err(ProviderError::Ambiguous),
        };
        let amount = match outcome {
            OperationOutcome::Succeeded => Some(from_stripe(
                intent.amount_received,
                &intent.currency,
                request.amount.currency(),
            )?),
            _ => None,
        };
        Ok(OperationResult {
            outcome,
            provider_op_ref: Some(intent.id),
            amount,
        })
    }

    async fn void_intent(&self, request: &VoidRequest) -> Result<OperationResult, ProviderError> {
        let path = format!(
            "/payment_intents/{}/cancel",
            object_id(&request.provider_tx_id)?
        );
        let intent: PaymentIntent = self
            .post(&path, &request.idempotency_key, Form::default())
            .await?;
        self.check_intent(&intent, &request.provider_tx_id)?;
        if intent.status != IntentStatus::Canceled {
            return Err(ProviderError::Ambiguous);
        }
        Ok(OperationResult {
            outcome: OperationOutcome::Succeeded,
            provider_op_ref: Some(intent.id),
            amount: None,
        })
    }

    async fn cancel_start_intent(&self, request: &CancelStartRequest) -> Result<(), ProviderError> {
        let intent = self.get_intent(&request.provider_ref).await?;
        self.check_intent(&intent, &request.provider_ref)?;
        match intent.status {
            IntentStatus::Canceled => return Ok(()),
            // Money moved or is held; cancelling would void an authorization.
            IntentStatus::Succeeded | IntentStatus::RequiresCapture => {
                return Err(ProviderError::InvalidRequest);
            }
            _ => {}
        }
        let path = format!("/payment_intents/{}/cancel", intent.id);
        let canceled: PaymentIntent = self
            .post(&path, &request.idempotency_key, Form::default())
            .await?;
        self.check_intent(&canceled, &request.provider_ref)?;
        if canceled.status == IntentStatus::Canceled {
            Ok(())
        } else {
            Err(ProviderError::Ambiguous)
        }
    }

    async fn refund_intent(
        &self,
        request: &RefundRequest,
    ) -> Result<OperationResult, ProviderError> {
        let form = Form::default()
            .field("payment_intent", object_id(&request.provider_tx_id)?)
            .field("amount", to_stripe(request.amount)?.to_string())
            .field(
                &format!("metadata[{OPERATION_KEY}]"),
                request.idempotency_key.as_str(),
            );
        let refund: Refund = self
            .post("/refunds", &request.idempotency_key, form)
            .await?;
        if refund.payment_intent.as_deref() != Some(request.provider_tx_id.as_str()) {
            return Err(ProviderError::Mismatch);
        }
        let amount = from_stripe(refund.amount, &refund.currency, request.amount.currency())?;
        Ok(OperationResult {
            outcome: refund_outcome(refund.status),
            provider_op_ref: Some(refund.id),
            amount: Some(amount),
        })
    }

    async fn lookup_intent(
        &self,
        request: &LookupRequest,
    ) -> Result<Option<VerifiedEvidence>, ProviderError> {
        self.check_account(&request.expected)?;
        let intent = self.get_intent(&request.provider_ref).await?;
        self.evidence_for(&intent, &request.provider_ref, &request.expected)
            .map(Some)
    }

    async fn lookup_op(
        &self,
        request: &OperationLookup,
    ) -> Result<Option<OperationResult>, ProviderError> {
        match request.kind {
            OperationKind::Capture | OperationKind::Void => {
                let intent = self.get_intent(&request.provider_tx_id).await?;
                self.check_intent(&intent, &request.provider_tx_id)?;
                let outcome = match (request.kind, intent.status) {
                    (OperationKind::Capture, IntentStatus::Succeeded)
                    | (OperationKind::Void, IntentStatus::Canceled) => OperationOutcome::Succeeded,
                    (OperationKind::Capture, IntentStatus::Processing) => OperationOutcome::Pending,
                    (OperationKind::Capture, IntentStatus::Canceled)
                    | (OperationKind::Void, IntentStatus::Succeeded) => OperationOutcome::Failed,
                    // Still authorized (or never was): no capture or void happened yet.
                    _ => return Ok(None),
                };
                let amount = match outcome {
                    OperationOutcome::Succeeded if request.kind == OperationKind::Capture => Some(
                        from_stripe(intent.amount_received, &intent.currency, request.currency)?,
                    ),
                    _ => None,
                };
                Ok(Some(OperationResult {
                    outcome,
                    provider_op_ref: Some(intent.id),
                    amount,
                }))
            }
            OperationKind::Refund => Ok(self
                .find_refund(request)
                .await?
                .map(|refund| {
                    Ok(OperationResult {
                        outcome: refund_outcome(refund.status),
                        provider_op_ref: Some(refund.id),
                        amount: Some(from_stripe(
                            refund.amount,
                            &refund.currency,
                            request.currency,
                        )?),
                    })
                })
                .transpose()?),
            _ => Err(ProviderError::InvalidRequest),
        }
    }

    /// The refund by its id when the send returned one, otherwise by the
    /// operation id in its metadata.
    async fn find_refund(
        &self,
        request: &OperationLookup,
    ) -> Result<Option<Refund>, ProviderError> {
        let payment_intent = object_id(&request.provider_tx_id)?;
        if let Some(id) = &request.provider_op_ref {
            let path = format!("/refunds/{}", object_id(id)?);
            let refund: Refund = self.send(self.request(Method::Get, &path, None)).await?;
            if refund.payment_intent.as_deref() != Some(payment_intent) {
                return Err(ProviderError::Mismatch);
            }
            return Ok(Some(refund));
        }
        let path = format!("/refunds?payment_intent={payment_intent}&limit=100");
        let list: RefundList = self.send(self.request(Method::Get, &path, None)).await?;
        let has_more = list.has_more;
        match list
            .data
            .into_iter()
            .find(|refund| refund.metadata.get(OPERATION_KEY) == Some(&request.idempotency_key))
        {
            Some(refund) => Ok(Some(refund)),
            // Refunds past the first page could still hold it.
            None if has_more => Err(ProviderError::Ambiguous),
            None => Ok(None),
        }
    }

    fn check_intent(&self, intent: &PaymentIntent, id: &str) -> Result<(), ProviderError> {
        if intent.id == id && intent.livemode == self.livemode {
            Ok(())
        } else {
            Err(ProviderError::Mismatch)
        }
    }
}

fn idempotency_key_of(key: &str) -> Result<&str, ProviderError> {
    let valid =
        !key.is_empty() && key.len() <= 255 && key.bytes().all(|byte| byte.is_ascii_graphic());
    valid.then_some(key).ok_or(ProviderError::InvalidRequest)
}

fn refund_outcome(status: RefundStatus) -> OperationOutcome {
    match status {
        RefundStatus::Succeeded => OperationOutcome::Succeeded,
        RefundStatus::Pending | RefundStatus::RequiresAction => OperationOutcome::Pending,
        RefundStatus::Failed | RefundStatus::Canceled => OperationOutcome::Failed,
    }
}

impl<C: HttpClient> Provider for Stripe<C> {
    fn id(&self) -> &str {
        "stripe"
    }

    fn start<'a>(
        &'a self,
        request: &'a StartRequest,
    ) -> BoxFuture<'a, Result<Started, ProviderError>> {
        Box::pin(self.start_intent(request))
    }

    fn confirm<'a>(
        &'a self,
        request: &'a ConfirmRequest,
    ) -> BoxFuture<'a, Result<VerifiedEvidence, ProviderError>> {
        Box::pin(self.confirm_intent(request))
    }

    fn capture<'a>(
        &'a self,
        request: &'a CaptureRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        Box::pin(self.capture_intent(request))
    }

    fn void<'a>(
        &'a self,
        request: &'a VoidRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        Box::pin(self.void_intent(request))
    }

    fn refund<'a>(
        &'a self,
        request: &'a RefundRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        Box::pin(self.refund_intent(request))
    }

    /// Cancels the PaymentIntent, so Stripe.js can no longer pay it. A
    /// PaymentIntent that is already canceled answers `Ok`; one that
    /// succeeded or holds an authorization is `InvalidRequest`, because
    /// money moved.
    fn cancel_start<'a>(
        &'a self,
        request: &'a CancelStartRequest,
    ) -> BoxFuture<'a, Result<(), ProviderError>> {
        Box::pin(self.cancel_start_intent(request))
    }

    fn lookup<'a>(
        &'a self,
        request: &'a LookupRequest,
    ) -> BoxFuture<'a, Result<Option<VerifiedEvidence>, ProviderError>> {
        Box::pin(self.lookup_intent(request))
    }

    fn lookup_operation<'a>(
        &'a self,
        request: &'a OperationLookup,
    ) -> BoxFuture<'a, Result<Option<OperationResult>, ProviderError>> {
        Box::pin(self.lookup_op(request))
    }

    fn verify_webhook<'a>(
        &'a self,
        webhook: &'a Webhook,
    ) -> BoxFuture<'a, Result<Option<WebhookRef>, ProviderError>> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let result = self.verify_webhook_at(webhook, now);
        Box::pin(async move { result })
    }
}
