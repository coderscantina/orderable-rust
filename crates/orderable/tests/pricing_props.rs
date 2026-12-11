//! Property tests for `quote()`: invariants, minor-unit reconciliation,
//! currency mismatch rejection and panic-free overflow handling.

use orderable::{
    Currency, Discount, DiscountKind, DiscountTarget, Error, Line, Money, Quote, Rate, Rounding,
    SplitPortion, TaxMethod, TaxPolicy, TaxRule, quote,
};
use proptest::prelude::*;

/// Tax ids with one fixed rate and method each, so generated quotes never
/// conflict.
const RULES: [(&str, &str, TaxMethod); 5] = [
    ("vat_20", "20", TaxMethod::Extract),
    ("vat_10", "10", TaxMethod::Extract),
    ("zero", "0", TaxMethod::Extract),
    ("pis", "9.25", TaxMethod::Percent),
    ("iss", "5", TaxMethod::Percent),
];

fn eur() -> Currency {
    Currency::new("EUR", 2).unwrap()
}

fn usd() -> Currency {
    Currency::new("USD", 2).unwrap()
}

fn rule(index: usize) -> TaxRule {
    let (id, percent, method) = RULES[index];
    TaxRule {
        id: id.into(),
        rate: Rate::percent(percent).unwrap(),
        method,
        label: id.into(),
    }
}

fn rule_list() -> impl Strategy<Value = Vec<TaxRule>> {
    prop::collection::btree_set(0..RULES.len(), 1..=3)
        .prop_map(|indices| indices.into_iter().map(rule).collect())
}

fn policy() -> impl Strategy<Value = TaxPolicy> {
    prop_oneof![
        (0..RULES.len()).prop_map(|i| TaxPolicy::Inclusive(rule(i))),
        rule_list().prop_map(TaxPolicy::OriginalBase),
        rule_list().prop_map(TaxPolicy::OrderedRemaining),
        (
            0i64..2_000,
            prop::collection::vec((1i64..8_000, 0..RULES.len()), 1..=3)
        )
            .prop_map(|(untaxed, portions)| TaxPolicy::SplitBases {
                untaxed: Money::new(untaxed, eur()),
                portions: portions
                    .into_iter()
                    .enumerate()
                    .map(|(i, (share, rule_index))| SplitPortion {
                        key: format!("p{i}"),
                        share: Money::new(share, eur()),
                        rule: rule(rule_index),
                    })
                    .collect(),
            }),
    ]
}

fn lines(
    units: impl Strategy<Value = i64>,
    quantities: impl Strategy<Value = u32>,
) -> impl Strategy<Value = Vec<Line>> {
    prop::collection::vec(
        (quantities, units, prop::option::of(0i64..25_000), policy()),
        1..6,
    )
    .prop_map(|lines| {
        lines
            .into_iter()
            .enumerate()
            .map(|(i, (quantity, unit, cap, tax))| Line {
                key: format!("l{i}"),
                quantity,
                unit_gross: Money::new(unit, eur()),
                tax,
                discount_base_cap: cap.map(|cap| Money::new(cap, eur())),
            })
            .collect()
    })
}

fn discounts(fixed: impl Strategy<Value = i64>) -> impl Strategy<Value = Vec<Discount>> {
    let kind = prop_oneof![
        (0u32..=10_000).prop_map(|bp| DiscountKind::Percent(
            Rate::percent(&format!("{}.{:02}", bp / 100, bp % 100)).unwrap()
        )),
        fixed.prop_map(|amount| DiscountKind::Fixed(Money::new(amount, eur()))),
    ];
    let target = prop::option::of(prop::collection::btree_set(0usize..6, 0..3));
    prop::collection::vec((kind, target, any::<bool>()), 0..4).prop_map(|discounts| {
        discounts
            .into_iter()
            .enumerate()
            .map(|(i, (kind, target, stacks))| Discount {
                key: format!("d{i}"),
                kind,
                target: target.map_or(DiscountTarget::All, |indices| {
                    DiscountTarget::Lines(indices.into_iter().map(|i| format!("l{i}")).collect())
                }),
                stacks,
            })
            .collect()
    })
}

/// Drops line targets that name lines the input does not have.
fn retarget(mut discounts: Vec<Discount>, lines: &[Line]) -> Vec<Discount> {
    for discount in &mut discounts {
        if let DiscountTarget::Lines(keys) = &mut discount.target {
            keys.retain(|key| lines.iter().any(|line| &line.key == key));
        }
    }
    discounts
}

fn rounding() -> impl Strategy<Value = Rounding> {
    prop_oneof![Just(Rounding::PerUnit), Just(Rounding::PerLine)]
}

fn assert_invariants(quote: &Quote, lines: &[Line]) -> Result<(), TestCaseError> {
    let sum = |values: &mut dyn Iterator<Item = i64>| values.map(i128::from).sum::<i128>();
    prop_assert_eq!(quote.lines().len(), lines.len());
    for (priced, line) in quote.lines().iter().zip(lines) {
        let quantity = i128::from(line.quantity);
        let unit = i128::from(line.unit_gross.minor());
        let unit_cap = line
            .discount_base_cap
            .map_or(unit, |cap| unit.min(i128::from(cap.minor())));
        prop_assert_eq!(
            i128::from(priced.total().minor()) + i128::from(priced.discount_total().minor()),
            unit * quantity
        );
        prop_assert!(i128::from(priced.discount_total().minor()) <= unit_cap * quantity);
        prop_assert!(priced.discounts().iter().all(|d| d.amount().minor() > 0));
        prop_assert_eq!(
            sum(&mut priced.discounts().iter().map(|d| d.amount().minor())),
            i128::from(priced.discount_total().minor())
        );
        for portion in priced.portions() {
            prop_assert!(portion.charged_gross().minor() >= 0 && portion.discount().minor() >= 0);
            prop_assert!(portion.net().minor() >= 0);
            prop_assert_eq!(
                portion.net().minor() + portion.tax_total().minor(),
                portion.charged_gross().minor()
            );
            prop_assert_eq!(
                sum(&mut portion.taxes().iter().map(|t| t.amount().minor())),
                i128::from(portion.tax_total().minor())
            );
        }
        prop_assert_eq!(
            sum(&mut priced.portions().iter().map(|p| p.charged_gross().minor())),
            i128::from(priced.total().minor())
        );
        prop_assert_eq!(
            sum(&mut priced.portions().iter().map(|p| p.discount().minor())),
            i128::from(priced.discount_total().minor())
        );
        prop_assert_eq!(
            priced.net().minor() + priced.tax_total().minor(),
            priced.total().minor()
        );
    }
    prop_assert_eq!(
        sum(&mut quote.lines().iter().map(|l| l.total().minor())),
        i128::from(quote.total().minor())
    );
    prop_assert_eq!(
        quote.net().minor() + quote.tax_total().minor(),
        quote.total().minor()
    );
    prop_assert_eq!(
        sum(&mut quote.lines().iter().map(|l| l.discount_total().minor())),
        i128::from(quote.discount_total().minor())
    );
    let totals = quote.tax_totals();
    prop_assert_eq!(
        sum(&mut totals.iter().map(|t| t.amount().minor())),
        i128::from(quote.tax_total().minor())
    );
    prop_assert!(totals.windows(2).all(|pair| pair[0].id() < pair[1].id()));
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn quotes_reconcile_to_the_minor_unit(
        rounding in rounding(),
        lines in lines(0i64..20_000, 1u32..6),
        discounts in discounts(0i64..30_000),
    ) {
        let discounts = retarget(discounts, &lines);
        let priced = quote(eur(), rounding, &lines, &discounts).unwrap();
        assert_invariants(&priced, &lines)?;
    }

    #[test]
    fn foreign_currency_is_rejected(
        rounding in rounding(),
        lines in lines(0i64..20_000, 1u32..6),
        discounts in discounts(0i64..30_000),
        pick in any::<prop::sample::Index>(),
        in_discount: bool,
    ) {
        let mut lines = lines;
        let mut discounts = retarget(discounts, &lines);
        let fixed = Discount {
            key: "foreign".into(),
            kind: DiscountKind::Fixed(Money::new(100, usd())),
            target: DiscountTarget::All,
            stacks: true,
        };
        if in_discount {
            let at = pick.index(discounts.len() + 1);
            discounts.insert(at, fixed);
        } else {
            let line = pick.get_mut(&mut lines);
            line.unit_gross = Money::new(line.unit_gross.minor(), usd());
        }
        prop_assert_eq!(quote(eur(), rounding, &lines, &discounts), Err(Error::CurrencyMismatch));
    }

    #[test]
    fn huge_amounts_overflow_without_panicking(
        rounding in rounding(),
        lines in lines(0i64..=i64::MAX, 1u32..=u32::MAX),
        discounts in discounts(0i64..=i64::MAX),
    ) {
        let discounts = retarget(discounts, &lines);
        match quote(eur(), rounding, &lines, &discounts) {
            Ok(priced) => assert_invariants(&priced, &lines)?,
            Err(error) => prop_assert_eq!(error, Error::Overflow),
        }
    }
}
