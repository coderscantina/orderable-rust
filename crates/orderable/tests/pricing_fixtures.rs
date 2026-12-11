//! One test per row of the pricing contract's test vector table
//! (`docs/contracts/pricing.md#test-vectors`). All amounts are EUR minor units.

use orderable::{
    Currency, Discount, DiscountKind, DiscountTarget, Line, Money, Quote, Rate, Rounding,
    SplitPortion, TaxMethod, TaxPolicy, TaxRule, quote,
};

fn eur() -> Currency {
    Currency::new("EUR", 2).unwrap()
}

fn money(minor: i64) -> Money {
    Money::new(minor, eur())
}

fn rule(id: &str, percent: &str, method: TaxMethod) -> TaxRule {
    TaxRule {
        id: id.into(),
        rate: Rate::percent(percent).unwrap(),
        method,
        label: format!("{percent}%"),
    }
}

fn vat(id: &str, percent: &str) -> TaxRule {
    rule(id, percent, TaxMethod::Extract)
}

fn line(key: &str, quantity: u32, unit: i64, tax: TaxPolicy) -> Line {
    Line {
        key: key.into(),
        quantity,
        unit_gross: money(unit),
        tax,
        discount_base_cap: None,
    }
}

fn vat20_line(key: &str, quantity: u32, unit: i64) -> Line {
    line(
        key,
        quantity,
        unit,
        TaxPolicy::Inclusive(vat("vat_20", "20")),
    )
}

fn split_bases(untaxed: i64, portions: &[(&str, i64, TaxRule)]) -> TaxPolicy {
    TaxPolicy::SplitBases {
        untaxed: money(untaxed),
        portions: portions
            .iter()
            .map(|(key, share, rule)| SplitPortion {
                key: (*key).into(),
                share: money(*share),
                rule: rule.clone(),
            })
            .collect(),
    }
}

fn tour_split(untaxed: i64) -> TaxPolicy {
    split_bases(
        untaxed,
        &[
            ("standard", 6_000, vat("vat_20", "20")),
            ("reduced", 6_000, vat("vat_10", "10")),
        ],
    )
}

fn discount(key: &str, kind: DiscountKind, target: DiscountTarget, stacks: bool) -> Discount {
    Discount {
        key: key.into(),
        kind,
        target,
        stacks,
    }
}

fn percent_off(key: &str, percent: &str) -> Discount {
    discount(
        key,
        DiscountKind::Percent(Rate::percent(percent).unwrap()),
        DiscountTarget::All,
        false,
    )
}

fn fixed_off(key: &str, amount: i64) -> Discount {
    discount(
        key,
        DiscountKind::Fixed(money(amount)),
        DiscountTarget::All,
        false,
    )
}

fn price(rounding: Rounding, lines: &[Line], discounts: &[Discount]) -> Quote {
    quote(eur(), rounding, lines, discounts).unwrap()
}

/// Tax amounts of a single-line, single-portion quote in rule order.
fn taxes(quote: &Quote) -> Vec<i64> {
    quote.lines()[0]
        .portions()
        .iter()
        .flat_map(|portion| portion.taxes())
        .map(|tax| tax.amount().minor())
        .collect()
}

/// `(key, charged_gross, discount, tax_total)` of every portion on line 0.
fn portions(quote: &Quote) -> Vec<(&str, i64, i64, i64)> {
    quote.lines()[0]
        .portions()
        .iter()
        .map(|p| {
            (
                p.key(),
                p.charged_gross().minor(),
                p.discount().minor(),
                p.tax_total().minor(),
            )
        })
        .collect()
}

fn line_discounts(quote: &Quote, index: usize) -> Vec<i64> {
    quote.lines()[index]
        .discounts()
        .iter()
        .map(|d| d.amount().minor())
        .collect()
}

#[test]
fn inclusive_20() {
    let q = price(Rounding::PerUnit, &[vat20_line("a", 1, 10_000)], &[]);
    assert_eq!(
        (q.total().minor(), q.tax_total().minor(), q.net().minor()),
        (10_000, 1_667, 8_333)
    );
}

#[test]
fn brazil_original_base() {
    let policy = TaxPolicy::OriginalBase(vec![
        rule("pis_cofins", "9.25", TaxMethod::Percent),
        rule("iss", "5", TaxMethod::Percent),
    ]);
    let q = price(Rounding::PerUnit, &[line("a", 1, 10_000, policy)], &[]);
    assert_eq!(taxes(&q), [925, 500]);
    assert_eq!(q.net().minor(), 8_575);
}

#[test]
fn georgia_seeded() {
    let policy = TaxPolicy::OrderedRemaining(vec![
        vat("vat_0", "0"),
        rule("profit", "25", TaxMethod::Percent),
    ]);
    let q = price(Rounding::PerUnit, &[line("a", 1, 10_000, policy)], &[]);
    assert_eq!(taxes(&q), [0, 2_500]);
    assert_eq!(q.net().minor(), 7_500);
}

#[test]
fn georgia_v1_legacy() {
    let policy = TaxPolicy::OrderedRemaining(vec![
        vat("vat_10", "10"),
        rule("profit", "25", TaxMethod::Percent),
    ]);
    let q = price(Rounding::PerUnit, &[line("a", 1, 10_000, policy)], &[]);
    assert_eq!(taxes(&q), [909, 2_273]);
    assert_eq!(q.net().minor(), 6_818);
    let bases: Vec<i64> = q.lines()[0].portions()[0]
        .taxes()
        .iter()
        .map(|t| t.base().minor())
        .collect();
    assert_eq!(bases, [10_000, 9_091]);
}

#[test]
fn split_base() {
    let q = price(
        Rounding::PerUnit,
        &[line("tour", 1, 12_000, tour_split(0))],
        &[],
    );
    assert_eq!(taxes(&q), [1_000, 545]);
    assert_eq!(q.net().minor(), 10_455);
}

#[test]
fn split_base_10_percent_off() {
    for rounding in [Rounding::PerUnit, Rounding::PerLine] {
        let q = price(
            rounding,
            &[line("tour", 1, 12_000, tour_split(0))],
            &[percent_off("partner-10", "10")],
        );
        assert_eq!(q.total().minor(), 10_800);
        assert_eq!(
            portions(&q),
            [("standard", 5_400, 600, 900), ("reduced", 5_400, 600, 491)]
        );
        assert_eq!(taxes(&q), [900, 491]);
        assert_eq!(q.net().minor(), 9_409);
    }
}

#[test]
fn rounding_scope_tax() {
    let lines = [vat20_line("a", 3, 3)];
    assert_eq!(price(Rounding::PerUnit, &lines, &[]).tax_total().minor(), 3);
    assert_eq!(price(Rounding::PerLine, &lines, &[]).tax_total().minor(), 2);
}

#[test]
fn rounding_scope_percent_discount() {
    let lines = [vat20_line("a", 3, 3_333)];
    let off = [percent_off("partner-10", "10")];
    let per_unit = price(Rounding::PerUnit, &lines, &off);
    assert_eq!(
        (per_unit.discount_total().minor(), per_unit.total().minor()),
        (999, 9_000)
    );
    let per_line = price(Rounding::PerLine, &lines, &off);
    assert_eq!(
        (per_line.discount_total().minor(), per_line.total().minor()),
        (1_000, 8_999)
    );
}

#[test]
fn tour_per_seat() {
    let q = price(
        Rounding::PerUnit,
        &[line("tour", 2, 12_100, tour_split(100))],
        &[],
    );
    assert_eq!(
        portions(&q),
        [
            ("standard", 12_000, 0, 2_000),
            ("reduced", 12_000, 0, 1_090),
            ("untaxed", 200, 0, 0)
        ]
    );
}

#[test]
fn deductible_cap_percent() {
    let capped = Line {
        discount_base_cap: Some(money(10_000)),
        ..vat20_line("a", 1, 12_000)
    };
    let q = price(Rounding::PerUnit, &[capped], &[percent_off("p", "20")]);
    assert_eq!(
        (q.discount_total().minor(), q.total().minor()),
        (2_000, 10_000)
    );
}

#[test]
fn deductible_cap_fixed() {
    let capped = Line {
        discount_base_cap: Some(money(10_000)),
        ..vat20_line("a", 1, 12_000)
    };
    let q = price(Rounding::PerUnit, &[capped], &[fixed_off("f", 11_000)]);
    assert_eq!(
        (q.discount_total().minor(), q.total().minor()),
        (10_000, 2_000)
    );
}

#[test]
fn stacking_and_clipping() {
    let lines = [vat20_line("a", 1, 10_000), vat20_line("b", 1, 5_000)];
    let only = |key: &str| DiscountTarget::Lines(vec![key.into()]);
    let percent = |p: &str| DiscountKind::Percent(Rate::percent(p).unwrap());
    let discounts = [
        discount(
            "fixed-3000",
            DiscountKind::Fixed(money(3_000)),
            DiscountTarget::All,
            false,
        ),
        discount("ten-a", percent("10"), only("a"), false),
        discount("ten-all", percent("10"), DiscountTarget::All, true),
        discount(
            "fixed-b",
            DiscountKind::Fixed(money(999_999)),
            only("b"),
            true,
        ),
    ];
    let q = price(Rounding::PerLine, &lines, &discounts);
    assert_eq!(line_discounts(&q, 0), [2_000, 800]);
    assert_eq!(q.lines()[0].total().minor(), 7_200);
    assert_eq!(line_discounts(&q, 1), [1_000, 400, 3_600]);
    assert_eq!(q.lines()[1].total().minor(), 0);
    assert_eq!(q.total().minor(), 7_200);
}

#[test]
fn deterministic_tie_break() {
    let keys = ["c", "b", "a"];
    for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
        let lines: Vec<Line> = order.iter().map(|&i| vat20_line(keys[i], 1, 500)).collect();
        let q = price(Rounding::PerLine, &lines, &[fixed_off("f", 2)]);
        let mut off: Vec<(&str, i64)> = q
            .lines()
            .iter()
            .map(|l| (l.key(), l.discount_total().minor()))
            .collect();
        off.sort();
        assert_eq!(off, [("a", 1), ("b", 1), ("c", 0)]);
    }
}

#[test]
fn per_unit_uneven_split() {
    let q = price(
        Rounding::PerUnit,
        &[vat20_line("a", 3, 1_000)],
        &[fixed_off("f", 1)],
    );
    assert_eq!(
        (
            q.total().minor(),
            q.discount_total().minor(),
            q.tax_total().minor()
        ),
        (2_999, 1, 501)
    );
}

#[test]
fn same_rate_distinct_ids() {
    let lines = [
        line("a", 1, 10_000, TaxPolicy::Inclusive(vat("vat_a", "20"))),
        line("b", 1, 10_000, TaxPolicy::Inclusive(vat("vat_b", "20"))),
    ];
    let totals = price(Rounding::PerUnit, &lines, &[]).tax_totals();
    let rows: Vec<(&str, i64, i64)> = totals
        .iter()
        .map(|t| (t.id(), t.base().minor(), t.amount().minor()))
        .collect();
    assert_eq!(rows, [("vat_a", 10_000, 1_667), ("vat_b", 10_000, 1_667)]);
}
