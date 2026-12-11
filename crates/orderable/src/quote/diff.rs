//! Structured differences between two quotes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::{Quote, QuoteLine};
use crate::{Currency, Rounding};

/// One difference between two quotes, reported by [`diff`].
///
/// Line amounts are minor units of the quote currency. With the `serde`
/// feature, a change serializes as an object tagged by `"kind"`, for example
/// `{"kind":"total_changed","previous":10000,"current":9000}`.
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let previous = quote(eur, Rounding::PerUnit, &[line.clone()], &[])?;
/// let current = quote(eur, Rounding::PerUnit, &[Line { quantity: 2, ..line }], &[])?;
///
/// let changes = diff(&previous, &current);
/// assert_eq!(changes[0], QuoteChange::TotalChanged { previous: 10_000, current: 20_000 });
/// assert!(changes.contains(&QuoteChange::LineChanged {
///     line_key: "tour".into(),
///     path: "quantity".into(),
///     previous: Some(1),
///     current: Some(2),
/// }));
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)
)]
pub enum QuoteChange {
    /// The quote currency changed.
    CurrencyChanged {
        /// Currency of the previous quote.
        previous: Currency,
        /// Currency of the current quote.
        current: Currency,
    },
    /// The rounding scope changed.
    RoundingChanged {
        /// Rounding of the previous quote.
        previous: Rounding,
        /// Rounding of the current quote.
        current: Rounding,
    },
    /// The quote total changed.
    TotalChanged {
        /// Total of the previous quote.
        previous: i64,
        /// Total of the current quote.
        current: i64,
    },
    /// A line exists only on the current quote.
    LineAdded {
        /// Key of the added line.
        line_key: String,
        /// Total of the added line.
        total: i64,
    },
    /// A line exists only on the previous quote.
    LineRemoved {
        /// Key of the removed line.
        line_key: String,
        /// Total the removed line had.
        total: i64,
    },
    /// A value on a line present in both quotes changed.
    ///
    /// `path` is `quantity`, `total`, `discount.<key>`,
    /// `portion.<key>.charged_gross`, `portion.<key>.discount` or
    /// `portion.<key>.tax.<id>`. `None` means the discount, portion or tax is
    /// absent on that side.
    LineChanged {
        /// Key of the changed line.
        line_key: String,
        /// Which value changed.
        path: String,
        /// The previous value: a count for `quantity`, minor units otherwise.
        previous: Option<i64>,
        /// The current value: a count for `quantity`, minor units otherwise.
        current: Option<i64>,
    },
}

/// Compares two quotes and returns every changed currency, rounding, total,
/// line, quantity, discount, portion amount and tax amount.
///
/// The result is empty when nothing priced changed. Labels, rates and tax
/// bases are not compared; use `==` for full equality. Changes come in a fixed
/// order: currency, rounding and total first, then lines by key. Within one
/// line, paths follow the order `discount.<key>`, `portion.<key>.charged_gross`,
/// `portion.<key>.discount`, `portion.<key>.tax.<id>`, `quantity`, `total`,
/// with discount keys, portion keys and tax ids ascending.
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = |key: &str| Line { key: key.into(), quantity: 1, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat.clone()), discount_base_cap: None };
/// let accepted = quote(eur, Rounding::PerUnit, &[line("a")], &[])?;
/// let recomputed = quote(eur, Rounding::PerUnit, &[line("a"), line("b")], &[])?;
///
/// assert!(diff(&accepted, &accepted).is_empty());
/// assert_eq!(diff(&accepted, &recomputed), [
///     QuoteChange::TotalChanged { previous: 5_000, current: 10_000 },
///     QuoteChange::LineAdded { line_key: "b".into(), total: 5_000 },
/// ]);
/// # Ok::<(), Error>(())
/// ```
pub fn diff(previous: &Quote, current: &Quote) -> Vec<QuoteChange> {
    let mut changes = Vec::new();
    if previous.currency != current.currency {
        changes.push(QuoteChange::CurrencyChanged {
            previous: previous.currency,
            current: current.currency,
        });
    }
    if previous.rounding != current.rounding {
        changes.push(QuoteChange::RoundingChanged {
            previous: previous.rounding,
            current: current.rounding,
        });
    }
    if previous.total != current.total {
        changes.push(QuoteChange::TotalChanged {
            previous: previous.total,
            current: current.total,
        });
    }

    let before = by_key(&previous.lines);
    let after = by_key(&current.lines);
    let keys: BTreeSet<&str> = before.keys().chain(after.keys()).copied().collect();
    for key in keys {
        match (before.get(key), after.get(key)) {
            (Some(old), Some(new)) => diff_line(key, old, new, &mut changes),
            (Some(old), None) => changes.push(QuoteChange::LineRemoved {
                line_key: key.to_owned(),
                total: old.total,
            }),
            (None, Some(new)) => changes.push(QuoteChange::LineAdded {
                line_key: key.to_owned(),
                total: new.total,
            }),
            (None, None) => {}
        }
    }
    changes
}

fn by_key(lines: &[QuoteLine]) -> BTreeMap<&str, &QuoteLine> {
    lines.iter().map(|line| (line.key.as_str(), line)).collect()
}

fn diff_line(key: &str, previous: &QuoteLine, current: &QuoteLine, changes: &mut Vec<QuoteChange>) {
    let before = values(previous);
    let after = values(current);
    let paths: BTreeSet<&Path<'_>> = before.keys().chain(after.keys()).collect();
    for path in paths {
        let (old, new) = (before.get(path).copied(), after.get(path).copied());
        if old != new {
            changes.push(QuoteChange::LineChanged {
                line_key: key.to_owned(),
                path: path.to_string(),
                previous: old,
                current: new,
            });
        }
    }
}

/// Every compared value of a line by path. A structured path keeps keys that
/// contain dots from colliding.
fn values(line: &QuoteLine) -> BTreeMap<Path<'_>, i64> {
    let mut values = BTreeMap::from([
        (Path::Quantity, i64::from(line.quantity)),
        (Path::Total, line.total),
    ]);
    for discount in &line.discounts {
        values.insert(Path::Discount(&discount.key), discount.amount);
    }
    for portion in &line.portions {
        let key = portion.key.as_str();
        values.insert(
            Path::Portion(key, Field::ChargedGross),
            portion.charged_gross,
        );
        values.insert(Path::Portion(key, Field::Discount), portion.discount);
        for tax in &portion.taxes {
            values.insert(Path::Portion(key, Field::Tax(&tax.id)), tax.amount);
        }
    }
    values
}

/// A compared value on a line. The derived order is the documented path order.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Path<'a> {
    Discount(&'a str),
    Portion(&'a str, Field<'a>),
    Quantity,
    Total,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Field<'a> {
    ChargedGross,
    Discount,
    Tax(&'a str),
}

impl fmt::Display for Path<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Discount(key) => write!(f, "discount.{key}"),
            Self::Portion(key, Field::ChargedGross) => write!(f, "portion.{key}.charged_gross"),
            Self::Portion(key, Field::Discount) => write!(f, "portion.{key}.discount"),
            Self::Portion(key, Field::Tax(id)) => write!(f, "portion.{key}.tax.{id}"),
            Self::Quantity => f.write_str("quantity"),
            Self::Total => f.write_str("total"),
        }
    }
}
