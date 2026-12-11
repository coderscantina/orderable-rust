//! The first consumer's checkout flow from quote to settled cancellation:
//! price a split-base tour with a capped per-seat partner discount, freeze the
//! quote, re-verify it at checkout, collect payment through a verified
//! attempt, refund one seat and settle the cancellation. All amounts are EUR
//! minor units.

use orderable::lifecycle::{
    AttemptEffect, AttemptEvent, AttemptMode, AttemptState, CancellationEffect, CancellationEvent,
    CancellationState, ExpectedPayment, OperationEvent, OperationState, ProviderOutcome,
    TransitionError, VerifiedEvidence, transition_attempt, transition_cancellation,
    transition_operation,
};
use orderable::{
    AllocationPlan, Currency, Discount, DiscountKind, DiscountTarget, Error, Line, Money, Quote,
    QuoteChange, Rate, RefundLine, Rounding, SplitPortion, TaxMethod, TaxPolicy, TaxRule,
    allocate_refund, diff, quote,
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

/// Three adult seats at `unit` gross. Of a 120.00 reference price, 20.00 is
/// untaxed, 50.00 is taxed at 20% and 50.00 at 10%. Discounts apply to at
/// most 100.00 per seat.
fn tour(unit: i64) -> Line {
    Line {
        key: "tour-adult".into(),
        quantity: 3,
        unit_gross: money(unit),
        tax: TaxPolicy::SplitBases {
            untaxed: money(2_000),
            portions: vec![
                SplitPortion {
                    key: "standard".into(),
                    share: money(5_000),
                    rule: vat("vat_20", "20"),
                },
                SplitPortion {
                    key: "reduced".into(),
                    share: money(5_000),
                    rule: vat("vat_10", "10"),
                },
            ],
        },
        discount_base_cap: Some(money(10_000)),
    }
}

fn partner() -> Discount {
    Discount {
        key: "partner-20".into(),
        kind: DiscountKind::Percent(Rate::percent("20").unwrap()),
        target: DiscountTarget::All,
        stacks: false,
    }
}

fn price(unit: i64) -> Quote {
    quote(eur(), Rounding::PerUnit, &[tour(unit)], &[partner()]).unwrap()
}

/// Stores and reloads the quote the way the consumer persists it with the
/// order. Without the `serde` feature the quote is kept in memory.
fn freeze(quote: &Quote) -> Quote {
    #[cfg(feature = "serde")]
    {
        let json = serde_json::to_string(quote).unwrap();
        assert!(json.starts_with(r#"{"schema_version":1,"#));
        assert!(json.contains(r#""rate":"0.2""#));
        serde_json::from_str(&json).unwrap()
    }
    #[cfg(not(feature = "serde"))]
    quote.clone()
}

fn amounts(plan: &AllocationPlan) -> (i64, i64, i64) {
    (
        plan.gross().minor(),
        plan.net().minor(),
        plan.tax_total().minor(),
    )
}

#[test]
fn split_base_tour_with_capped_partner_discount() {
    let order = price(12_000);

    // 20% of the 100.00 cap per seat, not of the 120.00 price.
    assert_eq!(order.discount_total(), money(3 * 2_000));
    assert_eq!(order.total(), money(3 * 10_000));
    assert_eq!(
        order.total(),
        order.net().checked_add(order.tax_total()).unwrap()
    );

    let line = &order.lines()[0];
    assert_eq!(line.discounts()[0].key(), "partner-20");
    let portions: Vec<_> = line
        .portions()
        .iter()
        .map(|p| (p.key(), p.charged_gross().minor(), p.discount().minor()))
        .collect();
    // 30,000 charged and 6,000 discount split 5:5:2 by the shares.
    assert_eq!(
        portions,
        [
            ("standard", 12_500, 2_500),
            ("reduced", 12_500, 2_500),
            ("untaxed", 5_000, 1_000),
        ]
    );

    // Taxes round per seat on the exact share of the seat price. Each seat
    // pays 100.00 of 120.00, so a 50.00 share carries 41.666...: at 20% that
    // extracts 6.94 per seat, at 10% 3.79.
    let taxes: Vec<_> = order
        .tax_totals()
        .iter()
        .map(|t| (t.id().to_owned(), t.base().minor(), t.amount().minor()))
        .collect();
    assert_eq!(
        taxes,
        [
            ("vat_10".to_owned(), 12_500, 1_137),
            ("vat_20".to_owned(), 12_500, 2_082),
        ]
    );
}

#[test]
fn frozen_quote_reverifies_against_a_requote() {
    let accepted = freeze(&price(12_000));
    assert_eq!(accepted, price(12_000));
    assert!(diff(&accepted, &price(12_000)).is_empty());

    // The catalog price moved after the customer accepted the quote. The cap
    // keeps the discount at 20.00 per seat.
    let changes = diff(&accepted, &price(12_300));
    assert_eq!(
        changes[0],
        QuoteChange::TotalChanged {
            previous: 30_000,
            current: 30_900,
        }
    );
    assert!(changes.contains(&QuoteChange::LineChanged {
        line_key: "tour-adult".into(),
        path: "total".into(),
        previous: Some(30_000),
        current: Some(30_900),
    }));
    assert!(!changes.iter().any(|change| matches!(
        change,
        QuoteChange::LineChanged { path, .. } if path.starts_with("discount.")
    )));
}

#[cfg(feature = "serde")]
#[test]
fn tampered_snapshot_fails_to_load() {
    let json = serde_json::to_string(&price(12_000)).unwrap();
    let tampered = json.replace(r#""total":30000"#, r#""total":27000"#);
    assert_ne!(tampered, json);
    assert!(serde_json::from_str::<Quote>(&tampered).is_err());
}

#[test]
fn paid_order_refunds_one_seat_and_settles_the_cancellation() {
    let order = freeze(&price(12_000));
    let total = order.total();

    // Payment: one attempt for the quote total, completed by verified
    // evidence that matches amount, currency, account and reference.
    let expected = ExpectedPayment {
        amount: total,
        account: "acct_tours".into(),
        reference: "order-1042".into(),
    };
    let (pending, effects) = AttemptState::start(AttemptMode::Immediate, expected).unwrap();
    assert_eq!(effects, [AttemptEffect::StartProviderOperation]);

    let evidence = |amount: Money, reference: &str| VerifiedEvidence {
        amount,
        account: "acct_tours".into(),
        reference: reference.into(),
        provider_tx_id: "tx_501".into(),
        outcome: ProviderOutcome::Paid,
    };
    for wrong in [
        evidence(money(total.minor() - 1), "order-1042"),
        evidence(
            Money::new(total.minor(), Currency::new("USD", 2).unwrap()),
            "order-1042",
        ),
        evidence(total, "order-1043"),
    ] {
        assert_eq!(
            transition_attempt(&pending, AttemptEvent::VerifiedOutcome(wrong)),
            Err(TransitionError::EvidenceMismatch)
        );
    }
    let (paid, effects) = transition_attempt(
        &pending,
        AttemptEvent::VerifiedOutcome(evidence(total, "order-1042")),
    )
    .unwrap();
    assert_eq!(effects, [AttemptEffect::FinalizeOrder]);
    assert!(matches!(&paid, AttemptState::Paid { captured, .. } if *captured == total));

    // A repeated webhook for the same transaction changes nothing.
    let (again, effects) = transition_attempt(
        &paid,
        AttemptEvent::VerifiedOutcome(evidence(total, "order-1042")),
    )
    .unwrap();
    assert_eq!((&again, effects.as_slice()), (&paid, &[][..]));

    // Partial cancellation: refund one of three seats from the frozen quote.
    let seat = |quantity| RefundLine {
        line_key: "tour-adult".into(),
        quantity,
    };
    // Each frozen portion gross and tax amount refunds a third, rounded half
    // up, so one seat returns 100.01 and the last two return 199.99.
    let plan = allocate_refund(&order, &[], &[seat(1)]).unwrap();
    assert_eq!(amounts(&plan), (10_001, 8_928, 1_073));
    let refunded_taxes: Vec<_> = plan
        .tax_totals()
        .iter()
        .map(|t| (t.id(), t.amount()))
        .collect();
    assert_eq!(
        refunded_taxes,
        [("vat_10", money(379)), ("vat_20", money(694))]
    );

    let recorded = CancellationState::Recorded {
        obligations_total: plan.gross(),
    };
    let (applied, effects) = transition_cancellation(&recorded, CancellationEvent::Apply).unwrap();
    assert_eq!(
        effects,
        [
            CancellationEffect::ApplyOrderCancellation,
            CancellationEffect::QueueObligationOperations,
        ]
    );

    // The refund operation is dispatched once and succeeds.
    let (sending, _) =
        transition_operation(&OperationState::Queued, OperationEvent::Dispatch).unwrap();
    let (succeeded, _) = transition_operation(&sending, OperationEvent::ProviderSucceeded).unwrap();
    assert_eq!(succeeded, OperationState::Succeeded);

    let (paid, _) = transition_attempt(
        &paid,
        AttemptEvent::RecordRefund {
            amount: plan.gross(),
            operation_id: "refund-1".into(),
        },
    )
    .unwrap();
    assert_eq!(paid.refunded(), Some(plan.gross()));

    let (settled, effects) = transition_cancellation(
        &applied,
        CancellationEvent::ObligationSucceeded {
            amount: plan.gross(),
            operation_id: "refund-1".into(),
        },
    )
    .unwrap();
    assert!(matches!(settled, CancellationState::Settled { .. }));
    assert_eq!(effects, [CancellationEffect::MarkCancellationSettled]);

    // The remaining two seats refund exactly what is left, never more.
    let rest = allocate_refund(&order, &[seat(1)], &[seat(2)]).unwrap();
    assert_eq!(
        amounts(&rest),
        (
            order.total().minor() - 10_001,
            order.net().minor() - 8_928,
            order.tax_total().minor() - 1_073
        )
    );
    assert_eq!(
        allocate_refund(&order, &[seat(1), seat(2)], &[seat(1)]).map(|_| ()),
        Err(Error::OverRefund)
    );
    assert_eq!(
        transition_attempt(
            &paid,
            AttemptEvent::RecordRefund {
                amount: order.total(),
                operation_id: "refund-2".into(),
            },
        ),
        Err(TransitionError::OverSettlement)
    );
}
