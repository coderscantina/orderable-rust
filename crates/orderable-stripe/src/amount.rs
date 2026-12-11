//! Exact conversion between `Money` and Stripe's integer amounts.
//!
//! Stripe sends most currencies with two decimals, a fixed list with none
//! and a few with three. ISK and UGX are zero-decimal in ISO terms but Stripe
//! still expects them with two decimals that are always `00`. Converting
//! through each side's exponent covers all of these without special cases.

use orderable::{Currency, Money};
use orderable_provider::ProviderError;

const ZERO_DECIMAL: [&str; 15] = [
    "BIF", "CLP", "DJF", "GNF", "JPY", "KMF", "KRW", "MGA", "PYG", "RWF", "VND", "VUV", "XAF",
    "XOF", "XPF",
];
const THREE_DECIMAL: [&str; 5] = ["BHD", "JOD", "KWD", "OMR", "TND"];

/// Decimals Stripe uses for `code` in API amounts.
fn stripe_exponent(code: &str) -> u8 {
    if ZERO_DECIMAL.contains(&code) {
        0
    } else if THREE_DECIMAL.contains(&code) {
        3
    } else {
        2
    }
}

/// Rescales `amount` from `from` to `to` decimals, or `None` when it would
/// lose precision or overflow.
fn rescale(amount: i64, from: u8, to: u8) -> Option<i64> {
    let amount = i128::from(amount);
    let scaled = if to >= from {
        amount.checked_mul(10_i128.pow(u32::from(to - from)))?
    } else {
        let factor = 10_i128.pow(u32::from(from - to));
        if amount % factor != 0 {
            return None;
        }
        amount / factor
    };
    i64::try_from(scaled).ok()
}

/// Stripe's lowercase currency code for `currency`.
pub(crate) fn stripe_currency(currency: Currency) -> String {
    currency.code().to_ascii_lowercase()
}

/// The Stripe amount for a positive `money`. An amount Stripe can't hold
/// exactly is [`ProviderError::InvalidRequest`].
pub(crate) fn to_stripe(money: Money) -> Result<i64, ProviderError> {
    if money.minor() <= 0 {
        return Err(ProviderError::InvalidRequest);
    }
    let currency = money.currency();
    rescale(
        money.minor(),
        currency.exponent(),
        stripe_exponent(currency.code()),
    )
    .ok_or(ProviderError::InvalidRequest)
}

/// Reads a Stripe amount in `stripe_currency` as `Money` of `expected`.
/// Another currency, or more precision than `expected` holds, is
/// [`ProviderError::Mismatch`].
pub(crate) fn from_stripe(
    amount: i64,
    stripe_currency_code: &str,
    expected: Currency,
) -> Result<Money, ProviderError> {
    if !stripe_currency_code.eq_ignore_ascii_case(expected.code()) {
        return Err(ProviderError::Mismatch);
    }
    rescale(
        amount,
        stripe_exponent(expected.code()),
        expected.exponent(),
    )
    .map(|minor| Money::new(minor, expected))
    .ok_or(ProviderError::Mismatch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn money(minor: i64, code: &str, exponent: u8) -> Money {
        Money::new(minor, Currency::new(code, exponent).unwrap())
    }

    #[test]
    fn converts_through_both_exponents() {
        assert_eq!(to_stripe(money(1_099, "EUR", 2)), Ok(1_099));
        assert_eq!(to_stripe(money(500, "JPY", 0)), Ok(500));
        assert_eq!(to_stripe(money(5, "ISK", 0)), Ok(500));
        assert_eq!(to_stripe(money(1_234, "KWD", 3)), Ok(1_234));
        assert_eq!(
            to_stripe(money(12_345, "EUR", 3)),
            Err(ProviderError::InvalidRequest)
        );
        assert_eq!(to_stripe(money(12_340, "EUR", 3)), Ok(1_234));
        assert_eq!(
            to_stripe(money(0, "EUR", 2)),
            Err(ProviderError::InvalidRequest)
        );
        assert_eq!(
            to_stripe(money(i64::MAX, "ISK", 0)),
            Err(ProviderError::InvalidRequest)
        );
    }

    #[test]
    fn reads_back_exactly_or_mismatches() {
        let isk = Currency::new("ISK", 0).unwrap();
        assert_eq!(from_stripe(500, "isk", isk), Ok(Money::new(5, isk)));
        assert_eq!(from_stripe(550, "isk", isk), Err(ProviderError::Mismatch));
        let jpy = Currency::new("JPY", 0).unwrap();
        assert_eq!(from_stripe(500, "jpy", jpy), Ok(Money::new(500, jpy)));
        let eur = Currency::new("EUR", 2).unwrap();
        assert_eq!(from_stripe(500, "usd", eur), Err(ProviderError::Mismatch));
    }
}
