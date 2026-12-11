//! PayPal REST shapes the adapter reads and writes, and how they map to
//! `orderable` evidence and operation outcomes.

use orderable::Currency;
use orderable::lifecycle::{ExpectedPayment, ProviderOutcome, VerifiedEvidence};
use orderable_provider::{OperationOutcome, OperationResult, ProviderError};
use serde::{Deserialize, Serialize};

use crate::amount;

/// A PayPal amount: currency code and decimal string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Amount {
    pub currency_code: String,
    pub value: String,
}

/// `POST /v1/oauth2/token` answer.
#[derive(Deserialize)]
pub(crate) struct TokenResponse {
    pub access_token: String,
    pub expires_in: u64,
}

/// An Orders v2 order.
#[derive(Deserialize)]
pub(crate) struct Order {
    pub id: String,
    pub intent: String,
    pub status: String,
    pub purchase_units: Vec<PurchaseUnit>,
}

/// `POST /v2/checkout/orders` answer; only the id and links matter.
#[derive(Deserialize)]
pub(crate) struct CreatedOrder {
    pub id: String,
    #[serde(default)]
    pub links: Vec<Link>,
}

#[derive(Deserialize)]
pub(crate) struct Link {
    pub href: String,
    pub rel: String,
}

#[derive(Deserialize)]
pub(crate) struct PurchaseUnit {
    pub amount: Amount,
    pub custom_id: Option<String>,
    pub payee: Option<Payee>,
    #[serde(default)]
    pub payments: Payments,
}

#[derive(Deserialize)]
pub(crate) struct Payee {
    pub merchant_id: Option<String>,
}

#[derive(Default, Deserialize)]
pub(crate) struct Payments {
    #[serde(default)]
    pub captures: Vec<Payment>,
    #[serde(default)]
    pub authorizations: Vec<Payment>,
}

/// A capture, authorization or refund.
#[derive(Deserialize)]
pub(crate) struct Payment {
    pub id: String,
    pub status: String,
    pub amount: Option<Amount>,
    pub supplementary_data: Option<SupplementaryData>,
}

#[derive(Deserialize)]
pub(crate) struct SupplementaryData {
    pub related_ids: Option<RelatedIds>,
}

#[derive(Deserialize)]
pub(crate) struct RelatedIds {
    pub order_id: Option<String>,
}

impl Payment {
    /// The order a capture, authorization or refund belongs to.
    pub fn order_id(&self) -> Option<&str> {
        self.supplementary_data
            .as_ref()?
            .related_ids
            .as_ref()?
            .order_id
            .as_deref()
    }
}

/// A PayPal error body.
#[derive(Deserialize)]
pub(crate) struct ErrorBody {
    pub name: Option<String>,
    #[serde(default)]
    pub details: Vec<ErrorDetail>,
}

#[derive(Deserialize)]
pub(crate) struct ErrorDetail {
    pub issue: String,
}

impl ErrorBody {
    /// The most specific reason code: the first detail's issue, else the
    /// error name.
    pub fn code(body: &[u8]) -> String {
        serde_json::from_slice::<ErrorBody>(body)
            .ok()
            .and_then(|error| {
                error
                    .details
                    .into_iter()
                    .next()
                    .map(|detail| detail.issue)
                    .or(error.name)
            })
            .unwrap_or_else(|| "UNPROCESSABLE_ENTITY".to_owned())
    }
}

/// `POST /v1/notifications/verify-webhook-signature` answer.
#[derive(Deserialize)]
pub(crate) struct Verification {
    pub verification_status: String,
}

/// The part of a webhook event the adapter reads before looking it up.
#[derive(Deserialize)]
pub(crate) struct Event {
    pub event_type: String,
    pub resource: EventResource,
}

#[derive(Deserialize)]
pub(crate) struct EventResource {
    pub id: Option<String>,
    pub supplementary_data: Option<SupplementaryData>,
}

impl Event {
    /// The order the event is about: the related order of a capture,
    /// authorization or refund, or the resource itself for order events.
    pub fn order_id(&self) -> Option<&str> {
        let related = self
            .resource
            .supplementary_data
            .as_ref()
            .and_then(|data| data.related_ids.as_ref())
            .and_then(|ids| ids.order_id.as_deref());
        related.or_else(|| {
            self.event_type
                .starts_with("CHECKOUT.ORDER.")
                .then_some(self.resource.id.as_deref())
                .flatten()
        })
    }
}

/// Builds evidence from an order the adapter fetched. A purchase unit with
/// another reference or payee is [`ProviderError::Mismatch`].
///
/// `provider_tx_id` is the capture id for `CAPTURE` orders once captured,
/// the authorization id for `AUTHORIZE` orders once authorized, and the
/// order id before that. A captured authorization still reports
/// `Authorized` with the authorization id: captures arrive through the
/// capture operation, never as attempt evidence.
pub(crate) fn evidence(
    order: &Order,
    expected: &ExpectedPayment,
    merchant_id: &str,
) -> Result<VerifiedEvidence, ProviderError> {
    let [unit] = order.purchase_units.as_slice() else {
        return Err(ProviderError::Mismatch);
    };
    let reference = unit.custom_id.as_deref().ok_or(ProviderError::Mismatch)?;
    let account = unit
        .payee
        .as_ref()
        .and_then(|payee| payee.merchant_id.as_deref())
        .ok_or(ProviderError::Mismatch)?;
    if reference != expected.reference || account != merchant_id {
        return Err(ProviderError::Mismatch);
    }

    let (payment, outcome) = match order.intent.as_str() {
        "CAPTURE" => match unit.payments.captures.last() {
            Some(capture) => (Some(capture), capture_outcome(&capture.status)?),
            None => (None, order_outcome(&order.status)?),
        },
        "AUTHORIZE" => match unit.payments.authorizations.last() {
            Some(authorization) => (
                Some(authorization),
                authorization_outcome(&authorization.status)?,
            ),
            None => (None, order_outcome(&order.status)?),
        },
        _ => return Err(ProviderError::Ambiguous),
    };
    let (provider_tx_id, reported) = match payment {
        Some(payment) => (
            payment.id.clone(),
            payment.amount.as_ref().ok_or(ProviderError::Ambiguous)?,
        ),
        None => (order.id.clone(), &unit.amount),
    };
    let amount = amount::parse(reported)?;
    if amount.currency() != expected.amount.currency() {
        return Err(ProviderError::Mismatch);
    }
    Ok(VerifiedEvidence {
        amount,
        account: account.to_owned(),
        reference: reference.to_owned(),
        provider_tx_id,
        outcome,
    })
}

/// An order without payments yet. `APPROVED` stays `RequiresAction`: the
/// payer approved, but the merchant's confirm is still owed.
fn order_outcome(status: &str) -> Result<ProviderOutcome, ProviderError> {
    match status {
        "CREATED" | "SAVED" | "APPROVED" | "PAYER_ACTION_REQUIRED" => {
            Ok(ProviderOutcome::RequiresAction)
        }
        "COMPLETED" => Ok(ProviderOutcome::Pending),
        "VOIDED" => Ok(ProviderOutcome::Cancelled),
        _ => Err(ProviderError::Ambiguous),
    }
}

fn capture_outcome(status: &str) -> Result<ProviderOutcome, ProviderError> {
    match status {
        "COMPLETED" | "PARTIALLY_REFUNDED" | "REFUNDED" => Ok(ProviderOutcome::Paid),
        "PENDING" => Ok(ProviderOutcome::Pending),
        "DECLINED" | "FAILED" => Ok(ProviderOutcome::Failed),
        _ => Err(ProviderError::Ambiguous),
    }
}

fn authorization_outcome(status: &str) -> Result<ProviderOutcome, ProviderError> {
    match status {
        "CREATED" | "CAPTURED" | "PARTIALLY_CAPTURED" => Ok(ProviderOutcome::Authorized),
        "PENDING" => Ok(ProviderOutcome::Pending),
        "DENIED" => Ok(ProviderOutcome::Failed),
        "VOIDED" | "EXPIRED" => Ok(ProviderOutcome::Cancelled),
        _ => Err(ProviderError::Ambiguous),
    }
}

/// The result of a capture or refund, from the capture or refund object. An
/// amount in a currency other than `currency` is [`ProviderError::Mismatch`].
pub(crate) fn operation_result(
    payment: &Payment,
    currency: Currency,
) -> Result<OperationResult, ProviderError> {
    let outcome = match payment.status.as_str() {
        "COMPLETED" | "PARTIALLY_REFUNDED" | "REFUNDED" => OperationOutcome::Succeeded,
        "PENDING" => OperationOutcome::Pending,
        "DECLINED" | "FAILED" | "CANCELLED" => OperationOutcome::Failed,
        _ => return Err(ProviderError::Ambiguous),
    };
    let amount = payment
        .amount
        .as_ref()
        .map(|amount| amount::parse_in(amount, currency))
        .transpose()?;
    Ok(OperationResult {
        outcome,
        provider_op_ref: Some(payment.id.clone()),
        amount,
    })
}
