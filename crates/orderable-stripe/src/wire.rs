//! Stripe wire format: the response fields the adapter reads, form
//! encoding and the status code mapping.

use std::collections::BTreeMap;

use orderable_provider::ProviderError;
use serde::Deserialize;

/// Metadata key that carries the order reference on a PaymentIntent.
pub(crate) const REFERENCE_KEY: &str = "orderable_reference";
/// Metadata key that carries the operation id on a refund.
pub(crate) const OPERATION_KEY: &str = "orderable_operation";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum IntentStatus {
    RequiresPaymentMethod,
    RequiresConfirmation,
    RequiresAction,
    Processing,
    RequiresCapture,
    Succeeded,
    Canceled,
}

#[derive(Debug, Deserialize)]
pub(crate) struct PaymentIntent {
    pub id: String,
    pub status: IntentStatus,
    pub amount: i64,
    #[serde(default)]
    pub amount_received: i64,
    pub currency: String,
    pub livemode: bool,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
    pub next_action: Option<IntentNextAction>,
    pub client_secret: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct IntentNextAction {
    pub redirect_to_url: Option<RedirectToUrl>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RedirectToUrl {
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RefundStatus {
    Pending,
    RequiresAction,
    Succeeded,
    Failed,
    Canceled,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Refund {
    pub id: String,
    pub status: RefundStatus,
    pub amount: i64,
    pub currency: String,
    pub payment_intent: Option<String>,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RefundList {
    pub data: Vec<Refund>,
    pub has_more: bool,
}

/// A page of payment method configurations.
#[derive(Debug, Deserialize)]
pub(crate) struct PaymentMethodConfigurations {
    pub data: Vec<PaymentMethodConfiguration>,
}

/// One payment method configuration: flags, then one object per payment
/// method type with `available` and `display_preference.value`.
#[derive(Debug, Deserialize)]
pub(crate) struct PaymentMethodConfiguration {
    #[serde(default)]
    pub is_default: bool,
    #[serde(flatten)]
    pub methods: BTreeMap<String, serde_json::Value>,
}

impl PaymentMethodConfiguration {
    /// The types that are available and displayed, in name order.
    pub fn enabled_types(self) -> Vec<String> {
        self.methods
            .into_iter()
            .filter(|(_, method)| {
                method["available"] == true && method["display_preference"]["value"] == "on"
            })
            .map(|(kind, _)| kind)
            .collect()
    }
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ErrorDetail {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub code: Option<String>,
    pub decline_code: Option<String>,
}

/// A webhook event, reduced to the object it is about.
#[derive(Debug, Deserialize)]
pub(crate) struct Event {
    pub data: EventData,
}

#[derive(Debug, Deserialize)]
pub(crate) struct EventData {
    pub object: EventObject,
}

#[derive(Debug, Deserialize)]
pub(crate) struct EventObject {
    pub object: String,
    /// Absent on events like `balance.available`.
    #[serde(default)]
    pub id: Option<String>,
    pub payment_intent: Option<String>,
}

/// Maps a non-2xx Stripe answer to the error the consumer acts on.
pub(crate) fn status_error(status: u16, body: &[u8]) -> ProviderError {
    let detail = serde_json::from_slice::<ErrorBody>(body)
        .ok()
        .map(|body| body.error);
    let declined = |detail: Option<ErrorDetail>| ProviderError::Declined {
        code: detail
            .and_then(|detail| detail.decline_code.or(detail.code))
            .unwrap_or_else(|| "card_declined".into()),
    };
    match status {
        402 => declined(detail),
        400 if detail
            .as_ref()
            .is_some_and(|detail| detail.kind.as_deref() == Some("card_error")) =>
        {
            declined(detail)
        }
        401 | 403 => ProviderError::Unauthorized,
        // 409: a concurrent request holds the idempotency key.
        409 | 429 | 500..=599 => ProviderError::Ambiguous,
        400..=499 => ProviderError::InvalidRequest,
        _ => ProviderError::Ambiguous,
    }
}

/// An `application/x-www-form-urlencoded` body in insertion order.
#[derive(Debug, Default)]
pub(crate) struct Form(Vec<(String, String)>);

impl Form {
    pub fn field(mut self, name: &str, value: impl Into<String>) -> Self {
        self.0.push((name.into(), value.into()));
        self
    }

    pub fn encode(&self) -> String {
        let mut out = String::new();
        for (index, (name, value)) in self.0.iter().enumerate() {
            if index > 0 {
                out.push('&');
            }
            percent_encode(name, &mut out);
            out.push('=');
            percent_encode(value, &mut out);
        }
        out
    }
}

fn percent_encode(text: &str, out: &mut String) {
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
}

/// Accepts a Stripe object id (`pi_...`, `re_...`) for use in a path or
/// query, so consumer input can't change the URL.
pub(crate) fn object_id(id: &str) -> Result<&str, ProviderError> {
    let valid = !id.is_empty()
        && id.len() <= 255
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    valid.then_some(id).ok_or(ProviderError::InvalidRequest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_brackets_and_reserved_bytes() {
        let form = Form::default()
            .field("metadata[orderable_reference]", "order 17&x")
            .field("amount", "100");
        assert_eq!(
            form.encode(),
            "metadata%5Borderable_reference%5D=order%2017%26x&amount=100"
        );
    }

    #[test]
    fn object_ids_reject_path_characters() {
        assert_eq!(object_id("pi_3Abc"), Ok("pi_3Abc"));
        assert_eq!(object_id("pi_1/../x"), Err(ProviderError::InvalidRequest));
        assert_eq!(object_id(""), Err(ProviderError::InvalidRequest));
    }
}
