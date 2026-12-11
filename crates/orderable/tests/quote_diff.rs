//! `diff()`: reported paths, ordering and completeness against an
//! independent oracle built from the public accessors.

use std::collections::{BTreeMap, BTreeSet};

use orderable::{
    Currency, Discount, DiscountKind, DiscountTarget, Line, Money, Quote, QuoteChange, Rate,
    Rounding, SplitPortion, TaxMethod, TaxPolicy, TaxRule, diff, quote,
};
use proptest::prelude::*;

fn eur() -> Currency {
    Currency::new("EUR", 2).unwrap()
}

fn vat(id: &str, percent: &str) -> TaxRule {
    TaxRule {
        id: id.into(),
        rate: Rate::percent(percent).unwrap(),
        method: TaxMethod::Extract,
        label: id.into(),
    }
}

fn split(standard: i64, reduced: i64) -> TaxPolicy {
    TaxPolicy::SplitBases {
        untaxed: Money::new(0, eur()),
        portions: vec![
            SplitPortion {
                key: "standard".into(),
                share: Money::new(standard, eur()),
                rule: vat("vat_20", "20"),
            },
            SplitPortion {
                key: "reduced".into(),
                share: Money::new(reduced, eur()),
                rule: vat("vat_10", "10"),
            },
        ],
    }
}

fn line(key: &str, quantity: u32, unit: i64, tax: TaxPolicy) -> Line {
    Line {
        key: key.into(),
        quantity,
        unit_gross: Money::new(unit, eur()),
        tax,
        discount_base_cap: None,
    }
}

fn percent_off(key: &str, percent: &str) -> Discount {
    Discount {
        key: key.into(),
        kind: DiscountKind::Percent(Rate::percent(percent).unwrap()),
        target: DiscountTarget::All,
        stacks: true,
    }
}

fn changed(path: &str, previous: Option<i64>, current: Option<i64>) -> QuoteChange {
    QuoteChange::LineChanged {
        line_key: "tour".into(),
        path: path.into(),
        previous,
        current,
    }
}

#[test]
fn identical_quotes_have_no_changes() {
    let a = quote(
        eur(),
        Rounding::PerUnit,
        &[line("tour", 2, 12_000, split(6_000, 6_000))],
        &[percent_off("partner", "10")],
    )
    .unwrap();
    assert!(diff(&a, &a).is_empty());
}

#[test]
fn discount_change_reports_every_path_in_order() {
    let tour = [line("tour", 1, 12_000, split(6_000, 6_000))];
    let full = quote(eur(), Rounding::PerUnit, &tour, &[]).unwrap();
    let off = quote(
        eur(),
        Rounding::PerUnit,
        &tour,
        &[percent_off("partner", "10")],
    )
    .unwrap();

    assert_eq!(
        diff(&full, &off),
        [
            QuoteChange::TotalChanged {
                previous: 12_000,
                current: 10_800
            },
            changed("discount.partner", None, Some(1_200)),
            changed("portion.reduced.charged_gross", Some(6_000), Some(5_400)),
            changed("portion.reduced.discount", Some(0), Some(600)),
            changed("portion.reduced.tax.vat_10", Some(545), Some(491)),
            changed("portion.standard.charged_gross", Some(6_000), Some(5_400)),
            changed("portion.standard.discount", Some(0), Some(600)),
            changed("portion.standard.tax.vat_20", Some(1_000), Some(900)),
            changed("total", Some(12_000), Some(10_800)),
        ]
    );
}

#[test]
fn currency_rounding_and_portion_presence_are_reported() {
    let usd = Currency::new("USD", 2).unwrap();
    let inclusive = |currency| Line {
        unit_gross: Money::new(1_000, currency),
        ..line("tour", 3, 1_000, TaxPolicy::Inclusive(vat("vat_20", "20")))
    };
    let a = quote(eur(), Rounding::PerUnit, &[inclusive(eur())], &[]).unwrap();
    let b = quote(usd, Rounding::PerLine, &[inclusive(usd)], &[]).unwrap();
    assert_eq!(
        diff(&a, &b),
        [
            QuoteChange::CurrencyChanged {
                previous: eur(),
                current: usd
            },
            QuoteChange::RoundingChanged {
                previous: Rounding::PerUnit,
                current: Rounding::PerLine
            },
            changed("portion.gross.tax.vat_20", Some(501), Some(500)),
        ]
    );

    let c = quote(
        eur(),
        Rounding::PerUnit,
        &[line("tour", 3, 1_000, split(1, 1))],
        &[],
    )
    .unwrap();
    let paths: Vec<_> = diff(&a, &c)
        .into_iter()
        .map(|change| match change {
            QuoteChange::LineChanged {
                path,
                previous,
                current,
                ..
            } => (path, previous.is_some(), current.is_some()),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(
        paths[0],
        ("portion.gross.charged_gross".into(), true, false)
    );
    assert!(paths.contains(&("portion.standard.tax.vat_20".into(), false, true)));
}

#[test]
fn removed_and_added_lines_report_their_totals() {
    let tax = || TaxPolicy::Inclusive(vat("vat_20", "20"));
    let a = quote(eur(), Rounding::PerUnit, &[line("a", 1, 500, tax())], &[]).unwrap();
    let b = quote(eur(), Rounding::PerUnit, &[line("b", 1, 500, tax())], &[]).unwrap();
    assert_eq!(
        diff(&a, &b),
        [
            QuoteChange::LineRemoved {
                line_key: "a".into(),
                total: 500
            },
            QuoteChange::LineAdded {
                line_key: "b".into(),
                total: 500
            },
        ]
    );
}

/// Every compared value of a line, keyed by its path string.
fn oracle_values(quote: &Quote, key: &str) -> BTreeMap<String, i64> {
    let line = quote.lines().iter().find(|line| line.key() == key).unwrap();
    let mut values = BTreeMap::from([
        ("quantity".to_owned(), i64::from(line.quantity())),
        ("total".to_owned(), line.total().minor()),
    ]);
    for discount in line.discounts() {
        values.insert(
            format!("discount.{}", discount.key()),
            discount.amount().minor(),
        );
    }
    for portion in line.portions() {
        let key = portion.key();
        values.insert(
            format!("portion.{key}.charged_gross"),
            portion.charged_gross().minor(),
        );
        values.insert(
            format!("portion.{key}.discount"),
            portion.discount().minor(),
        );
        for tax in portion.taxes() {
            values.insert(
                format!("portion.{key}.tax.{}", tax.id()),
                tax.amount().minor(),
            );
        }
    }
    values
}

fn oracle(previous: &Quote, current: &Quote) -> Vec<QuoteChange> {
    let mut expected = Vec::new();
    if previous.rounding() != current.rounding() {
        expected.push(QuoteChange::RoundingChanged {
            previous: previous.rounding(),
            current: current.rounding(),
        });
    }
    if previous.total().minor() != current.total().minor() {
        expected.push(QuoteChange::TotalChanged {
            previous: previous.total().minor(),
            current: current.total().minor(),
        });
    }
    let keys = |quote: &Quote| -> BTreeSet<String> {
        quote.lines().iter().map(|l| l.key().to_owned()).collect()
    };
    let (before, after) = (keys(previous), keys(current));
    let total = |quote: &Quote, key: &str| {
        quote
            .lines()
            .iter()
            .find(|l| l.key() == key)
            .unwrap()
            .total()
            .minor()
    };
    for key in before.union(&after) {
        match (before.contains(key), after.contains(key)) {
            (true, false) => expected.push(QuoteChange::LineRemoved {
                line_key: key.clone(),
                total: total(previous, key),
            }),
            (false, true) => expected.push(QuoteChange::LineAdded {
                line_key: key.clone(),
                total: total(current, key),
            }),
            _ => {
                let (old, new) = (oracle_values(previous, key), oracle_values(current, key));
                let paths: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
                for path in paths {
                    let (p, c) = (old.get(path).copied(), new.get(path).copied());
                    if p != c {
                        expected.push(QuoteChange::LineChanged {
                            line_key: key.clone(),
                            path: path.clone(),
                            previous: p,
                            current: c,
                        });
                    }
                }
            }
        }
    }
    expected
}

#[derive(Debug, Clone)]
struct Spec {
    quantity: u32,
    unit: i64,
    policy: u8,
}

fn spec() -> impl Strategy<Value = Spec> {
    (1u32..4, 0i64..3_000, 0u8..3).prop_map(|(quantity, unit, policy)| Spec {
        quantity,
        unit,
        policy,
    })
}

fn build(key: &str, spec: &Spec) -> Line {
    let tax = match spec.policy {
        0 => TaxPolicy::Inclusive(vat("vat_20", "20")),
        1 => split(600, 400),
        _ => TaxPolicy::OriginalBase(vec![vat("vat_10", "10"), vat("vat_20", "20")]),
    };
    line(key, spec.quantity, spec.unit, tax)
}

/// Per pool key: the previous line, if any, and whether the current quote
/// keeps it, replaces it, or drops it.
fn quote_pair() -> impl Strategy<Value = (Quote, Quote)> {
    let entry = (prop::option::of(spec()), 0u8..3, spec());
    (
        prop::collection::vec(entry, 4),
        any::<bool>(),
        any::<bool>(),
        prop::sample::select(vec!["0", "10", "25"]),
        prop::sample::select(vec!["0", "10", "25"]),
    )
        .prop_map(|(entries, per_unit_a, per_unit_b, pct_a, pct_b)| {
            let mut previous = Vec::new();
            let mut current = Vec::new();
            for (i, (old, choice, new)) in entries.iter().enumerate() {
                let key = format!("k{i}");
                if let Some(old) = old {
                    previous.push(build(&key, old));
                }
                match (choice, old) {
                    (0, Some(old)) => current.push(build(&key, old)),
                    (2, _) => {}
                    _ => current.push(build(&key, new)),
                }
            }
            let rounding = |per_unit| {
                if per_unit {
                    Rounding::PerUnit
                } else {
                    Rounding::PerLine
                }
            };
            (
                quote(
                    eur(),
                    rounding(per_unit_a),
                    &previous,
                    &[percent_off("promo", pct_a)],
                )
                .unwrap(),
                quote(
                    eur(),
                    rounding(per_unit_b),
                    &current,
                    &[percent_off("promo", pct_b)],
                )
                .unwrap(),
            )
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn diff_matches_the_oracle((previous, current) in quote_pair()) {
        prop_assert!(diff(&previous, &previous).is_empty());
        prop_assert!(diff(&current, &current).is_empty());
        prop_assert_eq!(diff(&previous, &current), oracle(&previous, &current));
    }

}
