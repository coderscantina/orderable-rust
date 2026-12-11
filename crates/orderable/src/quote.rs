//! The immutable, validated result of [`quote()`](crate::quote()), how two
//! quotes differ and how refunds allocate against a frozen quote.

mod diff;
mod refund;

use std::collections::{BTreeMap, BTreeSet};

pub use diff::{QuoteChange, diff};
pub use refund::{AllocationPlan, RefundLine, RefundTaxTotal, RefundedLine, allocate_refund};

use crate::math::to_i64;
use crate::{Currency, Error, Money, Rate, Rounding, TaxComponent, TaxMethod, TaxSummary};

/// Sums minor units exactly, returning [`Error::Overflow`] if the total does
/// not fit in `i64`.
pub(crate) fn sum_minor(amounts: impl IntoIterator<Item = i64>) -> Result<i64, Error> {
    to_i64(amounts.into_iter().map(i128::from).sum())
}

/// A priced order. Every amount is in [`Quote::currency`].
///
/// A `Quote` always satisfies its invariants: totals reconcile to the minor
/// unit across lines, portions and taxes, no amount is negative and one tax
/// id never carries two rates or methods.
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
///
/// assert_eq!((order.total().minor(), order.tax_total().minor(), order.net().minor()), (10_000, 1_667, 8_333));
/// # Ok::<(), Error>(())
/// ```
///
/// With the `serde` feature, a quote serializes as JSON with
/// `"schema_version": 1`, integer minor units and string rates.
/// Deserializing rejects any other schema version and re-checks every
/// invariant, so a tampered snapshot fails to load.
///
/// ```
/// # #[cfg(feature = "serde")] {
/// # use orderable::*;
/// # let eur = Currency::new("EUR", 2).unwrap();
/// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20").unwrap(), method: TaxMethod::Extract, label: "20% VAT".into() };
/// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let order = quote(eur, Rounding::PerUnit, &[line], &[]).unwrap();
/// let json = serde_json::to_string(&order).unwrap();
/// assert!(json.starts_with(r#"{"schema_version":1,"currency":{"code":"EUR","exponent":2}"#));
/// assert_eq!(serde_json::from_str::<Quote>(&json).unwrap(), order);
///
/// let tampered = json.replace(r#""total":10000"#, r#""total":9000"#);
/// assert!(serde_json::from_str::<Quote>(&tampered).is_err());
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quote {
    currency: Currency,
    rounding: Rounding,
    total: i64,
    net: i64,
    tax_total: i64,
    discount_total: i64,
    lines: Vec<QuoteLine>,
}

impl Quote {
    /// Builds a quote from its parts and checks every invariant of the
    /// pricing contract. Fails with [`Error::ConflictingTaxRule`] when one tax
    /// id has two rates or methods and [`Error::QuoteInvariant`] for anything
    /// else. Used by the pricing engine and by deserialization.
    pub(crate) fn from_parts(
        currency: Currency,
        rounding: Rounding,
        total: i64,
        net: i64,
        tax_total: i64,
        discount_total: i64,
        lines: Vec<QuoteLine>,
    ) -> Result<Self, Error> {
        let mut keys = BTreeSet::new();
        let mut rules = BTreeMap::new();
        for line in &lines {
            ensure(!line.key.is_empty() && keys.insert(line.key.as_str()))?;
            line.check(&mut rules)?;
        }
        ensure(
            sum(lines.iter().map(|l| l.total)) == i128::from(total)
                && sum(lines.iter().map(|l| l.net)) == i128::from(net)
                && sum(lines.iter().map(|l| l.tax_total)) == i128::from(tax_total)
                && sum(lines.iter().map(|l| l.discount_total)) == i128::from(discount_total),
        )?;
        Ok(Self {
            currency,
            rounding,
            total,
            net,
            tax_total,
            discount_total,
            lines,
        })
    }

    /// Returns the currency of every amount in the quote.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.currency(), eur);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn currency(&self) -> Currency {
        self.currency
    }

    /// Returns the rounding scope the quote was priced with.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// let order = quote(eur, Rounding::PerLine, &[line], &[])?;
    /// assert_eq!(order.rounding(), Rounding::PerLine);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn rounding(&self) -> Rounding {
        self.rounding
    }

    /// Returns the charged gross of all lines.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.total(), Money::new(10_000, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn total(&self) -> Money {
        Money::new(self.total, self.currency)
    }

    /// Returns the total without taxes.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.net(), Money::new(8_333, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn net(&self) -> Money {
        Money::new(self.net, self.currency)
    }

    /// Returns the sum of all taxes.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.tax_total(), Money::new(1_667, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn tax_total(&self) -> Money {
        Money::new(self.tax_total, self.currency)
    }

    /// Returns the sum of all discounts.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// let off = Discount { key: "promo".into(), kind: DiscountKind::Fixed(Money::new(500, eur)), target: DiscountTarget::All, stacks: false };
    /// let order = quote(eur, Rounding::PerUnit, &[line], &[off])?;
    /// assert_eq!(order.discount_total(), Money::new(500, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn discount_total(&self) -> Money {
        Money::new(self.discount_total, self.currency)
    }

    /// Returns the priced lines in input order.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].key(), "tour");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn lines(&self) -> &[QuoteLine] {
        &self.lines
    }

    /// Groups every tax component by tax id, sorted by id, summing base and
    /// amount. Distinct ids with the same rate stay separate rows. The label
    /// is the first one seen in line and portion order.
    ///
    /// ```
    /// use orderable::*;
    ///
    /// let eur = Currency::new("EUR", 2)?;
    /// let line = |key: &str, id: &str| Line {
    ///     key: key.into(),
    ///     quantity: 1,
    ///     unit_gross: Money::new(10_000, eur),
    ///     tax: TaxPolicy::Inclusive(TaxRule { id: id.into(), rate: Rate::percent("20").unwrap(), method: TaxMethod::Extract, label: id.into() }),
    ///     discount_base_cap: None,
    /// };
    /// let order = quote(eur, Rounding::PerUnit, &[line("a", "vat_a"), line("b", "vat_b")], &[])?;
    ///
    /// let ids: Vec<_> = order.tax_totals().iter().map(|t| (t.id().to_owned(), t.amount())).collect();
    /// assert_eq!(ids, [("vat_a".to_owned(), Money::new(1_667, eur)), ("vat_b".to_owned(), Money::new(1_667, eur))]);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn tax_totals(&self) -> Vec<TaxSummary> {
        let mut totals: BTreeMap<&str, TaxSummary> = BTreeMap::new();
        let taxes = self
            .lines
            .iter()
            .flat_map(|line| &line.portions)
            .flat_map(|portion| &portion.taxes);
        for tax in taxes {
            let summary = totals.entry(&tax.id).or_insert_with(|| TaxSummary {
                id: tax.id.clone(),
                rate: tax.rate,
                method: tax.method,
                base: 0,
                amount: 0,
                label: tax.label.clone(),
                currency: self.currency,
            });
            // Bases and amounts of one id never exceed the quote total, which
            // fits in i64, so these never saturate.
            summary.base = summary.base.saturating_add(tax.base);
            summary.amount = summary.amount.saturating_add(tax.amount);
        }
        totals.into_values().collect()
    }
}

/// One priced line of a [`Quote`]. Amounts are in the quote currency.
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
///
/// let priced = &order.lines()[0];
/// assert_eq!((priced.quantity(), priced.total().minor(), priced.tax_total().minor()), (2, 10_000, 1_666));
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct QuoteLine {
    pub(crate) key: String,
    pub(crate) quantity: u32,
    pub(crate) total: i64,
    pub(crate) net: i64,
    pub(crate) tax_total: i64,
    pub(crate) discount_total: i64,
    pub(crate) discounts: Vec<LineDiscount>,
    pub(crate) portions: Vec<Portion>,
    #[cfg_attr(feature = "serde", serde(skip))]
    pub(crate) currency: Currency,
}

impl QuoteLine {
    fn check<'a>(&'a self, rules: &mut BTreeMap<&'a str, (Rate, TaxMethod)>) -> Result<(), Error> {
        ensure(self.quantity >= 1)?;
        let mut discount_keys = BTreeSet::new();
        for discount in &self.discounts {
            ensure(discount.amount >= 0 && discount_keys.insert(discount.key.as_str()))?;
        }
        let mut portion_keys = BTreeSet::new();
        for portion in &self.portions {
            ensure(!portion.key.is_empty() && portion_keys.insert(portion.key.as_str()))?;
            portion.check(rules)?;
        }
        let discounts = sum(self.discounts.iter().map(|d| d.amount));
        ensure(
            sum(self.portions.iter().map(|p| p.charged_gross)) == i128::from(self.total)
                && discounts == i128::from(self.discount_total)
                && sum(self.portions.iter().map(|p| p.discount)) == discounts
                && sum(self.portions.iter().map(|p| p.tax_total)) == i128::from(self.tax_total)
                && sum(self.portions.iter().map(|p| p.net)) == i128::from(self.net),
        )
    }

    /// Returns the line key.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].key(), "tour");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Returns the number of units.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].quantity(), 2);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn quantity(&self) -> u32 {
        self.quantity
    }

    /// Returns the charged gross of the line after discounts.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].total(), Money::new(10_000, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn total(&self) -> Money {
        Money::new(self.total, self.currency)
    }

    /// Returns the line total without taxes.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].net(), Money::new(8_334, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn net(&self) -> Money {
        Money::new(self.net, self.currency)
    }

    /// Returns the sum of the line's taxes.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].tax_total(), Money::new(1_666, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn tax_total(&self) -> Money {
        Money::new(self.tax_total, self.currency)
    }

    /// Returns the sum of the line's discounts.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].discount_total(), Money::new(0, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn discount_total(&self) -> Money {
        Money::new(self.discount_total, self.currency)
    }

    /// Returns the positive discounts the line received, in discount order.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// let off = Discount { key: "promo".into(), kind: DiscountKind::Fixed(Money::new(500, eur)), target: DiscountTarget::All, stacks: false };
    /// let order = quote(eur, Rounding::PerUnit, &[line], &[off])?;
    /// assert_eq!(order.lines()[0].discounts()[0].key(), "promo");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn discounts(&self) -> &[LineDiscount] {
        &self.discounts
    }

    /// Returns the tax portions of the line in policy order.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].portions()[0].key(), "gross");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn portions(&self) -> &[Portion] {
        &self.portions
    }
}

/// The part of a line taxed by one set of rules. Amounts are in the quote
/// currency.
///
/// [`TaxPolicy::SplitBases`](crate::TaxPolicy::SplitBases) produces one
/// portion per split key plus `"untaxed"`; every other policy produces a
/// single `"gross"` portion.
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let off = Discount { key: "promo".into(), kind: DiscountKind::Fixed(Money::new(1_200, eur)), target: DiscountTarget::All, stacks: false };
/// let order = quote(eur, Rounding::PerUnit, &[line], &[off])?;
///
/// let portion = &order.lines()[0].portions()[0];
/// assert_eq!((portion.charged_gross().minor(), portion.discount().minor(), portion.tax_total().minor()), (10_800, 1_200, 1_800));
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Portion {
    pub(crate) key: String,
    pub(crate) charged_gross: i64,
    pub(crate) discount: i64,
    pub(crate) net: i64,
    pub(crate) tax_total: i64,
    pub(crate) taxes: Vec<TaxComponent>,
    #[cfg_attr(feature = "serde", serde(skip))]
    pub(crate) currency: Currency,
}

impl Portion {
    fn check<'a>(&'a self, rules: &mut BTreeMap<&'a str, (Rate, TaxMethod)>) -> Result<(), Error> {
        let mut ids = BTreeSet::new();
        for tax in &self.taxes {
            ensure(
                !tax.id.is_empty()
                    && ids.insert(tax.id.as_str())
                    && tax.sequence >= 1
                    && (0..=self.charged_gross).contains(&tax.base)
                    && tax.amount >= 0,
            )?;
            let rule = (tax.rate, tax.method);
            if *rules.entry(&tax.id).or_insert(rule) != rule {
                return Err(Error::ConflictingTaxRule);
            }
        }
        ensure(
            self.charged_gross >= 0
                && self.discount >= 0
                && self.net >= 0
                && sum(self.taxes.iter().map(|t| t.amount)) == i128::from(self.tax_total)
                && i128::from(self.charged_gross) - i128::from(self.tax_total)
                    == i128::from(self.net),
        )
    }

    /// Returns the portion key.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].portions()[0].key(), "gross");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Returns the gross charged for this portion after its discount share.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].portions()[0].charged_gross(), Money::new(12_000, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn charged_gross(&self) -> Money {
        Money::new(self.charged_gross, self.currency)
    }

    /// Returns this portion's share of the line discount.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].portions()[0].discount(), Money::new(0, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn discount(&self) -> Money {
        Money::new(self.discount, self.currency)
    }

    /// Returns the charged gross without taxes.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].portions()[0].net(), Money::new(10_000, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn net(&self) -> Money {
        Money::new(self.net, self.currency)
    }

    /// Returns the sum of this portion's taxes.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].portions()[0].tax_total(), Money::new(2_000, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn tax_total(&self) -> Money {
        Money::new(self.tax_total, self.currency)
    }

    /// Returns the taxes on this portion in rule order.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.lines()[0].portions()[0].taxes()[0].id(), "vat_20");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn taxes(&self) -> &[TaxComponent] {
        &self.taxes
    }
}

/// The share of one discount a line received. The amount is in the quote
/// currency and always positive on a priced quote.
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let off = Discount { key: "partner-10".into(), kind: DiscountKind::Percent(Rate::percent("10")?), target: DiscountTarget::All, stacks: false };
/// let order = quote(eur, Rounding::PerUnit, &[line], &[off])?;
///
/// let discount = &order.lines()[0].discounts()[0];
/// assert_eq!((discount.key(), discount.amount()), ("partner-10", Money::new(1_200, eur)));
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct LineDiscount {
    pub(crate) key: String,
    pub(crate) amount: i64,
    #[cfg_attr(feature = "serde", serde(skip))]
    pub(crate) currency: Currency,
}

impl LineDiscount {
    /// Returns the discount key.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let off = Discount { key: "partner-10".into(), kind: DiscountKind::Percent(Rate::percent("10")?), target: DiscountTarget::All, stacks: false };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[off])?;
    /// assert_eq!(order.lines()[0].discounts()[0].key(), "partner-10");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Returns the amount taken off the line.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let off = Discount { key: "partner-10".into(), kind: DiscountKind::Percent(Rate::percent("10")?), target: DiscountTarget::All, stacks: false };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[off])?;
    /// assert_eq!(order.lines()[0].discounts()[0].amount(), Money::new(1_200, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn amount(&self) -> Money {
        Money::new(self.amount, self.currency)
    }
}

#[cfg(feature = "serde")]
mod serde_impl {
    use serde::de::Error as _;
    use serde::ser::SerializeStruct;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{LineDiscount, Portion, Quote, QuoteLine};
    use crate::{Currency, Rate, Rounding, TaxComponent, TaxMethod, TaxPolicyKind};

    /// The only wire format version this crate reads and writes.
    const SCHEMA_VERSION: u32 = 1;

    impl Serialize for Quote {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut state = serializer.serialize_struct("Quote", 8)?;
            state.serialize_field("schema_version", &SCHEMA_VERSION)?;
            state.serialize_field("currency", &self.currency)?;
            state.serialize_field("rounding", &self.rounding)?;
            state.serialize_field("total", &self.total)?;
            state.serialize_field("net", &self.net)?;
            state.serialize_field("tax_total", &self.tax_total)?;
            state.serialize_field("discount_total", &self.discount_total)?;
            state.serialize_field("lines", &self.lines)?;
            state.end()
        }
    }

    #[derive(Deserialize)]
    #[serde(rename = "Quote", deny_unknown_fields)]
    struct Repr {
        schema_version: u32,
        currency: Currency,
        rounding: Rounding,
        total: i64,
        net: i64,
        tax_total: i64,
        discount_total: i64,
        lines: Vec<LineRepr>,
    }

    // Lines, portions, discounts and taxes carry the quote currency, which
    // the wire format holds once on the quote, so they only deserialize as
    // part of a quote.
    #[derive(Deserialize)]
    #[serde(rename = "QuoteLine", deny_unknown_fields)]
    struct LineRepr {
        key: String,
        quantity: u32,
        total: i64,
        net: i64,
        tax_total: i64,
        discount_total: i64,
        discounts: Vec<DiscountRepr>,
        portions: Vec<PortionRepr>,
    }

    #[derive(Deserialize)]
    #[serde(rename = "LineDiscount", deny_unknown_fields)]
    struct DiscountRepr {
        key: String,
        amount: i64,
    }

    #[derive(Deserialize)]
    #[serde(rename = "Portion", deny_unknown_fields)]
    struct PortionRepr {
        key: String,
        charged_gross: i64,
        discount: i64,
        net: i64,
        tax_total: i64,
        taxes: Vec<TaxRepr>,
    }

    #[derive(Deserialize)]
    #[serde(rename = "TaxComponent", deny_unknown_fields)]
    struct TaxRepr {
        id: String,
        policy: TaxPolicyKind,
        rate: Rate,
        base: i64,
        method: TaxMethod,
        sequence: u32,
        amount: i64,
        label: String,
    }

    impl LineRepr {
        fn into_line(self, currency: Currency) -> QuoteLine {
            QuoteLine {
                key: self.key,
                quantity: self.quantity,
                total: self.total,
                net: self.net,
                tax_total: self.tax_total,
                discount_total: self.discount_total,
                discounts: self
                    .discounts
                    .into_iter()
                    .map(|d| LineDiscount {
                        key: d.key,
                        amount: d.amount,
                        currency,
                    })
                    .collect(),
                portions: self
                    .portions
                    .into_iter()
                    .map(|p| Portion {
                        key: p.key,
                        charged_gross: p.charged_gross,
                        discount: p.discount,
                        net: p.net,
                        tax_total: p.tax_total,
                        taxes: p
                            .taxes
                            .into_iter()
                            .map(|t| TaxComponent {
                                id: t.id,
                                policy: t.policy,
                                rate: t.rate,
                                base: t.base,
                                method: t.method,
                                sequence: t.sequence,
                                amount: t.amount,
                                label: t.label,
                                currency,
                            })
                            .collect(),
                        currency,
                    })
                    .collect(),
                currency,
            }
        }
    }

    impl<'de> Deserialize<'de> for Quote {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let repr = Repr::deserialize(deserializer)?;
            if repr.schema_version != SCHEMA_VERSION {
                return Err(D::Error::custom(format_args!(
                    "unsupported schema_version {}, expected {SCHEMA_VERSION}",
                    repr.schema_version
                )));
            }
            Quote::from_parts(
                repr.currency,
                repr.rounding,
                repr.total,
                repr.net,
                repr.tax_total,
                repr.discount_total,
                repr.lines
                    .into_iter()
                    .map(|line| line.into_line(repr.currency))
                    .collect(),
            )
            .map_err(D::Error::custom)
        }
    }
}

fn sum(amounts: impl Iterator<Item = i64>) -> i128 {
    amounts.map(i128::from).sum()
}

fn ensure(condition: bool) -> Result<(), Error> {
    if condition {
        Ok(())
    } else {
        Err(Error::QuoteInvariant)
    }
}
