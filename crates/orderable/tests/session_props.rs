//! Session invariants from the session contract, checked after every step of
//! random event sequences.

use orderable::lifecycle::{
    AttemptEffect, AttemptEvent, AttemptMode, AttemptState, CancellationState, ClaimKind,
    ProviderOutcome, VerifiedEvidence,
};
use orderable::session::{
    OrderCancellation, SessionEffect, SessionEvent, SessionStage, SessionState, transition_session,
};
use orderable::{
    Currency, Line, Money, Quote, Rate, RefundLine, Rounding, TaxMethod, TaxPolicy, TaxRule,
    allocate_refund, quote,
};
use proptest::prelude::*;
use std::collections::BTreeMap;

const MODES: [AttemptMode; 4] = [
    AttemptMode::Immediate,
    AttemptMode::Authorize,
    AttemptMode::Invoice,
    AttemptMode::Free,
];
const OUTCOMES: [ProviderOutcome; 6] = [
    ProviderOutcome::Pending,
    ProviderOutcome::RequiresAction,
    ProviderOutcome::Authorized,
    ProviderOutcome::Paid,
    ProviderOutcome::Failed,
    ProviderOutcome::Cancelled,
];
const CLAIMS: [ClaimKind; 4] = [
    ClaimKind::Capture,
    ClaimKind::Void,
    ClaimKind::Cancellation,
    ClaimKind::Expiry,
];

fn eur() -> Currency {
    Currency::new("EUR", 2).unwrap()
}

fn money(minor: i64) -> Money {
    Money::new(minor, eur())
}

/// A quote of `(key, quantity, unit price)` lines.
fn quoted(lines: &[(&str, u32, i64)]) -> Quote {
    let vat = TaxRule {
        id: "vat_20".into(),
        rate: Rate::percent("20").unwrap(),
        method: TaxMethod::Extract,
        label: "20% VAT".into(),
    };
    let lines: Vec<_> = lines
        .iter()
        .map(|&(key, quantity, unit)| Line {
            key: key.into(),
            quantity,
            unit_gross: money(unit),
            tax: TaxPolicy::Inclusive(vat.clone()),
            discount_base_cap: None,
        })
        .collect();
    quote(eur(), Rounding::PerUnit, &lines, &[]).unwrap()
}

fn priced(tour: i64, lunch: i64) -> Quote {
    quoted(&[("tour", 2, tour), ("lunch", 1, lunch)])
}

/// Quotes a re-quote may return: the opening price, a higher price, and a
/// free order.
fn quotes() -> [Quote; 3] {
    [priced(5_000, 1_500), priced(5_500, 1_500), priced(0, 0)]
}

/// Quotes a requote may put in force: the prices a re-quote returns, a
/// cheaper order, and orders that lost a line or a seat. The last one is
/// cheap enough to fall below what a part-settled invoice already holds.
fn requotes() -> [Quote; 6] {
    let [opening, higher, free] = quotes();
    let cheaper = priced(4_333, 1_000);
    let without_lunch = quoted(&[("tour", 2, 5_200)]);
    let one_seat = quoted(&[("tour", 1, 2_000), ("lunch", 1, 500)]);
    [opening, higher, cheaper, without_lunch, one_seat, free]
}

/// Random inputs for one session event. `kind` picks the event; the other
/// fields fill it in from the current state, so runs reach deep states such
/// as refunds after a cancellation. `fill` 0 picks the amount that hits an
/// equality guard, 1 half of it, 2 `raw`, and 3 replays the amount a refund
/// id already counted. `Expire` and `Cancel` before payment are rare, since
/// they end a run; `Cancel` while paying is common, so the one-step cancel of
/// an authorization and the void or found capture under its claim run often.
/// Most payments re-quote the accepted quote, most outcomes say `Paid` (or
/// `Authorized` for an authorization), and
/// late payments go to any attempt, so runs reach paid sessions, refunds and
/// compensation often. Requotes use a few ids, so they replay, collide with
/// cancellation ids now and then, and their refunds settle like a
/// cancellation's.
#[derive(Debug, Clone)]
struct Seed {
    kind: u8,
    pick: u8,
    number: u8,
    outcome: usize,
    tx: u8,
    fill: u8,
    raw: i64,
    perturb: bool,
}

fn seed() -> impl Strategy<Value = Seed> {
    (
        (0u8..41, any::<u8>(), 0u8..8, 0..OUTCOMES.len() + 3),
        (0u8..3, 0u8..4, -100i64..12_000, 0u8..10),
    )
        .prop_map(
            |((kind, pick, number, outcome), (tx, fill, raw, perturb))| Seed {
                kind,
                pick,
                number,
                outcome,
                tx,
                fill,
                raw,
                perturb: perturb == 0,
            },
        )
}

fn expected_amount(attempt: &AttemptState) -> Money {
    match attempt {
        AttemptState::Pending { expected, .. }
        | AttemptState::RequiresAction { expected, .. }
        | AttemptState::Unknown { expected, .. }
        | AttemptState::Authorized { expected, .. }
        | AttemptState::Paid { expected, .. }
        | AttemptState::Failed { expected, .. }
        | AttemptState::Cancelled { expected, .. } => expected.amount,
    }
}

fn reference(attempt: &AttemptState) -> String {
    match attempt {
        AttemptState::Pending { expected, .. }
        | AttemptState::RequiresAction { expected, .. }
        | AttemptState::Unknown { expected, .. }
        | AttemptState::Authorized { expected, .. }
        | AttemptState::Paid { expected, .. }
        | AttemptState::Failed { expected, .. }
        | AttemptState::Cancelled { expected, .. } => expected.reference.clone(),
    }
}

fn is_active(attempt: &AttemptState) -> bool {
    matches!(
        attempt,
        AttemptState::Pending { .. }
            | AttemptState::RequiresAction { .. }
            | AttemptState::Unknown { .. }
            | AttemptState::Authorized { .. }
    )
}

fn amount(seed: &Seed, target: i64) -> Money {
    money(match seed.fill {
        0 | 3 => target,
        1 => target / 2,
        _ => seed.raw,
    })
}

fn remaining(state: &CancellationState) -> i64 {
    match state {
        CancellationState::Applied {
            obligations_total, ..
        } => obligations_total.minor() - state.obligations_settled().map_or(0, |m| m.minor()),
        _ => 0,
    }
}

/// Builds the event `seed` describes against `state`.
fn event(state: &SessionState, seed: &Seed) -> SessionEvent {
    let quotes = quotes();
    let id = |prefix: &str| format!("{prefix}{}", seed.tx + 1);
    match seed.kind {
        3 if seed.pick.is_multiple_of(8) => SessionEvent::Expire,
        3 if seed.pick % 8 == 1 => SessionEvent::Cancel,
        22 | 33 if matches!(state.attempts.last(), Some(AttemptState::Authorized { .. })) => {
            SessionEvent::Cancel
        }
        0 | 1 | 3 => SessionEvent::StartPayment {
            mode: MODES[usize::from(seed.pick) % MODES.len()],
            account: "acct_1".into(),
            quote: match seed.number {
                0..=4 => state.quote.clone(),
                other => quotes[usize::from(other) % quotes.len()].clone(),
            },
        },
        2 => SessionEvent::AcceptQuote {
            revision: state.revision - u32::from(seed.perturb),
        },
        4..=6 => SessionEvent::CancelLines {
            cancellation_id: id("c"),
            lines: [("tour", seed.pick % 3), ("lunch", seed.number % 2)]
                .into_iter()
                .filter(|(_, quantity)| *quantity > 0 || seed.perturb)
                .map(|(key, quantity)| (key.to_owned(), u32::from(quantity)))
                .collect(),
        },
        35..=40 => SessionEvent::Requote {
            requote_id: id(if seed.perturb { "c" } else { "q" }),
            quote: requotes()[usize::from(seed.pick) % requotes().len()].clone(),
            refund_by_hand: seed.number % 2 == 1,
        },
        7..=10 => {
            // Mostly a cancellation or requote the session knows, so their
            // refunds settle; now and then an id it may not know.
            let cancellation_id = match &state.stage {
                SessionStage::Paid { cancellations, .. }
                    if !cancellations.is_empty() && !seed.perturb =>
                {
                    let known = usize::from(seed.number) % cancellations.len();
                    cancellations.keys().nth(known).unwrap().clone()
                }
                _ => id("c"),
            };
            let operation_id = format!("op_{}", seed.pick % 4);
            let target = match (&state.stage, state.attempts.last()) {
                (SessionStage::Paid { .. }, Some(AttemptState::Paid { refunds, .. }))
                    if seed.fill == 3 =>
                {
                    refunds
                        .get(&operation_id)
                        .map_or(0, |counted| counted.minor())
                }
                (SessionStage::Paid { cancellations, .. }, _) => cancellations
                    .get(&cancellation_id)
                    .map_or(0, |cancellation| remaining(&cancellation.state)),
                _ => 0,
            };
            SessionEvent::RefundSucceeded {
                cancellation_id,
                operation_id,
                amount: amount(seed, target),
            }
        }
        _ => attempt_event(state, seed),
    }
}

/// An event for the last attempt, or for another number now and then.
fn attempt_event(state: &SessionState, seed: &Seed) -> SessionEvent {
    let last = u32::try_from(state.attempts.len()).unwrap();
    let number = if seed.kind == 18 {
        u32::from(seed.number) % last.max(1) + 1
    } else if seed.number < 5 {
        last
    } else {
        u32::from(seed.number - 5) + last.saturating_sub(1)
    };
    let Some(attempt) = number
        .checked_sub(1)
        .and_then(|index| state.attempts.get(index as usize))
    else {
        return SessionEvent::Attempt {
            number,
            event: AttemptEvent::SendAmbiguous,
        };
    };
    let expected = expected_amount(attempt).minor();
    let evidence = |outcome| VerifiedEvidence {
        amount: money(expected + i64::from(seed.perturb)),
        account: "acct_1".into(),
        reference: reference(attempt),
        provider_tx_id: format!("tx_{}", seed.tx),
        outcome,
    };
    // Claim events name the held claim now and then, so claimed operations
    // settle, including the one `Cancel` takes.
    let operation_id = match attempt {
        AttemptState::Authorized {
            claim: Some(claim), ..
        } if seed.tx > 0 => claim.operation_id.clone(),
        _ => format!("cl_{}", seed.tx % 2),
    };
    // Indices past the list pick `Paid`, or `Authorized` for an
    // authorization, so runs pay and authorize more often.
    let authorizing = matches!(
        attempt,
        AttemptState::Pending {
            mode: AttemptMode::Authorize,
            ..
        } | AttemptState::RequiresAction {
            mode: AttemptMode::Authorize,
            ..
        } | AttemptState::Unknown {
            mode: AttemptMode::Authorize,
            ..
        }
    );
    let likely = if authorizing {
        ProviderOutcome::Authorized
    } else {
        ProviderOutcome::Paid
    };
    let outcome = *OUTCOMES.get(seed.outcome).unwrap_or(&likely);
    let event = match seed.kind {
        11..=16 => AttemptEvent::VerifiedOutcome(evidence(outcome)),
        17 => AttemptEvent::VerifiedOutcomeWithoutResources(evidence(outcome)),
        18 => AttemptEvent::VerifiedLatePayment(evidence(outcome)),
        19 => AttemptEvent::ConfirmApproval {
            reference: reference(attempt),
        },
        20 => AttemptEvent::SendAmbiguous,
        21 => AttemptEvent::VerifiedCancel,
        22 | 23 => AttemptEvent::AcquireClaim {
            operation_id,
            kind: CLAIMS[seed.outcome % CLAIMS.len()],
        },
        24 | 25 => AttemptEvent::CaptureSucceeded {
            operation_id,
            captured: amount(seed, expected),
        },
        26 | 34 => AttemptEvent::VoidSucceeded { operation_id },
        27 => AttemptEvent::FoundCaptured {
            captured: amount(seed, expected),
        },
        28 | 29 => AttemptEvent::RecordSettlement {
            amount: amount(seed, expected),
            reference: format!("bank_{}", seed.tx),
        },
        30 => AttemptEvent::CancelInvoice {
            new_amount_due: money(if seed.perturb { expected / 2 } else { 0 }),
            refund_id: "r1".into(),
        },
        32 => AttemptEvent::ClaimedOperationFailed { operation_id },
        _ => AttemptEvent::RecordRefund {
            amount: amount(seed, expected),
            operation_id,
        },
    };
    SessionEvent::Attempt { number, event }
}

/// What the run has seen: every quote the customer accepted or a requote
/// put in force, whether the session holds inventory, and the paid
/// session's balance when it was first paid. All read from transitions and
/// effects only.
struct Model {
    accepted: Vec<Quote>,
    holding: bool,
    balance: Option<i64>,
}

fn obligations(cancellations: &BTreeMap<String, OrderCancellation>) -> i64 {
    cancellations
        .values()
        .map(|cancellation| match &cancellation.state {
            CancellationState::Recorded { obligations_total }
            | CancellationState::Applied {
                obligations_total, ..
            }
            | CancellationState::Settled {
                obligations_total, ..
            } => obligations_total.minor(),
        })
        .sum()
}

/// The gross of the lines cancelled against the quote in force.
fn cancelled(state: &SessionState, cancellations: &BTreeMap<String, OrderCancellation>) -> i64 {
    let mut lines = BTreeMap::<&str, u32>::new();
    for cancellation in cancellations.values() {
        if cancellation.revision == state.revision {
            for (line_key, quantity) in &cancellation.lines {
                *lines.entry(line_key).or_default() += quantity;
            }
        }
    }
    let request: Vec<_> = lines
        .into_iter()
        .map(|(line_key, quantity)| RefundLine {
            line_key: line_key.to_owned(),
            quantity,
        })
        .collect();
    allocate_refund(&state.quote, &[], &request)
        .unwrap()
        .gross()
        .minor()
}

fn check(
    model: &mut Model,
    before: &SessionState,
    event: &SessionEvent,
    after: &SessionState,
    effects: &[SessionEffect],
) {
    // `Cancel` while paying takes the claim under the session-derived id and
    // asks for the void; once taken, the session ends cancelled or waits.
    let cancel_claim = |state: &SessionState| match state.attempts.last() {
        Some(AttemptState::Authorized {
            claim: Some(claim), ..
        }) if claim.kind == ClaimKind::Cancellation => Some(claim.operation_id.clone()),
        _ => None,
    };
    if matches!(event, SessionEvent::Cancel) && before.stage == SessionStage::Paying {
        let number = u32::try_from(after.attempts.len()).unwrap();
        let operation_id = format!("{}-{number}-cancel", after.id);
        assert_eq!(cancel_claim(after), Some(operation_id.clone()));
        assert!(matches!(
            effects,
            [SessionEffect::StartCancellationVoid { number: n, operation_id: id, .. }]
                if *n == number && *id == operation_id
        ));
    }
    if cancel_claim(before).is_some() {
        assert!(
            matches!(after.stage, SessionStage::Paying | SessionStage::Cancelled),
            "a cancelled checkout went on"
        );
        if after.stage == SessionStage::Cancelled {
            assert!(effects.contains(&SessionEffect::Attempt {
                number: u32::try_from(after.attempts.len()).unwrap(),
                effect: AttemptEffect::UnwindProvisionalOrder,
            }));
        }
    }

    // The quote changes only through `AcceptQuote` of the offered one, or
    // through a requote, which is a no-op when replayed.
    if let (
        SessionEvent::AcceptQuote { .. },
        SessionStage::Quoted {
            offered: Some(offered),
        },
    ) = (event, &before.stage)
    {
        model.accepted.push(offered.clone());
    }
    if let SessionEvent::Requote { quote, .. } = event {
        if after != before {
            assert_eq!(&after.quote, quote);
            assert_eq!(after.revision, before.revision + 1);
            model.accepted.push(quote.clone());
        }
        assert_eq!(
            transition_session(after, event.clone()),
            Ok((after.clone(), vec![])),
            "a replayed requote moved"
        );
    }
    assert!(
        model.accepted.contains(&after.quote),
        "quote nobody accepted or requoted"
    );

    // Holds end exactly once.
    for effect in effects {
        match effect {
            SessionEffect::AcquireHolds { session_id }
            | SessionEffect::ExtendHolds { session_id } => {
                assert_eq!(session_id, &after.id);
                assert!(model.holding, "holds touched after they ended");
            }
            SessionEffect::ReleaseHolds { session_id }
            | SessionEffect::ConvertHolds { session_id } => {
                assert_eq!(session_id, &after.id);
                assert!(model.holding, "holds ended twice");
                model.holding = false;
            }
            _ => {}
        }
    }
    let live = matches!(
        after.stage,
        SessionStage::Quoted { .. } | SessionStage::Paying
    );
    assert_eq!(model.holding, live, "holds out of step with the stage");

    // At most one active attempt, the last, exactly while paying; references
    // are distinct per attempt.
    let active: Vec<_> = after
        .attempts
        .iter()
        .enumerate()
        .filter(|(_, a)| is_active(a))
        .map(|(i, _)| i)
        .collect();
    assert!(active.len() <= 1, "two active attempts");
    assert_eq!(after.stage == SessionStage::Paying, !active.is_empty());
    if let Some(index) = active.first() {
        assert_eq!(index + 1, after.attempts.len());
    }
    for (index, attempt) in after.attempts.iter().enumerate() {
        assert_eq!(reference(attempt), format!("{}-{}", after.id, index + 1));
    }

    // While paying, the attempt collects the total of the quote in force.
    if after.stage == SessionStage::Paying {
        let last = after.attempts.last().unwrap();
        assert_eq!(expected_amount(last), after.quote.total());
    }

    // Paid on the total of the quote in force, or requoted since; refunds
    // within what was paid.
    if let SessionStage::Paid { cancellations, due } = &after.stage {
        let Some(AttemptState::Paid {
            expected, captured, ..
        }) = after.attempts.last()
        else {
            panic!("paid session without a paid attempt");
        };
        let requoted = after
            .requotes
            .values()
            .find(|requote| requote.revision == after.revision);
        assert_eq!(
            requoted.map_or(expected.amount, |requote| requote.total),
            after.quote.total()
        );
        let refunded = after.attempts.last().unwrap().refunded().unwrap();
        assert!(refunded.minor() <= captured.minor());
        let obligations = obligations(cancellations);
        let settled: i64 = cancellations
            .values()
            .map(|cancellation| cancellation.state.obligations_settled().unwrap().minor())
            .sum();
        assert!(
            obligations <= captured.minor(),
            "cancellations and requotes exceed what was paid"
        );
        assert_eq!(settled, refunded.minor(), "refund ledgers out of step");

        // The books balance: what is left of the quote in force is what
        // was captured, minus what is owed back, plus what is due by hand.
        // A partial capture shifts that by what it left uncollected, fixed
        // when paid; money settled beyond an invoice's amount is owed back
        // from the start.
        assert!(!due.is_negative());
        let balance =
            after.quote.total().minor() - cancelled(after, cancellations) - captured.minor()
                + obligations
                - due.minor();
        if model.balance.is_none() {
            let uncollected = (expected.amount.minor() - captured.minor()).max(0);
            assert_eq!(balance, uncollected, "paid with money unaccounted for");
        }
        assert_eq!(
            *model.balance.get_or_insert(balance),
            balance,
            "money appeared or vanished"
        );

        // Money that was never collected is never refunded: a step that
        // owes a new refund leaves nothing due by hand.
        if let SessionStage::Paid {
            cancellations: earlier,
            ..
        } = &before.stage
            && obligations > self::obligations(earlier)
        {
            assert!(due.is_zero(), "refunded while money was due by hand");
        }
    } else {
        assert!(
            after
                .attempts
                .iter()
                .all(|a| !matches!(a, AttemptState::Paid { .. }))
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn session_invariants_hold(seeds in prop::collection::vec(seed(), 1..60)) {
        let (mut state, effects) = SessionState::open("s-1".into(), quotes()[0].clone()).unwrap();
        let mut model = Model { accepted: vec![state.quote.clone()], holding: false, balance: None };
        assert_eq!(effects, [SessionEffect::AcquireHolds { session_id: "s-1".into() }]);
        model.holding = true;

        for seed in &seeds {
            let event = event(&state, seed);
            if let Ok((next, effects)) = transition_session(&state, event.clone()) {
                check(&mut model, &state, &event, &next, &effects);
                state = next;
            }
        }
    }
}
