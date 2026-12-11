use std::fmt;

/// Every pricing, money, rate, tax, quote and refund failure in `orderable`.
///
/// Variants carry no data, so errors are cheap to compare in tests and match
/// on in callers.
///
/// ```
/// use orderable::{Currency, Error};
///
/// assert_eq!(Currency::new("eur", 2), Err(Error::InvalidCurrency));
/// assert_eq!(Error::Overflow.to_string(), "arithmetic overflow");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// Two amounts in one operation, line, tax split, discount or quote use
    /// different currencies.
    CurrencyMismatch,
    /// A currency code is not exactly three ASCII uppercase letters, or its
    /// exponent is above 4.
    InvalidCurrency,
    /// A rate string breaks the decimal grammar or exceeds the supported
    /// precision, or a rate is out of range for its use.
    InvalidRate,
    /// An intermediate result overflowed `i128` or a final amount does not fit
    /// in `i64`.
    Overflow,
    /// An allocation has a negative total or weight, or a positive total with
    /// all-zero weights.
    InvalidAllocation,
    /// A tax policy breaks its rules: empty rule list, empty tax id, empty,
    /// duplicate or reserved portion key, or no taxable base.
    InvalidTaxPolicy,
    /// One tax id appears with two different rates or methods.
    ConflictingTaxRule,
    /// A line is invalid, for example it has an empty key.
    InvalidLine,
    /// Two lines share a key.
    DuplicateLineKey,
    /// A line quantity is zero.
    InvalidQuantity,
    /// An amount that must be zero or positive is negative.
    NegativeAmount,
    /// A discount is invalid: empty key, percent above 100% or a target line
    /// that does not exist.
    InvalidDiscount,
    /// Two discounts share a key.
    DuplicateDiscountKey,
    /// A quote breaks one of its invariants, for example its totals do not
    /// reconcile or taxes exceed the charged gross.
    QuoteInvariant,
    /// A refund request names an unknown line, repeats a line or asks for a
    /// zero quantity.
    InvalidRefund,
    /// A refund asks for more quantity than remains on the line.
    OverRefund,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CurrencyMismatch => "currency mismatch",
            Self::InvalidCurrency => "invalid currency",
            Self::InvalidRate => "invalid rate",
            Self::Overflow => "arithmetic overflow",
            Self::InvalidAllocation => "invalid allocation",
            Self::InvalidTaxPolicy => "invalid tax policy",
            Self::ConflictingTaxRule => "conflicting tax rule",
            Self::InvalidLine => "invalid line",
            Self::DuplicateLineKey => "duplicate line key",
            Self::InvalidQuantity => "invalid quantity",
            Self::NegativeAmount => "negative amount",
            Self::InvalidDiscount => "invalid discount",
            Self::DuplicateDiscountKey => "duplicate discount key",
            Self::QuoteInvariant => "quote invariant violated",
            Self::InvalidRefund => "invalid refund",
            Self::OverRefund => "refund exceeds remaining quantity",
        })
    }
}

impl std::error::Error for Error {}
