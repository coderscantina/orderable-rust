use std::cmp::Ordering;
use std::fmt;

use crate::Error;

/// A validated currency: a three-letter uppercase code and its number of
/// minor-unit decimals (`0..=4`).
///
/// There is no built-in ISO table, so the caller supplies the exponent.
///
/// ```
/// use orderable::{Currency, Error};
///
/// let eur = Currency::new("EUR", 2)?;
/// assert_eq!(eur.code(), "EUR");
/// assert_eq!(eur.exponent(), 2);
/// # Ok::<(), Error>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Currency {
    code: [u8; 3],
    exponent: u8,
}

impl Currency {
    /// Creates a currency from exactly three ASCII uppercase letters and an
    /// exponent of at most 4. Anything else returns
    /// [`Error::InvalidCurrency`]; input is never canonicalized.
    ///
    /// ```
    /// use orderable::{Currency, Error};
    ///
    /// assert!(Currency::new("JPY", 0).is_ok());
    /// assert_eq!(Currency::new("eur", 2), Err(Error::InvalidCurrency));
    /// assert_eq!(Currency::new("EURO", 2), Err(Error::InvalidCurrency));
    /// assert_eq!(Currency::new("EUR", 5), Err(Error::InvalidCurrency));
    /// ```
    pub fn new(code: &str, exponent: u8) -> Result<Self, Error> {
        let code: [u8; 3] = code
            .as_bytes()
            .try_into()
            .map_err(|_| Error::InvalidCurrency)?;
        if !code.iter().all(u8::is_ascii_uppercase) || exponent > 4 {
            return Err(Error::InvalidCurrency);
        }
        Ok(Self { code, exponent })
    }

    /// Returns the three-letter code.
    ///
    /// ```
    /// use orderable::Currency;
    ///
    /// assert_eq!(Currency::new("BHD", 3)?.code(), "BHD");
    /// # Ok::<(), orderable::Error>(())
    /// ```
    pub fn code(&self) -> &str {
        std::str::from_utf8(&self.code).expect("currency code is validated ASCII")
    }

    /// Returns the number of minor-unit decimals.
    ///
    /// ```
    /// use orderable::Currency;
    ///
    /// assert_eq!(Currency::new("BHD", 3)?.exponent(), 3);
    /// # Ok::<(), orderable::Error>(())
    /// ```
    pub fn exponent(&self) -> u8 {
        self.exponent
    }
}

impl fmt::Debug for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Currency")
            .field("code", &self.code())
            .field("exponent", &self.exponent)
            .finish()
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// An exact amount in minor units of one [`Currency`].
///
/// Arithmetic is checked: it returns [`Error::CurrencyMismatch`] when
/// currencies differ and [`Error::Overflow`] instead of wrapping or panicking.
/// `Money` deliberately has no `PartialOrd`; use [`Money::try_cmp`].
///
/// ```
/// use orderable::{Currency, Error, Money};
///
/// let eur = Currency::new("EUR", 2)?;
/// let price = Money::new(1_250, eur).checked_mul(3)?;
/// assert_eq!(price, Money::new(3_750, eur));
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(deny_unknown_fields))]
pub struct Money {
    minor: i64,
    currency: Currency,
}

impl Money {
    /// Creates an amount from minor units, for example cents for EUR.
    ///
    /// ```
    /// use orderable::{Currency, Money};
    ///
    /// let price = Money::new(-500, Currency::new("EUR", 2)?);
    /// assert!(price.is_negative());
    /// # Ok::<(), orderable::Error>(())
    /// ```
    pub const fn new(minor: i64, currency: Currency) -> Self {
        Self { minor, currency }
    }

    /// Returns the amount in minor units.
    ///
    /// ```
    /// use orderable::{Currency, Money};
    ///
    /// assert_eq!(Money::new(995, Currency::new("EUR", 2)?).minor(), 995);
    /// # Ok::<(), orderable::Error>(())
    /// ```
    pub const fn minor(&self) -> i64 {
        self.minor
    }

    /// Returns the currency.
    ///
    /// ```
    /// use orderable::{Currency, Money};
    ///
    /// let eur = Currency::new("EUR", 2)?;
    /// assert_eq!(Money::new(995, eur).currency(), eur);
    /// # Ok::<(), orderable::Error>(())
    /// ```
    pub const fn currency(&self) -> Currency {
        self.currency
    }

    /// Adds two amounts in the same currency.
    ///
    /// ```
    /// use orderable::{Currency, Error, Money};
    ///
    /// let eur = Currency::new("EUR", 2)?;
    /// let usd = Currency::new("USD", 2)?;
    /// assert_eq!(Money::new(1, eur).checked_add(Money::new(2, eur)), Ok(Money::new(3, eur)));
    /// assert_eq!(Money::new(1, eur).checked_add(Money::new(2, usd)), Err(Error::CurrencyMismatch));
    /// assert_eq!(Money::new(i64::MAX, eur).checked_add(Money::new(1, eur)), Err(Error::Overflow));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn checked_add(self, other: Self) -> Result<Self, Error> {
        self.require_currency(other.currency)?;
        let minor = self.minor.checked_add(other.minor).ok_or(Error::Overflow)?;
        Ok(Self::new(minor, self.currency))
    }

    /// Subtracts an amount in the same currency.
    ///
    /// ```
    /// use orderable::{Currency, Error, Money};
    ///
    /// let eur = Currency::new("EUR", 2)?;
    /// assert_eq!(Money::new(1, eur).checked_sub(Money::new(3, eur)), Ok(Money::new(-2, eur)));
    /// assert_eq!(Money::new(i64::MIN, eur).checked_sub(Money::new(1, eur)), Err(Error::Overflow));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn checked_sub(self, other: Self) -> Result<Self, Error> {
        self.require_currency(other.currency)?;
        let minor = self.minor.checked_sub(other.minor).ok_or(Error::Overflow)?;
        Ok(Self::new(minor, self.currency))
    }

    /// Multiplies the amount by an integer factor, for example a quantity.
    ///
    /// ```
    /// use orderable::{Currency, Error, Money};
    ///
    /// let eur = Currency::new("EUR", 2)?;
    /// assert_eq!(Money::new(1_000, eur).checked_mul(3), Ok(Money::new(3_000, eur)));
    /// assert_eq!(Money::new(i64::MAX, eur).checked_mul(2), Err(Error::Overflow));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn checked_mul(self, factor: i64) -> Result<Self, Error> {
        let minor = self.minor.checked_mul(factor).ok_or(Error::Overflow)?;
        Ok(Self::new(minor, self.currency))
    }

    /// Splits this amount across `weights` by largest remainder, one share per
    /// weight in order. The shares add up to the amount exactly and are never
    /// negative; leftover minor units go to the largest remainders first, and
    /// on a tie to the earlier weight. Weights are any non-negative numbers,
    /// such as basis points or the amounts of a reference split.
    ///
    /// Returns [`Error::InvalidAllocation`] for a negative amount or weight,
    /// or a positive amount with no positive weight.
    ///
    /// ```
    /// use orderable::{Currency, Error, Money};
    ///
    /// let eur = Currency::new("EUR", 2)?;
    /// let shares = Money::new(8_500, eur).allocate(&[6_471, 3_529])?;
    /// assert_eq!(shares, [Money::new(5_500, eur), Money::new(3_000, eur)]);
    /// assert_eq!(Money::new(100, eur).allocate(&[1, 1, 1])?, [Money::new(34, eur), Money::new(33, eur), Money::new(33, eur)]);
    /// assert_eq!(Money::new(100, eur).allocate(&[0, 0]), Err(Error::InvalidAllocation));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn allocate(self, weights: &[i64]) -> Result<Vec<Self>, Error> {
        let keyed: Vec<(usize, i64)> = weights.iter().copied().enumerate().collect();
        Ok(crate::math::allocate(self.minor, &keyed)?
            .into_iter()
            .map(|minor| Self::new(minor, self.currency))
            .collect())
    }

    /// Compares two amounts in the same currency.
    ///
    /// ```
    /// use std::cmp::Ordering;
    /// use orderable::{Currency, Error, Money};
    ///
    /// let eur = Currency::new("EUR", 2)?;
    /// let usd = Currency::new("USD", 2)?;
    /// assert_eq!(Money::new(1, eur).try_cmp(Money::new(2, eur)), Ok(Ordering::Less));
    /// assert_eq!(Money::new(1, eur).try_cmp(Money::new(1, usd)), Err(Error::CurrencyMismatch));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn try_cmp(self, other: Self) -> Result<Ordering, Error> {
        self.require_currency(other.currency)?;
        Ok(self.minor.cmp(&other.minor))
    }

    /// Returns the amount unchanged if it is in `currency`, otherwise
    /// [`Error::CurrencyMismatch`].
    ///
    /// ```
    /// use orderable::{Currency, Error, Money};
    ///
    /// let eur = Currency::new("EUR", 2)?;
    /// let usd = Currency::new("USD", 2)?;
    /// assert!(Money::new(100, eur).require_currency(eur).is_ok());
    /// assert_eq!(Money::new(100, eur).require_currency(usd), Err(Error::CurrencyMismatch));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn require_currency(self, currency: Currency) -> Result<Self, Error> {
        if self.currency == currency {
            Ok(self)
        } else {
            Err(Error::CurrencyMismatch)
        }
    }

    /// Returns `true` if the amount is zero.
    ///
    /// ```
    /// use orderable::{Currency, Money};
    ///
    /// assert!(Money::new(0, Currency::new("EUR", 2)?).is_zero());
    /// # Ok::<(), orderable::Error>(())
    /// ```
    pub const fn is_zero(&self) -> bool {
        self.minor == 0
    }

    /// Returns `true` if the amount is below zero.
    ///
    /// ```
    /// use orderable::{Currency, Money};
    ///
    /// assert!(!Money::new(0, Currency::new("EUR", 2)?).is_negative());
    /// # Ok::<(), orderable::Error>(())
    /// ```
    pub const fn is_negative(&self) -> bool {
        self.minor < 0
    }
}

#[cfg(feature = "serde")]
mod serde_impl {
    use serde::de::Error as _;
    use serde::ser::SerializeStruct;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::Currency;

    impl Serialize for Currency {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut state = serializer.serialize_struct("Currency", 2)?;
            state.serialize_field("code", self.code())?;
            state.serialize_field("exponent", &self.exponent)?;
            state.end()
        }
    }

    #[derive(Deserialize)]
    #[serde(rename = "Currency", deny_unknown_fields)]
    struct Repr {
        code: String,
        exponent: u8,
    }

    impl<'de> Deserialize<'de> for Currency {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let repr = Repr::deserialize(deserializer)?;
            Currency::new(&repr.code, repr.exponent).map_err(D::Error::custom)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn eur() -> Currency {
        Currency::new("EUR", 2).unwrap()
    }

    fn usd() -> Currency {
        Currency::new("USD", 2).unwrap()
    }

    #[test]
    fn currency_rejects_bad_codes_and_exponents() {
        for code in ["eur", "Eur", "EURO", "EU", "", "E1R", "ÄUR", " EU"] {
            assert_eq!(
                Currency::new(code, 2),
                Err(Error::InvalidCurrency),
                "{code:?}"
            );
        }
        assert_eq!(Currency::new("EUR", 5), Err(Error::InvalidCurrency));
        assert!(Currency::new("BHD", 4).is_ok());
        assert_eq!(
            format!("{:?}", eur()),
            r#"Currency { code: "EUR", exponent: 2 }"#
        );
        assert_eq!(eur().to_string(), "EUR");
    }

    #[test]
    fn arithmetic_reports_overflow_and_mismatch() {
        let max = Money::new(i64::MAX, eur());
        assert_eq!(max.checked_add(Money::new(1, eur())), Err(Error::Overflow));
        assert_eq!(
            Money::new(1, eur()).checked_add(Money::new(1, usd())),
            Err(Error::CurrencyMismatch)
        );
        assert_eq!(
            Money::new(1, eur()).checked_sub(Money::new(1, usd())),
            Err(Error::CurrencyMismatch)
        );
        assert_eq!(max.checked_mul(-1), Ok(Money::new(-i64::MAX, eur())));
        assert_eq!(
            Money::new(i64::MIN, eur()).checked_mul(-1),
            Err(Error::Overflow)
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_uses_integer_minor_units_and_validates_currency() {
        let json = serde_json::to_string(&Money::new(1_250, eur())).unwrap();
        assert_eq!(
            json,
            r#"{"minor":1250,"currency":{"code":"EUR","exponent":2}}"#
        );
        assert_eq!(
            serde_json::from_str::<Money>(&json).unwrap(),
            Money::new(1_250, eur())
        );

        for bad in [
            r#"{"code":"eur","exponent":2}"#,
            r#"{"code":"EUR","exponent":9}"#,
            r#"{"code":"EUR","exponent":2,"extra":1}"#,
        ] {
            assert!(serde_json::from_str::<Currency>(bad).is_err(), "{bad}");
        }
        assert!(
            serde_json::from_str::<Money>(
                r#"{"minor":1.5,"currency":{"code":"EUR","exponent":2}}"#
            )
            .is_err()
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]

        #[test]
        fn add_matches_i128_or_overflows(a: i64, b: i64) {
            let exact = i128::from(a) + i128::from(b);
            let result = Money::new(a, eur()).checked_add(Money::new(b, eur()));
            match i64::try_from(exact) {
                Ok(sum) => prop_assert_eq!(result, Ok(Money::new(sum, eur()))),
                Err(_) => prop_assert_eq!(result, Err(Error::Overflow)),
            }
        }

        #[test]
        fn sub_then_add_round_trips(a in -1_000_000_000_000i64..1_000_000_000_000, b in -1_000_000_000_000i64..1_000_000_000_000) {
            let x = Money::new(a, eur());
            let y = Money::new(b, eur());
            prop_assert_eq!(x.checked_sub(y).and_then(|d| d.checked_add(y)), Ok(x));
        }

        #[test]
        fn currency_accepts_only_three_uppercase_letters(code in "\\PC{0,5}", exponent in 0u8..8) {
            let valid = code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase()) && exponent <= 4;
            prop_assert_eq!(Currency::new(&code, exponent).is_ok(), valid);
        }
    }
}
