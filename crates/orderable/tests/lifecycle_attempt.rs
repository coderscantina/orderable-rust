use std::collections::BTreeMap;

use orderable::lifecycle::{
    AttemptClaim, AttemptEffect as Fx, AttemptEvent as E, AttemptMode, AttemptState as S,
    ClaimKind, ExpectedPayment, ProviderOutcome, TransitionError, VerifiedEvidence,
    transition_attempt,
};
use orderable::{Currency, Money};

const PROVIDER_MODES: [AttemptMode; 2] = [AttemptMode::Immediate, AttemptMode::Authorize];

fn eur() -> Currency {
    Currency::new("EUR", 2).unwrap()
}

fn m(minor: i64) -> Money {
    Money::new(minor, eur())
}

fn expected(minor: i64) -> ExpectedPayment {
    ExpectedPayment {
        amount: m(minor),
        account: "acct_1".into(),
        reference: "order-17".into(),
    }
}

fn evidence(outcome: ProviderOutcome, tx: &str) -> VerifiedEvidence {
    VerifiedEvidence {
        amount: m(10_000),
        account: "acct_1".into(),
        reference: "order-17".into(),
        provider_tx_id: tx.into(),
        outcome,
    }
}

fn keyed(entries: &[(&str, i64)]) -> BTreeMap<String, Money> {
    entries
        .iter()
        .map(|&(id, minor)| (id.to_owned(), m(minor)))
        .collect()
}

fn pending(mode: AttemptMode) -> S {
    S::Pending {
        mode,
        expected: expected(10_000),
        settlements: keyed(&[]),
    }
}

fn invoice(settlements: &[(&str, i64)]) -> S {
    S::Pending {
        mode: AttemptMode::Invoice,
        expected: expected(10_000),
        settlements: keyed(settlements),
    }
}

fn settle(minor: i64, reference: &str) -> E {
    E::RecordSettlement {
        amount: m(minor),
        reference: reference.into(),
    }
}

fn refund(minor: i64, operation_id: &str) -> E {
    E::RecordRefund {
        amount: m(minor),
        operation_id: operation_id.into(),
    }
}

fn cancel_invoice(due: i64) -> E {
    E::CancelInvoice {
        new_amount_due: m(due),
        refund_id: "manual-1".into(),
    }
}

fn authorized(claim: Option<(&str, ClaimKind)>) -> S {
    S::Authorized {
        expected: expected(10_000),
        provider_tx_id: "tx_1".into(),
        claim: claim.map(|(operation_id, kind)| AttemptClaim {
            operation_id: operation_id.into(),
            kind,
        }),
    }
}

fn paid(mode: AttemptMode, captured: i64, refunds: &[(&str, i64)], tx: Option<&str>) -> S {
    S::Paid {
        mode,
        expected: expected(10_000),
        captured: m(captured),
        settlements: keyed(&[]),
        refunds: keyed(refunds),
        provider_tx_id: tx.map(Into::into),
    }
}

/// An invoice paid in full by two settlements.
fn paid_invoice() -> S {
    S::Paid {
        mode: AttemptMode::Invoice,
        expected: expected(10_000),
        captured: m(10_000),
        settlements: keyed(&[("bank-0", 6_000), ("bank-1", 4_000)]),
        refunds: keyed(&[]),
        provider_tx_id: None,
    }
}

/// The three provider-mode states the outcome rows start from.
fn open_states(mode: AttemptMode) -> [S; 3] {
    [
        pending(mode),
        S::RequiresAction {
            mode,
            expected: expected(10_000),
        },
        S::Unknown {
            mode,
            expected: expected(10_000),
        },
    ]
}

fn step(state: &S, event: E) -> (S, Vec<Fx>) {
    transition_attempt(state, event).unwrap()
}

#[test]
fn start_free_is_paid_and_finalizes() {
    let (state, effects) = S::start(AttemptMode::Free, expected(0)).unwrap();
    assert_eq!(
        state,
        S::Paid {
            mode: AttemptMode::Free,
            expected: expected(0),
            captured: m(0),
            settlements: keyed(&[]),
            refunds: keyed(&[]),
            provider_tx_id: None,
        }
    );
    assert_eq!(effects, vec![Fx::FinalizeOrder]);
}

#[test]
fn start_invoice_creates_unpaid_order() {
    let (state, effects) = S::start(AttemptMode::Invoice, expected(10_000)).unwrap();
    assert_eq!(state, invoice(&[]));
    assert_eq!(effects, vec![Fx::CreateUnpaidOrder]);
}

#[test]
fn start_provider_modes_start_provider_operation() {
    for mode in PROVIDER_MODES {
        let (state, effects) = S::start(mode, expected(10_000)).unwrap();
        assert_eq!(state, pending(mode));
        assert_eq!(effects, vec![Fx::StartProviderOperation]);
    }
}

#[test]
fn start_rejects_amounts_that_do_not_fit_the_mode() {
    let cases = [
        (AttemptMode::Free, 1),
        (AttemptMode::Free, -1),
        (AttemptMode::Invoice, 0),
        (AttemptMode::Immediate, 0),
        (AttemptMode::Authorize, -5),
    ];
    for (mode, minor) in cases {
        assert_eq!(
            S::start(mode, expected(minor)),
            Err(TransitionError::InvalidTransition),
            "{mode:?} {minor}"
        );
    }
}

#[test]
fn partial_invoice_settlement_stays_pending() {
    assert_eq!(
        step(&invoice(&[("bank-0", 1_000)]), settle(4_000, "bank-1")),
        (invoice(&[("bank-0", 1_000), ("bank-1", 4_000)]), vec![])
    );
}

#[test]
fn full_invoice_settlement_marks_paid() {
    assert_eq!(
        step(&invoice(&[("bank-0", 6_000)]), settle(4_000, "bank-1")),
        (paid_invoice(), vec![Fx::MarkOrderPaid])
    );
}

#[test]
fn settlement_replayed_after_full_payment_is_a_no_op() {
    let state = paid_invoice();
    assert_eq!(
        step(&state, settle(4_000, "bank-1")),
        (state.clone(), vec![])
    );
    for event in [
        settle(3_000, "bank-1"),
        settle(4_000, "bank-2"),
        settle(4_000, ""),
    ] {
        assert_eq!(
            transition_attempt(&state, event),
            Err(TransitionError::InvalidTransition)
        );
    }
    assert_eq!(state.settled(), Some(m(10_000)));
}

#[test]
fn invoice_over_settlement_is_refused() {
    assert_eq!(
        transition_attempt(&invoice(&[("bank-0", 6_000)]), settle(4_001, "bank-1")),
        Err(TransitionError::OverSettlement)
    );
}

#[test]
fn invoice_settlement_needs_a_positive_amount_in_the_same_currency() {
    let usd = Money::new(100, Currency::new("USD", 2).unwrap());
    for amount in [m(0), m(-100), usd] {
        let event = E::RecordSettlement {
            amount,
            reference: "bank-1".into(),
        };
        assert_eq!(
            transition_attempt(&invoice(&[]), event),
            Err(TransitionError::InvalidTransition)
        );
    }
}

#[test]
fn replayed_settlement_is_counted_once() {
    let state = invoice(&[("bank-1", 4_000)]);
    assert_eq!(
        step(&state, settle(4_000, "bank-1")),
        (state.clone(), vec![])
    );
    for event in [settle(3_000, "bank-1"), settle(4_000, "")] {
        assert_eq!(
            transition_attempt(&state, event),
            Err(TransitionError::InvalidTransition)
        );
    }
    assert_eq!(state.settled(), Some(m(4_000)));
}

#[test]
fn corrupt_stored_amounts_are_refused() {
    let invoice = invoice(&[("bank-0", -500)]);
    assert_eq!(invoice.settled(), None);
    assert_eq!(
        transition_attempt(&invoice, settle(1_000, "bank-1")),
        Err(TransitionError::InvalidTransition)
    );
    let paid = paid(
        AttemptMode::Immediate,
        10_000,
        &[("refund-0", -1_000)],
        Some("tx_1"),
    );
    assert_eq!(paid.refunded(), None);
    assert_eq!(
        transition_attempt(&paid, refund(1_000, "refund-1")),
        Err(TransitionError::InvalidTransition)
    );
}

#[test]
fn full_invoice_cancel_refunds_what_was_settled() {
    let cancelled = S::Cancelled {
        mode: AttemptMode::Invoice,
        expected: expected(10_000),
    };
    assert_eq!(
        step(&invoice(&[]), cancel_invoice(0)),
        (cancelled.clone(), vec![])
    );
    assert_eq!(
        step(&invoice(&[("bank-0", 3_000)]), cancel_invoice(0)),
        (
            cancelled,
            vec![Fx::RecordManualRefund {
                amount: m(3_000),
                refund_id: "manual-1".into()
            }]
        )
    );
}

#[test]
fn partial_invoice_cancel_covered_by_settlements_marks_paid() {
    let paid_at = |settled: i64, refunds: &[(&str, i64)]| S::Paid {
        mode: AttemptMode::Invoice,
        expected: expected(6_000),
        captured: m(settled),
        settlements: keyed(&[("bank-0", settled)]),
        refunds: keyed(refunds),
        provider_tx_id: None,
    };
    assert_eq!(
        step(&invoice(&[("bank-0", 6_000)]), cancel_invoice(6_000)),
        (paid_at(6_000, &[]), vec![Fx::MarkOrderPaid])
    );
    let (paid, effects) = step(&invoice(&[("bank-0", 8_000)]), cancel_invoice(6_000));
    assert_eq!(
        (&paid, effects),
        (
            &paid_at(8_000, &[("manual-1", 2_000)]),
            vec![
                Fx::MarkOrderPaid,
                Fx::RecordManualRefund {
                    amount: m(2_000),
                    refund_id: "manual-1".into()
                }
            ]
        )
    );
    // Reporting the manual refund later is a replay of the same id.
    assert_eq!(
        step(&paid, refund(2_000, "manual-1")),
        (paid.clone(), vec![])
    );
}

#[test]
fn partial_invoice_cancel_not_yet_covered_lowers_the_amount_due() {
    let next = S::Pending {
        mode: AttemptMode::Invoice,
        expected: expected(6_000),
        settlements: keyed(&[("bank-0", 2_000)]),
    };
    assert_eq!(
        step(&invoice(&[("bank-0", 2_000)]), cancel_invoice(6_000)),
        (next, vec![])
    );
}

#[test]
fn invoice_cancel_rejects_amounts_outside_zero_to_expected_and_empty_ids() {
    let empty_id = E::CancelInvoice {
        new_amount_due: m(0),
        refund_id: String::new(),
    };
    for event in [
        cancel_invoice(-1),
        cancel_invoice(10_000),
        cancel_invoice(12_000),
        empty_id,
    ] {
        assert_eq!(
            transition_attempt(&invoice(&[]), event.clone()),
            Err(TransitionError::InvalidTransition),
            "{event:?}"
        );
    }
}

#[test]
fn repricing_an_invoice_sets_the_amount_due_and_keeps_settlements() {
    let reprice = |amount: i64| E::RepriceInvoice { amount: m(amount) };
    let open_at = |amount: i64| S::Pending {
        mode: AttemptMode::Invoice,
        expected: expected(amount),
        settlements: keyed(&[("bank-0", 6_000)]),
    };
    let settled = invoice(&[("bank-0", 6_000)]);
    // Higher, or lower but above what is settled: still open.
    for amount in [12_000, 10_000, 6_001] {
        assert_eq!(step(&settled, reprice(amount)), (open_at(amount), vec![]));
    }
    // At or below what is settled: paid with everything settled captured,
    // and nothing counted as refunded yet.
    for amount in [6_000, 4_000] {
        let paid = S::Paid {
            mode: AttemptMode::Invoice,
            expected: expected(amount),
            captured: m(6_000),
            settlements: keyed(&[("bank-0", 6_000)]),
            refunds: keyed(&[]),
            provider_tx_id: None,
        };
        assert_eq!(
            step(&settled, reprice(amount)),
            (paid, vec![Fx::MarkOrderPaid])
        );
    }

    let usd = E::RepriceInvoice {
        amount: Money::new(4_000, Currency::new("USD", 2).unwrap()),
    };
    for event in [reprice(0), reprice(-1), usd] {
        assert_eq!(
            transition_attempt(&settled, event),
            Err(TransitionError::InvalidTransition)
        );
    }
    for state in [pending(AttemptMode::Immediate), paid_invoice()] {
        assert_eq!(
            transition_attempt(&state, reprice(4_000)),
            Err(TransitionError::InvalidTransition)
        );
    }
}

#[test]
fn verified_outcome_maps_each_provider_outcome() {
    for mode in PROVIDER_MODES {
        for state in open_states(mode) {
            let outcome = |o| step(&state, E::VerifiedOutcome(evidence(o, "tx_1")));
            assert_eq!(outcome(ProviderOutcome::Pending), (pending(mode), vec![]));
            assert_eq!(
                outcome(ProviderOutcome::RequiresAction),
                (
                    S::RequiresAction {
                        mode,
                        expected: expected(10_000)
                    },
                    vec![]
                )
            );
            assert_eq!(
                outcome(ProviderOutcome::Paid),
                (
                    paid(mode, 10_000, &[], Some("tx_1")),
                    vec![Fx::FinalizeOrder]
                )
            );
            assert_eq!(
                outcome(ProviderOutcome::Failed),
                (
                    S::Failed {
                        mode,
                        expected: expected(10_000)
                    },
                    vec![Fx::ReleaseAttempt]
                )
            );
            assert_eq!(
                outcome(ProviderOutcome::Cancelled),
                (
                    S::Cancelled {
                        mode,
                        expected: expected(10_000)
                    },
                    vec![Fx::ReleaseAttempt]
                )
            );
        }
    }
}

#[test]
fn verified_authorization_creates_provisional_order_in_authorize_mode() {
    for state in open_states(AttemptMode::Authorize) {
        assert_eq!(
            step(
                &state,
                E::VerifiedOutcome(evidence(ProviderOutcome::Authorized, "tx_1"))
            ),
            (authorized(None), vec![Fx::CreateProvisionalOrder])
        );
    }
}

#[test]
fn verified_authorization_is_invalid_in_immediate_mode() {
    for state in open_states(AttemptMode::Immediate) {
        assert_eq!(
            transition_attempt(
                &state,
                E::VerifiedOutcome(evidence(ProviderOutcome::Authorized, "tx_1"))
            ),
            Err(TransitionError::InvalidTransition)
        );
    }
}

#[test]
fn outcome_without_resources_cancels_and_compensates() {
    for mode in PROVIDER_MODES {
        for state in open_states(mode) {
            let cancelled = S::Cancelled {
                mode,
                expected: expected(10_000),
            };
            assert_eq!(
                step(
                    &state,
                    E::VerifiedOutcomeWithoutResources(evidence(ProviderOutcome::Paid, "tx_1"))
                ),
                (
                    cancelled.clone(),
                    vec![Fx::StartCompensationRefund {
                        amount: m(10_000),
                        provider_tx_id: "tx_1".into()
                    }]
                )
            );
            assert_eq!(
                step(
                    &state,
                    E::VerifiedOutcomeWithoutResources(evidence(
                        ProviderOutcome::Authorized,
                        "tx_1"
                    ))
                ),
                (
                    cancelled,
                    vec![Fx::StartCompensationVoid {
                        provider_tx_id: "tx_1".into()
                    }]
                )
            );
            assert_eq!(
                transition_attempt(
                    &state,
                    E::VerifiedOutcomeWithoutResources(evidence(ProviderOutcome::Failed, "tx_1"))
                ),
                Err(TransitionError::InvalidTransition)
            );
        }
    }
}

#[test]
fn confirm_approval_moves_to_pending_and_starts_confirm_operation_once() {
    let state = S::RequiresAction {
        mode: AttemptMode::Immediate,
        expected: expected(10_000),
    };
    let approve = |state: &S, reference: &str| {
        transition_attempt(
            state,
            E::ConfirmApproval {
                reference: reference.into(),
            },
        )
    };
    let next = pending(AttemptMode::Immediate);
    assert_eq!(
        approve(&state, "order-17"),
        Ok((next.clone(), vec![Fx::StartConfirmOperation]))
    );
    assert_eq!(
        approve(&next, "order-17"),
        Err(TransitionError::InvalidTransition)
    );
    assert_eq!(
        approve(&state, "order-18"),
        Err(TransitionError::EvidenceMismatch)
    );
}

#[test]
fn ambiguous_send_becomes_unknown_and_schedules_reconciliation() {
    for mode in PROVIDER_MODES {
        let unknown = S::Unknown {
            mode,
            expected: expected(10_000),
        };
        for state in &open_states(mode)[..2] {
            assert_eq!(
                step(state, E::SendAmbiguous),
                (unknown.clone(), vec![Fx::ScheduleReconciliation])
            );
        }
    }
}

#[test]
fn verified_cancel_releases_the_attempt() {
    for mode in PROVIDER_MODES {
        for state in open_states(mode) {
            assert_eq!(
                step(&state, E::VerifiedCancel),
                (
                    S::Cancelled {
                        mode,
                        expected: expected(10_000)
                    },
                    vec![Fx::ReleaseAttempt]
                )
            );
        }
    }
}

#[test]
fn duplicate_authorization_on_authorized_is_a_no_op() {
    let state = authorized(None);
    assert_eq!(
        step(
            &state,
            E::VerifiedOutcome(evidence(ProviderOutcome::Authorized, "tx_1"))
        ),
        (state, vec![])
    );
}

#[test]
fn second_charge_on_authorized_or_paid_is_compensated() {
    for state in [
        authorized(None),
        paid(AttemptMode::Immediate, 10_000, &[], Some("tx_1")),
    ] {
        assert_eq!(
            step(
                &state,
                E::VerifiedOutcome(evidence(ProviderOutcome::Paid, "tx_2"))
            ),
            (
                state.clone(),
                vec![Fx::StartCompensationRefund {
                    amount: m(10_000),
                    provider_tx_id: "tx_2".into()
                }]
            )
        );
        assert_eq!(
            step(
                &state,
                E::VerifiedOutcome(evidence(ProviderOutcome::Authorized, "tx_2"))
            ),
            (
                state.clone(),
                vec![Fx::StartCompensationVoid {
                    provider_tx_id: "tx_2".into()
                }]
            )
        );
    }
}

#[test]
fn duplicate_delivery_on_paid_is_a_no_op() {
    let state = paid(AttemptMode::Authorize, 6_000, &[], Some("tx_1"));
    for outcome in [ProviderOutcome::Paid, ProviderOutcome::Authorized] {
        assert_eq!(
            step(&state, E::VerifiedOutcome(evidence(outcome, "tx_1"))),
            (state.clone(), vec![])
        );
    }
}

#[test]
fn acquire_claim_on_unclaimed_authorization() {
    let event = E::AcquireClaim {
        operation_id: "op_1".into(),
        kind: ClaimKind::Capture,
    };
    assert_eq!(
        step(&authorized(None), event.clone()),
        (authorized(Some(("op_1", ClaimKind::Capture))), vec![])
    );
    assert_eq!(
        transition_attempt(&authorized(Some(("op_0", ClaimKind::Void))), event),
        Err(TransitionError::ClaimConflict)
    );
}

#[test]
fn claimed_capture_finalizes_with_the_captured_amount() {
    let state = authorized(Some(("op_1", ClaimKind::Capture)));
    let capture = |operation_id: &str, captured: i64| {
        transition_attempt(
            &state,
            E::CaptureSucceeded {
                operation_id: operation_id.into(),
                captured: m(captured),
            },
        )
    };
    assert_eq!(
        capture("op_1", 6_000),
        Ok((
            paid(AttemptMode::Authorize, 6_000, &[], Some("tx_1")),
            vec![Fx::FinalizeOrder]
        ))
    );
    assert_eq!(capture("op_2", 6_000), Err(TransitionError::ClaimConflict));
    assert_eq!(capture("op_1", 0), Err(TransitionError::InvalidTransition));
    assert_eq!(
        capture("op_1", 10_001),
        Err(TransitionError::OverSettlement)
    );
    assert_eq!(
        transition_attempt(
            &authorized(Some(("op_1", ClaimKind::Void))),
            E::CaptureSucceeded {
                operation_id: "op_1".into(),
                captured: m(6_000)
            }
        ),
        Err(TransitionError::ClaimConflict)
    );
}

#[test]
fn claimed_void_cancels_and_unwinds_unless_it_was_a_cancellation() {
    let cancelled = S::Cancelled {
        mode: AttemptMode::Authorize,
        expected: expected(10_000),
    };
    let void = E::VoidSucceeded {
        operation_id: "op_1".into(),
    };
    for kind in [ClaimKind::Void, ClaimKind::Expiry] {
        assert_eq!(
            step(&authorized(Some(("op_1", kind))), void.clone()),
            (cancelled.clone(), vec![Fx::UnwindProvisionalOrder])
        );
    }
    assert_eq!(
        step(
            &authorized(Some(("op_1", ClaimKind::Cancellation))),
            void.clone()
        ),
        (cancelled, vec![])
    );
    assert_eq!(
        transition_attempt(&authorized(Some(("op_1", ClaimKind::Capture))), void),
        Err(TransitionError::ClaimConflict)
    );
}

#[test]
fn void_or_expiry_that_finds_a_capture_finalizes() {
    for kind in [ClaimKind::Void, ClaimKind::Expiry] {
        let state = authorized(Some(("op_1", kind)));
        let found = |captured| {
            transition_attempt(
                &state,
                E::FoundCaptured {
                    captured: m(captured),
                },
            )
        };
        assert_eq!(
            found(8_000),
            Ok((
                paid(AttemptMode::Authorize, 8_000, &[], Some("tx_1")),
                vec![Fx::FinalizeOrder]
            ))
        );
        assert_eq!(found(0), Err(TransitionError::InvalidTransition));
        assert_eq!(found(10_001), Err(TransitionError::OverSettlement));
    }
}

#[test]
fn cancellation_that_finds_a_capture_cancels_and_refunds_it() {
    let state = authorized(Some(("op_1", ClaimKind::Cancellation)));
    let found = |captured| {
        transition_attempt(
            &state,
            E::FoundCaptured {
                captured: m(captured),
            },
        )
    };
    assert_eq!(
        found(8_000),
        Ok((
            S::Cancelled {
                mode: AttemptMode::Authorize,
                expected: expected(10_000),
            },
            vec![Fx::StartCompensationRefund {
                amount: m(8_000),
                provider_tx_id: "tx_1".into()
            }]
        ))
    );
    assert_eq!(found(0), Err(TransitionError::InvalidTransition));
    assert_eq!(found(10_001), Err(TransitionError::OverSettlement));
}

#[test]
fn found_capture_needs_a_void_expiry_or_cancellation_claim() {
    let event = E::FoundCaptured { captured: m(8_000) };
    for claim in [None, Some(("op_1", ClaimKind::Capture))] {
        assert_eq!(
            transition_attempt(&authorized(claim), event.clone()),
            Err(TransitionError::ClaimConflict)
        );
    }
}

#[test]
fn failed_claimed_operation_releases_all_but_cancellation_claims() {
    let failed = E::ClaimedOperationFailed {
        operation_id: "op_1".into(),
    };
    for kind in [ClaimKind::Capture, ClaimKind::Void, ClaimKind::Expiry] {
        assert_eq!(
            step(&authorized(Some(("op_1", kind))), failed.clone()),
            (authorized(None), vec![])
        );
    }
    let held = authorized(Some(("op_1", ClaimKind::Cancellation)));
    assert_eq!(step(&held, failed), (held.clone(), vec![]));
    assert_eq!(
        transition_attempt(
            &held,
            E::ClaimedOperationFailed {
                operation_id: "op_2".into()
            }
        ),
        Err(TransitionError::ClaimConflict)
    );
}

#[test]
fn refund_on_paid_tracks_refunds_up_to_captured() {
    let state = paid(
        AttemptMode::Immediate,
        10_000,
        &[("refund-0", 4_000)],
        Some("tx_1"),
    );
    let apply = |event| transition_attempt(&state, event);
    assert_eq!(
        apply(refund(6_000, "refund-1")),
        Ok((
            paid(
                AttemptMode::Immediate,
                10_000,
                &[("refund-0", 4_000), ("refund-1", 6_000)],
                Some("tx_1")
            ),
            vec![]
        ))
    );
    assert_eq!(
        apply(refund(6_001, "refund-1")),
        Err(TransitionError::OverSettlement)
    );
    assert_eq!(
        apply(refund(0, "refund-1")),
        Err(TransitionError::InvalidTransition)
    );
}

#[test]
fn replayed_refund_is_counted_once() {
    let state = paid(
        AttemptMode::Immediate,
        10_000,
        &[("refund-0", 4_000)],
        Some("tx_1"),
    );
    assert_eq!(
        step(&state, refund(4_000, "refund-0")),
        (state.clone(), vec![])
    );
    for event in [refund(3_000, "refund-0"), refund(1_000, "")] {
        assert_eq!(
            transition_attempt(&state, event),
            Err(TransitionError::InvalidTransition)
        );
    }
    assert_eq!(state.refunded(), Some(m(4_000)));
}

#[test]
fn late_payment_on_failed_or_cancelled_is_compensated_without_transition() {
    for state in [
        S::Failed {
            mode: AttemptMode::Immediate,
            expected: expected(10_000),
        },
        S::Cancelled {
            mode: AttemptMode::Authorize,
            expected: expected(10_000),
        },
    ] {
        assert_eq!(
            step(
                &state,
                E::VerifiedLatePayment(evidence(ProviderOutcome::Paid, "tx_9"))
            ),
            (
                state.clone(),
                vec![Fx::StartCompensationRefund {
                    amount: m(10_000),
                    provider_tx_id: "tx_9".into()
                }]
            )
        );
        assert_eq!(
            step(
                &state,
                E::VerifiedLatePayment(evidence(ProviderOutcome::Authorized, "tx_9"))
            ),
            (
                state.clone(),
                vec![Fx::StartCompensationVoid {
                    provider_tx_id: "tx_9".into()
                }]
            )
        );
    }
}

#[test]
fn mismatched_evidence_is_refused_in_every_state() {
    let usd = Currency::new("USD", 2).unwrap();
    let mismatches = [
        VerifiedEvidence {
            amount: m(9_999),
            ..evidence(ProviderOutcome::Paid, "tx_1")
        },
        VerifiedEvidence {
            amount: Money::new(10_000, usd),
            ..evidence(ProviderOutcome::Paid, "tx_1")
        },
        VerifiedEvidence {
            account: "acct_2".into(),
            ..evidence(ProviderOutcome::Paid, "tx_1")
        },
        VerifiedEvidence {
            reference: "order-18".into(),
            ..evidence(ProviderOutcome::Paid, "tx_1")
        },
    ];
    let states = [
        pending(AttemptMode::Immediate),
        authorized(None),
        paid(AttemptMode::Immediate, 10_000, &[], Some("tx_1")),
        S::Cancelled {
            mode: AttemptMode::Immediate,
            expected: expected(10_000),
        },
    ];
    for state in &states {
        for bad in &mismatches {
            for event in [
                E::VerifiedOutcome(bad.clone()),
                E::VerifiedOutcomeWithoutResources(bad.clone()),
                E::VerifiedLatePayment(bad.clone()),
            ] {
                assert_eq!(
                    transition_attempt(state, event),
                    Err(TransitionError::EvidenceMismatch)
                );
            }
        }
    }
}

#[test]
fn representative_illegal_transitions_are_refused() {
    let invalid = [
        (
            invoice(&[]),
            E::VerifiedOutcome(evidence(ProviderOutcome::Paid, "tx_1")),
        ),
        (invoice(&[]), E::SendAmbiguous),
        (pending(AttemptMode::Immediate), settle(1, "bank-1")),
        (
            pending(AttemptMode::Authorize),
            E::FoundCaptured { captured: m(1) },
        ),
        (
            S::Unknown {
                mode: AttemptMode::Immediate,
                expected: expected(10_000),
            },
            E::SendAmbiguous,
        ),
        (pending(AttemptMode::Immediate), refund(1, "refund-1")),
        (
            authorized(None),
            E::VerifiedOutcome(evidence(ProviderOutcome::Paid, "tx_1")),
        ),
        (
            paid(AttemptMode::Immediate, 10_000, &[], Some("tx_1")),
            E::VerifiedCancel,
        ),
        (
            S::Cancelled {
                mode: AttemptMode::Immediate,
                expected: expected(10_000),
            },
            E::VerifiedOutcome(evidence(ProviderOutcome::Paid, "tx_1")),
        ),
        (
            S::Failed {
                mode: AttemptMode::Immediate,
                expected: expected(10_000),
            },
            E::VerifiedLatePayment(evidence(ProviderOutcome::Failed, "tx_1")),
        ),
    ];
    for (state, event) in invalid {
        assert_eq!(
            transition_attempt(&state, event.clone()),
            Err(TransitionError::InvalidTransition),
            "{state:?} {event:?}"
        );
    }
}

#[cfg(feature = "serde")]
#[test]
fn serde_uses_snake_case_tags_and_integer_minor_units() {
    let state = paid(
        AttemptMode::Immediate,
        10_000,
        &[("refund-1", 2_500)],
        Some("tx_1"),
    );
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "type": "paid",
            "mode": "immediate",
            "expected": {
                "amount": {"minor": 10_000, "currency": {"code": "EUR", "exponent": 2}},
                "account": "acct_1",
                "reference": "order-17",
            },
            "captured": {"minor": 10_000, "currency": {"code": "EUR", "exponent": 2}},
            "settlements": {},
            "refunds": {
                "refund-1": {"minor": 2_500, "currency": {"code": "EUR", "exponent": 2}},
            },
            "provider_tx_id": "tx_1",
        })
    );
    assert_eq!(serde_json::from_value::<S>(json).unwrap(), state);

    let event = E::VerifiedOutcome(evidence(ProviderOutcome::RequiresAction, "tx_1"));
    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "verified_outcome");
    assert_eq!(json["outcome"], "requires_action");
    assert_eq!(serde_json::from_value::<E>(json).unwrap(), event);

    let effect = Fx::StartCompensationVoid {
        provider_tx_id: "tx_2".into(),
    };
    let json = serde_json::to_string(&effect).unwrap();
    assert_eq!(
        json,
        r#"{"type":"start_compensation_void","provider_tx_id":"tx_2"}"#
    );
    assert_eq!(serde_json::from_str::<Fx>(&json).unwrap(), effect);

    let claimed = authorized(Some(("op_1", ClaimKind::Cancellation)));
    let json = serde_json::to_value(&claimed).unwrap();
    assert_eq!(json["claim"]["kind"], "cancellation");
    assert_eq!(serde_json::from_value::<S>(json).unwrap(), claimed);
}

#[cfg(feature = "serde")]
#[test]
fn serde_requires_optional_state_keys() {
    let paid =
        serde_json::to_value(paid(AttemptMode::Immediate, 10_000, &[], Some("tx_1"))).unwrap();
    for key in ["provider_tx_id", "settlements", "refunds"] {
        let mut lost = paid.clone();
        lost.as_object_mut().unwrap().remove(key);
        assert!(serde_json::from_value::<S>(lost).is_err(), "{key}");
    }

    let mut claimed = serde_json::to_value(authorized(None)).unwrap();
    assert_eq!(claimed["claim"], serde_json::Value::Null);
    assert_eq!(
        serde_json::from_value::<S>(claimed.clone()).unwrap(),
        authorized(None)
    );
    claimed.as_object_mut().unwrap().remove("claim");
    assert!(serde_json::from_value::<S>(claimed).is_err());
}
