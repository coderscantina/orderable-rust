//! Pricing input and the `quote()` engine.

use std::collections::BTreeSet;

use crate::math::{allocate, percent_off, to_i64};
use crate::quote::{LineDiscount, Portion, Quote, QuoteLine, sum_minor};
use crate::{Currency, Error, Money, Rate, TaxPolicy};

/// Where percent discounts and taxes round.
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(3_333, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let off = Discount { key: "promo".into(), kind: DiscountKind::Percent(Rate::percent("10")?), target: DiscountTarget::All, stacks: false };
///
/// let discount = |rounding| quote(eur, rounding, &[line.clone()], &[off.clone()]).map(|q| q.discount_total());
/// assert_eq!(discount(Rounding::PerUnit)?, Money::new(999, eur));
/// assert_eq!(discount(Rounding::PerLine)?, Money::new(1_000, eur));
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Rounding {
    /// Round per unit, so `quantity * unit price` matches the displayed unit
    /// price. `3 x 33.33` at 10% off is `9.99` off.
    PerUnit,
    /// Round once on the line, or for percent discounts once on the eligible
    /// total of the targeted lines. `3 x 33.33` at 10% off is `10.00` off.
    PerLine,
}

/// One priced line: a quantity of a gross unit price under a tax policy.
///
/// ```
/// use orderable::{Currency, Line, Money, Rate, TaxMethod, TaxPolicy, TaxRule};
///
/// let eur = Currency::new("EUR", 2)?;
/// let line = Line {
///     key: "tour-1".into(),
///     quantity: 2,
///     unit_gross: Money::new(12_000, eur),
///     tax: TaxPolicy::Inclusive(TaxRule {
///         id: "vat_20".into(),
///         rate: Rate::percent("20")?,
///         method: TaxMethod::Extract,
///         label: "20% VAT".into(),
///     }),
///     discount_base_cap: Some(Money::new(10_000, eur)),
/// };
/// assert_eq!(line.quantity, 2);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Non-empty key, unique within the quote.
    pub key: String,
    /// Number of units, at least 1. Group tours pass 1 with the slot price.
    pub quantity: u32,
    /// Gross price of one unit, zero or positive, in the quote currency.
    pub unit_gross: Money,
    /// How the line is taxed.
    pub tax: TaxPolicy,
    /// Maximum discountable gross per unit, for both percent and fixed
    /// discounts. Zero or positive, in the quote currency.
    pub discount_base_cap: Option<Money>,
}

/// A discount applied to lines in the order discounts are passed.
///
/// ```
/// use orderable::{Discount, DiscountKind, DiscountTarget, Rate};
///
/// let partner = Discount {
///     key: "partner-10".into(),
///     kind: DiscountKind::Percent(Rate::percent("10")?),
///     target: DiscountTarget::All,
///     stacks: false,
/// };
/// assert!(!partner.stacks);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discount {
    /// Non-empty key, unique among the discounts.
    pub key: String,
    /// Percent or fixed amount.
    pub kind: DiscountKind,
    /// Lines the discount may apply to.
    pub target: DiscountTarget,
    /// When `false`, skips lines that already received a positive discount
    /// from an earlier discount.
    pub stacks: bool,
}

/// How much a [`Discount`] takes off.
///
/// ```
/// use orderable::{Currency, DiscountKind, Money, Rate};
///
/// let eur = Currency::new("EUR", 2)?;
/// let percent = DiscountKind::Percent(Rate::percent("10")?);
/// let fixed = DiscountKind::Fixed(Money::new(500, eur));
/// assert_ne!(percent, fixed);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscountKind {
    /// A share of the eligible value, at most 1 (100%). The discounted price
    /// rounds half up, so a discount of an exact half minor unit rounds down.
    Percent(Rate),
    /// A fixed amount, zero or positive, in the quote currency, split across
    /// the targeted lines by eligible value.
    Fixed(Money),
}

/// Which lines a [`Discount`] may apply to.
///
/// ```
/// use orderable::DiscountTarget;
///
/// let some = DiscountTarget::Lines(vec!["tour-1".into()]);
/// assert_ne!(some, DiscountTarget::All);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscountTarget {
    /// Every line.
    All,
    /// The lines with these keys. Every key must name a line.
    Lines(Vec<String>),
}

/// Prices `lines` in `currency`, applies `discounts` in order and returns a
/// validated [`Quote`].
///
/// Discounts are taken off the gross before tax and split across a line's
/// tax portions by largest remainder. Every amount in the input must be in
/// `currency`.
///
/// # Errors
///
/// Returns [`Error::InvalidLine`], [`Error::DuplicateLineKey`],
/// [`Error::InvalidQuantity`], [`Error::NegativeAmount`],
/// [`Error::CurrencyMismatch`], [`Error::InvalidTaxPolicy`],
/// [`Error::InvalidDiscount`] or [`Error::DuplicateDiscountKey`] for invalid
/// input, [`Error::ConflictingTaxRule`] when one tax id has two rates or
/// methods, [`Error::QuoteInvariant`] when taxes exceed a portion's charged
/// gross, and [`Error::Overflow`] when an amount does not fit in `i64`.
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(3_333, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let partner = Discount { key: "partner".into(), kind: DiscountKind::Percent(Rate::percent("10")?), target: DiscountTarget::All, stacks: false };
///
/// let per_unit = quote(eur, Rounding::PerUnit, &[line.clone()], &[partner.clone()])?;
/// assert_eq!((per_unit.discount_total().minor(), per_unit.total().minor()), (999, 9_000));
///
/// let per_line = quote(eur, Rounding::PerLine, &[line], &[partner])?;
/// assert_eq!((per_line.discount_total().minor(), per_line.total().minor()), (1_000, 8_999));
/// # Ok::<(), Error>(())
/// ```
pub fn quote(
    currency: Currency,
    rounding: Rounding,
    lines: &[Line],
    discounts: &[Discount],
) -> Result<Quote, Error> {
    let line_keys = validate_lines(currency, lines)?;
    validate_discounts(currency, &line_keys, discounts)?;

    let mut states: Vec<LineState> = lines.iter().map(LineState::new).collect();
    for discount in discounts {
        apply_discount(currency, rounding, discount, lines, &mut states)?;
    }

    let lines = lines
        .iter()
        .zip(states)
        .map(|(line, state)| price_line(currency, rounding, line, state))
        .collect::<Result<Vec<_>, _>>()?;
    Quote::from_parts(
        currency,
        rounding,
        sum_minor(lines.iter().map(|line| line.total))?,
        sum_minor(lines.iter().map(|line| line.net))?,
        sum_minor(lines.iter().map(|line| line.tax_total))?,
        sum_minor(lines.iter().map(|line| line.discount_total))?,
        lines,
    )
}

/// Returns the minor units of `amount` if it is in `currency` and not
/// negative.
pub(crate) fn non_negative(amount: Money, currency: Currency) -> Result<i64, Error> {
    let minor = amount.require_currency(currency)?.minor();
    if minor < 0 {
        return Err(Error::NegativeAmount);
    }
    Ok(minor)
}

/// Checks every line in order and returns the set of line keys.
fn validate_lines(currency: Currency, lines: &[Line]) -> Result<BTreeSet<&str>, Error> {
    let mut keys = BTreeSet::new();
    for line in lines {
        if line.key.is_empty() {
            return Err(Error::InvalidLine);
        }
        if !keys.insert(line.key.as_str()) {
            return Err(Error::DuplicateLineKey);
        }
        if line.quantity == 0 {
            return Err(Error::InvalidQuantity);
        }
        let unit_gross = non_negative(line.unit_gross, currency)?;
        unit_gross
            .checked_mul(i64::from(line.quantity))
            .ok_or(Error::Overflow)?;
        if let Some(cap) = line.discount_base_cap {
            non_negative(cap, currency)?;
        }
        line.tax.validate(currency, unit_gross)?;
    }
    Ok(keys)
}

fn validate_discounts(
    currency: Currency,
    line_keys: &BTreeSet<&str>,
    discounts: &[Discount],
) -> Result<(), Error> {
    let mut keys = BTreeSet::new();
    for discount in discounts {
        if discount.key.is_empty() {
            return Err(Error::InvalidDiscount);
        }
        if !keys.insert(discount.key.as_str()) {
            return Err(Error::DuplicateDiscountKey);
        }
        match &discount.kind {
            DiscountKind::Percent(rate) => {
                let one = 10u128.pow(u32::from(rate.scale()));
                if u128::from(rate.mantissa()) > one {
                    return Err(Error::InvalidDiscount);
                }
            }
            DiscountKind::Fixed(amount) => {
                non_negative(*amount, currency)?;
            }
        }
        if let DiscountTarget::Lines(targets) = &discount.target
            && !targets
                .iter()
                .all(|target| line_keys.contains(target.as_str()))
        {
            return Err(Error::InvalidDiscount);
        }
    }
    Ok(())
}

/// Discount progress of one line while discounts apply in order.
struct LineState {
    remaining_gross: i64,
    remaining_cap: i64,
    discounts: Vec<LineDiscount>,
}

impl LineState {
    fn new(line: &Line) -> Self {
        let quantity = i64::from(line.quantity);
        let unit_gross = line.unit_gross.minor();
        let unit_cap = line
            .discount_base_cap
            .map_or(unit_gross, |cap| cap.minor().min(unit_gross));
        Self {
            // validate_lines checked that the line gross fits, and
            // unit_cap <= unit_gross.
            remaining_gross: unit_gross * quantity,
            remaining_cap: unit_cap * quantity,
            discounts: Vec::new(),
        }
    }

    fn eligible(&self) -> i64 {
        self.remaining_gross.min(self.remaining_cap)
    }
}

fn apply_discount(
    currency: Currency,
    rounding: Rounding,
    discount: &Discount,
    lines: &[Line],
    states: &mut [LineState],
) -> Result<(), Error> {
    let targets: Option<BTreeSet<&str>> = match &discount.target {
        DiscountTarget::All => None,
        DiscountTarget::Lines(keys) => Some(keys.iter().map(String::as_str).collect()),
    };
    let selected: Vec<usize> = (0..lines.len())
        .filter(|&i| {
            states[i].eligible() > 0
                && targets
                    .as_ref()
                    .is_none_or(|targets| targets.contains(lines[i].key.as_str()))
                && (discount.stacks || states[i].discounts.is_empty())
        })
        .collect();

    let shares = match (&discount.kind, rounding) {
        (DiscountKind::Percent(rate), Rounding::PerUnit) => selected
            .iter()
            .map(|&i| per_unit_off(states[i].eligible(), lines[i].quantity, *rate))
            .collect::<Result<Vec<_>, _>>()?,
        (kind, _) => {
            let weights: Vec<(&str, i64)> = selected
                .iter()
                .map(|&i| (lines[i].key.as_str(), states[i].eligible()))
                .collect();
            let total_eligible = sum_minor(weights.iter().map(|(_, eligible)| *eligible))?;
            let applied = match kind {
                DiscountKind::Fixed(amount) => amount.minor(),
                DiscountKind::Percent(rate) => percent_off(total_eligible, *rate)?,
            };
            allocate(applied.min(total_eligible), &weights)?
        }
    };

    for (&i, share) in selected.iter().zip(shares) {
        if share > 0 {
            let state = &mut states[i];
            state.remaining_gross -= share;
            state.remaining_cap -= share;
            state.discounts.push(LineDiscount {
                key: discount.key.clone(),
                amount: share,
                currency,
            });
        }
    }
    Ok(())
}

/// Percent off `eligible` spread evenly over `quantity` units, rounded per
/// unit. Units differ by at most one minor unit, so two roundings cover any
/// quantity.
fn per_unit_off(eligible: i64, quantity: u32, rate: Rate) -> Result<i64, Error> {
    let quantity = i64::from(quantity);
    let (low, high_count) = (eligible / quantity, eligible % quantity);
    let off_low = percent_off(low, rate)?;
    let off_high = if high_count > 0 {
        percent_off(low + 1, rate)?
    } else {
        0
    };
    to_i64(
        i128::from(off_low) * i128::from(quantity - high_count)
            + i128::from(off_high) * i128::from(high_count),
    )
}

fn price_line(
    currency: Currency,
    rounding: Rounding,
    line: &Line,
    state: LineState,
) -> Result<QuoteLine, Error> {
    let unit_gross = line.unit_gross.minor();
    let quantity = i64::from(line.quantity);
    // PerUnit splits one unit and scales each share by the quantity; PerLine
    // splits the line gross as a single unit.
    let (shares, units, scale) = match rounding {
        Rounding::PerUnit => (line.tax.split(unit_gross)?, line.quantity, quantity),
        Rounding::PerLine => (line.tax.split(unit_gross * quantity)?, 1, 1),
    };
    let split_per_unit =
        rounding == Rounding::PerUnit && matches!(line.tax, TaxPolicy::SplitBases { .. });

    let discount_total = sum_minor(state.discounts.iter().map(|discount| discount.amount))?;
    // Each share is at most the unit gross, and the line gross fits.
    let weights: Vec<(&str, i64)> = shares
        .iter()
        .map(|share| (share.key, share.gross * scale))
        .collect();
    let portion_discounts = allocate(discount_total, &weights)?;

    let portions = shares
        .iter()
        .zip(weights)
        .zip(portion_discounts)
        .map(|((share, (_, gross)), discount)| {
            let charged_gross = gross - discount;
            let taxes = if split_per_unit {
                line.tax.split_components(
                    currency,
                    share,
                    unit_gross,
                    discount_total,
                    units,
                    charged_gross,
                )?
            } else {
                line.tax
                    .components(currency, share.rules, charged_gross, units)?
            };
            let tax_total = sum_minor(taxes.iter().map(|tax| tax.amount))?;
            Ok(Portion {
                key: share.key.to_owned(),
                charged_gross,
                discount,
                net: charged_gross
                    .checked_sub(tax_total)
                    .ok_or(Error::Overflow)?,
                tax_total,
                taxes,
                currency,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;

    Ok(QuoteLine {
        key: line.key.clone(),
        quantity: line.quantity,
        total: sum_minor(portions.iter().map(|portion| portion.charged_gross))?,
        net: sum_minor(portions.iter().map(|portion| portion.net))?,
        tax_total: sum_minor(portions.iter().map(|portion| portion.tax_total))?,
        discount_total,
        discounts: state.discounts,
        portions,
        currency,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TaxMethod, TaxRule};

    fn eur() -> Currency {
        Currency::new("EUR", 2).unwrap()
    }

    fn rule(id: &str, percent: &str) -> TaxRule {
        TaxRule {
            id: id.into(),
            rate: Rate::percent(percent).unwrap(),
            method: TaxMethod::Extract,
            label: id.into(),
        }
    }

    fn line(key: &str, quantity: u32, unit: i64) -> Line {
        Line {
            key: key.into(),
            quantity,
            unit_gross: Money::new(unit, eur()),
            tax: TaxPolicy::Inclusive(rule("vat_20", "20")),
            discount_base_cap: None,
        }
    }

    fn discount(key: &str, kind: DiscountKind) -> Discount {
        Discount {
            key: key.into(),
            kind,
            target: DiscountTarget::All,
            stacks: false,
        }
    }

    fn price(lines: &[Line], discounts: &[Discount]) -> Result<Quote, Error> {
        quote(eur(), Rounding::PerLine, lines, discounts)
    }

    #[test]
    fn rejects_invalid_lines() {
        let usd = Currency::new("USD", 2).unwrap();
        let cases = [
            (line("", 1, 100), Error::InvalidLine),
            (line("a", 0, 100), Error::InvalidQuantity),
            (line("a", 1, -1), Error::NegativeAmount),
            (
                Line {
                    unit_gross: Money::new(100, usd),
                    ..line("a", 1, 100)
                },
                Error::CurrencyMismatch,
            ),
            (
                Line {
                    discount_base_cap: Some(Money::new(-1, eur())),
                    ..line("a", 1, 100)
                },
                Error::NegativeAmount,
            ),
        ];
        for (bad, error) in cases {
            assert_eq!(
                price(std::slice::from_ref(&bad), &[]),
                Err(error),
                "{bad:?}"
            );
        }
        assert_eq!(
            price(&[line("a", 1, 1), line("a", 1, 1)], &[]),
            Err(Error::DuplicateLineKey)
        );
    }

    #[test]
    fn reports_line_errors_before_discount_errors() {
        let bad_discount = discount("", DiscountKind::Fixed(Money::new(1, eur())));
        let zero_split = Line {
            tax: TaxPolicy::SplitBases {
                untaxed: Money::new(0, eur()),
                portions: vec![],
            },
            ..line("a", 1, 100)
        };
        let cases = [
            (line("a", 2, i64::MAX / 2 + 1), Error::Overflow),
            (zero_split, Error::InvalidTaxPolicy),
        ];
        for (bad, error) in cases {
            assert_eq!(
                price(
                    std::slice::from_ref(&bad),
                    std::slice::from_ref(&bad_discount)
                ),
                Err(error),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn rejects_invalid_tax_policies() {
        let split = |untaxed: i64, keys: &[&str]| TaxPolicy::SplitBases {
            untaxed: Money::new(untaxed, eur()),
            portions: keys
                .iter()
                .map(|key| crate::SplitPortion {
                    key: (*key).into(),
                    share: Money::new(0, eur()),
                    rule: rule("vat_20", "20"),
                })
                .collect(),
        };
        let policies = [
            TaxPolicy::OriginalBase(vec![]),
            TaxPolicy::OrderedRemaining(vec![]),
            TaxPolicy::Inclusive(rule("", "20")),
            TaxPolicy::OriginalBase(vec![rule("a", "1"), rule("a", "2")]),
            split(0, &[""]),
            split(0, &["untaxed"]),
            split(0, &["x", "x"]),
            split(0, &["x"]),
        ];
        for policy in policies {
            let bad = Line {
                tax: policy.clone(),
                ..line("a", 1, 100)
            };
            assert_eq!(
                price(&[bad], &[]),
                Err(Error::InvalidTaxPolicy),
                "{policy:?}"
            );
        }
        assert_eq!(
            price(
                &[Line {
                    tax: split(0, &["x"]),
                    ..line("a", 1, 0)
                }],
                &[]
            )
            .map(|q| q.total()),
            Ok(Money::new(0, eur()))
        );
        assert_eq!(
            price(
                &[Line {
                    tax: split(-1, &[]),
                    ..line("a", 1, 0)
                }],
                &[]
            ),
            Err(Error::NegativeAmount)
        );
    }

    #[test]
    fn rejects_invalid_discounts() {
        let lines = [line("a", 1, 100)];
        let cases = [
            (
                discount("", DiscountKind::Fixed(Money::new(1, eur()))),
                Error::InvalidDiscount,
            ),
            (
                discount("d", DiscountKind::Percent(Rate::parse("1.01").unwrap())),
                Error::InvalidDiscount,
            ),
            (
                discount("d", DiscountKind::Fixed(Money::new(-1, eur()))),
                Error::NegativeAmount,
            ),
            (
                discount(
                    "d",
                    DiscountKind::Fixed(Money::new(1, Currency::new("USD", 2).unwrap())),
                ),
                Error::CurrencyMismatch,
            ),
            (
                Discount {
                    target: DiscountTarget::Lines(vec!["missing".into()]),
                    ..discount("d", DiscountKind::Fixed(Money::new(1, eur())))
                },
                Error::InvalidDiscount,
            ),
        ];
        for (bad, error) in cases {
            assert_eq!(
                price(&lines, std::slice::from_ref(&bad)),
                Err(error),
                "{bad:?}"
            );
        }
        let full = discount("d", DiscountKind::Percent(Rate::parse("1").unwrap()));
        assert_eq!(
            price(&lines, std::slice::from_ref(&full)).map(|q| q.total()),
            Ok(Money::new(0, eur()))
        );
        assert_eq!(
            price(&lines, &[full.clone(), full]),
            Err(Error::DuplicateDiscountKey)
        );
    }

    #[test]
    fn rejects_conflicting_tax_ids_and_excess_tax() {
        let other = Line {
            tax: TaxPolicy::Inclusive(rule("vat_20", "10")),
            ..line("b", 1, 100)
        };
        assert_eq!(
            price(&[line("a", 1, 100), other], &[]),
            Err(Error::ConflictingTaxRule)
        );

        let mut heavy = rule("heavy", "150");
        heavy.method = TaxMethod::Percent;
        let bad = Line {
            tax: TaxPolicy::Inclusive(heavy),
            ..line("a", 1, 100)
        };
        assert_eq!(price(&[bad], &[]), Err(Error::QuoteInvariant));

        // Split-base tax comes from the exact share of the paid price, which
        // a rate far above 100% can push past the whole-cent charged gross.
        let portion = |key: &str| crate::SplitPortion {
            key: key.into(),
            share: Money::new(1, eur()),
            rule: rule("heavy", "100000"),
        };
        let split = Line {
            tax: TaxPolicy::SplitBases {
                untaxed: Money::new(0, eur()),
                portions: vec![portion("a"), portion("b"), portion("c")],
            },
            ..line("a", 1, 3)
        };
        assert_eq!(
            quote(
                eur(),
                Rounding::PerUnit,
                &[split],
                &[discount("d", DiscountKind::Fixed(Money::new(1, eur())))]
            ),
            Err(Error::QuoteInvariant)
        );
    }

    #[test]
    fn percent_discounts_round_down_at_an_exact_half_cent() {
        let ten = discount("d", DiscountKind::Percent(Rate::percent("10").unwrap()));
        let capped = Line {
            discount_base_cap: Some(Money::new(14_405, eur())),
            ..line("a", 1, 20_000)
        };
        for rounding in [Rounding::PerUnit, Rounding::PerLine] {
            for priced in [line("a", 1, 14_405), capped.clone()] {
                let off = quote(eur(), rounding, &[priced], std::slice::from_ref(&ten));
                assert_eq!(
                    off.map(|q| q.discount_total()),
                    Ok(Money::new(1_440, eur())),
                    "{rounding:?}"
                );
            }
        }
    }

    #[test]
    fn huge_quantities_overflow_without_panicking() {
        assert_eq!(
            price(&[line("a", u32::MAX, i64::MAX / 2)], &[]),
            Err(Error::Overflow)
        );
        assert_eq!(
            price(&[line("a", 1, i64::MAX), line("b", 1, 1)], &[]),
            Err(Error::Overflow)
        );
    }
}
