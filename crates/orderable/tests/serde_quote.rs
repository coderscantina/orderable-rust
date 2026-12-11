//! The `Quote` JSON wire format: the contract's golden snapshot, round trips
//! and rejection of tampered snapshots.

#![cfg(feature = "serde")]

use orderable::{
    Currency, Discount, DiscountKind, DiscountTarget, Line, Money, Quote, QuoteChange, Rate,
    Rounding, SplitPortion, TaxMethod, TaxPolicy, TaxRule, quote,
};
use proptest::prelude::*;

/// The example from `docs/contracts/pricing.md#serde-wire-format`, as
/// `serde_json::to_string_pretty` prints it.
const GOLDEN: &str = r#"{
  "schema_version": 1,
  "currency": {
    "code": "EUR",
    "exponent": 2
  },
  "rounding": "per_unit",
  "total": 10800,
  "net": 9409,
  "tax_total": 1391,
  "discount_total": 1200,
  "lines": [
    {
      "key": "tour-1",
      "quantity": 1,
      "total": 10800,
      "net": 9409,
      "tax_total": 1391,
      "discount_total": 1200,
      "discounts": [
        {
          "key": "partner-10",
          "amount": 1200
        }
      ],
      "portions": [
        {
          "key": "standard",
          "charged_gross": 5400,
          "discount": 600,
          "net": 4500,
          "tax_total": 900,
          "taxes": [
            {
              "id": "vat_20",
              "policy": "split_bases",
              "rate": "0.2",
              "base": 5400,
              "method": "extract",
              "sequence": 1,
              "amount": 900,
              "label": "20% VAT"
            }
          ]
        },
        {
          "key": "reduced",
          "charged_gross": 5400,
          "discount": 600,
          "net": 4909,
          "tax_total": 491,
          "taxes": [
            {
              "id": "vat_10",
              "policy": "split_bases",
              "rate": "0.1",
              "base": 5400,
              "method": "extract",
              "sequence": 1,
              "amount": 491,
              "label": "10% VAT"
            }
          ]
        }
      ]
    }
  ]
}"#;

fn eur() -> Currency {
    Currency::new("EUR", 2).unwrap()
}

fn vat(id: &str, percent: &str) -> TaxRule {
    TaxRule {
        id: id.into(),
        rate: Rate::percent(percent).unwrap(),
        method: TaxMethod::Extract,
        label: format!("{percent}% VAT"),
    }
}

/// The contract's "Split base, 10% off" vector.
fn contract_quote() -> Quote {
    let portion = |key: &str, rule| SplitPortion {
        key: key.into(),
        share: Money::new(6_000, eur()),
        rule,
    };
    let line = Line {
        key: "tour-1".into(),
        quantity: 1,
        unit_gross: Money::new(12_000, eur()),
        tax: TaxPolicy::SplitBases {
            untaxed: Money::new(0, eur()),
            portions: vec![
                portion("standard", vat("vat_20", "20")),
                portion("reduced", vat("vat_10", "10")),
            ],
        },
        discount_base_cap: None,
    };
    let partner = Discount {
        key: "partner-10".into(),
        kind: DiscountKind::Percent(Rate::percent("10").unwrap()),
        target: DiscountTarget::All,
        stacks: false,
    };
    quote(eur(), Rounding::PerUnit, &[line], &[partner]).unwrap()
}

fn rejects(json: &str) -> String {
    serde_json::from_str::<Quote>(json)
        .expect_err("tampered quote must not deserialize")
        .to_string()
}

#[test]
fn golden_snapshot_matches_the_contract() {
    let priced = contract_quote();
    assert_eq!(serde_json::to_string_pretty(&priced).unwrap(), GOLDEN);
    assert_eq!(serde_json::from_str::<Quote>(GOLDEN).unwrap(), priced);
}

fn has_float(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Number(number) => number.is_f64(),
        serde_json::Value::Array(items) => items.iter().any(has_float),
        serde_json::Value::Object(fields) => fields.values().any(has_float),
        _ => false,
    }
}

#[test]
fn snapshot_has_no_floats() {
    assert!(!has_float(&serde_json::to_value(contract_quote()).unwrap()));
}

#[test]
fn altered_total_is_rejected() {
    let message = rejects(&GOLDEN.replacen(r#""total": 10800"#, r#""total": 10801"#, 1));
    assert_eq!(message, "quote invariant violated");
}

#[test]
fn mismatched_portion_sum_is_rejected() {
    // The reduced portion stays self-consistent, but the line no longer sums.
    let reduced = "\"charged_gross\": 5400,\n          \"discount\": 600,\n          \"net\": 4909";
    assert!(GOLDEN.contains(reduced));
    let json = GOLDEN.replace(
        reduced,
        &reduced.replace("5400", "5401").replace("4909", "4910"),
    );
    assert_eq!(rejects(&json), "quote invariant violated");
}

#[test]
fn negative_net_is_rejected() {
    // Every sum reconciles; only the standard portion's net is negative.
    let json = GOLDEN
        .replacen(r#""total": 10800"#, r#""total": 6200"#, 2)
        .replacen(r#""net": 9409"#, r#""net": 4809"#, 2)
        .replacen(r#""charged_gross": 5400"#, r#""charged_gross": 800"#, 1)
        .replacen(r#""net": 4500"#, r#""net": -100"#, 1)
        .replacen(r#""base": 5400"#, r#""base": 800"#, 1);
    assert_eq!(rejects(&json), "quote invariant violated");
}

#[test]
fn unknown_or_missing_schema_version_is_rejected() {
    let message = rejects(&GOLDEN.replace(r#""schema_version": 1"#, r#""schema_version": 2"#));
    assert!(
        message.contains("unsupported schema_version 2"),
        "{message}"
    );
    rejects(&GOLDEN.replace(r#""schema_version": 1,"#, ""));
}

#[test]
fn conflicting_tax_rule_is_rejected() {
    let json = GOLDEN.replace(r#""id": "vat_10""#, r#""id": "vat_20""#);
    assert_eq!(rejects(&json), "conflicting tax rule");
}

#[test]
fn floats_unknown_fields_and_bad_values_are_rejected() {
    rejects(&GOLDEN.replacen(r#""total": 10800"#, r#""total": 10800.0"#, 1));
    rejects(&GOLDEN.replace(r#""rate": "0.2""#, r#""rate": 0.2"#));
    rejects(&GOLDEN.replace(r#""rounding": "per_unit""#, r#""rounding": "per_seat""#));
    rejects(&GOLDEN.replace(r#""code": "EUR""#, r#""code": "eur""#));
    rejects(&GOLDEN.replace(
        r#""schema_version": 1,"#,
        r#""schema_version": 1, "hash": "x","#,
    ));
    rejects(&GOLDEN.replace(r#""sequence": 1,"#, r#""sequence": 1, "extra": 0,"#));
}

#[test]
fn quote_change_uses_a_kind_tag() {
    let change = QuoteChange::LineChanged {
        line_key: "tour-1".into(),
        path: "portion.standard.tax.vat_20".into(),
        previous: Some(900),
        current: None,
    };
    let json = serde_json::to_string(&change).unwrap();
    assert_eq!(
        json,
        r#"{"kind":"line_changed","line_key":"tour-1","path":"portion.standard.tax.vat_20","previous":900,"current":null}"#
    );
    assert_eq!(serde_json::from_str::<QuoteChange>(&json).unwrap(), change);

    let currency = QuoteChange::CurrencyChanged {
        previous: eur(),
        current: Currency::new("USD", 2).unwrap(),
    };
    let json = serde_json::to_string(&currency).unwrap();
    assert_eq!(
        serde_json::from_str::<QuoteChange>(&json).unwrap(),
        currency
    );
}

fn line() -> impl Strategy<Value = Line> {
    let rule = prop_oneof![
        Just(vat("vat_20", "20")),
        Just(vat("vat_10", "10")),
        Just(TaxRule {
            id: "pis".into(),
            rate: Rate::percent("9.25").unwrap(),
            method: TaxMethod::Percent,
            label: "PIS".into(),
        }),
    ];
    let policy = prop_oneof![
        rule.clone().prop_map(TaxPolicy::Inclusive),
        rule.clone()
            .prop_map(|rule| TaxPolicy::OrderedRemaining(vec![rule])),
        (0i64..500, 1i64..5_000, 1i64..5_000).prop_map(|(untaxed, a, b)| {
            TaxPolicy::SplitBases {
                untaxed: Money::new(untaxed, eur()),
                portions: vec![
                    SplitPortion {
                        key: "standard".into(),
                        share: Money::new(a, eur()),
                        rule: vat("vat_20", "20"),
                    },
                    SplitPortion {
                        key: "reduced".into(),
                        share: Money::new(b, eur()),
                        rule: vat("vat_10", "10"),
                    },
                ],
            }
        }),
    ];
    (1u32..20, 0i64..50_000, policy).prop_map(|(quantity, unit, tax)| Line {
        key: String::new(),
        quantity,
        unit_gross: Money::new(unit, eur()),
        tax,
        discount_base_cap: None,
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn round_trip_preserves_equality(
        per_unit: bool,
        lines in prop::collection::vec(line(), 1..5),
        percent in 0u32..=100,
        fixed in 0i64..10_000,
    ) {
        let lines: Vec<Line> = lines
            .into_iter()
            .enumerate()
            .map(|(i, line)| Line { key: format!("l{i}"), ..line })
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
                kind: DiscountKind::Fixed(Money::new(fixed, eur())),
                target: DiscountTarget::All,
                stacks: true,
            },
        ];
        let rounding = if per_unit { Rounding::PerUnit } else { Rounding::PerLine };
        let priced = quote(eur(), rounding, &lines, &discounts).unwrap();
        let json = serde_json::to_string(&priced).unwrap();
        prop_assert!(!has_float(&serde_json::from_str(&json).unwrap()));
        prop_assert_eq!(serde_json::from_str::<Quote>(&json).unwrap(), priced);
    }
}
