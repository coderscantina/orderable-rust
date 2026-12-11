use std::cmp::Ordering;
use std::fmt;

use crate::Error;

/// Exclusive upper bound of a normalized mantissa.
const MANTISSA_LIMIT: u128 = 10u128.pow(18);
/// Largest supported number of fractional digits.
const MAX_SCALE: usize = 18;

/// An exact non-negative decimal fraction, for example `0.2` for 20%.
///
/// Rates are parsed from strings, never from floats, and stored normalized
/// without trailing fractional zeros, so equal values compare equal.
///
/// ```
/// use orderable::{Error, Rate};
///
/// assert_eq!(Rate::parse("0.200")?, Rate::percent("20")?);
/// assert_eq!(Rate::percent("9.25")?.to_string(), "0.0925");
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rate {
    mantissa: u64,
    scale: u8,
}

impl Rate {
    /// Parses a decimal fraction such as `"0.0925"`.
    ///
    /// The input must be ASCII digits with an optional single `.` followed by
    /// at least one digit. Signs, exponents, commas, whitespace, empty input
    /// and values that need more than 18 significant digits or 18 fractional
    /// digits after normalization return [`Error::InvalidRate`].
    ///
    /// ```
    /// use orderable::{Error, Rate};
    ///
    /// assert_eq!(Rate::parse("0.200")?.to_string(), "0.2");
    /// for bad in ["1e3", "-5", "0,2", "", " 0.2", "1.", ".5"] {
    ///     assert_eq!(Rate::parse(bad), Err(Error::InvalidRate));
    /// }
    /// # Ok::<(), Error>(())
    /// ```
    pub fn parse(input: &str) -> Result<Self, Error> {
        Self::from_decimal(input, 0)
    }

    /// Parses a percentage such as `"9.25"` and shifts it two places left, so
    /// `"9.25"` becomes `0.0925`. Follows the grammar of [`Rate::parse`]; the
    /// 18-digit scale limit applies after the shift.
    ///
    /// ```
    /// use orderable::{Error, Rate};
    ///
    /// assert_eq!(Rate::percent("9.25")?, Rate::parse("0.0925")?);
    /// assert_eq!(Rate::percent("100")?, Rate::parse("1")?);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn percent(input: &str) -> Result<Self, Error> {
        Self::from_decimal(input, 2)
    }

    /// Returns `true` if the rate is zero.
    ///
    /// ```
    /// use orderable::Rate;
    ///
    /// assert!(Rate::parse("0.00")?.is_zero());
    /// # Ok::<(), orderable::Error>(())
    /// ```
    pub fn is_zero(&self) -> bool {
        self.mantissa == 0
    }

    /// Normalized digits of the rate: the value is `mantissa / 10^scale`.
    pub(crate) fn mantissa(&self) -> u64 {
        self.mantissa
    }

    /// Number of fractional digits, at most 18.
    pub(crate) fn scale(&self) -> u8 {
        self.scale
    }

    fn from_decimal(input: &str, shift: usize) -> Result<Self, Error> {
        let (whole, fraction) = match input.split_once('.') {
            Some((whole, fraction)) => (whole, Some(fraction)),
            None => (input, None),
        };
        let is_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        if !is_digits(whole) || fraction.is_some_and(|fraction| !is_digits(fraction)) {
            return Err(Error::InvalidRate);
        }

        // Dropping trailing fractional zeros first keeps long inputs like
        // "0.5000000000000000000000" from overflowing the accumulator.
        let fraction = fraction.unwrap_or("").trim_end_matches('0');
        let mut mantissa: u128 = 0;
        for digit in whole.bytes().chain(fraction.bytes()) {
            mantissa = mantissa
                .checked_mul(10)
                .and_then(|m| m.checked_add(u128::from(digit - b'0')))
                .ok_or(Error::InvalidRate)?;
        }

        let mut scale = fraction.len() + shift;
        while scale > 0 && mantissa.is_multiple_of(10) {
            mantissa /= 10;
            scale -= 1;
        }
        if mantissa >= MANTISSA_LIMIT || scale > MAX_SCALE {
            return Err(Error::InvalidRate);
        }
        Ok(Self {
            mantissa: u64::try_from(mantissa).map_err(|_| Error::InvalidRate)?,
            scale: u8::try_from(scale).map_err(|_| Error::InvalidRate)?,
        })
    }
}

impl Ord for Rate {
    fn cmp(&self, other: &Self) -> Ordering {
        // Both sides stay below 10^36, well inside u128.
        let lhs = u128::from(self.mantissa) * 10u128.pow(u32::from(other.scale));
        let rhs = u128::from(other.mantissa) * 10u128.pow(u32::from(self.scale));
        lhs.cmp(&rhs)
    }
}

impl PartialOrd for Rate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Rate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.scale == 0 {
            return write!(f, "{}", self.mantissa);
        }
        let divisor = 10u64.pow(u32::from(self.scale));
        let width = usize::from(self.scale);
        write!(
            f,
            "{}.{:0width$}",
            self.mantissa / divisor,
            self.mantissa % divisor
        )
    }
}

#[cfg(feature = "serde")]
mod serde_impl {
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::Rate;

    impl Serialize for Rate {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_str(self)
        }
    }

    impl<'de> Deserialize<'de> for Rate {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let input = String::deserialize(deserializer)?;
            Rate::parse(&input).map_err(D::Error::custom)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn rate(input: &str) -> Rate {
        Rate::parse(input).unwrap()
    }

    #[test]
    fn parse_normalizes() {
        let cases = [
            ("0.200", "0.2"),
            ("0.00", "0"),
            ("007", "7"),
            ("1.0500", "1.05"),
            ("0.5000000000000000000000000000000000000000", "0.5"),
            ("0.000000000000000001", "0.000000000000000001"),
            ("999999999999999999", "999999999999999999"),
        ];
        for (input, expected) in cases {
            assert_eq!(rate(input).to_string(), expected, "{input}");
        }
    }

    #[test]
    fn percent_shifts_two_places() {
        let cases = [
            ("9.25", "0.0925"),
            ("20", "0.2"),
            ("0", "0"),
            ("100", "1"),
            ("1000", "10"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                Rate::percent(input).unwrap().to_string(),
                expected,
                "{input}"
            );
        }
        assert_eq!(
            Rate::percent("0.0000000000000001"),
            Ok(rate("0.000000000000000001"))
        );
        assert_eq!(
            Rate::percent("0.00000000000000001"),
            Err(Error::InvalidRate)
        );
    }

    #[test]
    fn parse_rejects_bad_grammar_and_precision() {
        let bad = [
            "",
            " ",
            "1e3",
            "-5",
            "+5",
            "0,2",
            " 0.2",
            "0.2 ",
            "1.",
            ".5",
            "1.2.3",
            "0x10",
            "١",
            "0.0000000000000000001",
            "1000000000000000000",
            "99999999999999999999999999999999999999999",
        ];
        for input in bad {
            assert_eq!(Rate::parse(input), Err(Error::InvalidRate), "{input:?}");
        }
    }

    #[test]
    fn ordering_compares_values_across_scales() {
        assert!(rate("0.2") < rate("0.25"));
        assert!(rate("1") > rate("0.999999999999999999"));
        assert_eq!(rate("1.0").cmp(&rate("1")), Ordering::Equal);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_uses_normalized_strings() {
        assert_eq!(
            serde_json::to_string(&rate("0.0925")).unwrap(),
            r#""0.0925""#
        );
        assert_eq!(
            serde_json::from_str::<Rate>(r#""0.200""#).unwrap(),
            rate("0.2")
        );
        assert!(serde_json::from_str::<Rate>("0.2").is_err());
        assert!(serde_json::from_str::<Rate>(r#""1e3""#).is_err());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]

        #[test]
        fn display_round_trips(mantissa in 0u64..1_000_000_000_000_000_000, scale in 0u8..=18) {
            let divisor = 10u64.pow(u32::from(scale));
            let input = if scale == 0 {
                mantissa.to_string()
            } else {
                format!("{}.{:0width$}", mantissa / divisor, mantissa % divisor, width = usize::from(scale))
            };
            let parsed = Rate::parse(&input).unwrap();
            prop_assert_eq!(Rate::parse(&parsed.to_string()), Ok(parsed));
            prop_assert!(parsed.scale() == 0 || !parsed.mantissa().is_multiple_of(10));
        }

        #[test]
        fn trailing_zeros_do_not_change_the_value(whole in 0u32..1_000_000, fraction in 0u32..1_000_000, zeros in 0usize..30) {
            let short = format!("{whole}.{fraction:06}");
            let long = format!("{short}{}", "0".repeat(zeros));
            prop_assert_eq!(Rate::parse(&short), Rate::parse(&long));
        }

        #[test]
        fn parse_never_panics(input in "\\PC{0,24}") {
            let _ = Rate::parse(&input);
            let _ = Rate::percent(&input);
        }
    }
}
