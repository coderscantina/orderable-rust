//! Session invariants from the session contract, checked after every step of
//! random event sequences.

use orderable::lifecycle::{
    AttemptEffect, AttemptEvent, AttemptMode, AttemptState, CancellationState, ClaimKind,
    ProviderOutcome, VerifiedEvidence,
};
use orderable::session::{
    SessionEffect, SessionEvent, SessionStage, SessionState, transition_session,
};
use orderable::{
    Currency, Line, Money, Quote, Rate, Rounding, TaxMethod, TaxPolicy, TaxRule, quote,
};
use proptest::prelude::*;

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

fn priced(tour: i64, lunch: i64) -> Quote {
    let vat = TaxRule {
        id: "vat_20".into(),
        rate: Rate::percent("20").unwrap(),
        method: TaxMethod::Extract,
        label: "20% VAT".into(),
    };
    let line = |key: &str, quantity, unit| Line {
        key: key.into(),
        quantity,
        unit_gross: money(unit),
        tax: TaxPolicy::Inclusive(vat.clone()),
        discount_base_cap: None,
    };
    let lines = [line("tour", 2, tour), line("lunch", 1, lunch)];
    quote(eur(), Rounding::PerUnit, &lines, &[]).unwrap()
}

/// Quotes a re-quote may return: the opening price, a higher price, and a
/// free order.
fn quotes() -> [Quote; 3] {
    [priced(5_000, 1_500), priced(5_500, 1_500), priced(0, 0)]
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
/// compensation often.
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
        (0u8..35, any::<u8>(), 0u8..8, 0..OUTCOMES.len() + 3),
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
        7..=10 => {
            let cancellation_id = id("c");
            let operation_id = format!("op_{}", seed.pick % 4);
            let target = match (&state.stage, state.attempts.last()) {
                (SessionStage::Paid { .. }, Some(AttemptState::Paid { refunds, .. }))
                    if seed.fill == 3 =>
                {
                    refunds
                        .get(&operation_id)
                        .map_or(0, |counted| counted.minor())
                }
                (SessionStage::Paid { cancellations }, _) => cancellations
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

/// What the run has seen: every quote the customer accepted and whether the
/// session holds inventory, both read from transitions and effects only.
struct Model {
    accepted: Vec<Quote>,
    holding: bool,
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

    // The accepted quote changes only through `AcceptQuote` of the offered one.
    if let (
        SessionEvent::AcceptQuote { .. },
        SessionStage::Quoted {
            offered: Some(offered),
        },
    ) = (event, &before.stage)
    {
        model.accepted.push(offered.clone());
    }
    assert!(
        model.accepted.contains(&after.quote),
        "quote the customer never accepted"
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

    // Paid only on the accepted quote's total; refunds within what was paid.
    if let SessionStage::Paid { cancellations } = &after.stage {
        let Some(AttemptState::Paid {
            expected, captured, ..
        }) = after.attempts.last()
        else {
            panic!("paid session without a paid attempt");
        };
        assert_eq!(expected.amount, after.quote.total());
        let refunded = after.attempts.last().unwrap().refunded().unwrap();
        assert!(refunded.minor() <= captured.minor());
        let mut obligations = 0;
        let mut settled = 0;
        for cancellation in cancellations.values() {
            let state = &cancellation.state;
            obligations += match state {
                CancellationState::Recorded { obligations_total }
                | CancellationState::Applied {
                    obligations_total, ..
                }
                | CancellationState::Settled {
                    obligations_total, ..
                } => obligations_total.minor(),
            };
            settled += state.obligations_settled().unwrap().minor();
        }
        assert!(
            obligations <= captured.minor(),
            "cancellations exceed what was paid"
        );
        assert_eq!(settled, refunded.minor(), "refund ledgers out of step");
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
        let mut model = Model { accepted: vec![state.quote.clone()], holding: false };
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
