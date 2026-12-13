//! `allocate_refund()`: validation, exact per-step amounts and multi-step
//! partial refunds that exhaust a quote to the minor unit.

use std::collections::BTreeMap;

use orderable::{
    AllocationPlan, Currency, Discount, DiscountKind, DiscountTarget, Error, Line, Money, Quote,
    Rate, RefundLine, Rounding, SplitPortion, TaxMethod, TaxPolicy, TaxRule, allocate_refund,
    quote,
};
use proptest::prelude::*;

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
        label: id.into(),
    }
}

fn tax_totals(plan: &AllocationPlan) -> Vec<(&str, Money)> {
    plan.tax_totals()
        .iter()
        .map(|t| (t.id(), t.amount()))
        .collect()
}

fn refund(key: &str, quantity: u32) -> RefundLine {
    RefundLine {
        line_key: key.into(),
        quantity,
    }
}

/// The contract's "Tour per seat" vector: `2 x 12100` split into 100
/// untaxed and two VAT shares.
fn tour() -> Quote {
    let line = Line {
        key: "tour".into(),
        quantity: 2,
        unit_gross: money(12_100),
        tax: TaxPolicy::SplitBases {
            untaxed: money(100),
            portions: vec![
                SplitPortion {
                    key: "standard".into(),
                    share: money(6_000),
                    rule: rule("vat_20", "20", TaxMethod::Extract),
                },
                SplitPortion {
                    key: "reduced".into(),
                    share: money(6_000),
                    rule: rule("vat_10", "10", TaxMethod::Extract),
                },
            ],
        },
        discount_base_cap: None,
    };
    let extra = Line {
        key: "extra".into(),
        quantity: 3,
        unit_gross: money(1_000),
        tax: TaxPolicy::Inclusive(rule("vat_20", "20", TaxMethod::Extract)),
        discount_base_cap: None,
    };
    quote(eur(), Rounding::PerUnit, &[line, extra], &[]).unwrap()
}

#[test]
fn one_seat_refunds_half_of_every_amount() {
    let plan = allocate_refund(&tour(), &[], &[refund("tour", 1)]).unwrap();
    // standard 12000 (tax 2000), reduced 12000 (tax 1090), untaxed 200.
    assert_eq!(plan.gross(), money(12_100));
    assert_eq!(plan.tax_total(), money(1_545));
    assert_eq!(plan.net(), money(10_555));
    assert_eq!(
        tax_totals(&plan),
        [("vat_10", money(545)), ("vat_20", money(1_000))]
    );
    assert_eq!(plan.lines()[0].quantity(), 1);
}

#[test]
fn lines_follow_quote_order_and_sum_to_plan_totals() {
    let plan = allocate_refund(&tour(), &[], &[refund("extra", 1), refund("tour", 2)]).unwrap();
    let keys: Vec<_> = plan.lines().iter().map(|line| line.line_key()).collect();
    assert_eq!(keys, ["tour", "extra"]);
    assert_eq!(plan.gross(), money(24_200 + 1_000));
    assert_eq!(
        tax_totals(&plan),
        [("vat_10", money(1_090)), ("vat_20", money(2_167))]
    );
}

#[test]
fn rounding_carries_across_steps_without_drift() {
    // 501 tax over 3 units: cumulative 167, 334, 501.
    let quote = tour();
    let step = |before: &[RefundLine]| {
        allocate_refund(&quote, before, &[refund("extra", 1)])
            .unwrap()
            .tax_total()
    };
    assert_eq!(step(&[]), money(167));
    assert_eq!(step(&[refund("extra", 1)]), money(167));
    assert_eq!(step(&[refund("extra", 1), refund("extra", 1)]), money(167));
}

#[test]
fn even_splits_refund_even_gross() {
    // Three 100.00 seats at 20% VAT: tax rounds per seat to 16.67, so the
    // portion holds 300.00 gross, 50.01 tax and 249.99 net.
    let seats = Line {
        key: "seats".into(),
        quantity: 3,
        unit_gross: money(10_000),
        tax: TaxPolicy::Inclusive(rule("vat_20", "20", TaxMethod::Extract)),
        discount_base_cap: None,
    };
    let quote = quote(eur(), Rounding::PerUnit, &[seats], &[]).unwrap();
    let plan = allocate_refund(&quote, &[], &[refund("seats", 1)]).unwrap();
    assert_eq!(
        (plan.gross(), plan.tax_total(), plan.net()),
        (money(10_000), money(1_667), money(8_333))
    );
}

#[test]
fn invalid_requests_are_rejected() {
    let quote = tour();
    let invalid = [
        (vec![], vec![refund("missing", 1)]),
        (vec![refund("missing", 1)], vec![refund("tour", 1)]),
        (vec![], vec![refund("tour", 0)]),
        (vec![], vec![refund("tour", 1), refund("tour", 1)]),
    ];
    for (before, request) in invalid {
        assert_eq!(
            allocate_refund(&quote, &before, &request),
            Err(Error::InvalidRefund),
            "{before:?} {request:?}"
        );
    }
    assert_eq!(
        allocate_refund(&quote, &[], &[refund("tour", 3)]),
        Err(Error::OverRefund)
    );
    assert_eq!(
        allocate_refund(
            &quote,
            &[refund("tour", 1), refund("tour", 1)],
            &[refund("tour", 1)]
        ),
        Err(Error::OverRefund)
    );
    assert_eq!(
        allocate_refund(&quote, &[refund("tour", 3)], &[]),
        Err(Error::OverRefund),
        "history beyond the quantity of an unrequested line"
    );
}

#[test]
fn empty_request_refunds_nothing() {
    let plan = allocate_refund(&tour(), &[], &[]).unwrap();
    assert!(plan.lines().is_empty() && plan.tax_totals().is_empty());
    assert_eq!(plan.gross(), money(0));
}

const RULES: [(&str, &str, TaxMethod); 4] = [
    ("vat_20", "20", TaxMethod::Extract),
    ("vat_10", "10", TaxMethod::Extract),
    ("pis", "9.25", TaxMethod::Percent),
    ("iss", "5", TaxMethod::Percent),
];

fn rules() -> impl Strategy<Value = Vec<TaxRule>> {
    prop::collection::btree_set(0..RULES.len(), 1..=2).prop_map(|indices| {
        indices
            .into_iter()
            .map(|i| rule(RULES[i].0, RULES[i].1, RULES[i].2))
            .collect()
    })
}

fn policy() -> impl Strategy<Value = TaxPolicy> {
    prop_oneof![
        rules().prop_map(TaxPolicy::OriginalBase),
        rules().prop_map(TaxPolicy::OrderedRemaining),
        (0i64..1_000, 0i64..5_000, 1i64..5_000).prop_map(|(untaxed, a, b)| {
            TaxPolicy::SplitBases {
                untaxed: money(untaxed),
                portions: vec![
                    SplitPortion {
                        key: "standard".into(),
                        share: money(a),
                        rule: rule("vat_20", "20", TaxMethod::Extract),
                    },
                    SplitPortion {
                        key: "reduced".into(),
                        share: money(b),
                        rule: rule("vat_10", "10", TaxMethod::Extract),
                    },
                ],
            }
        }),
    ]
}

/// A priced quote plus refund chunks that exhaust every line, shuffled so
/// lines interleave.
fn refund_case() -> impl Strategy<Value = (Quote, Vec<(String, u32)>)> {
    let quantity = prop_oneof![1u32..=12, 1u32..=5_000];
    let line = (quantity, 0i64..30_000, policy());
    (
        prop::collection::vec(line, 1..5),
        any::<bool>(),
        0u32..=100,
        0i64..20_000,
    )
        .prop_flat_map(|(lines, per_unit, percent, fixed)| {
            let lines: Vec<Line> = lines
                .into_iter()
                .enumerate()
                .map(|(i, (quantity, unit, tax))| Line {
                    key: format!("l{i}"),
                    quantity,
                    unit_gross: money(unit),
                    tax,
                    discount_base_cap: None,
                })
                .collect();
            let discounts = [
                Discount {
                    key: "pct".into(),
                    kind: DiscountKind::Percent(Rate::percent(&percent.to_string()).unwrap()),
                    target: DiscountTarget::All,
                    stacks: false,
                },
                Discount {
                    key: "fixed".into(),
                    kind: DiscountKind::Fixed(money(fixed)),
                    target: DiscountTarget::All,
                    stacks: true,
                },
            ];
            let rounding = if per_unit {
                Rounding::PerUnit
            } else {
                Rounding::PerLine
            };
            let priced = quote(eur(), rounding, &lines, &discounts).unwrap();
            let chunks: Vec<_> = lines
                .iter()
                .map(|line| {
                    let key = line.key.clone();
                    let q = line.quantity;
                    prop::collection::vec(1..=q, 1..=6)
                        .prop_map(move |sizes| split(&key, q, &sizes))
                })
                .collect();
            (Just(priced), chunks)
        })
        .prop_flat_map(|(priced, chunks)| (Just(priced), Just(chunks.concat()).prop_shuffle()))
}

/// Cuts `quantity` into chunks of the given sizes, the last one trimmed or
/// extended so they sum to exactly `quantity`.
fn split(key: &str, quantity: u32, sizes: &[u32]) -> Vec<(String, u32)> {
    let mut chunks = Vec::new();
    let mut left = quantity;
    for &size in sizes {
        if left == 0 {
            break;
        }
        let size = size.min(left);
        chunks.push((key.to_owned(), size));
        left -= size;
    }
    if left > 0 {
        chunks.push((key.to_owned(), left));
    }
    chunks
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn partial_refunds_exhaust_the_quote_exactly(
        (priced, chunks) in refund_case(),
        batch in prop::collection::vec(1usize..4, 64),
    ) {
        let mut history: Vec<RefundLine> = Vec::new();
        let (mut gross, mut net, mut tax) = (0i64, 0i64, 0i64);
        let mut per_id: BTreeMap<String, i64> = BTreeMap::new();
        let mut remaining = chunks;
        let mut sizes = batch.into_iter().cycle();

        while !remaining.is_empty() {
            // One request takes up to `size` chunks of distinct lines.
            let size = sizes.next().unwrap();
            let mut request: Vec<RefundLine> = Vec::new();
            let mut i = 0;
            while i < remaining.len() && request.len() < size {
                if request.iter().any(|r| r.line_key == remaining[i].0) {
                    i += 1;
                } else {
                    let (key, quantity) = remaining.remove(i);
                    request.push(refund(&key, quantity));
                }
            }

            let plan = allocate_refund(&priced, &history, &request).unwrap();
            // Gross and taxes are rounded steps; net is what is left.
            prop_assert!(plan.gross().minor() >= 0 && plan.tax_total().minor() >= 0);
            prop_assert_eq!(plan.net().minor(), plan.gross().minor() - plan.tax_total().minor());
            for line in plan.lines() {
                prop_assert!(line.gross().minor() >= 0 && line.tax_total().minor() >= 0);
                prop_assert_eq!(line.net().minor(), line.gross().minor() - line.tax_total().minor());
            }
            for tax in plan.tax_totals() {
                prop_assert!(tax.amount().minor() >= 0);
                *per_id.entry(tax.id().to_owned()).or_default() += tax.amount().minor();
            }
            gross += plan.gross().minor();
            net += plan.net().minor();
            tax += plan.tax_total().minor();
            history.extend(request);

            // Anything above the remaining quantity of a line is rejected.
            for line in priced.lines() {
                let done: u32 = history.iter().filter(|r| r.line_key == line.key()).map(|r| r.quantity).sum();
                let over = refund(line.key(), line.quantity() - done + 1);
                prop_assert_eq!(allocate_refund(&priced, &history, &[over]), Err(Error::OverRefund));
            }
        }

        prop_assert_eq!(gross, priced.total().minor());
        prop_assert_eq!(net, priced.net().minor());
        prop_assert_eq!(tax, priced.tax_total().minor());
        let expected: BTreeMap<String, i64> = priced
            .tax_totals()
            .iter()
            .map(|t| (t.id().to_owned(), t.amount().minor()))
            .collect();
        prop_assert_eq!(per_id, expected);
    }
}

#[test]
fn bases_follow_the_refunded_portions_and_add_up_to_the_quote() {
    let quote = tour();
    let first = allocate_refund(&quote, &[], &[refund("tour", 1)]).unwrap();
    let bases: Vec<(&str, Money)> = first
        .tax_totals()
        .iter()
        .map(|t| (t.id(), t.base()))
        .collect();
    assert_eq!(bases, [("vat_10", money(6_000)), ("vat_20", money(6_000))]);

    let rest = allocate_refund(
        &quote,
        &[refund("tour", 1)],
        &[refund("tour", 1), refund("extra", 3)],
    )
    .unwrap();
    for summary in quote.tax_totals() {
        let refunded: i64 = [&first, &rest]
            .iter()
            .flat_map(|plan| plan.tax_totals())
            .filter(|t| t.id() == summary.id())
            .map(|t| t.base().minor())
            .sum();
        assert_eq!(refunded, summary.base().minor(), "{}", summary.id());
    }
}
