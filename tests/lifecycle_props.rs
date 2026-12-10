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

/// Random inputs for one attempt event. A `kind` from 14 up picks one of the
/// events the current state accepts, so runs reach deep states such as a
/// claimed authorization. `exact` picks an amount that hits an equality guard
/// instead of `raw`; `perturb` above 4 breaks one evidence field.
#[derive(Debug, Clone)]
struct Seed {
    kind: u8,
    outcome: usize,
    tx: u8,
    raw: i64,
    exact: bool,
    perturb: u8,
    claim: usize,
    op: u8,
}

fn seed() -> impl Strategy<Value = Seed> {
    (
        0u8..28,
        0..OUTCOMES.len(),
        0u8..3,
        -100i64..12_000,
        any::<bool>(),
        0u8..9,
        0..CLAIMS.len(),
        0u8..2,
    )
        .prop_map(|(kind, outcome, tx, raw, exact, perturb, claim, op)| Seed {
            kind,
            outcome,
            tx,
            raw,
            exact,
            perturb,
            claim,
            op,
        })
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
        AttemptState::Pending {
            expected, settled, ..
        } => expected.amount.minor() - settled.minor(),
        AttemptState::Paid {
            captured, refunded, ..
        } => captured.minor() - refunded.minor(),
        other => expected_of(other).amount.minor(),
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
    let amount = Money::new(if s.exact { exact_amount(state) } else { s.raw }, eur());
    let operation_id = format!("op_{}", s.op);
    let kind = if s.kind < 14 {
        s.kind
    } else {
        let accepted = accepted_kinds(state);
        accepted[usize::from(s.kind - 14) % accepted.len()]
    };
    match kind {
        0 => AttemptEvent::RecordSettlement {
            amount,
            reference: "bank".into(),
        },
        1 => AttemptEvent::CancelInvoice {
            new_amount_due: Money::new(s.raw.min(9_000), eur()),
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
        10 => AttemptEvent::ExpiryFoundCaptured { captured: amount },
        11 => AttemptEvent::ClaimedOperationFailed { operation_id },
        12 => AttemptEvent::RecordRefund { amount },
        _ => AttemptEvent::VerifiedLatePayment(evidence(state, s)),
    }
}

/// Event kinds that the table allows from `state`.
fn accepted_kinds(state: &AttemptState) -> &'static [u8] {
    match state {
        AttemptState::Pending {
            mode: AttemptMode::Invoice,
            ..
        } => &[0, 1],
        AttemptState::Pending { .. }
        | AttemptState::RequiresAction { .. }
        | AttemptState::Unknown { .. } => &[2, 3, 4, 5, 6],
        AttemptState::Authorized { .. } => &[2, 7, 8, 9, 10, 11],
        AttemptState::Paid { .. } => &[2, 12],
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
        let mut compensations: HashMap<(String, bool), AttemptEffect> = HashMap::new();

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

            let Ok((next, effects)) = result else { continue };

            // 2. An ambiguous send always lands in Unknown.
            if event == AttemptEvent::SendAmbiguous {
                let unknown = matches!(next, AttemptState::Unknown { .. });
                prop_assert!(unknown, "ambiguous send left Unknown");
            }

            // 5. Refunds never exceed the captured amount.
            if let AttemptState::Paid { captured, refunded, .. } = &next {
                prop_assert!(!refunded.is_negative());
                prop_assert!(refunded.minor() <= captured.minor());
            }

            // 7. Finalize at most once; compensation is identical per tx and kind.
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
                            .entry((provider_tx_id.clone(), refund))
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
    fn operation_safety_invariants_hold(events in prop::collection::vec((0u8..8, any::<bool>()), 0..30)) {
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
                _ => OperationEvent::OperatorResolved { succeeded },
            };
            let result = transition_operation(&state, event);

            // 3. Only Queued accepts Dispatch, so an operation is sent once.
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
        events in prop::collection::vec((any::<bool>(), any::<bool>(), -100i64..12_000), 0..30),
    ) {
        let mut state = CancellationState::Recorded { obligations_total: Money::new(total, eur()) };
        let mut settled_marks = 0;
        for (apply, exact, raw) in events {
            let event = if apply {
                CancellationEvent::Apply
            } else {
                let minor = match (&state, exact) {
                    (CancellationState::Applied { obligations_total, obligations_settled }, true) => {
                        obligations_total.minor() - obligations_settled.minor()
                    }
                    _ => raw,
                };
                CancellationEvent::ObligationSucceeded { amount: Money::new(minor, eur()) }
            };
            let Ok((next, effects)) = transition_cancellation(&state, event) else { continue };
            if let CancellationState::Applied { obligations_total, obligations_settled } = &next {
                prop_assert!(!obligations_settled.is_negative());
                prop_assert!(obligations_settled.minor() < obligations_total.minor());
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
