//! First consumer parity: one test per scenario the pinned V1 code was run on
//! (`docs/development-workflow.md`, testing strategy item 3). Inputs are what
//! the first consumer passes to `quote()`; expected values are V1's order
//! values, except where a comment says otherwise. All amounts are EUR minor
//! units.
//!
//! V1 scales tax sources with floats, so its portion gross can be a fraction
//! of a cent (for example `8499.15`). The crate splits in whole cents; where
//! that happens the test asserts the whole-cent split and the taxes, totals and
//! nets V1 rounds to.
//!
//! V1 also recomputes tax per order article for the invoice document, which
//! can drift a cent from the order values. That step is the consumer's; the
//! crate's invoice totals are `Quote::tax_totals()`, checked against V1's order
//! values.

use orderable::{
    Currency, Discount, DiscountKind, DiscountTarget, Line, Money, Quote, Rate, Rounding,
    SplitPortion, TaxMethod, TaxPolicy, TaxRule, TaxSummary, quote,
};

fn eur() -> Currency {
    Currency::new("EUR", 2).unwrap()
}

fn money(minor: i64) -> Money {
    Money::new(minor, eur())
}

fn vat(id: &str, percent: &str) -> TaxRule {
    TaxRule {
        id: id.into(),
        rate: Rate::percent(percent).unwrap(),
        method: TaxMethod::Extract,
        label: format!("{percent}% VAT"),
    }
}

/// A tour availability: `seats` at `unit` gross, split into VAT shares plus an
/// untaxed rest, with an optional per-seat deductible.
fn tour(
    key: &str,
    seats: u32,
    unit: i64,
    deductible: Option<i64>,
    untaxed: i64,
    shares: &[(&str, i64, TaxRule)],
) -> Line {
    Line {
        key: key.into(),
        quantity: seats,
        unit_gross: money(unit),
        tax: TaxPolicy::SplitBases {
            untaxed: money(untaxed),
            portions: shares
                .iter()
                .map(|(key, share, rule)| SplitPortion {
                    key: (*key).into(),
                    share: money(*share),
                    rule: rule.clone(),
                })
                .collect(),
        },
        discount_base_cap: deductible.map(money),
    }
}

/// The common configuration: a 20% share and a 10% share of 60.00 each.
fn two_vat_tour(key: &str, seats: u32, unit: i64, untaxed: i64) -> Line {
    tour(
        key,
        seats,
        unit,
        None,
        untaxed,
        &[
            ("standard", 6_000, vat("tax_1", "20")),
            ("reduced", 6_000, vat("tax_2", "10")),
        ],
    )
}

/// The consumer's one winning discount. It never stacks.
fn percent_off(key: &str, percent: &str) -> Discount {
    Discount {
        key: key.into(),
        kind: DiscountKind::Percent(Rate::percent(percent).unwrap()),
        target: DiscountTarget::All,
        stacks: false,
    }
}

fn fixed_off(key: &str, amount: i64) -> Discount {
    Discount {
        key: key.into(),
        kind: DiscountKind::Fixed(money(amount)),
        target: DiscountTarget::All,
        stacks: false,
    }
}

/// Everything a parity scenario checks on a quote.
#[derive(Debug, PartialEq)]
struct Priced<'a> {
    total: i64,
    net: i64,
    tax: i64,
    discount: i64,
    lines: Vec<PricedLine<'a>>,
    /// `(tax id, base, amount)` from `Quote::tax_totals()`.
    tax_totals: Vec<(&'a str, i64, i64)>,
}

#[derive(Debug, PartialEq)]
struct PricedLine<'a> {
    key: &'a str,
    total: i64,
    net: i64,
    tax: i64,
    discount: i64,
    /// `(discount key, amount)`.
    discounts: Vec<(&'a str, i64)>,
    /// `(portion key, charged_gross, discount, tax, net)`.
    portions: Vec<(&'a str, i64, i64, i64, i64)>,
}

fn priced<'a>(quote: &'a Quote, tax_totals: &'a [TaxSummary]) -> Priced<'a> {
    Priced {
        total: quote.total(),
        net: quote.net(),
        tax: quote.tax_total(),
        discount: quote.discount_total(),
        lines: quote
            .lines()
            .iter()
            .map(|line| PricedLine {
                key: line.key(),
                total: line.total(),
                net: line.net(),
                tax: line.tax_total(),
                discount: line.discount_total(),
                discounts: line
                    .discounts()
                    .iter()
                    .map(|d| (d.key(), d.amount()))
                    .collect(),
                portions: line
                    .portions()
                    .iter()
                    .map(|p| {
                        (
                            p.key(),
                            p.charged_gross(),
                            p.discount(),
                            p.tax_total(),
                            p.net(),
                        )
                    })
                    .collect(),
            })
            .collect(),
        tax_totals: tax_totals
            .iter()
            .map(|t| (t.id(), t.base(), t.amount()))
            .collect(),
    }
}

fn assert_parity(rounding: Rounding, lines: &[Line], discounts: &[Discount], expected: Priced) {
    let quote = quote(eur(), rounding, lines, discounts).unwrap();
    let tax_totals = quote.tax_totals();
    assert_eq!(priced(&quote, &tax_totals), expected);
}

#[test]
fn split_base_two_portions() {
    assert_parity(
        Rounding::PerUnit,
        &[two_vat_tour("tour", 1, 12_000, 0)],
        &[],
        Priced {
            total: 12_000,
            net: 10_455,
            tax: 1_545,
            discount: 0,
            lines: vec![PricedLine {
                key: "tour",
                total: 12_000,
                net: 10_455,
                tax: 1_545,
                discount: 0,
                discounts: vec![],
                portions: vec![
                    ("standard", 6_000, 0, 1_000, 5_000),
                    ("reduced", 6_000, 0, 545, 5_455),
                ],
            }],
            tax_totals: vec![("tax_1", 6_000, 1_000), ("tax_2", 6_000, 545)],
        },
    );
}

#[test]
fn tour_per_seat_untaxed_rest() {
    assert_parity(
        Rounding::PerUnit,
        &[two_vat_tour("tour", 2, 12_100, 100)],
        &[],
        Priced {
            total: 24_200,
            net: 21_110,
            tax: 3_090,
            discount: 0,
            lines: vec![PricedLine {
                key: "tour",
                total: 24_200,
                net: 21_110,
                tax: 3_090,
                discount: 0,
                discounts: vec![],
                portions: vec![
                    ("standard", 12_000, 0, 2_000, 10_000),
                    ("reduced", 12_000, 0, 1_090, 10_910),
                    ("untaxed", 200, 0, 0, 200),
                ],
            }],
            // V1's invoice recompute gives tax_2 1091 (consumer side).
            tax_totals: vec![("tax_1", 12_000, 2_000), ("tax_2", 12_000, 1_090)],
        },
    );
}

#[test]
fn split_base_partner_10() {
    assert_parity(
        Rounding::PerUnit,
        &[two_vat_tour("tour", 1, 12_000, 0)],
        &[percent_off("partner", "10")],
        Priced {
            total: 10_800,
            net: 9_409,
            tax: 1_391,
            discount: 1_200,
            lines: vec![PricedLine {
                key: "tour",
                total: 10_800,
                net: 9_409,
                tax: 1_391,
                discount: 1_200,
                discounts: vec![("partner", 1_200)],
                portions: vec![
                    ("standard", 5_400, 600, 900, 4_500),
                    ("reduced", 5_400, 600, 491, 4_909),
                ],
            }],
            tax_totals: vec![("tax_1", 5_400, 900), ("tax_2", 5_400, 491)],
        },
    );
}

fn museum_pass() -> Line {
    tour(
        "pass",
        3,
        3_333,
        None,
        0,
        &[("standard", 3_333, vat("tax_1", "20"))],
    )
}

#[test]
fn per_seat_percent_rounding() {
    assert_parity(
        Rounding::PerUnit,
        &[museum_pass()],
        &[percent_off("partner", "10")],
        Priced {
            total: 9_000,
            net: 7_500,
            tax: 1_500,
            discount: 999,
            lines: vec![PricedLine {
                key: "pass",
                total: 9_000,
                net: 7_500,
                tax: 1_500,
                discount: 999,
                discounts: vec![("partner", 999)],
                portions: vec![("standard", 9_000, 999, 1_500, 7_500)],
            }],
            tax_totals: vec![("tax_1", 9_000, 1_500)],
        },
    );
}

/// Intended difference (decision 0004): `PerLine` rounds the percent discount
/// once on the line, 1000 off for a total of 8999 and net 7499. V1 has no
/// line scope and always rounds per seat: 999 off, total 9000, net 7500. The
/// first consumer uses `PerUnit` (see `per_seat_percent_rounding`).
#[test]
fn per_line_rounding_scope() {
    assert_parity(
        Rounding::PerLine,
        &[museum_pass()],
        &[percent_off("partner", "10")],
        Priced {
            total: 8_999,
            net: 7_499,
            tax: 1_500,
            discount: 1_000,
            lines: vec![PricedLine {
                key: "pass",
                total: 8_999,
                net: 7_499,
                tax: 1_500,
                discount: 1_000,
                discounts: vec![("partner", 1_000)],
                portions: vec![("standard", 8_999, 1_000, 1_500, 7_499)],
            }],
            tax_totals: vec![("tax_1", 8_999, 1_500)],
        },
    );
}

fn harbour_cruise(seats: u32) -> Line {
    tour(
        "cruise",
        seats,
        10_000,
        None,
        3_334,
        &[
            ("standard", 3_333, vat("tax_1", "20")),
            ("reduced", 3_333, vat("tax_2", "10")),
        ],
    )
}

#[test]
fn uneven_split_discount() {
    assert_parity(
        Rounding::PerUnit,
        &[harbour_cruise(3)],
        &[percent_off("partner", "15")],
        Priced {
            total: 25_500,
            net: 23_310,
            tax: 2_190,
            discount: 4_500,
            lines: vec![PricedLine {
                key: "cruise",
                total: 25_500,
                net: 23_310,
                tax: 2_190,
                discount: 4_500,
                discounts: vec![("partner", 4_500)],
                // V1 portion gross: 8499.15, 8499.15, 8501.7 (float scaled).
                portions: vec![
                    ("standard", 8_499, 1_500, 1_416, 7_083),
                    ("reduced", 8_499, 1_500, 774, 7_725),
                    ("untaxed", 8_502, 1_500, 0, 8_502),
                ],
            }],
            // V1's invoice recompute gives 1417 and 773 (consumer side).
            tax_totals: vec![("tax_1", 8_499, 1_416), ("tax_2", 8_499, 774)],
        },
    );
}

#[test]
fn capped_percent() {
    let line = Line {
        discount_base_cap: Some(money(10_000)),
        ..two_vat_tour("castle", 1, 12_000, 0)
    };
    assert_parity(
        Rounding::PerUnit,
        &[line],
        &[percent_off("partner", "20")],
        Priced {
            total: 10_000,
            net: 8_712,
            tax: 1_288,
            discount: 2_000,
            lines: vec![PricedLine {
                key: "castle",
                total: 10_000,
                net: 8_712,
                tax: 1_288,
                discount: 2_000,
                discounts: vec![("partner", 2_000)],
                portions: vec![
                    ("standard", 5_000, 1_000, 833, 4_167),
                    ("reduced", 5_000, 1_000, 455, 4_545),
                ],
            }],
            tax_totals: vec![("tax_1", 5_000, 833), ("tax_2", 5_000, 455)],
        },
    );
}

/// V1 rounds tax per seat from a float-scaled source; the contract splits the
/// line discount over portions in whole cents, then taxes per seat. That moves
/// one cent of the adult entrance tax.
#[test]
fn capped_percent_two_ticket_types() {
    let entrance = |share| ("entrance", share, vat("tax_5", "13"));
    let adult = tour(
        "adult",
        2,
        8_900,
        Some(4_000),
        2_400,
        &[("standard", 4_000, vat("tax_1", "20")), entrance(2_500)],
    );
    let child = tour(
        "child",
        1,
        4_500,
        Some(4_000),
        1_000,
        &[("standard", 2_000, vat("tax_1", "20")), entrance(1_500)],
    );
    assert_parity(
        Rounding::PerUnit,
        &[adult, child],
        &[percent_off("partner", "12.5")],
        Priced {
            total: 20_800,
            // Pending decision: V1 gives 18551, contract gives 18550
            net: 18_550,
            // Pending decision: V1 gives 2249, contract gives 2250
            tax: 2_250,
            discount: 1_500,
            lines: vec![
                PricedLine {
                    key: "adult",
                    total: 16_800,
                    // Pending decision: V1 gives 15000, contract gives 14999
                    net: 14_999,
                    // Pending decision: V1 gives 1800, contract gives 1801
                    tax: 1_801,
                    discount: 1_000,
                    discounts: vec![("partner", 1_000)],
                    // V1 portion gross: 7550.5618, 4719.1011, 4530.3371.
                    portions: vec![
                        ("standard", 7_551, 449, 1_258, 6_293),
                        // Pending decision: V1 gives tax 542, contract gives 543
                        ("entrance", 4_719, 281, 543, 4_176),
                        ("untaxed", 4_530, 270, 0, 4_530),
                    ],
                },
                PricedLine {
                    key: "child",
                    total: 4_000,
                    net: 3_551,
                    tax: 449,
                    discount: 500,
                    discounts: vec![("partner", 500)],
                    // V1 portion gross: 1777.7778, 1333.3333, 888.8889.
                    portions: vec![
                        ("standard", 1_778, 222, 296, 1_482),
                        ("entrance", 1_333, 167, 153, 1_180),
                        ("untaxed", 889, 111, 0, 889),
                    ],
                },
            ],
            tax_totals: vec![
                ("tax_1", 9_329, 1_554),
                // Pending decision: V1 gives 695, contract gives 696
                ("tax_5", 6_052, 696),
            ],
        },
    );
}

/// Intended difference (decision 0004): the absolute voucher is a `Fixed`
/// discount capped by the deductible, 10000 off for a total of 2000, net 1742,
/// tax 258. V1 never priced this: its shop path throws on absolute vouchers,
/// and the intended path converts 110.00 to a percent of the seat (91.67%),
/// ignores the cap and gives 9167 off, total 2833, net 2468, tax 365.
#[test]
fn capped_fixed_voucher() {
    let line = Line {
        discount_base_cap: Some(money(10_000)),
        ..two_vat_tour("castle", 1, 12_000, 0)
    };
    assert_parity(
        Rounding::PerUnit,
        &[line],
        &[fixed_off("voucher", 11_000)],
        Priced {
            total: 2_000,
            net: 1_742,
            tax: 258,
            discount: 10_000,
            lines: vec![PricedLine {
                key: "castle",
                total: 2_000,
                net: 1_742,
                tax: 258,
                discount: 10_000,
                discounts: vec![("voucher", 10_000)],
                portions: vec![
                    ("standard", 1_000, 5_000, 167, 833),
                    ("reduced", 1_000, 5_000, 91, 909),
                ],
            }],
            tax_totals: vec![("tax_1", 1_000, 167), ("tax_2", 1_000, 91)],
        },
    );
}

/// Intended difference (decision 0004): a `Fixed` discount applies once, 1000
/// off for a total of 8999, net 7499, tax 1500. V1's intended path converts
/// 10.00 to a percent of one seat (30.003%) and applies it to every seat:
/// 3000 off, total 6999, net 5832, tax 1167. Its shop path throws instead.
#[test]
fn absolute_voucher_multi_seat() {
    assert_parity(
        Rounding::PerUnit,
        &[museum_pass()],
        &[fixed_off("voucher", 1_000)],
        Priced {
            total: 8_999,
            net: 7_499,
            tax: 1_500,
            discount: 1_000,
            lines: vec![PricedLine {
                key: "pass",
                total: 8_999,
                net: 7_499,
                tax: 1_500,
                discount: 1_000,
                discounts: vec![("voucher", 1_000)],
                portions: vec![("standard", 8_999, 1_000, 1_500, 7_499)],
            }],
            tax_totals: vec![("tax_1", 8_999, 1_500)],
        },
    );
}

/// Six seats booked on a group tour, priced as one unit per slot.
#[test]
fn group_tour() {
    let slot = tour(
        "slot",
        1,
        25_000,
        None,
        5_000,
        &[
            ("standard", 10_000, vat("tax_1", "20")),
            ("reduced", 10_000, vat("tax_2", "10")),
        ],
    );
    assert_parity(
        Rounding::PerUnit,
        &[slot],
        &[percent_off("partner", "10")],
        Priced {
            total: 22_500,
            net: 20_182,
            tax: 2_318,
            discount: 2_500,
            lines: vec![PricedLine {
                key: "slot",
                total: 22_500,
                net: 20_182,
                tax: 2_318,
                discount: 2_500,
                discounts: vec![("partner", 2_500)],
                portions: vec![
                    ("standard", 9_000, 1_000, 1_500, 7_500),
                    ("reduced", 9_000, 1_000, 818, 8_182),
                    ("untaxed", 4_500, 500, 0, 4_500),
                ],
            }],
            tax_totals: vec![("tax_1", 9_000, 1_500), ("tax_2", 9_000, 818)],
        },
    );
}

#[test]
fn same_rate_distinct_tax_ids() {
    let single =
        |key, seats, unit, portion, rule| tour(key, seats, unit, None, 0, &[(portion, unit, rule)]);
    assert_parity(
        Rounding::PerUnit,
        &[
            single("tour", 1, 5_000, "standard", vat("tax_1", "20")),
            single("tasting", 3, 1_003, "standard", vat("tax_4", "20")),
            single("boat", 1, 2_200, "reduced", vat("tax_2", "10")),
        ],
        &[],
        Priced {
            total: 10_209,
            net: 8_675,
            tax: 1_534,
            discount: 0,
            lines: vec![
                PricedLine {
                    key: "tour",
                    total: 5_000,
                    net: 4_167,
                    tax: 833,
                    discount: 0,
                    discounts: vec![],
                    portions: vec![("standard", 5_000, 0, 833, 4_167)],
                },
                PricedLine {
                    key: "tasting",
                    total: 3_009,
                    net: 2_508,
                    tax: 501,
                    discount: 0,
                    discounts: vec![],
                    portions: vec![("standard", 3_009, 0, 501, 2_508)],
                },
                PricedLine {
                    key: "boat",
                    total: 2_200,
                    net: 2_000,
                    tax: 200,
                    discount: 0,
                    discounts: vec![],
                    portions: vec![("reduced", 2_200, 0, 200, 2_000)],
                },
            ],
            // V1's invoice recompute gives tax_4 502 (consumer side).
            tax_totals: vec![
                ("tax_1", 5_000, 833),
                ("tax_2", 2_200, 200),
                ("tax_4", 3_009, 501),
            ],
        },
    );
}

/// V1 had a 10% partner discount and a 25% voucher; the partner discount
/// replaces vouchers, so the consumer passes only the partner discount.
#[test]
fn partner_replaces_voucher() {
    assert_parity(
        Rounding::PerUnit,
        &[two_vat_tour("tour", 2, 12_000, 0)],
        &[percent_off("partner", "10")],
        Priced {
            total: 21_600,
            net: 18_818,
            tax: 2_782,
            discount: 2_400,
            lines: vec![PricedLine {
                key: "tour",
                total: 21_600,
                net: 18_818,
                tax: 2_782,
                discount: 2_400,
                discounts: vec![("partner", 2_400)],
                portions: vec![
                    ("standard", 10_800, 1_200, 1_800, 9_000),
                    ("reduced", 10_800, 1_200, 982, 9_818),
                ],
            }],
            tax_totals: vec![("tax_1", 10_800, 1_800), ("tax_2", 10_800, 982)],
        },
    );
}

/// V1 had three vouchers: one for another product, then 20%, then 30%. The
/// first applicable one wins, so the consumer passes only the 20% voucher.
/// V1 rounds tax per seat from a float-scaled source; the contract splits the
/// line discount over portions in whole cents, then taxes per seat. That moves
/// one cent of the standard tax.
#[test]
fn first_applicable_voucher_wins() {
    assert_parity(
        Rounding::PerUnit,
        &[harbour_cruise(2)],
        &[percent_off("voucher", "20")],
        Priced {
            total: 16_000,
            // Pending decision: V1 gives 14628, contract gives 14627
            net: 14_627,
            // Pending decision: V1 gives 1372, contract gives 1373
            tax: 1_373,
            discount: 4_000,
            lines: vec![PricedLine {
                key: "cruise",
                total: 16_000,
                // Pending decision: V1 gives 14628, contract gives 14627
                net: 14_627,
                // Pending decision: V1 gives 1372, contract gives 1373
                tax: 1_373,
                discount: 4_000,
                discounts: vec![("voucher", 4_000)],
                // V1 portion gross: 5332.8, 5332.8, 5334.4.
                portions: vec![
                    // Pending decision: V1 gives tax 888, contract gives 889
                    ("standard", 5_333, 1_333, 889, 4_444),
                    ("reduced", 5_333, 1_333, 484, 4_849),
                    ("untaxed", 5_334, 1_334, 0, 5_334),
                ],
            }],
            tax_totals: vec![
                // Pending decision: V1 gives 888, contract gives 889
                ("tax_1", 5_333, 889),
                ("tax_2", 5_333, 484),
            ],
        },
    );
}

/// V1 ignores cart vouchers for a logged-in user without a partner discount,
/// so the consumer passes no discount.
#[test]
fn logged_in_without_discount_ignores_voucher() {
    assert_parity(
        Rounding::PerUnit,
        &[two_vat_tour("tour", 1, 12_000, 0)],
        &[],
        Priced {
            total: 12_000,
            net: 10_455,
            tax: 1_545,
            discount: 0,
            lines: vec![PricedLine {
                key: "tour",
                total: 12_000,
                net: 10_455,
                tax: 1_545,
                discount: 0,
                discounts: vec![],
                portions: vec![
                    ("standard", 6_000, 0, 1_000, 5_000),
                    ("reduced", 6_000, 0, 545, 5_455),
                ],
            }],
            tax_totals: vec![("tax_1", 6_000, 1_000), ("tax_2", 6_000, 545)],
        },
    );
}
