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

fn pending(mode: AttemptMode) -> S {
    S::Pending {
        mode,
        expected: expected(10_000),
        settled: m(0),
    }
}

fn invoice(settled: i64) -> S {
    S::Pending {
        mode: AttemptMode::Invoice,
        expected: expected(10_000),
        settled: m(settled),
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

fn paid(mode: AttemptMode, captured: i64, refunded: i64, tx: Option<&str>) -> S {
    S::Paid {
        mode,
        expected: expected(10_000),
        captured: m(captured),
        refunded: m(refunded),
        provider_tx_id: tx.map(Into::into),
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
            refunded: m(0),
            provider_tx_id: None,
        }
    );
    assert_eq!(effects, vec![Fx::FinalizeOrder]);
}

#[test]
fn start_invoice_creates_unpaid_order() {
    let (state, effects) = S::start(AttemptMode::Invoice, expected(10_000)).unwrap();
    assert_eq!(state, invoice(0));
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
    let event = E::RecordSettlement {
        amount: m(4_000),
        reference: "bank-1".into(),
    };
    assert_eq!(step(&invoice(1_000), event), (invoice(5_000), vec![]));
}

#[test]
fn full_invoice_settlement_marks_paid() {
    let event = E::RecordSettlement {
        amount: m(4_000),
        reference: "bank-1".into(),
    };
    assert_eq!(
        step(&invoice(6_000), event),
        (
            paid(AttemptMode::Invoice, 10_000, 0, None),
            vec![Fx::MarkOrderPaid]
        )
    );
}

#[test]
fn invoice_over_settlement_is_refused() {
    let event = E::RecordSettlement {
        amount: m(4_001),
        reference: "bank-1".into(),
    };
    assert_eq!(
        transition_attempt(&invoice(6_000), event),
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
            transition_attempt(&invoice(0), event),
            Err(TransitionError::InvalidTransition)
        );
    }
}

#[test]
fn negative_stored_running_totals_are_refused() {
    let settle = E::RecordSettlement {
        amount: m(1_000),
        reference: "bank-1".into(),
    };
    assert_eq!(
        transition_attempt(&invoice(-500), settle),
        Err(TransitionError::InvalidTransition)
    );
    let refund = E::RecordRefund { amount: m(1_000) };
    assert_eq!(
        transition_attempt(
            &paid(AttemptMode::Immediate, 10_000, -1_000, Some("tx_1")),
            refund
        ),
        Err(TransitionError::InvalidTransition)
    );
}

#[test]
fn full_invoice_cancel_refunds_what_was_settled() {
    let event = E::CancelInvoice {
        new_amount_due: m(0),
    };
    let cancelled = S::Cancelled {
        mode: AttemptMode::Invoice,
        expected: expected(10_000),
    };
    assert_eq!(
        step(&invoice(0), event.clone()),
        (cancelled.clone(), vec![])
    );
    assert_eq!(
        step(&invoice(3_000), event),
        (cancelled, vec![Fx::RecordManualRefund { amount: m(3_000) }])
    );
}

#[test]
fn partial_invoice_cancel_covered_by_settlements_marks_paid() {
    let event = E::CancelInvoice {
        new_amount_due: m(6_000),
    };
    let paid_at = |settled: i64| S::Paid {
        mode: AttemptMode::Invoice,
        expected: expected(6_000),
        captured: m(settled),
        refunded: m(settled - 6_000),
        provider_tx_id: None,
    };
    assert_eq!(
        step(&invoice(6_000), event.clone()),
        (paid_at(6_000), vec![Fx::MarkOrderPaid])
    );
    assert_eq!(
        step(&invoice(8_000), event),
        (
            paid_at(8_000),
            vec![
                Fx::MarkOrderPaid,
                Fx::RecordManualRefund { amount: m(2_000) }
            ]
        )
    );
}

#[test]
fn partial_invoice_cancel_not_yet_covered_lowers_the_amount_due() {
    let event = E::CancelInvoice {
        new_amount_due: m(6_000),
    };
    let next = S::Pending {
        mode: AttemptMode::Invoice,
        expected: expected(6_000),
        settled: m(2_000),
    };
    assert_eq!(step(&invoice(2_000), event), (next, vec![]));
}

#[test]
fn invoice_cancel_rejects_amounts_outside_zero_to_expected() {
    for due in [-1, 10_000, 12_000] {
        let event = E::CancelInvoice {
            new_amount_due: m(due),
        };
        assert_eq!(
            transition_attempt(&invoice(0), event),
            Err(TransitionError::InvalidTransition),
            "{due}"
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
                (paid(mode, 10_000, 0, Some("tx_1")), vec![Fx::FinalizeOrder])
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
fn confirm_approval_starts_confirm_operation() {
    let state = S::RequiresAction {
        mode: AttemptMode::Immediate,
        expected: expected(10_000),
    };
    let approve = |reference: &str| {
        transition_attempt(
            &state,
            E::ConfirmApproval {
                reference: reference.into(),
            },
        )
    };
    assert_eq!(
        approve("order-17"),
        Ok((state.clone(), vec![Fx::StartConfirmOperation]))
    );
    assert_eq!(approve("order-18"), Err(TransitionError::EvidenceMismatch));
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
        paid(AttemptMode::Immediate, 10_000, 0, Some("tx_1")),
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
    let state = paid(AttemptMode::Authorize, 6_000, 0, Some("tx_1"));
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
            paid(AttemptMode::Authorize, 6_000, 0, Some("tx_1")),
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
fn expiry_that_finds_a_capture_finalizes() {
    let event = E::ExpiryFoundCaptured {
        captured: m(10_000),
    };
    assert_eq!(
        step(
            &authorized(Some(("op_1", ClaimKind::Expiry))),
            event.clone()
        ),
        (
            paid(AttemptMode::Authorize, 10_000, 0, Some("tx_1")),
            vec![Fx::FinalizeOrder]
        )
    );
    assert_eq!(
        transition_attempt(&authorized(Some(("op_1", ClaimKind::Void))), event),
        Err(TransitionError::ClaimConflict)
    );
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
fn refund_on_paid_tracks_refunded_up_to_captured() {
    let state = paid(AttemptMode::Immediate, 10_000, 4_000, Some("tx_1"));
    let refund = |minor| transition_attempt(&state, E::RecordRefund { amount: m(minor) });
    assert_eq!(
        refund(6_000),
        Ok((
            paid(AttemptMode::Immediate, 10_000, 10_000, Some("tx_1")),
            vec![]
        ))
    );
    assert_eq!(refund(6_001), Err(TransitionError::OverSettlement));
    assert_eq!(refund(0), Err(TransitionError::InvalidTransition));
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
        paid(AttemptMode::Immediate, 10_000, 0, Some("tx_1")),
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
            invoice(0),
            E::VerifiedOutcome(evidence(ProviderOutcome::Paid, "tx_1")),
        ),
        (invoice(0), E::SendAmbiguous),
        (
            pending(AttemptMode::Immediate),
            E::RecordSettlement {
                amount: m(1),
                reference: "bank-1".into(),
            },
        ),
        (
            S::Unknown {
                mode: AttemptMode::Immediate,
                expected: expected(10_000),
            },
            E::SendAmbiguous,
        ),
        (
            pending(AttemptMode::Immediate),
            E::RecordRefund { amount: m(1) },
        ),
        (
            authorized(None),
            E::VerifiedOutcome(evidence(ProviderOutcome::Paid, "tx_1")),
        ),
        (
            paid(AttemptMode::Immediate, 10_000, 0, Some("tx_1")),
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
    let state = paid(AttemptMode::Immediate, 10_000, 0, Some("tx_1"));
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
            "refunded": {"minor": 0, "currency": {"code": "EUR", "exponent": 2}},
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
    let mut paid =
        serde_json::to_value(paid(AttemptMode::Immediate, 10_000, 0, Some("tx_1"))).unwrap();
    paid.as_object_mut().unwrap().remove("provider_tx_id");
    assert!(serde_json::from_value::<S>(paid).is_err());

    let mut claimed = serde_json::to_value(authorized(None)).unwrap();
    assert_eq!(claimed["claim"], serde_json::Value::Null);
    assert_eq!(
        serde_json::from_value::<S>(claimed.clone()).unwrap(),
        authorized(None)
    );
    claimed.as_object_mut().unwrap().remove("claim");
    assert!(serde_json::from_value::<S>(claimed).is_err());
}
