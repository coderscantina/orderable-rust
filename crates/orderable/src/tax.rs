//! Tax rules, the closed set of tax policies and the tax components they
//! produce on a quote.

use std::collections::BTreeSet;
use std::slice;

use crate::math::{allocate, apply_percent, extract_tax, fraction_tax, to_i64};
use crate::pricing::non_negative;
use crate::{Currency, Error, Money, Rate};

/// Portion key of the single portion produced by every policy except
/// [`TaxPolicy::SplitBases`].
const GROSS: &str = "gross";
/// Portion key of the untaxed rest of a [`TaxPolicy::SplitBases`] price.
const UNTAXED: &str = "untaxed";

/// How a [`TaxRule`] turns a base amount into tax.
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let tax = |method| {
///     let rule = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method, label: "20% VAT".into() };
///     let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(rule), discount_base_cap: None };
///     quote(eur, Rounding::PerUnit, &[line], &[]).map(|q| q.tax_total())
/// };
/// assert_eq!(tax(TaxMethod::Extract)?, Money::new(2_000, eur));
/// assert_eq!(tax(TaxMethod::Percent)?, Money::new(2_400, eur));
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum TaxMethod {
    /// The tax is included in a gross base: `base * rate / (1 + rate)`.
    Extract,
    /// The tax is a percentage of the base: `base * rate`.
    Percent,
}

impl TaxMethod {
    fn apply(self, base: i64, rate: Rate) -> Result<i64, Error> {
        match self {
            Self::Extract => extract_tax(base, rate),
            Self::Percent => apply_percent(base, rate),
        }
    }

    /// Applies the rate to the exact base `share * paid / unit`.
    fn apply_fraction(self, share: i64, paid: i64, unit: i64, rate: Rate) -> Result<i64, Error> {
        fraction_tax(share, paid, unit, rate, self == Self::Extract)
    }
}

/// One tax with a stable identity.
///
/// Taxes group by `id` on a quote, never by rate, so two rules with the same
/// rate and different ids stay separate. `label` is display text only.
///
/// ```
/// use orderable::{Rate, TaxMethod, TaxRule};
///
/// let vat = TaxRule {
///     id: "vat_20".into(),
///     rate: Rate::percent("20")?,
///     method: TaxMethod::Extract,
///     label: "20% VAT".into(),
/// };
/// assert_eq!(vat.rate.to_string(), "0.2");
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaxRule {
    /// Non-empty stable identifier, for example `"vat_20"`.
    pub id: String,
    /// Tax rate.
    pub rate: Rate,
    /// How the rate applies to the base.
    pub method: TaxMethod,
    /// Display text, never used in arithmetic or grouping.
    pub label: String,
}

/// A named share of a [`TaxPolicy::SplitBases`] reference price and the rule
/// that taxes it.
///
/// ```
/// use orderable::{Currency, Money, Rate, SplitPortion, TaxMethod, TaxRule};
///
/// let eur = Currency::new("EUR", 2)?;
/// let standard = SplitPortion {
///     key: "standard".into(),
///     share: Money::new(6_000, eur),
///     rule: TaxRule {
///         id: "vat_20".into(),
///         rate: Rate::percent("20")?,
///         method: TaxMethod::Extract,
///         label: "20% VAT".into(),
///     },
/// };
/// assert_eq!(standard.share.minor(), 6_000);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitPortion {
    /// Non-empty portion key, unique within the policy and not `"untaxed"`.
    pub key: String,
    /// Weight of this portion in the reference price, zero or positive.
    pub share: Money,
    /// Rule applied to this portion.
    pub rule: TaxRule,
}

/// How a line's gross price is taxed.
///
/// Every policy except [`TaxPolicy::SplitBases`] produces a single portion
/// keyed `"gross"`. Rule lists must not be empty and rule ids must be unique
/// within one policy.
///
/// ```
/// use orderable::{Rate, TaxMethod, TaxPolicy, TaxPolicyKind, TaxRule};
///
/// let rule = |id: &str, percent: &str| -> Result<TaxRule, orderable::Error> {
///     Ok(TaxRule { id: id.into(), rate: Rate::percent(percent)?, method: TaxMethod::Percent, label: id.into() })
/// };
/// let brazil = TaxPolicy::OriginalBase(vec![rule("pis_cofins", "9.25")?, rule("iss", "5")?]);
/// assert_eq!(brazil.kind(), TaxPolicyKind::OriginalBase);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaxPolicy {
    /// One rule applied to the discounted gross.
    Inclusive(TaxRule),
    /// Every rule applies independently to the same discounted gross.
    OriginalBase(Vec<TaxRule>),
    /// Rules run in order; each applies to what the previous taxes left.
    OrderedRemaining(Vec<TaxRule>),
    /// The gross splits across named portions, each with its own rule, plus
    /// an untaxed rest, in proportion to the shares by largest remainder.
    SplitBases {
        /// Untaxed weight of the reference price, zero or positive. When
        /// positive, it adds an `"untaxed"` portion without tax.
        untaxed: Money,
        /// Taxed portions with their weights and rules.
        portions: Vec<SplitPortion>,
    },
}

/// The fieldless kind of a [`TaxPolicy`], carried on every [`TaxComponent`].
///
/// ```
/// use orderable::TaxPolicyKind;
///
/// assert_ne!(TaxPolicyKind::Inclusive, TaxPolicyKind::SplitBases);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum TaxPolicyKind {
    /// [`TaxPolicy::Inclusive`].
    Inclusive,
    /// [`TaxPolicy::OriginalBase`].
    OriginalBase,
    /// [`TaxPolicy::OrderedRemaining`].
    OrderedRemaining,
    /// [`TaxPolicy::SplitBases`].
    SplitBases,
}

/// The gross share of one portion and the rules that tax it.
pub(crate) struct PortionShare<'a> {
    pub(crate) key: &'a str,
    pub(crate) gross: i64,
    pub(crate) rules: &'a [TaxRule],
}

impl TaxPolicy {
    /// Returns the fieldless kind of this policy.
    ///
    /// ```
    /// use orderable::{Rate, TaxMethod, TaxPolicy, TaxPolicyKind, TaxRule};
    ///
    /// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "VAT".into() };
    /// assert_eq!(TaxPolicy::Inclusive(vat).kind(), TaxPolicyKind::Inclusive);
    /// # Ok::<(), orderable::Error>(())
    /// ```
    pub fn kind(&self) -> TaxPolicyKind {
        match self {
            Self::Inclusive(_) => TaxPolicyKind::Inclusive,
            Self::OriginalBase(_) => TaxPolicyKind::OriginalBase,
            Self::OrderedRemaining(_) => TaxPolicyKind::OrderedRemaining,
            Self::SplitBases { .. } => TaxPolicyKind::SplitBases,
        }
    }

    /// Checks the policy rules, that every amount is non-negative and in
    /// `currency`, and that a positive `unit_gross` has a base to split into.
    pub(crate) fn validate(&self, currency: Currency, unit_gross: i64) -> Result<(), Error> {
        match self {
            Self::Inclusive(rule) => validate_rules(slice::from_ref(rule)),
            Self::OriginalBase(rules) | Self::OrderedRemaining(rules) => {
                if rules.is_empty() {
                    return Err(Error::InvalidTaxPolicy);
                }
                validate_rules(rules)
            }
            Self::SplitBases { untaxed, portions } => {
                non_negative(*untaxed, currency)?;
                let mut keys = BTreeSet::new();
                for portion in portions {
                    non_negative(portion.share, currency)?;
                    if portion.key.is_empty()
                        || portion.key == UNTAXED
                        || !keys.insert(portion.key.as_str())
                    {
                        return Err(Error::InvalidTaxPolicy);
                    }
                    validate_rules(slice::from_ref(&portion.rule))?;
                }
                if unit_gross > 0
                    && untaxed.minor() == 0
                    && portions.iter().all(|portion| portion.share.minor() == 0)
                {
                    return Err(Error::InvalidTaxPolicy);
                }
                Ok(())
            }
        }
    }

    /// Splits a non-negative gross amount into portions. The shares sum to
    /// `gross`.
    pub(crate) fn split(&self, gross: i64) -> Result<Vec<PortionShare<'_>>, Error> {
        let single = |rules| {
            Ok(vec![PortionShare {
                key: GROSS,
                gross,
                rules,
            }])
        };
        match self {
            Self::Inclusive(rule) => single(slice::from_ref(rule)),
            Self::OriginalBase(rules) | Self::OrderedRemaining(rules) => single(rules),
            Self::SplitBases { untaxed, portions } => {
                let mut weights: Vec<(&str, i64)> = portions
                    .iter()
                    .map(|portion| (portion.key.as_str(), portion.share.minor()))
                    .collect();
                if untaxed.minor() > 0 {
                    weights.push((UNTAXED, untaxed.minor()));
                }
                let shares = allocate(gross, &weights)?;
                let rules = portions
                    .iter()
                    .map(|portion| slice::from_ref(&portion.rule))
                    .chain(std::iter::once(&[][..]));
                Ok(weights
                    .into_iter()
                    .zip(shares)
                    .zip(rules)
                    .map(|(((key, _), gross), rules)| PortionShare { key, gross, rules })
                    .collect())
            }
        }
    }

    /// Taxes a non-negative `charged` amount spread evenly over `units`
    /// units. Units differ by at most one minor unit, so only two tax
    /// computations run whatever the unit count. `units = 1` taxes the amount
    /// as a whole.
    pub(crate) fn components(
        &self,
        currency: Currency,
        rules: &[TaxRule],
        charged: i64,
        units: u32,
    ) -> Result<Vec<TaxComponent>, Error> {
        let seats = Seats::new(charged, units);
        let low = self.unit_taxes(rules, seats.low)?;
        // A high unit exists only when low < charged, so low + 1 cannot overflow.
        let high = if seats.high_count > 0 {
            self.unit_taxes(rules, seats.low + 1)?
        } else {
            low.clone()
        };
        rules
            .iter()
            .zip(low.into_iter().zip(high))
            .zip(1u32..)
            .map(|((rule, (low, high)), sequence)| {
                Ok(self.component(
                    currency,
                    rule,
                    sequence,
                    seats.combine(low.0, high.0)?,
                    seats.combine(low.1, high.1)?,
                ))
            })
            .collect()
    }

    /// Taxes one [`TaxPolicy::SplitBases`] portion per unit. `share` is the
    /// portion's split of `unit_gross` and the line `discount` spreads evenly
    /// over `units`. Each unit's base is the exact fraction
    /// `share.gross * (unit_gross - unit_discount) / unit_gross`, rounded once
    /// per unit, so only two tax computations run whatever the unit count.
    /// The reported base is the portion's whole-unit `charged` gross.
    pub(crate) fn split_components(
        &self,
        currency: Currency,
        share: &PortionShare<'_>,
        unit_gross: i64,
        discount: i64,
        units: u32,
        charged: i64,
    ) -> Result<Vec<TaxComponent>, Error> {
        let seats = Seats::new(discount, units);
        share
            .rules
            .iter()
            .zip(1u32..)
            .map(|(rule, sequence)| {
                let tax = |unit_discount: i64| {
                    rule.method.apply_fraction(
                        share.gross,
                        unit_gross - unit_discount,
                        unit_gross,
                        rule.rate,
                    )
                };
                let low = tax(seats.low)?;
                let high = if seats.high_count > 0 {
                    tax(seats.low + 1)?
                } else {
                    low
                };
                Ok(self.component(currency, rule, sequence, charged, seats.combine(low, high)?))
            })
            .collect()
    }

    fn component(
        &self,
        currency: Currency,
        rule: &TaxRule,
        sequence: u32,
        base: i64,
        amount: i64,
    ) -> TaxComponent {
        TaxComponent {
            id: rule.id.clone(),
            policy: self.kind(),
            rate: rule.rate,
            base,
            method: rule.method,
            sequence,
            amount,
            label: rule.label.clone(),
            currency,
        }
    }

    /// Returns `(base, amount)` per rule for one unit of `base`.
    fn unit_taxes(&self, rules: &[TaxRule], base: i64) -> Result<Vec<(i64, i64)>, Error> {
        let ordered = matches!(self, Self::OrderedRemaining(_));
        let mut remaining = base;
        rules
            .iter()
            .map(|rule| {
                let rule_base = if ordered { remaining } else { base };
                let amount = rule.method.apply(rule_base, rule.rate)?;
                remaining = remaining.checked_sub(amount).ok_or(Error::Overflow)?;
                Ok((rule_base, amount))
            })
            .collect()
    }
}

/// A non-negative amount spread evenly over units: `high_count` units carry
/// `low + 1` and the rest `low`.
struct Seats {
    units: i64,
    low: i64,
    high_count: i64,
}

impl Seats {
    fn new(amount: i64, units: u32) -> Self {
        let units = i64::from(units);
        Self {
            units,
            low: amount / units,
            high_count: amount % units,
        }
    }

    /// Sums a per-unit value for the low and the high units.
    fn combine(&self, low: i64, high: i64) -> Result<i64, Error> {
        to_i64(
            i128::from(low) * i128::from(self.units - self.high_count)
                + i128::from(high) * i128::from(self.high_count),
        )
    }
}

fn validate_rules(rules: &[TaxRule]) -> Result<(), Error> {
    let mut ids = BTreeSet::new();
    if rules
        .iter()
        .all(|rule| !rule.id.is_empty() && ids.insert(rule.id.as_str()))
    {
        Ok(())
    } else {
        Err(Error::InvalidTaxPolicy)
    }
}

/// One tax applied to one portion of a quote line.
///
/// Amounts are in the quote currency.
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
///
/// let tax = &order.lines()[0].portions()[0].taxes()[0];
/// assert_eq!((tax.id(), tax.base().minor(), tax.amount().minor()), ("vat_20", 10_000, 1_667));
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TaxComponent {
    pub(crate) id: String,
    pub(crate) policy: TaxPolicyKind,
    pub(crate) rate: Rate,
    pub(crate) base: i64,
    pub(crate) method: TaxMethod,
    pub(crate) sequence: u32,
    pub(crate) amount: i64,
    pub(crate) label: String,
    #[cfg_attr(feature = "serde", serde(skip))]
    pub(crate) currency: Currency,
}

impl TaxComponent {
    /// Returns the tax id of the rule.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let tax = &order.lines()[0].portions()[0].taxes()[0];
    /// assert_eq!(tax.id(), "vat_20");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the kind of policy that produced this tax.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let tax = &order.lines()[0].portions()[0].taxes()[0];
    /// assert_eq!(tax.policy(), TaxPolicyKind::Inclusive);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn policy(&self) -> TaxPolicyKind {
        self.policy
    }

    /// Returns the rate of the rule.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let tax = &order.lines()[0].portions()[0].taxes()[0];
    /// assert_eq!(tax.rate().to_string(), "0.2");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn rate(&self) -> Rate {
        self.rate
    }

    /// Returns the amount the rule applied to.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let tax = &order.lines()[0].portions()[0].taxes()[0];
    /// assert_eq!(tax.base(), Money::new(10_000, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn base(&self) -> Money {
        Money::new(self.base, self.currency)
    }

    /// Returns how the rate applied to the base.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let tax = &order.lines()[0].portions()[0].taxes()[0];
    /// assert_eq!(tax.method(), TaxMethod::Extract);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn method(&self) -> TaxMethod {
        self.method
    }

    /// Returns the 1-based position of the rule within its policy.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let tax = &order.lines()[0].portions()[0].taxes()[0];
    /// assert_eq!(tax.sequence(), 1);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn sequence(&self) -> u32 {
        self.sequence
    }

    /// Returns the tax amount.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let tax = &order.lines()[0].portions()[0].taxes()[0];
    /// assert_eq!(tax.amount(), Money::new(1_667, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn amount(&self) -> Money {
        Money::new(self.amount, self.currency)
    }

    /// Returns the display label of the rule.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(10_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// let tax = &order.lines()[0].portions()[0].taxes()[0];
    /// assert_eq!(tax.label(), "20% VAT");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn label(&self) -> &str {
        &self.label
    }
}

/// Total of one tax id across a quote, from [`Quote::tax_totals`].
///
/// Amounts are in the quote currency.
///
/// [`Quote::tax_totals`]: crate::Quote::tax_totals
///
/// ```
/// use orderable::*;
///
/// let eur = Currency::new("EUR", 2)?;
/// let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// let line = |key: &str| Line { key: key.into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat.clone()), discount_base_cap: None };
/// let order = quote(eur, Rounding::PerUnit, &[line("a"), line("b")], &[])?;
///
/// let totals = order.tax_totals();
/// assert_eq!(totals.len(), 1);
/// assert_eq!((totals[0].id(), totals[0].base().minor(), totals[0].amount().minor()), ("vat_20", 24_000, 4_000));
/// # Ok::<(), Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TaxSummary {
    pub(crate) id: String,
    pub(crate) rate: Rate,
    pub(crate) method: TaxMethod,
    pub(crate) base: i64,
    pub(crate) amount: i64,
    pub(crate) label: String,
    #[cfg_attr(feature = "serde", serde(skip))]
    pub(crate) currency: Currency,
}

impl TaxSummary {
    /// Returns the tax id.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.tax_totals()[0].id(), "vat_20");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the rate shared by every component with this id.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.tax_totals()[0].rate(), Rate::percent("20")?);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn rate(&self) -> Rate {
        self.rate
    }

    /// Returns the method shared by every component with this id.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.tax_totals()[0].method(), TaxMethod::Extract);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn method(&self) -> TaxMethod {
        self.method
    }

    /// Returns the summed base.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.tax_totals()[0].base(), Money::new(12_000, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn base(&self) -> Money {
        Money::new(self.base, self.currency)
    }

    /// Returns the summed tax amount.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.tax_totals()[0].amount(), Money::new(2_000, eur));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn amount(&self) -> Money {
        Money::new(self.amount, self.currency)
    }

    /// Returns the label of the first component with this id, in line and
    /// portion order.
    ///
    /// ```
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 1, unit_gross: Money::new(12_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let order = quote(eur, Rounding::PerUnit, &[line], &[])?;
    /// assert_eq!(order.tax_totals()[0].label(), "20% VAT");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn label(&self) -> &str {
        &self.label
    }
}
