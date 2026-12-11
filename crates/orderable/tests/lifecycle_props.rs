//! Safety invariants from the lifecycle contract, checked over random event
//! sequences. Every step of every run checks every invariant that applies.

use std::collections::HashMap;

use orderable::lifecycle::{
    AttemptClaim, AttemptEffect, AttemptEvent, AttemptMode, AttemptState, CancellationEffect,
    CancellationEvent, CancellationState, ClaimKind, ExpectedPayment, OperationEvent,
    OperationState, ProviderOutcome, TransitionError, VerifiedEvidence, transition_attempt,
    transition_cancellation, transition_operation,
};
use orderable::{Currency, Money};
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

/// Random inputs for one attempt event. A `kind` from 15 up picks one of the
/// events the current state accepts, so runs reach deep states such as a
/// claimed authorization. `fill` 1 picks the amount that hits an equality
/// guard and 2 half of it, instead of `raw`; `perturb` above 4 breaks one evidence field. `key`
/// picks the id of a keyed event from a small set (3 is the empty id), and
/// `replay` reuses the amount already counted under that id, if any.
#[derive(Debug, Clone)]
struct Seed {
    kind: u8,
    outcome: usize,
    tx: u8,
    raw: i64,
    fill: u8,
    perturb: u8,
    claim: usize,
    op: u8,
    key: u8,
    replay: bool,
}

fn seed() -> impl Strategy<Value = Seed> {
    (
        (0u8..30, 0..OUTCOMES.len(), 0u8..3, -100i64..12_000),
        (0u8..3, 0u8..9, 0..CLAIMS.len(), 0u8..2),
        (0u8..4, any::<bool>()),
    )
        .prop_map(
            |((kind, outcome, tx, raw), (fill, perturb, claim, op), (key, replay))| Seed {
                kind,
                outcome,
                tx,
                raw,
                fill,
                perturb,
                claim,
                op,
                key,
                replay,
            },
        )
}

fn key_id(prefix: &str, key: u8) -> String {
    if key == 3 {
        String::new()
    } else {
        format!("{prefix}_{key}")
    }
}

fn expected_of(state: &AttemptState) -> &ExpectedPayment {
    match state {
        AttemptState::Pending { expected, .. }
        | AttemptState::RequiresAction { expected, .. }
        | AttemptState::Unknown { expected, .. }
        | AttemptState::Authorized { expected, .. }
        | AttemptState::Paid { expected, .. }
        | AttemptState::Failed { expected, .. }
        | AttemptState::Cancelled { expected, .. } => expected,
    }
}

/// The amount that exactly fills the current state's limit.
fn exact_amount(state: &AttemptState) -> i64 {
    match state {
        AttemptState::Pending { expected, .. } => {
            expected.amount.minor() - state.settled().map_or(0, |m| m.minor())
        }
        AttemptState::Paid { captured, .. } => {
            captured.minor() - state.refunded().map_or(0, |m| m.minor())
        }
        other => expected_of(other).amount.minor(),
    }
}

/// The id a keyed event carries and the amount already counted under it.
fn keyed<'a>(
    state: &'a AttemptState,
    event: &'a AttemptEvent,
) -> Option<(&'a str, Option<&'a Money>)> {
    match (state, event) {
        (
            AttemptState::Pending { settlements, .. } | AttemptState::Paid { settlements, .. },
            AttemptEvent::RecordSettlement { reference, .. },
        ) => Some((reference, settlements.get(reference))),
        (AttemptState::Paid { refunds, .. }, AttemptEvent::RecordRefund { operation_id, .. }) => {
            Some((operation_id, refunds.get(operation_id)))
        }
        _ => None,
    }
}

fn evidence(state: &AttemptState, s: &Seed) -> VerifiedEvidence {
    let expected = expected_of(state);
    let mut evidence = VerifiedEvidence {
        amount: expected.amount,
        account: expected.account.clone(),
        reference: expected.reference.clone(),
        provider_tx_id: format!("tx_{}", s.tx),
        outcome: OUTCOMES[s.outcome],
    };
    match s.perturb {
        5 => evidence.amount = Money::new(expected.amount.minor() + 1, eur()),
        6 => {
            let usd = Currency::new("USD", 2).unwrap();
            evidence.amount = Money::new(expected.amount.minor(), usd);
        }
        7 => evidence.account.push('x'),
        8 => evidence.reference.push('x'),
        _ => {}
    }
    evidence
}

fn event(state: &AttemptState, s: &Seed) -> AttemptEvent {
    let minor = match s.fill {
        1 => exact_amount(state),
        2 => exact_amount(state) / 2,
        _ => s.raw,
    };
    let mut amount = Money::new(minor, eur());
    let reference = key_id("bank", s.key);
    let refund_id = key_id("refund", s.key);
    let operation_id = format!("op_{}", s.op);
    let kind = if s.kind < 15 {
        s.kind
    } else {
        let accepted = accepted_kinds(state);
        accepted[usize::from(s.kind - 15) % accepted.len()]
    };
    let counted = match (state, kind) {
        (AttemptState::Pending { settlements, .. } | AttemptState::Paid { settlements, .. }, 0) => {
            settlements.get(&reference)
        }
        (AttemptState::Paid { refunds, .. }, 12) => refunds.get(&refund_id),
        _ => None,
    };
    if s.replay
        && let Some(counted) = counted
    {
        amount = *counted;
    }
    match kind {
        0 => AttemptEvent::RecordSettlement { amount, reference },
        1 => AttemptEvent::CancelInvoice {
            new_amount_due: Money::new(s.raw.min(9_000), eur()),
            refund_id,
        },
        2 => AttemptEvent::VerifiedOutcome(evidence(state, s)),
        3 => AttemptEvent::VerifiedOutcomeWithoutResources(evidence(state, s)),
        4 => AttemptEvent::ConfirmApproval {
            reference: evidence(state, s).reference,
        },
        5 => AttemptEvent::SendAmbiguous,
        6 => AttemptEvent::VerifiedCancel,
        7 => AttemptEvent::AcquireClaim {
            operation_id,
            kind: CLAIMS[s.claim],
        },
        8 => AttemptEvent::CaptureSucceeded {
            operation_id,
            captured: amount,
        },
        9 => AttemptEvent::VoidSucceeded { operation_id },
        10 => AttemptEvent::FoundCaptured { captured: amount },
        11 => AttemptEvent::ClaimedOperationFailed { operation_id },
        12 => AttemptEvent::RecordRefund {
            amount,
            operation_id: refund_id,
        },
        13 => AttemptEvent::VerifiedLatePayment(evidence(state, s)),
        _ => AttemptEvent::RepriceInvoice { amount },
    }
}

/// Event kinds that the table allows from `state`.
fn accepted_kinds(state: &AttemptState) -> &'static [u8] {
    match state {
        AttemptState::Pending {
            mode: AttemptMode::Invoice,
            ..
        } => &[0, 1, 14],
        AttemptState::Pending { .. }
        | AttemptState::RequiresAction { .. }
        | AttemptState::Unknown { .. } => &[2, 3, 4, 5, 6],
        AttemptState::Authorized { .. } => &[2, 7, 8, 9, 10, 11],
        AttemptState::Paid { .. } => &[0, 2, 12],
        AttemptState::Failed { .. } | AttemptState::Cancelled { .. } => &[2, 13],
    }
}

fn carried_evidence(event: &AttemptEvent) -> Option<&VerifiedEvidence> {
    match event {
        AttemptEvent::VerifiedOutcome(e)
        | AttemptEvent::VerifiedOutcomeWithoutResources(e)
        | AttemptEvent::VerifiedLatePayment(e) => Some(e),
        _ => None,
    }
}

fn matches(evidence: &VerifiedEvidence, expected: &ExpectedPayment) -> bool {
    evidence.amount == expected.amount
        && evidence.account == expected.account
        && evidence.reference == expected.reference
}

fn cancellation_claim(state: &AttemptState) -> Option<&AttemptClaim> {
    match state {
        AttemptState::Authorized {
            claim: Some(claim), ..
        } if claim.kind == ClaimKind::Cancellation => Some(claim),
        _ => None,
    }
}

fn is_compensation(effect: &AttemptEffect) -> bool {
    matches!(
        effect,
        AttemptEffect::StartCompensationRefund { .. } | AttemptEffect::StartCompensationVoid { .. }
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn attempt_safety_invariants_hold(
        start in 0..MODES.len() + 1 + CLAIMS.len(),
        amount in 0i64..10_000,
        seeds in prop::collection::vec(seed(), 0..40),
    ) {
        // Runs start from each mode, or from an authorization with no claim
        // or each claim kind, so deep authorize paths are reached often.
        let mode = MODES.get(start).copied().unwrap_or(AttemptMode::Authorize);
        let amount = if mode == AttemptMode::Free { 0 } else { amount + 1 };
        let expected = ExpectedPayment {
            amount: Money::new(amount, eur()),
            account: "acct_1".into(),
            reference: "order-17".into(),
        };
        let (mut state, mut finalized) = if start < MODES.len() {
            let (state, effects) = AttemptState::start(mode, expected).unwrap();
            (state, effects.contains(&AttemptEffect::FinalizeOrder))
        } else {
            let claim = start.checked_sub(MODES.len() + 1).map(|i| AttemptClaim {
                operation_id: "op_0".into(),
                kind: CLAIMS[i],
            });
            let state = AttemptState::Authorized { expected, provider_tx_id: "tx_0".into(), claim };
            (state, false)
        };
        // Keyed by tx, kind and whether a found capture emitted it: that
        // refund carries the captured amount, which may be below expected.
        let mut compensations: HashMap<(String, bool, bool), AttemptEffect> = HashMap::new();

        for s in &seeds {
            let event = event(&state, s);
            let result = transition_attempt(&state, event.clone());

            // 1. Mismatched evidence or approval reference never transitions.
            if let Some(evidence) = carried_evidence(&event)
                && !matches(evidence, expected_of(&state))
            {
                prop_assert_eq!(&result, &Err(TransitionError::EvidenceMismatch));
            }
            if let AttemptEvent::ConfirmApproval { reference } = &event
                && *reference != expected_of(&state).reference
            {
                prop_assert!(result.is_err());
            }

            // 4. Late payment on a terminal failure never revives the attempt.
            let terminal = matches!(state, AttemptState::Failed { .. } | AttemptState::Cancelled { .. });
            if terminal {
                if let Ok((next, _)) = &result {
                    prop_assert_eq!(next, &state);
                }
                if let AttemptEvent::VerifiedLatePayment(evidence) = &event
                    && matches(evidence, expected_of(&state))
                    && matches!(evidence.outcome, ProviderOutcome::Paid | ProviderOutcome::Authorized)
                {
                    let (_, effects) = result.clone().unwrap();
                    prop_assert_eq!(effects.len(), 1);
                    prop_assert!(is_compensation(&effects[0]));
                }
            }

            // 6. A cancellation claim is never released by a failed operation.
            if let Some(claim) = cancellation_claim(&state)
                && matches!(event, AttemptEvent::ClaimedOperationFailed { .. })
                && let Ok((next, _)) = &result
            {
                prop_assert_eq!(cancellation_claim(next), Some(claim));
            }

            // 8. A counted id never counts twice; a confirm starts once.
            if let Some((id, counted)) = keyed(&state, &event) {
                if id.is_empty() {
                    prop_assert_eq!(&result, &Err(TransitionError::InvalidTransition));
                }
                if let Some(counted) = counted {
                    let amount = match &event {
                        AttemptEvent::RecordSettlement { amount, .. }
                        | AttemptEvent::RecordRefund { amount, .. } => amount,
                        _ => unreachable!(),
                    };
                    if amount == counted {
                        prop_assert_eq!(&result, &Ok((state.clone(), vec![])));
                    } else {
                        prop_assert_eq!(&result, &Err(TransitionError::InvalidTransition));
                    }
                }
            }
            if matches!(event, AttemptEvent::ConfirmApproval { .. })
                && !matches!(state, AttemptState::RequiresAction { .. })
            {
                prop_assert!(result.is_err());
            }

            let Ok((next, effects)) = result else { continue };

            // A capture found while voiding keeps the order unless the
            // customer cancelled it.
            if matches!(event, AttemptEvent::FoundCaptured { .. }) {
                let cancelling = cancellation_claim(&state).is_some();
                prop_assert_eq!(matches!(next, AttemptState::Paid { .. }), !cancelling);
            }

            // 2. An ambiguous send always lands in Unknown.
            if event == AttemptEvent::SendAmbiguous {
                let unknown = matches!(next, AttemptState::Unknown { .. });
                prop_assert!(unknown, "ambiguous send left Unknown");
            }

            // 5. Refunds never exceed the captured amount, and invoice
            // settlements stay below what is due while pending.
            if let AttemptState::Paid { captured, .. } = &next {
                let refunded = next.refunded();
                prop_assert!(refunded.is_some_and(|r| r.minor() <= captured.minor()));
            }
            if let AttemptState::Pending { expected, .. } = &next {
                let settled = next.settled();
                prop_assert!(settled.is_some_and(|s| s.minor() < expected.amount.minor()));
            }

            // 7. Finalize at most once; compensation is identical per tx and kind.
            let found = matches!(event, AttemptEvent::FoundCaptured { .. });
            for effect in &effects {
                match effect {
                    AttemptEffect::FinalizeOrder => {
                        prop_assert!(!finalized, "finalized twice");
                        finalized = true;
                    }
                    AttemptEffect::StartCompensationRefund { provider_tx_id, .. }
                    | AttemptEffect::StartCompensationVoid { provider_tx_id } => {
                        let refund = matches!(effect, AttemptEffect::StartCompensationRefund { .. });
                        let first = compensations
                            .entry((provider_tx_id.clone(), refund, found))
                            .or_insert_with(|| effect.clone());
                        prop_assert_eq!(&*first, effect);
                    }
                    _ => {}
                }
            }
            state = next;
        }
    }

    #[test]
    fn operation_safety_invariants_hold(events in prop::collection::vec((0u8..9, any::<bool>()), 0..30)) {
        let mut state = OperationState::Queued;
        let mut dispatched = false;
        for (kind, succeeded) in events {
            let event = match kind {
                0 => OperationEvent::Dispatch,
                1 => OperationEvent::ProviderAccepted,
                2 => OperationEvent::ProviderSucceeded,
                3 => OperationEvent::ProviderFailed,
                4 => OperationEvent::TimeoutOrAmbiguous,
                5 => OperationEvent::ReconcileSucceeded,
                6 => OperationEvent::ReconcileFailed,
                7 => OperationEvent::NotSent,
                _ => OperationEvent::OperatorResolved { succeeded },
            };
            let result = transition_operation(&state, event);

            // 3. Only Queued accepts Dispatch, so an operation is sent once,
            // unless the transport proved the send never left.
            if event == OperationEvent::NotSent && result.is_ok() {
                dispatched = false;
            }
            if event == OperationEvent::Dispatch {
                if state == OperationState::Queued {
                    prop_assert!(!dispatched);
                    dispatched = true;
                } else {
                    prop_assert_eq!(&result, &Err(TransitionError::AlreadyDispatched));
                }
            }
            let Ok((next, _)) = result else { continue };

            // 2. A timeout or ambiguous send always lands in Unknown.
            if event == OperationEvent::TimeoutOrAmbiguous {
                prop_assert_eq!(next, OperationState::Unknown);
            }
            state = next;
        }
    }

    #[test]
    fn cancellation_never_over_settles(
        total in -100i64..10_000,
        events in prop::collection::vec(
            (any::<bool>(), 0u8..3, -100i64..12_000, 0u8..4),
            0..30,
        ),
    ) {
        let mut state = CancellationState::Recorded { obligations_total: Money::new(total, eur()) };
        let mut settled_marks = 0;
        // `amount_from`: 0 uses `raw`, 1 fills the remaining total exactly and
        // 2 replays the amount already counted under the id, if any.
        for (apply, amount_from, raw, key) in events {
            let operation_id = key_id("op", key);
            let counted = match &state {
                CancellationState::Applied { settled_obligations, .. }
                | CancellationState::Settled { settled_obligations, .. } => {
                    settled_obligations.get(&operation_id).copied()
                }
                _ => None,
            };
            let event = if apply {
                CancellationEvent::Apply
            } else {
                let amount = match (&state, amount_from, counted) {
                    (CancellationState::Applied { obligations_total, .. }, 1, _) => Money::new(
                        obligations_total.minor()
                            - state.obligations_settled().map_or(0, |m| m.minor()),
                        eur(),
                    ),
                    (_, 2, Some(counted)) => counted,
                    _ => Money::new(raw, eur()),
                };
                CancellationEvent::ObligationSucceeded { amount, operation_id: operation_id.clone() }
            };
            let result = transition_cancellation(&state, event.clone());

            // 8. A counted operation id never counts twice.
            if let (CancellationEvent::ObligationSucceeded { amount, .. }, Some(counted)) = (&event, counted) {
                if *amount == counted {
                    prop_assert_eq!(&result, &Ok((state.clone(), vec![])));
                } else {
                    prop_assert_eq!(&result, &Err(TransitionError::InvalidTransition));
                }
            }
            if operation_id.is_empty() && !apply {
                prop_assert_eq!(&result, &Err(TransitionError::InvalidTransition));
            }

            let Ok((next, effects)) = result else { continue };
            if let CancellationState::Applied { obligations_total, .. } = &next {
                let settled = next.obligations_settled();
                prop_assert!(settled.is_some_and(|s| s.minor() < obligations_total.minor()));
            }
            settled_marks += effects
                .iter()
                .filter(|e| **e == CancellationEffect::MarkCancellationSettled)
                .count();
            prop_assert!(settled_marks <= 1);
            state = next;
        }
    }
}
