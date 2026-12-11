//! PayPal Orders v2 adapter for `orderable`.
//!
//! [`PayPal`] implements [`orderable_provider::Provider`] over any
//! [`HttpClient`]. Enable the `reqwest` feature for
//! `orderable_provider::http::ReqwestClient`, which also sets the request
//! timeout the provider contract asks for.
//!
//! - `start` creates an order (`intent` `CAPTURE` for `Immediate`,
//!   `AUTHORIZE` for `Authorize`) and redirects the payer to PayPal.
//! - `confirm` fetches the order, checks it belongs to the request, then
//!   captures or authorizes it and builds evidence from PayPal's answer.
//! - `capture`, `void` and `refund` act on authorizations and captures.
//! - `verify_webhook` asks PayPal to verify the signature and returns the
//!   order to look up, or `None` for a verified event without an order id
//!   (a dispute, say). Evidence never comes from a webhook body.
//!
//! `provider_tx_id` in evidence is the capture id for `Immediate` payments
//! and the authorization id for `Authorize` payments, so `capture`, `void`
//! and `refund` can target it. `refund` also accepts an authorization id and
//! refunds its capture.
//!
//! ```
//! use orderable_paypal::{Environment, PayPal, PayPalConfig};
//! use orderable_provider::http::{HttpClient, HttpRequest, HttpResponse};
//! use orderable_provider::{BoxFuture, Provider, ProviderError};
//!
//! struct Offline;
//! impl HttpClient for Offline {
//!     fn send<'a>(&'a self, _: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, ProviderError>> {
//!         Box::pin(async { Err(ProviderError::NotSent) })
//!     }
//! }
//!
//! let paypal = PayPal::new(
//!     PayPalConfig {
//!         client_id: "client".into(),
//!         client_secret: "secret".into(),
//!         webhook_id: "WH-1".into(),
//!         merchant_id: "MERCHANT1".into(),
//!         environment: Environment::Sandbox,
//!     },
//!     Offline,
//! );
//! assert_eq!(paypal.id(), "paypal");
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod amount;
mod api;
#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use orderable::lifecycle::{AttemptMode, OperationKind, VerifiedEvidence};
use orderable_provider::http::{HttpClient, HttpRequest, HttpResponse, Method};
use orderable_provider::{
    BoxFuture, CancelStartRequest, CaptureRequest, ConfirmRequest, LookupRequest, NextAction,
    OperationLookup, OperationOutcome, OperationResult, Provider, ProviderError, RefundRequest,
    StartRequest, Started, VoidRequest, Webhook, WebhookRef,
};
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::api::{CreatedOrder, ErrorBody, Event, Order, Payment, TokenResponse, Verification};

/// A token is refreshed this long before PayPal says it expires.
const TOKEN_MARGIN: Duration = Duration::from_secs(300);
/// The longest a token is cached, whatever `expires_in` claims.
const TOKEN_MAX_LIFETIME: Duration = Duration::from_secs(86_400);

/// Which PayPal API the adapter talks to.
///
/// ```
/// use orderable_paypal::Environment;
///
/// assert_eq!(Environment::Sandbox.base_url(), "https://api-m.sandbox.paypal.com");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Environment {
    /// `api-m.sandbox.paypal.com`, for tests.
    Sandbox,
    /// `api-m.paypal.com`, real money.
    Live,
}

impl Environment {
    /// The REST API base URL, without a trailing slash.
    pub fn base_url(self) -> &'static str {
        match self {
            Self::Sandbox => "https://api-m.sandbox.paypal.com",
            Self::Live => "https://api-m.paypal.com",
        }
    }
}

/// Credentials and account for one PayPal REST app. `Debug` hides the
/// client secret.
///
/// ```
/// use orderable_paypal::{Environment, PayPalConfig};
///
/// let config = PayPalConfig {
///     client_id: "client".into(),
///     client_secret: "s3cret".into(),
///     webhook_id: "WH-1".into(),
///     merchant_id: "MERCHANT1".into(),
///     environment: Environment::Live,
/// };
/// assert!(!format!("{config:?}").contains("s3cret"));
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct PayPalConfig {
    /// REST app client id.
    pub client_id: String,
    /// REST app client secret.
    pub client_secret: String,
    /// The id of the webhook PayPal delivers events to, used to verify
    /// their signatures.
    pub webhook_id: String,
    /// The merchant account (payer id) payments must reach. Evidence
    /// reports it as `account`, so it must equal `ExpectedPayment::account`.
    pub merchant_id: String,
    /// Sandbox or live.
    pub environment: Environment,
}

impl fmt::Debug for PayPalConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PayPalConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .field("webhook_id", &self.webhook_id)
            .field("merchant_id", &self.merchant_id)
            .field("environment", &self.environment)
            .finish()
    }
}

struct Token {
    value: String,
    refresh_at: Instant,
}

/// The PayPal provider. Caches its OAuth access token in memory until
/// shortly before it expires; a `401` on an API call refreshes it once.
///
/// ```
/// use orderable_paypal::{Environment, PayPal, PayPalConfig};
/// use orderable_provider::http::{HttpClient, HttpRequest, HttpResponse};
/// use orderable_provider::{BoxFuture, ProviderError};
///
/// struct Offline;
/// impl HttpClient for Offline {
///     fn send<'a>(&'a self, _: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, ProviderError>> {
///         Box::pin(async { Err(ProviderError::NotSent) })
///     }
/// }
///
/// let config = PayPalConfig {
///     client_id: "client".into(),
///     client_secret: "s3cret".into(),
///     webhook_id: "WH-1".into(),
///     merchant_id: "MERCHANT1".into(),
///     environment: Environment::Sandbox,
/// };
/// let paypal = PayPal::new(config, Offline);
/// assert!(!format!("{paypal:?}").contains("s3cret"));
/// ```
pub struct PayPal<C> {
    config: PayPalConfig,
    http: C,
    token: Mutex<Option<Token>>,
    clock: Box<dyn Fn() -> Instant + Send + Sync>,
}

impl<C> fmt::Debug for PayPal<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PayPal")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl<C: HttpClient> PayPal<C> {
    /// Creates the provider. Nothing is sent until the first call.
    pub fn new(config: PayPalConfig, http: C) -> Self {
        Self {
            config,
            http,
            token: Mutex::new(None),
            clock: Box::new(Instant::now),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.config.environment.base_url())
    }

    /// A cached token, or a new one when `refresh` is set or the cached one
    /// is due. Any failure here means the API call was never sent, so it is
    /// `NotSent` unless PayPal rejected the credentials.
    async fn token(&self, refresh: bool) -> Result<String, ProviderError> {
        if !refresh {
            let cached = self.token.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(token) = cached.as_ref().filter(|t| (self.clock)() < t.refresh_at) {
                return Ok(token.value.clone());
            }
        }
        let credentials = format!("{}:{}", self.config.client_id, self.config.client_secret);
        let request = HttpRequest::new(Method::Post, self.url("/v1/oauth2/token"))
            .header(
                "Authorization",
                format!("Basic {}", base64(credentials.as_bytes())),
            )
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body("grant_type=client_credentials");
        let response = self
            .http
            .send(request)
            .await
            .map_err(|_| ProviderError::NotSent)?;
        if matches!(response.status, 400 | 401 | 403) {
            return Err(ProviderError::Unauthorized);
        }
        if !response.is_success() {
            return Err(ProviderError::NotSent);
        }
        let token: TokenResponse =
            serde_json::from_slice(&response.body).map_err(|_| ProviderError::NotSent)?;
        let lifetime = Duration::from_secs(token.expires_in).min(TOKEN_MAX_LIFETIME);
        let now = (self.clock)();
        let refresh_at = now
            .checked_add(lifetime.saturating_sub(TOKEN_MARGIN).max(lifetime / 2))
            .unwrap_or(now);
        *self.token.lock().unwrap_or_else(|e| e.into_inner()) = Some(Token {
            value: token.access_token.clone(),
            refresh_at,
        });
        Ok(token.access_token)
    }

    /// Sends an authenticated API call. A `401` refreshes the token and
    /// resends once; the same `PayPal-Request-Id` keeps the resend safe.
    async fn send(
        &self,
        method: Method,
        path: &str,
        idempotency_key: Option<&str>,
        body: Option<Vec<u8>>,
    ) -> Result<HttpResponse, ProviderError> {
        let mut refresh = false;
        loop {
            let token = self.token(refresh).await?;
            let mut request = HttpRequest::new(method, self.url(path))
                .header("Authorization", format!("Bearer {token}"))
                .header("Prefer", "return=representation");
            if let Some(key) = idempotency_key {
                request = request.header("PayPal-Request-Id", key);
            }
            if let Some(body) = &body {
                request = request
                    .header("Content-Type", "application/json")
                    .body(body.clone());
            }
            let response = self.http.send(request).await?;
            match response.status {
                401 if !refresh => refresh = true,
                401 => return Err(ProviderError::Unauthorized),
                _ => return Ok(response),
            }
        }
    }

    /// GETs a resource; `404` is `None`.
    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<Option<T>, ProviderError> {
        let response = self.send(Method::Get, path, None, None).await?;
        if response.status == 404 {
            return Ok(None);
        }
        read(&response).map(Some)
    }

    async fn order(&self, id: &str) -> Result<Option<Order>, ProviderError> {
        self.get(&format!("/v2/checkout/orders/{}", path_id(id)?))
            .await
    }

    async fn authorization(&self, id: &str) -> Result<Option<Payment>, ProviderError> {
        self.get(&format!("/v2/payments/authorizations/{}", path_id(id)?))
            .await
    }

    /// The capture of an authorization, found through its order. Captures
    /// are always final, so an order holds at most one.
    async fn capture_of(&self, authorization: &Payment) -> Result<Option<Payment>, ProviderError> {
        let order_id = authorization.order_id().ok_or(ProviderError::Ambiguous)?;
        let order = self
            .order(order_id)
            .await?
            .ok_or(ProviderError::Ambiguous)?;
        let [unit] =
            <[_; 1]>::try_from(order.purchase_units).map_err(|_| ProviderError::Mismatch)?;
        let mut captures = unit.payments.captures.into_iter().filter(|capture| {
            !matches!(capture.status.as_str(), "DECLINED" | "FAILED" | "CANCELLED")
        });
        match (captures.next(), captures.next()) {
            (capture, None) => Ok(capture),
            _ => Err(ProviderError::InvalidRequest),
        }
    }

    async fn create_order(&self, request: &StartRequest) -> Result<Started, ProviderError> {
        let intent = match request.mode {
            AttemptMode::Immediate => "CAPTURE",
            AttemptMode::Authorize => "AUTHORIZE",
            _ => return Err(ProviderError::InvalidRequest),
        };
        if request.expected.account != self.config.merchant_id {
            return Err(ProviderError::InvalidRequest);
        }
        let mut unit = json!({
            "custom_id": request.expected.reference,
            "amount": amount::format(request.expected.amount)?,
            "payee": { "merchant_id": self.config.merchant_id },
        });
        if let Some(description) = &request.description {
            unit["description"] = json!(description);
        }
        let body = json!({
            "intent": intent,
            "purchase_units": [unit],
            "payment_source": { "paypal": { "experience_context": {
                "return_url": request.return_url,
                "cancel_url": request.cancel_url,
                "user_action": "PAY_NOW",
            } } },
        });
        let response = self
            .send(
                Method::Post,
                "/v2/checkout/orders",
                Some(&request.idempotency_key),
                Some(body.to_string().into_bytes()),
            )
            .await?;
        let order: CreatedOrder = read(&response)?;
        let url = ["payer-action", "approve"]
            .iter()
            .find_map(|rel| order.links.iter().find(|link| link.rel == *rel))
            .ok_or(ProviderError::Ambiguous)?
            .href
            .clone();
        Ok(Started {
            provider_ref: order.id,
            next: NextAction::Redirect { url },
            evidence: None,
        })
    }

    async fn confirm_order(
        &self,
        request: &ConfirmRequest,
    ) -> Result<VerifiedEvidence, ProviderError> {
        if request.expected.account != self.config.merchant_id {
            return Err(ProviderError::InvalidRequest);
        }
        let id = path_id(&request.provider_ref)?;
        let order = self.order(id).await?.ok_or(ProviderError::InvalidRequest)?;
        // Checks reference, payee and amount before acting on the order.
        let evidence = api::evidence(&order, &request.expected, &self.config.merchant_id)?;
        if order.status != "APPROVED" {
            return Ok(evidence);
        }
        if evidence.amount != request.expected.amount {
            return Err(ProviderError::Mismatch);
        }
        let action = match order.intent.as_str() {
            "CAPTURE" => "capture",
            "AUTHORIZE" => "authorize",
            _ => return Err(ProviderError::Ambiguous),
        };
        let response = self
            .send(
                Method::Post,
                &format!("/v2/checkout/orders/{id}/{action}"),
                Some(&request.idempotency_key),
                Some(b"{}".to_vec()),
            )
            .await?;
        if response.is_success() {
            if let Ok(order) = serde_json::from_slice::<Order>(&response.body) {
                return api::evidence(&order, &request.expected, &self.config.merchant_id);
            }
        } else if !(response.status == 422
            && matches!(
                ErrorBody::code(&response.body).as_str(),
                "ORDER_ALREADY_CAPTURED" | "ORDER_ALREADY_AUTHORIZED"
            ))
        {
            return Err(status_error(&response));
        }
        // Answered but unreadable, or done before: the order tells.
        let order = self.order(id).await?.ok_or(ProviderError::Ambiguous)?;
        api::evidence(&order, &request.expected, &self.config.merchant_id)
    }

    async fn capture_authorization(
        &self,
        request: &CaptureRequest,
    ) -> Result<OperationResult, ProviderError> {
        let id = path_id(&request.provider_tx_id)?;
        let body = json!({ "amount": amount::format(request.amount)?, "final_capture": true });
        let response = self
            .send(
                Method::Post,
                &format!("/v2/payments/authorizations/{id}/capture"),
                Some(&request.idempotency_key),
                Some(body.to_string().into_bytes()),
            )
            .await?;
        if is_issue(&response, "AUTHORIZATION_ALREADY_CAPTURED") {
            // Maybe this capture, maybe another: `lookup_operation` reads the authorization.
            return Err(ProviderError::Ambiguous);
        }
        api::operation_result(&read(&response)?, request.amount.currency())
    }

    async fn void_authorization(
        &self,
        request: &VoidRequest,
    ) -> Result<OperationResult, ProviderError> {
        let id = path_id(&request.provider_tx_id)?;
        let response = self
            .send(
                Method::Post,
                &format!("/v2/payments/authorizations/{id}/void"),
                Some(&request.idempotency_key),
                None,
            )
            .await?;
        if is_issue(&response, "PREVIOUSLY_VOIDED") {
            return Err(ProviderError::Ambiguous);
        }
        if !response.is_success() {
            return Err(status_error(&response));
        }
        Ok(OperationResult {
            outcome: OperationOutcome::Succeeded,
            provider_op_ref: Some(id.to_owned()),
            amount: None,
        })
    }

    async fn refund_capture(
        &self,
        request: &RefundRequest,
    ) -> Result<OperationResult, ProviderError> {
        let body = json!({ "amount": amount::format(request.amount)? })
            .to_string()
            .into_bytes();
        let send_refund = |capture_id: String| {
            let body = body.clone();
            async move {
                let path = format!("/v2/payments/captures/{}/refund", path_id(&capture_id)?);
                self.send(
                    Method::Post,
                    &path,
                    Some(&request.idempotency_key),
                    Some(body),
                )
                .await
            }
        };
        let mut response = send_refund(request.provider_tx_id.clone()).await?;
        if response.status == 404 {
            // `Authorize` payments keep the authorization id; refund its capture.
            let authorization = self
                .authorization(&request.provider_tx_id)
                .await?
                .ok_or(ProviderError::InvalidRequest)?;
            let capture = self
                .capture_of(&authorization)
                .await?
                .ok_or(ProviderError::InvalidRequest)?;
            response = send_refund(capture.id).await?;
        }
        api::operation_result(&read(&response)?, request.amount.currency())
    }

    async fn find_operation(
        &self,
        request: &OperationLookup,
    ) -> Result<Option<OperationResult>, ProviderError> {
        let finished = |outcome, id: &str| {
            Some(OperationResult {
                outcome,
                provider_op_ref: Some(id.to_owned()),
                amount: None,
            })
        };
        match (request.kind, request.provider_op_ref.as_deref()) {
            (OperationKind::Refund, Some(id)) => {
                let path = format!("/v2/payments/refunds/{}", path_id(id)?);
                let refund = self.get::<Payment>(&path).await?;
                refund
                    .as_ref()
                    .map(|refund| api::operation_result(refund, request.currency))
                    .transpose()
            }
            // A refund is only found through the id its send returned.
            (OperationKind::Refund, None) => Ok(None),
            (OperationKind::Capture, Some(id)) => {
                let path = format!("/v2/payments/captures/{}", path_id(id)?);
                let capture = self.get::<Payment>(&path).await?;
                capture
                    .as_ref()
                    .map(|capture| api::operation_result(capture, request.currency))
                    .transpose()
            }
            (OperationKind::Capture, None) => {
                let Some(authorization) = self.authorization(&request.provider_tx_id).await? else {
                    return Ok(None);
                };
                match authorization.status.as_str() {
                    "CAPTURED" | "PARTIALLY_CAPTURED" => {
                        let capture = self
                            .capture_of(&authorization)
                            .await?
                            .ok_or(ProviderError::Ambiguous)?;
                        api::operation_result(&capture, request.currency).map(Some)
                    }
                    "VOIDED" | "EXPIRED" | "DENIED" => {
                        Ok(finished(OperationOutcome::Failed, &authorization.id))
                    }
                    _ => Ok(None),
                }
            }
            (OperationKind::Void, _) => {
                let Some(authorization) = self.authorization(&request.provider_tx_id).await? else {
                    return Ok(None);
                };
                match authorization.status.as_str() {
                    // Expired or denied authorizations hold no funds either.
                    "VOIDED" | "EXPIRED" | "DENIED" => {
                        Ok(finished(OperationOutcome::Succeeded, &authorization.id))
                    }
                    "CAPTURED" | "PARTIALLY_CAPTURED" => {
                        Ok(finished(OperationOutcome::Failed, &authorization.id))
                    }
                    _ => Ok(None),
                }
            }
            _ => Err(ProviderError::InvalidRequest),
        }
    }

    async fn verify(&self, webhook: &Webhook) -> Result<Option<WebhookRef>, ProviderError> {
        let event: Event =
            serde_json::from_slice(&webhook.body).map_err(|_| ProviderError::InvalidWebhook)?;
        let order_id = match event.order_id() {
            Some(id) => Some(
                path_id(id)
                    .map_err(|_| ProviderError::InvalidWebhook)?
                    .to_owned(),
            ),
            None => None,
        };
        let header = |name| webhook.header(name).ok_or(ProviderError::InvalidWebhook);
        let fields = json!({
            "auth_algo": header("PAYPAL-AUTH-ALGO")?,
            "cert_url": header("PAYPAL-CERT-URL")?,
            "transmission_id": header("PAYPAL-TRANSMISSION-ID")?,
            "transmission_sig": header("PAYPAL-TRANSMISSION-SIG")?,
            "transmission_time": header("PAYPAL-TRANSMISSION-TIME")?,
            "webhook_id": self.config.webhook_id,
        });
        // The event goes in byte for byte: the signature covers the body as
        // PayPal sent it, and re-serializing could change it.
        let mut body = fields.to_string().into_bytes();
        body.pop();
        body.extend_from_slice(b",\"webhook_event\":");
        body.extend_from_slice(&webhook.body);
        body.push(b'}');
        let response = self
            .send(
                Method::Post,
                "/v1/notifications/verify-webhook-signature",
                None,
                Some(body),
            )
            .await?;
        if response.status == 400 {
            return Err(ProviderError::InvalidWebhook);
        }
        let verification: Verification = read(&response)?;
        if verification.verification_status != "SUCCESS" {
            return Err(ProviderError::InvalidWebhook);
        }
        // Authentic, but about nothing the adapter can look up (a dispute,
        // say).
        Ok(order_id.map(|provider_ref| WebhookRef { provider_ref }))
    }
}

impl<C: HttpClient> Provider for PayPal<C> {
    fn id(&self) -> &str {
        "paypal"
    }

    fn start<'a>(
        &'a self,
        request: &'a StartRequest,
    ) -> BoxFuture<'a, Result<Started, ProviderError>> {
        Box::pin(self.create_order(request))
    }

    fn confirm<'a>(
        &'a self,
        request: &'a ConfirmRequest,
    ) -> BoxFuture<'a, Result<VerifiedEvidence, ProviderError>> {
        Box::pin(self.confirm_order(request))
    }

    fn capture<'a>(
        &'a self,
        request: &'a CaptureRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        Box::pin(self.capture_authorization(request))
    }

    fn void<'a>(
        &'a self,
        request: &'a VoidRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        Box::pin(self.void_authorization(request))
    }

    /// Does nothing and returns `Ok`. An Orders v2 order cannot move money
    /// unless this adapter calls capture or authorize in
    /// [`confirm`](Provider::confirm), so an abandoned order is safe to leave.
    fn cancel_start<'a>(
        &'a self,
        _: &'a CancelStartRequest,
    ) -> BoxFuture<'a, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn refund<'a>(
        &'a self,
        request: &'a RefundRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        Box::pin(self.refund_capture(request))
    }

    fn lookup<'a>(
        &'a self,
        request: &'a LookupRequest,
    ) -> BoxFuture<'a, Result<Option<VerifiedEvidence>, ProviderError>> {
        Box::pin(async move {
            let Some(order) = self.order(&request.provider_ref).await? else {
                return Ok(None);
            };
            api::evidence(&order, &request.expected, &self.config.merchant_id).map(Some)
        })
    }

    fn lookup_operation<'a>(
        &'a self,
        request: &'a OperationLookup,
    ) -> BoxFuture<'a, Result<Option<OperationResult>, ProviderError>> {
        Box::pin(self.find_operation(request))
    }

    fn verify_webhook<'a>(
        &'a self,
        webhook: &'a Webhook,
    ) -> BoxFuture<'a, Result<Option<WebhookRef>, ProviderError>> {
        Box::pin(self.verify(webhook))
    }
}

/// Parses a `2xx` body, or maps the status to an error. A `2xx` that does
/// not parse leaves the outcome unknown.
fn read<T: DeserializeOwned>(response: &HttpResponse) -> Result<T, ProviderError> {
    if !response.is_success() {
        return Err(status_error(response));
    }
    serde_json::from_slice(&response.body).map_err(|_| ProviderError::Ambiguous)
}

/// What a non-`2xx` answer means. `401` arrives here only after the token
/// refresh failed to help.
fn status_error(response: &HttpResponse) -> ProviderError {
    match response.status {
        400 | 404 => ProviderError::InvalidRequest,
        401 | 403 => ProviderError::Unauthorized,
        422 => ProviderError::Declined {
            code: ErrorBody::code(&response.body),
        },
        _ => ProviderError::Ambiguous,
    }
}

fn is_issue(response: &HttpResponse, issue: &str) -> bool {
    response.status == 422 && ErrorBody::code(&response.body) == issue
}

/// PayPal ids are letters, digits and dashes; anything else would change
/// the request path.
fn path_id(id: &str) -> Result<&str, ProviderError> {
    let valid = !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    valid.then_some(id).ok_or(ProviderError::InvalidRequest)
}

/// Standard base64 with padding, for the Basic auth header.
fn base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let bytes = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let group = u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]);
        for index in 0..4 {
            if index <= chunk.len() {
                let sextet = (group >> (18 - 6 * index)) & 0x3f;
                output.push(char::from(ALPHABET[sextet as usize]));
            } else {
                output.push('=');
            }
        }
    }
    output
}
