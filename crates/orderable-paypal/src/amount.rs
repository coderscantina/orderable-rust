//! Exact conversion between `Money` and PayPal's decimal amount strings.

use orderable::{Currency, Money};
use orderable_provider::ProviderError;

use crate::api::Amount;

/// Currencies PayPal's REST API accepts, with the decimals it allows.
const CURRENCIES: [(&str, u8); 25] = [
    ("AUD", 2),
    ("BRL", 2),
    ("CAD", 2),
    ("CHF", 2),
    ("CNY", 2),
    ("CZK", 2),
    ("DKK", 2),
    ("EUR", 2),
    ("GBP", 2),
    ("HKD", 2),
    ("HUF", 0),
    ("ILS", 2),
    ("JPY", 0),
    ("MXN", 2),
    ("MYR", 2),
    ("NOK", 2),
    ("NZD", 2),
    ("PHP", 2),
    ("PLN", 2),
    ("RUB", 2),
    ("SEK", 2),
    ("SGD", 2),
    ("THB", 2),
    ("TWD", 0),
    ("USD", 2),
];

/// The currency PayPal uses for `code`, or `None` when PayPal doesn't
/// support it.
fn paypal_currency(code: &str) -> Option<Currency> {
    CURRENCIES
        .iter()
        .find(|(known, _)| *known == code)
        .and_then(|(known, decimals)| Currency::new(known, *decimals).ok())
}

/// Formats a positive amount as PayPal's decimal string. The currency must
/// be one PayPal supports, with the exponent PayPal uses for it.
pub(crate) fn format(money: Money) -> Result<Amount, ProviderError> {
    let currency = money.currency();
    if paypal_currency(currency.code()) != Some(currency) || money.minor() <= 0 {
        return Err(ProviderError::InvalidRequest);
    }
    let digits = money.minor().to_string();
    let exponent = usize::from(currency.exponent());
    let value = if exponent == 0 {
        digits
    } else {
        let padded = format!("{digits:0>width$}", width = exponent + 1);
        let (whole, fraction) = padded.split_at(padded.len() - exponent);
        format!("{whole}.{fraction}")
    };
    Ok(Amount {
        currency_code: currency.code().to_owned(),
        value,
    })
}

/// Parses a PayPal amount that must be in `currency`; another currency is
/// [`ProviderError::Mismatch`].
pub(crate) fn parse_in(amount: &Amount, currency: Currency) -> Result<Money, ProviderError> {
    let money = parse(amount)?;
    if money.currency() == currency {
        Ok(money)
    } else {
        Err(ProviderError::Mismatch)
    }
}

/// Parses a PayPal amount exactly. An unknown currency, a malformed value or
/// more decimals than the currency allows is [`ProviderError::Mismatch`].
pub(crate) fn parse(amount: &Amount) -> Result<Money, ProviderError> {
    let currency = paypal_currency(&amount.currency_code).ok_or(ProviderError::Mismatch)?;
    let (whole, fraction) = match amount.value.split_once('.') {
        Some((whole, fraction)) if !fraction.is_empty() => (whole, fraction),
        Some(_) => return Err(ProviderError::Mismatch),
        None => (amount.value.as_str(), ""),
    };
    let exponent = usize::from(currency.exponent());
    let all_digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if whole.is_empty() || !all_digits(whole) || !all_digits(fraction) || fraction.len() > exponent
    {
        return Err(ProviderError::Mismatch);
    }
    let mut minor = 0i128;
    let padding = std::iter::repeat_n(b'0', exponent - fraction.len());
    for byte in whole.bytes().chain(fraction.bytes()).chain(padding) {
        minor = minor * 10 + i128::from(byte - b'0');
        if minor > i128::from(i64::MAX) {
            return Err(ProviderError::Mismatch);
        }
    }
    let minor = i64::try_from(minor).map_err(|_| ProviderError::Mismatch)?;
    Ok(Money::new(minor, currency))
}
