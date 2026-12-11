# orderable

Exact order pricing and pure payment lifecycle state machines for Rust.

`orderable` prices orders in integer money and models the payment side of an order as pure state transitions. It has no runtime dependencies, performs no I/O, never uses floats and never panics on invalid input. It brings no database schema, HTTP layer or payment provider SDK, so it fits into any Rust web or commerce application.

- **Money** is `i64` minor units next to a currency. Rates are exact decimals parsed from strings. Intermediate math runs in checked `i128` and rounds half up.
- **Pricing** takes gross lines under one of four tax policies (`Inclusive`, `OriginalBase`, `OrderedRemaining`, `SplitBases`), applies ordered percent or fixed discounts with optional per-unit discount caps, and returns an immutable, validated `Quote` with totals per tax id.
- **Verification** compares a stored quote with a server-side recomputation through `diff()`.
- **Refunds** split gross, net and every tax id by line quantity against the frozen quote, so repeated partial refunds never return more than was paid.
- **Lifecycle** state machines cover payment attempts, outbound provider operations and cancellations. Each transition returns the next state plus the effects to run.
- **Checkout sessions** hold the accepted quote, ask the customer again when a server re-quote differs, run payment attempts one at a time, emit hold effects and own cancellations and refunds after payment.

```toml
[dependencies]
orderable = { version = "0.1", features = ["serde"] }
```

## Pricing a tour

A 120.00 ticket whose price is taxed half at 20% and half at 10%. The partner discount takes 20% off, but only of the first 100.00 of each seat.

```rust
use orderable::{
    Currency, Discount, DiscountKind, DiscountTarget, Line, Money, Rate, Rounding, SplitPortion,
    TaxMethod, TaxPolicy, TaxRule, quote,
};

fn main() -> Result<(), orderable::Error> {
    let eur = Currency::new("EUR", 2)?;
    let vat = |id: &str, percent: &str| -> Result<TaxRule, orderable::Error> {
        Ok(TaxRule {
            id: id.into(),
            rate: Rate::percent(percent)?,
            method: TaxMethod::Extract,
            label: format!("{percent}% VAT"),
        })
    };

    let tour = Line {
        key: "city-tour".into(),
        quantity: 2,
        unit_gross: Money::new(12_000, eur),
        tax: TaxPolicy::SplitBases {
            untaxed: Money::new(0, eur),
            portions: vec![
                SplitPortion { key: "guide".into(), share: Money::new(6_000, eur), rule: vat("vat_20", "20")? },
                SplitPortion { key: "transport".into(), share: Money::new(6_000, eur), rule: vat("vat_10", "10")? },
            ],
        },
        discount_base_cap: Some(Money::new(10_000, eur)),
    };
    let partner = Discount {
        key: "partner-20".into(),
        kind: DiscountKind::Percent(Rate::percent("20")?),
        target: DiscountTarget::All,
        stacks: false,
    };

    let order = quote(eur, Rounding::PerUnit, &[tour], &[partner])?;
    assert_eq!(order.total(), Money::new(20_000, eur));
    assert_eq!(order.discount_total(), Money::new(4_000, eur));
    assert_eq!(order.tax_total(), Money::new(2_576, eur));
    assert_eq!(order.net(), Money::new(17_424, eur));

    let taxes: Vec<_> = order.tax_totals().iter().map(|tax| (tax.id().to_owned(), tax.amount().minor())).collect();
    assert_eq!(taxes, [("vat_10".to_owned(), 910), ("vat_20".to_owned(), 1_666)]);
    Ok(())
}
```

`Rounding::PerUnit` rounds discounts and taxes per seat, so the line total always equals the quantity times the displayed unit price. `Rounding::PerLine` rounds once per line.

## Snapshots and verification

With the `serde` feature, a `Quote` serializes as JSON with `"schema_version": 1`, integer minor units and string rates. Loading a snapshot re-checks every invariant, so a tampered total fails. At checkout, recompute the quote on the server and compare it with the one the customer accepted:

```rust
use orderable::{Currency, Line, Money, Quote, QuoteChange, Rate, Rounding, TaxMethod, TaxPolicy, TaxRule, diff, quote};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let eur = Currency::new("EUR", 2)?;
    let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    let ticket = |unit: i64| Line {
        key: "ticket".into(),
        quantity: 1,
        unit_gross: Money::new(unit, eur),
        tax: TaxPolicy::Inclusive(vat.clone()),
        discount_base_cap: None,
    };

    let accepted = quote(eur, Rounding::PerUnit, &[ticket(10_000)], &[])?;
    let json = serde_json::to_string(&accepted)?;
    let stored: Quote = serde_json::from_str(&json)?;
    assert_eq!(stored, accepted);

    let tampered = json.replace(r#""total":10000"#, r#""total":9000"#);
    assert!(serde_json::from_str::<Quote>(&tampered).is_err());

    let recomputed = quote(eur, Rounding::PerUnit, &[ticket(11_000)], &[])?;
    let changes = diff(&stored, &recomputed);
    assert_eq!(changes[0], QuoteChange::TotalChanged { previous: 10_000, current: 11_000 });
    Ok(())
}
```

`diff()` returns an empty list when nothing priced changed. Refunds and partial captures read the stored quote through `allocate_refund()`.

## Payment lifecycle

`lifecycle::transition_attempt` takes the current state and an event and returns the next state with the effects to run. It never performs I/O: persist the new state in your transaction, then run the effects. An ambiguous send stays `Unknown` until verified evidence arrives, and a repeated webhook for the same transaction changes nothing.

```rust
use orderable::lifecycle::{
    AttemptEffect, AttemptEvent, AttemptMode, AttemptState, ExpectedPayment, ProviderOutcome,
    TransitionError, VerifiedEvidence, transition_attempt,
};
use orderable::{Currency, Money};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let eur = Currency::new("EUR", 2)?;
    let expected = ExpectedPayment {
        amount: Money::new(20_000, eur),
        account: "acct_1".into(),
        reference: "order-17".into(),
    };
    let (pending, effects) = AttemptState::start(AttemptMode::Immediate, expected)?;
    assert_eq!(effects, [AttemptEffect::StartProviderOperation]);

    let (unknown, effects) = transition_attempt(&pending, AttemptEvent::SendAmbiguous)?;
    assert_eq!(effects, [AttemptEffect::ScheduleReconciliation]);

    // Build evidence only after authenticating the provider's response.
    let evidence = |amount: i64| VerifiedEvidence {
        amount: Money::new(amount, eur),
        account: "acct_1".into(),
        reference: "order-17".into(),
        provider_tx_id: "tx_1".into(),
        outcome: ProviderOutcome::Paid,
    };
    assert_eq!(
        transition_attempt(&unknown, AttemptEvent::VerifiedOutcome(evidence(19_000))),
        Err(TransitionError::EvidenceMismatch)
    );

    let (paid, effects) = transition_attempt(&unknown, AttemptEvent::VerifiedOutcome(evidence(20_000)))?;
    assert!(matches!(paid, AttemptState::Paid { .. }));
    assert_eq!(effects, [AttemptEffect::FinalizeOrder]);

    let (again, effects) = transition_attempt(&paid, AttemptEvent::VerifiedOutcome(evidence(20_000)))?;
    assert_eq!((again, effects), (paid, vec![]));
    Ok(())
}
```

`lifecycle::transition_operation` keeps an outbound provider call from being sent twice, and `lifecycle::transition_cancellation` tracks the voids and refunds a cancellation owes until they settle.

Invoice settlements, refunds and cancellation obligations carry an id. A replay with the same id and amount changes nothing, and one with another amount is refused, so a redelivered success is never counted twice. Send capture confirmations through `CaptureSucceeded`, not `VerifiedOutcome`. A charge for the wrong amount fails the evidence check and needs a manual refund path outside the machine.

## Checkout session

`session::transition_session` drives one checkout. The session holds the frozen quote the customer accepted and checks it against a server re-quote when the customer pays: a differing quote starts no payment and is offered for acceptance instead. Attempts run one at a time, and attempt `n` expects the payment reference `{session id}-{n}`, so evidence for one attempt never matches another. The session never reads a clock: your expiry job sends `Expire`, which is refused while an attempt may still move money.

```rust
use orderable::lifecycle::AttemptMode;
use orderable::session::{SessionEffect, SessionEvent, SessionStage, SessionState, transition_session};
use orderable::{Currency, Line, Money, Quote, Rate, Rounding, TaxMethod, TaxPolicy, TaxRule, quote};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let eur = Currency::new("EUR", 2)?;
    let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    let price = |unit: i64| -> Result<Quote, orderable::Error> {
        let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(unit, eur), tax: TaxPolicy::Inclusive(vat.clone()), discount_base_cap: None };
        quote(eur, Rounding::PerUnit, &[line], &[])
    };
    let pay = |quote: Quote| SessionEvent::StartPayment { mode: AttemptMode::Immediate, account: "acct_1".into(), quote };

    let (session, effects) = SessionState::open("checkout-17".into(), price(5_000)?)?;
    assert_eq!(effects, [SessionEffect::AcquireHolds { session_id: "checkout-17".into() }]);

    // The price went up before the customer paid: ask them to accept it.
    let (session, effects) = transition_session(&session, pay(price(5_500)?))?;
    assert_eq!(effects, [SessionEffect::RequestQuoteAcceptance { revision: 2 }]);

    let (session, _) = transition_session(&session, SessionEvent::AcceptQuote { revision: 2 })?;
    let (session, _) = transition_session(&session, pay(price(5_500)?))?;
    assert_eq!(session.stage, SessionStage::Paying);
    Ok(())
}
```

Forward provider events with `SessionEvent::Attempt { number, event }`; when the active attempt pays, the session reaches `Paid` and emits `ConvertHolds`. `Cancel` on an authorized attempt cancels in one step: it takes a `Cancellation` claim under the id `{session id}-{n}-cancel` and emits `StartCancellationVoid`, and the void (or a refund, if the provider captured after all) ends the session `Cancelled` and releases the holds. After payment, `CancelLines` prices a cancellation against the frozen quote and `RefundSucceeded` settles it, so refunds never exceed what was paid. `Requote` replaces the quote of a paid session or a pending invoice, for example after staff changed an order line: a lower total is refunded like a cancellation, a higher one is recorded as due and never collected by the session.

## Feature flags

| Feature | Default | Effect |
| --- | --- | --- |
| `serde` | off | `Serialize` and `Deserialize` for money, rates, quotes, quote changes, and lifecycle and session states, events and effects. Adds `serde` as the only runtime dependency. |

## Minimum supported Rust version

Rust 1.99, Edition 2024.

## License

MIT. See [LICENSE-MIT](LICENSE-MIT).
