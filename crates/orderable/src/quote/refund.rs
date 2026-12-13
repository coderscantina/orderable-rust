//! Refund and partial-capture allocation by line quantity against a frozen
//! quote.

use std::collections::BTreeMap;

use super::{Quote, sum_minor};
use crate::math::{round_half_up, to_i64};
use crate::{Error, Money};

/// A quantity of one quote line to refund or drop.
///
/// ```
/// use orderable::RefundLine;
///
/// let seats = RefundLine { line_key: "tour".into(), quantity: 2 };
/// assert_eq!(seats.quantity, 2);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundLine {
    /// Key of the [`QuoteLine`](crate::QuoteLine).
    pub line_key: String,
    /// Number of units, at least 1 in a request.
    pub quantity: u32,
}

/// The refunded amounts of one line in an [`AllocationPlan`].
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
///
/// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 1 }])?;
/// let refunded = &plan.lines()[0];
/// assert_eq!(refunded.line_key(), "tour");
/// assert_eq!((refunded.gross().minor(), refunded.net().minor(), refunded.tax_total().minor()), (1_000, 833, 167));
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundedLine {
    line_key: String,
    quantity: u32,
    gross: Money,
    net: Money,
    tax_total: Money,
}

impl RefundedLine {
    /// Returns the key of the refunded line.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 1 }])?;
    /// assert_eq!(plan.lines()[0].line_key(), "tour");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn line_key(&self) -> &str {
        &self.line_key
    }

    /// Returns the refunded quantity.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 2 }])?;
    /// assert_eq!(plan.lines()[0].quantity(), 2);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn quantity(&self) -> u32 {
        self.quantity
    }

    /// Returns the refunded gross, net plus taxes.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 2 }])?;
    /// assert_eq!(plan.lines()[0].gross(), Money::new(2_000, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn gross(&self) -> Money {
        self.gross
    }

    /// Returns the refunded net.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 2 }])?;
    /// assert_eq!(plan.lines()[0].net(), Money::new(1_666, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn net(&self) -> Money {
        self.net
    }

    /// Returns the refunded taxes.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 2 }])?;
    /// assert_eq!(plan.lines()[0].tax_total(), Money::new(334, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn tax_total(&self) -> Money {
        self.tax_total
    }
}

/// The refunded amount of one tax id in an [`AllocationPlan`].
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
///
/// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 1 }])?;
/// let vat = &plan.tax_totals()[0];
/// assert_eq!((vat.id(), vat.amount()), ("vat_20", Money::new(167, eur)));
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundTaxTotal {
    id: String,
    base: Money,
    amount: Money,
}

impl RefundTaxTotal {
    /// Returns the tax id.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 1 }])?;
    /// assert_eq!(plan.tax_totals()[0].id(), "vat_20");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the refunded amount of this tax id.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 2 }])?;
    /// assert_eq!(plan.tax_totals()[0].amount(), Money::new(334, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn amount(&self) -> Money {
        self.amount
    }

    /// Returns the refunded base of this tax id: the gross the tax was
    /// extracted from, or the net it was added to, by the same rounding
    /// steps as the amount. A credit note prints it to show the net per rate.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 2 }])?;
    /// assert_eq!(plan.tax_totals()[0].base(), Money::new(2_000, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn base(&self) -> Money {
        self.base
    }
}

/// The exact amounts of one refund or partial capture, from
/// [`allocate_refund`]. Every amount is in the quote currency.
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
///
/// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 3 }])?;
/// assert_eq!(plan.gross(), order.total());
/// assert_eq!(plan.tax_totals()[0].amount(), Money::new(501, eur));
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllocationPlan {
    lines: Vec<RefundedLine>,
    gross: Money,
    net: Money,
    tax_total: Money,
    tax_totals: Vec<RefundTaxTotal>,
}

impl AllocationPlan {
    /// Returns the refunded lines in quote line order.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 1 }])?;
    /// assert_eq!(plan.lines().len(), 1);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn lines(&self) -> &[RefundedLine] {
        &self.lines
    }

    /// Returns the refunded gross of all lines.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 1 }])?;
    /// assert_eq!(plan.gross(), Money::new(1_000, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn gross(&self) -> Money {
        self.gross
    }

    /// Returns the refunded net of all lines.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 1 }])?;
    /// assert_eq!(plan.net(), Money::new(833, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn net(&self) -> Money {
        self.net
    }

    /// Returns the refunded taxes of all lines.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 1 }])?;
    /// assert_eq!(plan.tax_total(), Money::new(167, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn tax_total(&self) -> Money {
        self.tax_total
    }

    /// Returns the refunded amount per tax id, sorted by id. Every tax id on a
    /// refunded line appears, even when its share of this step is zero.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let plan = allocate_refund(&order, &[], &[RefundLine { line_key: "tour".into(), quantity: 1 }])?;
    /// let totals: Vec<_> = plan.tax_totals().iter().map(|t| (t.id(), t.amount())).collect();
    /// assert_eq!(totals, [("vat_20", Money::new(167, eur))]);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn tax_totals(&self) -> &[RefundTaxTotal] {
        &self.tax_totals
    }
}

/// Computes the exact gross, net and per-tax-id amounts to refund, or to
/// drop for a partial capture, for a quantity of quote lines.
///
/// `already_refunded` lists every quantity refunded or dropped before, in any
/// split; `request` is this step. For a line of quantity `q` with `K` units
/// already refunded and `k` requested, each frozen portion charged gross and
/// tax amount `a` refunds `round_half_up(a * (K + k), q) - round_half_up(a * K, q)`,
/// and the net is the refunded gross minus the refunded taxes. An even split
/// refunds even amounts: one of three 100.00 seats refunds exactly 100.00.
/// Gross and tax steps are never negative, do not depend on how earlier
/// refunds were split, and once a line is fully refunded they add up to its
/// frozen amounts to the minor unit.
///
/// Returns [`Error::InvalidRefund`] for an unknown line key in either list, a
/// line repeated in `request` or a requested quantity of zero, and
/// [`Error::OverRefund`] when `K` or `K + k` exceeds the line quantity.
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = Line { key: "tour".into(), quantity: 3, unit_gross: Money::new(1_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
/// let seat = |quantity| RefundLine { line_key: "tour".into(), quantity };
///
/// let first = allocate_refund(&order, &[], &[seat(1)])?;
/// let rest = allocate_refund(&order, &[seat(1)], &[seat(2)])?;
/// assert_eq!(first.tax_total().checked_add(rest.tax_total())?, order.tax_total());
///
/// assert_eq!(allocate_refund(&order, &[seat(1), seat(2)], &[seat(1)]), Err(Error::OverRefund));
/// # Ok::<(), Error>(())
/// ```
pub fn allocate_refund(
    quote: &Quote,
    already_refunded: &[RefundLine],
    request: &[RefundLine],
) -> Result<AllocationPlan, Error> {
    let quantities: BTreeMap<&str, u32> = quote
        .lines
        .iter()
        .map(|line| (line.key.as_str(), line.quantity))
        .collect();

    let mut refunded: BTreeMap<&str, u64> = BTreeMap::new();
    for entry in already_refunded {
        let Some(&quantity) = quantities.get(entry.line_key.as_str()) else {
            return Err(Error::InvalidRefund);
        };
        let units = refunded.entry(&entry.line_key).or_default();
        *units = units.saturating_add(u64::from(entry.quantity));
        if *units > u64::from(quantity) {
            return Err(Error::OverRefund);
        }
    }
    let mut requested: BTreeMap<&str, u32> = BTreeMap::new();
    for entry in request {
        if entry.quantity == 0
            || !quantities.contains_key(entry.line_key.as_str())
            || requested.insert(&entry.line_key, entry.quantity).is_some()
        {
            return Err(Error::InvalidRefund);
        }
    }

    let currency = quote.currency;
    let mut lines = Vec::with_capacity(requested.len());
    let mut tax_totals: BTreeMap<&str, (i64, i64)> = BTreeMap::new();
    for line in &quote.lines {
        let Some(&quantity) = requested.get(line.key.as_str()) else {
            continue;
        };
        let before = refunded.get(line.key.as_str()).copied().unwrap_or(0);
        let after = before + u64::from(quantity);
        if after > u64::from(line.quantity) {
            return Err(Error::OverRefund);
        }
        let step = |amount: i64| -> Result<i64, Error> {
            let q = i128::from(line.quantity);
            let cumulative = |units: u64| round_half_up(i128::from(amount) * i128::from(units), q);
            to_i64(cumulative(after)? - cumulative(before)?)
        };

        let (mut gross, mut tax_total) = (0, 0);
        for portion in &line.portions {
            gross = sum_minor([gross, step(portion.charged_gross)?])?;
            for tax in &portion.taxes {
                let amount = step(tax.amount)?;
                tax_total = sum_minor([tax_total, amount])?;
                let (base, id_total) = tax_totals.entry(&tax.id).or_default();
                *base = sum_minor([*base, step(tax.base)?])?;
                *id_total = sum_minor([*id_total, amount])?;
            }
        }
        lines.push(RefundedLine {
            line_key: line.key.clone(),
            quantity,
            gross: Money::new(gross, currency),
            net: Money::new(gross - tax_total, currency),
            tax_total: Money::new(tax_total, currency),
        });
    }

    let gross = sum_minor(lines.iter().map(|line| line.gross.minor()))?;
    let tax_total = sum_minor(lines.iter().map(|line| line.tax_total.minor()))?;
    Ok(AllocationPlan {
        gross: Money::new(gross, currency),
        net: Money::new(gross - tax_total, currency),
        tax_total: Money::new(tax_total, currency),
        tax_totals: tax_totals
            .into_iter()
            .map(|(id, (base, amount))| RefundTaxTotal {
                id: id.to_owned(),
                base: Money::new(base, currency),
                amount: Money::new(amount, currency),
            })
            .collect(),
        lines,
    })
}
