//! mPAY24 card payments for `orderable`, over the SOAP ETP interface v1.5.
//!
//! [`Mpay24`] implements [`orderable_provider::Provider`] on top of any
//! [`HttpClient`]:
//!
//! - `payment_form` creates the embedded card form (`CreatePaymentToken`).
//!   `start` with its token pays through `AcceptPayment` and redirects only
//!   for 3-D Secure. Without a token, `start` opens the mPAY24 payment page
//!   (`SelectPayment`) restricted to credit cards and redirects the customer
//!   there.
//! - `lookup` and `confirm` build [`VerifiedEvidence`] only from a
//!   `TransactionStatus` answer, never from callback fields.
//! - `capture`, `void` and `refund` send `ManualClear`, `ManualReverse` and
//!   `ManualCredit`. `refund` refuses a payment that already has a credit
//!   before sending, since mPAY24 allows one credit per transaction.
//!   `lookup_operation` reads `TransactionStatus`.
//! - `verify_webhook` only reads the `TID` from the unsigned confirmation
//!   callback (its query string, or the body of a `POST`); the consumer
//!   must look it up.
//!
//! mPAY24 takes no idempotency keys. The consumer's `Operation` machine
//! never resends an operation in `Sending` or `Unknown`; it reconciles with
//! `lookup_operation` instead. `start` is the exception: `SelectPayment`
//! moves no money and `provider_ref` is the `Tid` itself, so an ambiguous
//! start is sent again. A token start looks the `Tid` up before
//! `AcceptPayment` and never pays a `Tid` mPAY24 already knows. See the
//! crate README for the full mapping.
//!
//! ```
//! use std::time::Duration;
//! use orderable_mpay24::{Environment, Mpay24, Mpay24Config};
//! use orderable_provider::Provider;
//! use orderable_provider::http::ReqwestClient;
//!
//! let config = Mpay24Config {
//!     merchant_id: "91234".into(),
//!     soap_password: "secret".into(),
//!     environment: Environment::Test,
//!     confirmation_url: Some("https://shop.test/mpay24/confirm".into()),
//!     check_source_ip: false,
//! };
//! let client = ReqwestClient::new(Duration::from_secs(30))?;
//! let provider: Box<dyn Provider> = Box::new(Mpay24::new(config, client)?);
//! assert_eq!(provider.id(), "mpay24");
//! # Ok::<(), orderable_provider::ProviderError>(())
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod callback;
mod soap;

use std::collections::BTreeMap;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr};

use orderable::lifecycle::ProviderOutcome;
use orderable_provider::http::{HttpClient, HttpRequest, Method};
use orderable_provider::{
    AttemptMode, BoxFuture, CancelStartRequest, CaptureRequest, ConfirmRequest, Currency,
    ExpectedPayment, LookupRequest, Money, NextAction, OperationKind, OperationLookup,
    OperationOutcome, OperationResult, PaymentForm, PaymentFormRequest, PaymentToken, Provider,
    ProviderError, RefundRequest, StartRequest, Started, VerifiedEvidence, VoidRequest, Wallet,
    WalletRequest, WalletSession, Webhook, WebhookRef,
};

use crate::soap::element;

/// Longest MDXI `Tid`, which is also the longest order reference.
const TID_MAX: usize = 32;
/// Longest MDXI `ShoppingCart/Description`.
const DESCRIPTION_MAX: usize = 255;
/// Longest MDXI document `SelectPayment` accepts.
const MDXI_MAX: usize = 8192;
/// Largest MDXI `Price` in cents (`\d{1,9}(\.\d{2})?`).
const PRICE_MAX: i64 = 99_999_999_999;

/// The mPAY24 system to talk to. Test and live have separate merchant ids
/// (test ids start with `9`, live ids with `7`) and separate passwords.
///
/// ```
/// use orderable_mpay24::Environment;
///
/// assert_eq!(Environment::Test.endpoint(), "https://test.mpay24.com/app/bin/etpproxy_v15");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Environment {
    /// `test.mpay24.com`, no real money.
    Test,
    /// `www.mpay24.com`.
    Live,
}

impl Environment {
    /// The SOAP endpoint of the ETP interface v1.5.
    pub fn endpoint(self) -> &'static str {
        match self {
            Self::Test => "https://test.mpay24.com/app/bin/etpproxy_v15",
            Self::Live => "https://www.mpay24.com/app/bin/etpproxy_v15",
        }
    }

    /// mPAY24's script for `wallet`, which the payment page loads and
    /// initializes with [`WalletSession::client_key`](orderable_provider::WalletSession):
    /// `applepay.js` (class `ApplePayAPI`) or `googlepay.js` (class
    /// `GooglePayAPI`). `None` for a wallet mPAY24 doesn't offer.
    ///
    /// ```
    /// use orderable_mpay24::Environment;
    /// use orderable_provider::Wallet;
    ///
    /// assert_eq!(
    ///     Environment::Live.wallet_script(Wallet::ApplePay),
    ///     Some("https://www.mpay24.com/app/tokenizer/default/js/applepay.js"),
    /// );
    /// ```
    pub fn wallet_script(self, wallet: Wallet) -> Option<&'static str> {
        Some(match (self, wallet) {
            (Self::Test, Wallet::ApplePay) => {
                "https://test.mpay24.com/app/tokenizer/default/js/applepay.js"
            }
            (Self::Test, Wallet::GooglePay) => {
                "https://test.mpay24.com/app/tokenizer/default/js/googlepay.js"
            }
            (Self::Live, Wallet::ApplePay) => {
                "https://www.mpay24.com/app/tokenizer/default/js/applepay.js"
            }
            (Self::Live, Wallet::GooglePay) => {
                "https://www.mpay24.com/app/tokenizer/default/js/googlepay.js"
            }
            _ => return None,
        })
    }

    /// mPAY24's tokenizer API for `wallet`, which the scripts and native
    /// apps call with the `Api-Key` header. Apple Pay's `ApplePayAPI` takes
    /// it as its second argument. `None` for a wallet mPAY24 doesn't offer.
    ///
    /// ```
    /// use orderable_mpay24::Environment;
    /// use orderable_provider::Wallet;
    ///
    /// assert_eq!(
    ///     Environment::Test.wallet_api(Wallet::ApplePay),
    ///     Some("https://test.mpay24.com/app/bin/tokenizer/api/v1/applepay"),
    /// );
    /// ```
    pub fn wallet_api(self, wallet: Wallet) -> Option<&'static str> {
        Some(match (self, wallet) {
            (Self::Test, Wallet::ApplePay) => {
                "https://test.mpay24.com/app/bin/tokenizer/api/v1/applepay"
            }
            (Self::Test, Wallet::GooglePay) => {
                "https://test.mpay24.com/app/bin/tokenizer/api/v1/googlepay"
            }
            (Self::Live, Wallet::ApplePay) => {
                "https://www.mpay24.com/app/bin/tokenizer/api/v1/applepay"
            }
            (Self::Live, Wallet::GooglePay) => {
                "https://www.mpay24.com/app/bin/tokenizer/api/v1/googlepay"
            }
            _ => return None,
        })
    }

    /// Whether `ip` is an address mPAY24 publishes for its confirmation
    /// calls: `37.221.72.0/24` on live, `18.192.138.119` on test.
    ///
    /// Defense in depth only. Callbacks are unsigned and never evidence,
    /// so a consumer that skips this check is still safe. Pass the TCP
    /// peer address, not a forwarded header the client controls.
    ///
    /// ```
    /// use orderable_mpay24::Environment;
    ///
    /// assert!(Environment::Live.is_confirmation_source("37.221.72.10".parse()?));
    /// assert!(!Environment::Live.is_confirmation_source("37.221.73.10".parse()?));
    /// assert!(Environment::Test.is_confirmation_source("18.192.138.119".parse()?));
    /// # Ok::<(), std::net::AddrParseError>(())
    /// ```
    pub fn is_confirmation_source(self, ip: IpAddr) -> bool {
        let IpAddr::V4(ip) = ip.to_canonical() else {
            return false;
        };
        match self {
            Self::Test => ip == Ipv4Addr::new(18, 192, 138, 119),
            Self::Live => ip.octets()[..3] == [37, 221, 72],
        }
    }
}

/// mPAY24's Apple Pay merchant identity on the test system. Live payments
/// use mPAY24's identity with a domain mPAY24 validated, or the merchant's
/// own identity and certificates registered with mPAY24.
pub const APPLE_PAY_TEST_MERCHANT: &str = "merchant.com.unzer.austria.test";

/// The `gateway` of Google Pay's `tokenizationSpecification` for mPAY24.
/// Its `gatewayMerchantId` is the 5 digit merchant id.
pub const GOOGLE_PAY_GATEWAY: &str = "unzeraustria";

/// Credentials and system for one mPAY24 merchant. `Debug` hides the
/// password.
///
/// ```
/// use orderable_mpay24::{Environment, Mpay24Config};
///
/// let config = Mpay24Config {
///     merchant_id: "91234".into(),
///     soap_password: "secret".into(),
///     environment: Environment::Test,
///     confirmation_url: None,
///     check_source_ip: false,
/// };
/// assert!(!format!("{config:?}").contains("secret"));
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Mpay24Config {
    /// The numeric merchant id. Sent as `merchantID` and, prefixed with
    /// `u`, as the Basic auth user. Evidence reports it as `account`.
    pub merchant_id: String,
    /// The SOAP password mPAY24 issued for this merchant and system.
    pub soap_password: String,
    /// Test or live.
    pub environment: Environment,
    /// Where mPAY24 sends its confirmation callback (MDXI
    /// `URL/Confirmation`). `None` leaves it to the merchant profile.
    pub confirmation_url: Option<String>,
    /// Defense in depth, off by default. When on, `verify_webhook` rejects a
    /// callback with `InvalidWebhook` unless `Webhook::remote_addr` is set
    /// and [`Environment::is_confirmation_source`] accepts it. Callbacks are
    /// never evidence, so leaving it off is still safe. Only turn it on when
    /// `remote_addr` is the TCP peer, not a forwarded header.
    pub check_source_ip: bool,
}

impl fmt::Debug for Mpay24Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Mpay24Config")
            .field("merchant_id", &self.merchant_id)
            .field("soap_password", &"<redacted>")
            .field("environment", &self.environment)
            .field("confirmation_url", &self.confirmation_url)
            .field("check_source_ip", &self.check_source_ip)
            .finish()
    }
}

/// The mPAY24 card adapter. See the [crate docs](crate) for the mapping.
///
/// ```
/// use orderable_mpay24::{Environment, Mpay24, Mpay24Config};
/// use orderable_provider::{BoxFuture, ProviderError};
/// use orderable_provider::http::{HttpClient, HttpRequest, HttpResponse};
///
/// struct Offline;
/// impl HttpClient for Offline {
///     fn send<'a>(&'a self, _: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, ProviderError>> {
///         Box::pin(async { Err(ProviderError::NotSent) })
///     }
/// }
///
/// let config = Mpay24Config {
///     merchant_id: "not a number".into(),
///     soap_password: "secret".into(),
///     environment: Environment::Test,
///     confirmation_url: None,
///     check_source_ip: false,
/// };
/// assert_eq!(Mpay24::new(config, Offline).err(), Some(ProviderError::InvalidRequest));
/// ```
#[derive(Debug)]
pub struct Mpay24<C> {
    config: Mpay24Config,
    client: C,
}

impl<C: HttpClient> Mpay24<C> {
    /// Builds the adapter.
    ///
    /// # Errors
    ///
    /// [`ProviderError::InvalidRequest`] when `merchant_id` is not a number
    /// or `confirmation_url` is not an `http(s)` URL mPAY24 accepts.
    pub fn new(config: Mpay24Config, client: C) -> Result<Self, ProviderError> {
        let valid = callback::is_number(&config.merchant_id)
            && config.merchant_id.len() <= 10
            && config.confirmation_url.as_deref().is_none_or(is_url);
        if !valid {
            return Err(ProviderError::InvalidRequest);
        }
        Ok(Self { config, client })
    }

    /// Sends one ETP operation and returns its `{operation}Response`.
    async fn call(&self, operation: &str, children: &str) -> Result<Answer, ProviderError> {
        let merchant = element("merchantID", &self.config.merchant_id);
        let credentials = format!("u{}:{}", self.config.merchant_id, self.config.soap_password);
        let request = HttpRequest::new(Method::Post, self.config.environment.endpoint())
            .header("Content-Type", "text/xml; charset=utf-8")
            .header("SOAPAction", format!("\"{operation}\""))
            .header(
                "Authorization",
                format!("Basic {}", base64(credentials.as_bytes())),
            )
            .body(soap::envelope(operation, &format!("{merchant}{children}")));
        let response = self.client.send(request).await?;
        if matches!(response.status, 401 | 403) {
            return Err(ProviderError::Unauthorized);
        }
        let tree = soap::parse(&response.body);
        if let Some(fault) = tree.as_ref().and_then(|tree| tree.find("Fault")) {
            // A `Client` fault means mPAY24 rejected the request itself;
            // a `Server` fault leaves the outcome open.
            let code = fault.child_text("faultcode").unwrap_or_default();
            let code = code.rsplit(':').next().unwrap_or_default();
            return Err(if code == "Client" {
                ProviderError::InvalidRequest
            } else {
                ProviderError::Ambiguous
            });
        }
        if !response.is_success() {
            return Err(if (400..500).contains(&response.status) {
                ProviderError::InvalidRequest
            } else {
                ProviderError::Ambiguous
            });
        }
        let body = tree
            .and_then(|tree| tree.into_find(&format!("{operation}Response")))
            .ok_or(ProviderError::Ambiguous)?;
        let ok = match body.child_text("status") {
            Some("OK") => true,
            Some("ERROR") => false,
            _ => return Err(ProviderError::Ambiguous),
        };
        let return_code = body
            .child_text("returnCode")
            .filter(|code| !code.is_empty())
            .ok_or(ProviderError::Ambiguous)?
            .to_owned();
        Ok(Answer {
            ok,
            return_code,
            body,
        })
    }

    /// `TransactionStatus` by `tid` or `mpayTID`. `None` when mPAY24 has no
    /// such transaction.
    async fn transaction_status(
        &self,
        key: &str,
        value: &str,
    ) -> Result<Option<Params>, ProviderError> {
        let answer = self.call("TransactionStatus", &element(key, value)).await?;
        if !answer.ok {
            return match answer.return_code.as_str() {
                "NOT_FOUND" | "NOTFOUND" => Ok(None),
                "ACCESS_DENIED" => Err(ProviderError::Unauthorized),
                _ => Err(ProviderError::Ambiguous),
            };
        }
        let mut params = BTreeMap::new();
        for parameter in answer.body.children_named("parameter") {
            let (Some(name), Some(value)) =
                (parameter.child_text("name"), parameter.child_text("value"))
            else {
                return Err(ProviderError::Ambiguous);
            };
            if params.insert(name.to_owned(), value.to_owned()).is_some() {
                return Err(ProviderError::Ambiguous);
            }
        }
        Ok((!params.is_empty()).then_some(Params(params)))
    }

    /// The `STATUS` of transaction `mpay_tid`, `None` when mPAY24 has no
    /// such transaction.
    async fn status_of(&self, mpay_tid: &str) -> Result<Option<String>, ProviderError> {
        let Some(params) = self.transaction_status("mpayTID", mpay_tid).await? else {
            return Ok(None);
        };
        if params.require("MPAYTID")? != mpay_tid {
            return Err(ProviderError::Mismatch);
        }
        params
            .require("STATUS")
            .map(|status| Some(status.to_owned()))
    }

    /// Builds evidence from a `TransactionStatus` answer for `tid`.
    fn evidence(
        &self,
        expected: &ExpectedPayment,
        tid: &str,
        params: &Params,
    ) -> Result<VerifiedEvidence, ProviderError> {
        let currency = expected.amount.currency();
        let provider_tx_id = params.require("MPAYTID")?;
        if params.require("TID")? != tid
            || !callback::is_number(provider_tx_id)
            || params.require("CURRENCY")? != currency.code()
        {
            return Err(ProviderError::Mismatch);
        }
        let price = params.require("PRICE")?;
        let minor = price
            .parse::<i64>()
            .ok()
            .filter(|minor| callback::is_number(price) && (0..=PRICE_MAX).contains(minor))
            .ok_or(ProviderError::Mismatch)?;
        Ok(VerifiedEvidence {
            amount: Money::new(minor, currency),
            account: self.config.merchant_id.clone(),
            reference: tid.to_owned(),
            provider_tx_id: provider_tx_id.to_owned(),
            outcome: payment_outcome(params.require("STATUS")?),
        })
    }

    async fn lookup_payment(
        &self,
        expected: &ExpectedPayment,
        tid: &str,
    ) -> Result<Option<VerifiedEvidence>, ProviderError> {
        if !is_text(tid, TID_MAX) {
            return Err(ProviderError::InvalidRequest);
        }
        require_cents(expected.amount.currency())?;
        match self.transaction_status("tid", tid).await? {
            Some(params) => self.evidence(expected, tid, &params).map(Some),
            None => Ok(None),
        }
    }

    /// Sends a manual operation on `mpay_tid` and reads the transaction
    /// state it reports. `done` is the state a finished operation leaves.
    async fn operation(
        &self,
        operation: &str,
        children: &str,
        mpay_tid: &str,
        done: &str,
    ) -> Result<OperationResult, ProviderError> {
        let answer = self.call(operation, children).await?;
        if !answer.ok {
            return Err(refused(answer.return_code));
        }
        let Some(transaction) = answer.body.child("transaction") else {
            return Ok(operation_result(OperationOutcome::Pending, None));
        };
        if transaction.child_text("mpayTID") != Some(mpay_tid) {
            return Err(ProviderError::Mismatch);
        }
        let outcome = match transaction.child_text("tStatus") {
            Some(status) if status == done => OperationOutcome::Succeeded,
            Some("FAILED") => OperationOutcome::Failed,
            Some(_) => OperationOutcome::Pending,
            None => return Err(ProviderError::Ambiguous),
        };
        let state_id = transaction
            .child_text("stateID")
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        Ok(operation_result(outcome, state_id))
    }

    /// Pays with the tokenizer token through `AcceptPayment`. The token pays
    /// once, so a `tid` mPAY24 already knows is never paid again: a
    /// `TransactionStatus` runs first, and when it finds the payment, its
    /// evidence is the answer. That keeps a resent start idempotent.
    async fn accept_token(
        &self,
        request: &StartRequest,
        token: &PaymentToken,
    ) -> Result<Started, ProviderError> {
        let tid = &request.expected.reference;
        let amount = cents(request.expected.amount)?;
        let started = |next, evidence| Started {
            provider_ref: tid.clone(),
            next,
            evidence,
        };
        match self.lookup_payment(&request.expected, tid).await {
            Ok(Some(evidence)) => return Ok(started(NextAction::None, Some(evidence))),
            Ok(None) => {}
            // `AcceptPayment` never left.
            Err(ProviderError::Ambiguous) => return Err(ProviderError::NotSent),
            Err(error) => return Err(error),
        }
        let payment = format!(
            r#"<payment xsi:type="etp:PaymentTOKEN">{}{}{}{}</payment>"#,
            element("amount", &amount.to_string()),
            element("currency", request.expected.amount.currency().code()),
            element("manualClearing", manual_clearing(request.mode)),
            element("token", &token.0),
        );
        let confirmation = self
            .config
            .confirmation_url
            .as_deref()
            .map(|url| element("confirmationURL", url))
            .unwrap_or_default();
        let children = format!(
            "{}{}{payment}{}{}{confirmation}",
            element("tid", tid),
            element("pType", "TOKEN"),
            element("successURL", &request.return_url),
            element("errorURL", &request.return_url),
        );
        let answer = self.call("AcceptPayment", &children).await?;
        if !answer.ok {
            return Err(refused(answer.return_code));
        }
        if answer.return_code == "REDIRECT" {
            let url = https_location(&answer)?;
            return Ok(started(NextAction::Redirect { url }, None));
        }
        let evidence = self.lookup_payment(&request.expected, tid).await?;
        Ok(started(NextAction::None, evidence))
    }

    /// The MDXI order for the payment page.
    fn mdxi(&self, request: &StartRequest, price: &str) -> String {
        let description = request.description.as_deref().map(|text| {
            text.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(DESCRIPTION_MAX)
                .collect::<String>()
        });
        let cart = description
            .filter(|text| !text.trim().is_empty())
            .map(|text| {
                format!(
                    "<ShoppingCart>{}</ShoppingCart>",
                    element("Description", &text)
                )
            })
            .unwrap_or_default();
        let confirmation = self
            .config
            .confirmation_url
            .as_deref()
            .map(|url| element("Confirmation", url))
            .unwrap_or_default();
        format!(
            r#"<Order>{tid}<PaymentTypes Enable="true"><Payment Type="CC"/></PaymentTypes>{cart}{clearing}{price}{currency}<URL>{success}{error}{confirmation}{cancel}</URL></Order>"#,
            tid = element("Tid", &request.expected.reference),
            clearing = element("ManualClearing", manual_clearing(request.mode)),
            price = element("Price", price),
            currency = element("Currency", request.expected.amount.currency().code()),
            success = element("Success", &request.return_url),
            error = element("Error", &request.return_url),
            cancel = element("Cancel", &request.cancel_url),
        )
    }
}

impl<C: HttpClient> Provider for Mpay24<C> {
    fn id(&self) -> &str {
        "mpay24"
    }

    /// Creates the tokenizer form with `CreatePaymentToken` (`pType` `CC`).
    /// The page shows `url` in an iframe; `start` pays with the token.
    /// `language` must be two letters and is sent upper case. A token lives
    /// for an hour and pays once.
    fn payment_form<'a>(
        &'a self,
        request: &'a PaymentFormRequest,
    ) -> BoxFuture<'a, Result<Option<PaymentForm>, ProviderError>> {
        Box::pin(async move {
            let children = format!(
                "{}{}",
                element("pType", "CC"),
                language(request.language.as_deref())?
            );
            let answer = self.call("CreatePaymentToken", &children).await?;
            if !answer.ok {
                return Err(refused(answer.return_code));
            }
            let token = answer
                .body
                .child_text("token")
                .filter(|token| !token.is_empty())
                .ok_or(ProviderError::Ambiguous)?
                .to_owned();
            Ok(Some(PaymentForm {
                url: https_location(&answer)?,
                token: PaymentToken(token),
            }))
        })
    }

    /// Creates an Apple Pay (`CreateApplePayToken`, with `domain`) or
    /// Google Pay (`CreateGooglePayToken`) token for the amount. The page
    /// initializes mPAY24's wallet script ([`Environment::wallet_script`])
    /// with `client_key`, the `apiKey`; once the customer authorized,
    /// `start` pays with the token through `AcceptPayment` like a card
    /// token. The amount and currency must not change in between.
    fn wallet_session<'a>(
        &'a self,
        request: &'a WalletRequest,
    ) -> BoxFuture<'a, Result<Option<WalletSession>, ProviderError>> {
        Box::pin(async move {
            let operation = match request.wallet {
                Wallet::ApplePay => "CreateApplePayToken",
                Wallet::GooglePay => "CreateGooglePayToken",
                _ => return Ok(None),
            };
            let domain = match (&request.domain, request.wallet) {
                (Some(domain), Wallet::ApplePay) if is_url(domain) && is_text(domain, 255) => {
                    element("domain", domain)
                }
                (Some(_), Wallet::ApplePay) => return Err(ProviderError::InvalidRequest),
                _ => String::new(),
            };
            let children = format!(
                "{}{}{domain}{}",
                element("amount", &cents(request.amount)?.to_string()),
                element("currency", request.amount.currency().code()),
                language(request.language.as_deref())?,
            );
            let answer = self.call(operation, &children).await?;
            if !answer.ok {
                return Err(refused(answer.return_code));
            }
            let field = |name: &str| {
                answer
                    .body
                    .child_text(name)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .ok_or(ProviderError::Ambiguous)
            };
            Ok(Some(WalletSession {
                client_key: field("apiKey")?,
                token: PaymentToken(field("token")?),
            }))
        })
    }

    /// With a `payment_token`, pays with it through `AcceptPayment`;
    /// otherwise opens the payment page with `SelectPayment`. `Tid` is the
    /// order reference, which is also the returned `provider_ref`.
    /// `Authorize` sets manual clearing so the card is only reserved;
    /// `Immediate` clears at once.
    fn start<'a>(
        &'a self,
        request: &'a StartRequest,
    ) -> BoxFuture<'a, Result<Started, ProviderError>> {
        Box::pin(async move {
            let tid = &request.expected.reference;
            let valid = matches!(
                request.mode,
                AttemptMode::Immediate | AttemptMode::Authorize
            ) && request.expected.account == self.config.merchant_id
                && is_text(tid, TID_MAX)
                && is_url(&request.return_url)
                && is_url(&request.cancel_url);
            if !valid {
                return Err(ProviderError::InvalidRequest);
            }
            if let Some(token) = &request.payment_token {
                return self.accept_token(request, token).await;
            }
            let price = price(request.expected.amount)?;
            let mdxi = self.mdxi(request, &price);
            if mdxi.len() > MDXI_MAX {
                return Err(ProviderError::InvalidRequest);
            }
            let answer = self.call("SelectPayment", &element("mdxi", &mdxi)).await?;
            if !answer.ok {
                return Err(refused(answer.return_code));
            }
            Ok(Started {
                provider_ref: tid.clone(),
                next: NextAction::Redirect {
                    url: https_location(&answer)?,
                },
                evidence: None,
            })
        })
    }

    /// mPAY24 never asks for a separate confirm, so this is a lookup. No
    /// transaction yet is [`ProviderError::InvalidRequest`].
    fn confirm<'a>(
        &'a self,
        request: &'a ConfirmRequest,
    ) -> BoxFuture<'a, Result<VerifiedEvidence, ProviderError>> {
        Box::pin(async move {
            self.lookup_payment(&request.expected, &request.provider_ref)
                .await?
                .ok_or(ProviderError::InvalidRequest)
        })
    }

    /// `ManualClear` for `amount`, at most the reserved amount.
    fn capture<'a>(
        &'a self,
        request: &'a CaptureRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        Box::pin(async move {
            let mpay_tid = mpay_tid(&request.provider_tx_id)?;
            let amount = cents(request.amount)?;
            let details = format!(
                "<clearingDetails>{}{}</clearingDetails>",
                element("mpayTID", mpay_tid),
                element("amount", &amount.to_string())
            );
            self.operation("ManualClear", &details, mpay_tid, "BILLED")
                .await
        })
    }

    /// `ManualReverse` of a reservation.
    fn void<'a>(
        &'a self,
        request: &'a VoidRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        Box::pin(async move {
            let mpay_tid = mpay_tid(&request.provider_tx_id)?;
            self.operation(
                "ManualReverse",
                &element("mpayTID", mpay_tid),
                mpay_tid,
                "REVERSED",
            )
            .await
        })
    }

    /// `ManualCredit` for `amount`, at most the billed amount. mPAY24 allows
    /// one credit per transaction and its status can't tell two apart, so a
    /// `TransactionStatus` by `mpayTID` runs first: `STATUS` `CREDITED`
    /// refuses with [`ProviderError::InvalidRequest`] and sends nothing. An
    /// ambiguous status answer is [`ProviderError::NotSent`], since the
    /// credit never left.
    fn refund<'a>(
        &'a self,
        request: &'a RefundRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        Box::pin(async move {
            let mpay_tid = mpay_tid(&request.provider_tx_id)?;
            let amount = cents(request.amount)?;
            match self.status_of(mpay_tid).await {
                Ok(Some(status)) if status == "CREDITED" => {
                    return Err(ProviderError::InvalidRequest);
                }
                Ok(_) => {}
                Err(ProviderError::Ambiguous) => return Err(ProviderError::NotSent),
                Err(error) => return Err(error),
            }
            let children = format!(
                "{}{}",
                element("mpayTID", mpay_tid),
                element("amount", &amount.to_string())
            );
            let result = self
                .operation("ManualCredit", &children, mpay_tid, "CREDITED")
                .await?;
            // Without a `stateID`, `lookup_operation` cannot tie a later
            // `CREDITED` to this refund; returning `Pending` would strand it
            // where reconciliation never reports it and `resolve_operation`
            // refuses it.
            if result.outcome == OperationOutcome::Pending && result.provider_op_ref.is_none() {
                return Err(ProviderError::Ambiguous);
            }
            Ok(result)
        })
    }

    /// Does nothing and returns `Ok`: mPAY24 has no way to close a payment
    /// page. A customer who still pays on it is a late payment, which the
    /// consumer compensates through `VerifiedLatePayment`.
    fn cancel_start<'a>(
        &'a self,
        _: &'a CancelStartRequest,
    ) -> BoxFuture<'a, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }

    /// `TransactionStatus` by `tid` (the `provider_ref`).
    fn lookup<'a>(
        &'a self,
        request: &'a LookupRequest,
    ) -> BoxFuture<'a, Result<Option<VerifiedEvidence>, ProviderError>> {
        Box::pin(self.lookup_payment(&request.expected, &request.provider_ref))
    }

    /// `TransactionStatus` by `mpayTID`, read against the operation kind.
    /// A state that does not show the operation yet is `Ok(None)`. A refund
    /// is `Succeeded` on `CREDITED` only with a `provider_op_ref`, which only
    /// an accepted `ManualCredit` of this operation hands out; without one
    /// the credit can't be tied to this operation and the answer is
    /// `Ok(None)`.
    fn lookup_operation<'a>(
        &'a self,
        request: &'a OperationLookup,
    ) -> BoxFuture<'a, Result<Option<OperationResult>, ProviderError>> {
        Box::pin(async move {
            let mpay_tid = mpay_tid(&request.provider_tx_id)?;
            if !matches!(
                request.kind,
                OperationKind::Capture | OperationKind::Void | OperationKind::Refund
            ) {
                return Err(ProviderError::InvalidRequest);
            }
            let Some(status) = self.status_of(mpay_tid).await? else {
                return Ok(None);
            };
            let tied = request.provider_op_ref.is_some();
            let outcome = match (request.kind, status.as_str()) {
                (OperationKind::Capture, "BILLED" | "CREDITED")
                | (OperationKind::Void, "REVERSED") => OperationOutcome::Succeeded,
                (OperationKind::Refund, "CREDITED") if tied => OperationOutcome::Succeeded,
                (OperationKind::Capture | OperationKind::Void, "RESERVED")
                | (OperationKind::Refund, "BILLED" | "CREDITED") => return Ok(None),
                (_, "ERROR")
                | (OperationKind::Capture, "REVERSED")
                | (OperationKind::Void, "BILLED" | "CREDITED")
                | (OperationKind::Refund, "RESERVED" | "REVERSED") => OperationOutcome::Failed,
                _ => OperationOutcome::Pending,
            };
            Ok(Some(operation_result(outcome, None)))
        })
    }

    /// Reads `TID` from the confirmation callback. mPAY24 sends it as a
    /// `GET`, so it comes from `query`; a callback without a query falls
    /// back to the body, for a `POST`. Callbacks carry no signature; look
    /// the reference up. Never returns `None`. With `check_source_ip`, the
    /// peer address must be one mPAY24 publishes.
    fn verify_webhook<'a>(
        &'a self,
        webhook: &'a Webhook,
    ) -> BoxFuture<'a, Result<Option<WebhookRef>, ProviderError>> {
        Box::pin(async move {
            if self.config.check_source_ip
                && !webhook
                    .remote_addr
                    .is_some_and(|addr| self.config.environment.is_confirmation_source(addr))
            {
                return Err(ProviderError::InvalidWebhook);
            }
            let raw = if webhook.query.is_empty() {
                webhook.body.as_slice()
            } else {
                webhook.query.as_bytes()
            };
            callback::tid(raw)
                .map(|provider_ref| Some(WebhookRef { provider_ref }))
                .ok_or(ProviderError::InvalidWebhook)
        })
    }
}

/// A parsed `{operation}Response`.
struct Answer {
    ok: bool,
    return_code: String,
    body: soap::Element,
}

/// `TransactionStatus` name/value parameters.
struct Params(BTreeMap<String, String>);

impl Params {
    /// A parameter every transaction has; missing means a malformed answer.
    fn require(&self, name: &str) -> Result<&str, ProviderError> {
        self.0
            .get(name)
            .map(String::as_str)
            .ok_or(ProviderError::Ambiguous)
    }
}

/// Maps the `STATUS` of a payment. States this adapter can't place, such
/// as `SUSPENDED` or a chargeback, stay `Pending`. `ERROR` is `Pending` too:
/// the customer can retry on the same payment page under the same `Tid`, and
/// a `Failed` attempt would hide a later `BILLED` one.
/// The `language` element: two letters, sent upper case.
fn language(code: Option<&str>) -> Result<String, ProviderError> {
    match code {
        None => Ok(String::new()),
        Some(code) if code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic()) => {
            Ok(element("language", &code.to_ascii_uppercase()))
        }
        Some(_) => Err(ProviderError::InvalidRequest),
    }
}

fn payment_outcome(status: &str) -> ProviderOutcome {
    match status {
        "RESERVED" => ProviderOutcome::Authorized,
        "BILLED" | "CREDITED" => ProviderOutcome::Paid,
        "REVERSED" => ProviderOutcome::Cancelled,
        _ => ProviderOutcome::Pending,
    }
}

/// The `location` of an `OK` answer, which must be `https`. Missing is a
/// malformed answer.
fn https_location(answer: &Answer) -> Result<String, ProviderError> {
    answer
        .body
        .child_text("location")
        .filter(|url| url.starts_with("https://"))
        .map(str::to_owned)
        .ok_or(ProviderError::Ambiguous)
}

/// The manual clearing flag: `Authorize` only reserves the amount,
/// `Immediate` bills at once.
fn manual_clearing(mode: AttemptMode) -> &'static str {
    match mode {
        AttemptMode::Authorize => "true",
        _ => "false",
    }
}

/// A definite `ERROR` answer to a payment or manual operation.
fn refused(return_code: String) -> ProviderError {
    if return_code == "ACCESS_DENIED" {
        ProviderError::Unauthorized
    } else {
        ProviderError::Declined { code: return_code }
    }
}

fn operation_result(outcome: OperationOutcome, provider_op_ref: Option<String>) -> OperationResult {
    OperationResult {
        outcome,
        provider_op_ref,
        amount: None,
    }
}

/// mPAY24 counts in cents, so only two-decimal currencies fit.
fn require_cents(currency: Currency) -> Result<(), ProviderError> {
    if currency.exponent() == 2 {
        Ok(())
    } else {
        Err(ProviderError::InvalidRequest)
    }
}

/// MDXI `Price`, an exact two-decimal string such as `120.50`.
fn price(amount: Money) -> Result<String, ProviderError> {
    require_cents(amount.currency())?;
    let minor = amount.minor();
    if !(1..=PRICE_MAX).contains(&minor) {
        return Err(ProviderError::InvalidRequest);
    }
    Ok(format!("{}.{:02}", minor / 100, minor % 100))
}

/// A SOAP `amount`, an unsigned 32-bit count of cents.
fn cents(amount: Money) -> Result<u32, ProviderError> {
    require_cents(amount.currency())?;
    u32::try_from(amount.minor())
        .ok()
        .filter(|cents| *cents > 0)
        .ok_or(ProviderError::InvalidRequest)
}

/// An `mpayTID`, an unsigned 64-bit number.
fn mpay_tid(value: &str) -> Result<&str, ProviderError> {
    if callback::is_number(value) && value.parse::<u64>().is_ok() {
        Ok(value)
    } else {
        Err(ProviderError::InvalidRequest)
    }
}

/// Non-empty, at most `max` characters, no control characters.
fn is_text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.chars().count() <= max && !value.chars().any(char::is_control)
}

/// An MDXI `URLType`: `http://` or `https://` and 5 to 2040 more characters.
fn is_url(value: &str) -> bool {
    value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
        .is_some_and(|rest| rest.chars().count() >= 5 && is_text(rest, 2040))
}

/// Standard base64 with padding, for the Basic auth header.
fn base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let bytes = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = u32::from(bytes[0]) << 16 | u32::from(bytes[1]) << 8 | u32::from(bytes[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc_4648_vectors() {
        let cases = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ];
        for (input, output) in cases {
            assert_eq!(base64(input.as_bytes()), output);
        }
    }

    #[test]
    fn price_is_exact_and_bounded() {
        let eur = Currency::new("EUR", 2).unwrap();
        assert_eq!(price(Money::new(12_050, eur)).unwrap(), "120.50");
        assert_eq!(price(Money::new(7, eur)).unwrap(), "0.07");
        assert_eq!(price(Money::new(PRICE_MAX, eur)).unwrap(), "999999999.99");
        assert_eq!(
            price(Money::new(PRICE_MAX + 1, eur)),
            Err(ProviderError::InvalidRequest)
        );
        assert_eq!(
            price(Money::new(0, eur)),
            Err(ProviderError::InvalidRequest)
        );
        let jpy = Currency::new("JPY", 0).unwrap();
        assert_eq!(
            price(Money::new(100, jpy)),
            Err(ProviderError::InvalidRequest)
        );
    }

    #[test]
    fn unknown_states_stay_pending() {
        assert_eq!(payment_outcome("SUSPENDED"), ProviderOutcome::Pending);
        assert_eq!(payment_outcome("BILLED_REVERSAL"), ProviderOutcome::Pending);
    }
}
