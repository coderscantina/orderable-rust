//! `Stripe-Signature` verification: HMAC-SHA256 over `"{t}.{body}"`.

use hmac::{Hmac, Mac};
use orderable_provider::{ProviderError, Webhook, WebhookRef};
use sha2::Sha256;

use crate::wire::Event;

/// How far a signature timestamp may be from now, either way.
const TOLERANCE_SECS: u64 = 300;

/// Checks the signature and returns the PaymentIntent the event is about, or
/// `None` for a signed event about anything else.
pub(crate) fn verify(
    webhook: &Webhook,
    secret: &str,
    now_unix_secs: u64,
) -> Result<Option<WebhookRef>, ProviderError> {
    if secret.is_empty() {
        return Err(ProviderError::InvalidWebhook);
    }
    let header = webhook
        .header("Stripe-Signature")
        .ok_or(ProviderError::InvalidWebhook)?;
    let mut timestamp = None;
    let mut signatures = Vec::new();
    for part in header.split(',') {
        match part.trim().split_once('=') {
            Some(("t", value)) => timestamp = value.parse::<u64>().ok(),
            Some(("v1", value)) => signatures.extend(decode_hex(value)),
            _ => {}
        }
    }
    let timestamp = timestamp.ok_or(ProviderError::InvalidWebhook)?;
    if signatures.is_empty() || timestamp.abs_diff(now_unix_secs) > TOLERANCE_SECS {
        return Err(ProviderError::InvalidWebhook);
    }

    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|_| ProviderError::InvalidWebhook)?;
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(&webhook.body);
    // verify_slice compares in constant time.
    if !signatures
        .iter()
        .any(|signature| mac.clone().verify_slice(signature).is_ok())
    {
        return Err(ProviderError::InvalidWebhook);
    }

    let event: Event =
        serde_json::from_slice(&webhook.body).map_err(|_| ProviderError::InvalidWebhook)?;
    let object = event.data.object;
    let provider_ref = match object.object.as_str() {
        "payment_intent" => object.id,
        "charge" | "refund" => object.payment_intent,
        _ => None,
    };
    Ok(provider_ref.map(|provider_ref| WebhookRef { provider_ref }))
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    text.as_bytes()
        .chunks(2)
        .map(|pair| {
            let digit = |byte: u8| char::from(byte).to_digit(16);
            Some((digit(pair[0])? * 16 + digit(pair[1])?) as u8)
        })
        .collect()
}
