//! One focused test per row and reading of the session contract.

use std::collections::BTreeMap;

use orderable::lifecycle::{
    AttemptEffect, AttemptEvent, AttemptMode, AttemptState, CancellationEffect, CancellationState,
    ClaimKind, ProviderOutcome, TransitionError, VerifiedEvidence,
};
use orderable::session::{
    OrderCancellation, RequoteRecord, SessionEffect, SessionEvent, SessionStage, SessionState,
    transition_session,
};
use orderable::{
    Currency, Line, Money, Quote, Rate, Rounding, TaxMethod, TaxPolicy, TaxRule, quote,
};

const ID: &str = "checkout-17";

fn eur() -> Currency {
    Currency::new("EUR", 2).unwrap()
}

fn money(minor: i64) -> Money {
    Money::new(minor, eur())
}

fn vat() -> TaxRule {
    TaxRule {
        id: "vat_20".into(),
        rate: Rate::percent("20").unwrap(),
        method: TaxMethod::Extract,
        label: "20% VAT".into(),
    }
}

fn line(key: &str, quantity: u32, unit: i64) -> Line {
    Line {
        key: key.into(),
        quantity,
        unit_gross: money(unit),
        tax: TaxPolicy::Inclusive(vat()),
        discount_base_cap: None,
    }
}

/// Two tours at `unit` each plus one lunch at 15.00.
fn priced(unit: i64) -> Quote {
    quote(
        eur(),
        Rounding::PerUnit,
        &[line("tour", 2, unit), line("lunch", 1, 1_500)],
        &[],
    )
    .unwrap()
}

/// One free tour.
fn free() -> Quote {
    quote(eur(), Rounding::PerUnit, &[line("tour", 1, 0)], &[]).unwrap()
}

fn open() -> SessionState {
    SessionState::open(ID.into(), priced(5_000)).unwrap().0
}

fn step(state: &SessionState, event: SessionEvent) -> (SessionState, Vec<SessionEffect>) {
    transition_session(state, event).unwrap()
}

fn pay(mode: AttemptMode, quote: Quote) -> SessionEvent {
    SessionEvent::StartPayment {
        mode,
        account: "acct_1".into(),
        quote,
    }
}

fn paying(mode: AttemptMode) -> SessionState {
    step(&open(), pay(mode, priced(5_000))).0
}

fn evidence(number: u32, outcome: ProviderOutcome, tx: &str) -> VerifiedEvidence {
    VerifiedEvidence {
        amount: money(11_500),
        account: "acct_1".into(),
        reference: format!("{ID}-{number}"),
        provider_tx_id: tx.into(),
        outcome,
    }
}

fn attempt(number: u32, event: AttemptEvent) -> SessionEvent {
    SessionEvent::Attempt { number, event }
}

fn outcome(number: u32, outcome: ProviderOutcome) -> SessionEvent {
    attempt(
        number,
        AttemptEvent::VerifiedOutcome(evidence(number, outcome, "tx_1")),
    )
}

fn paid() -> SessionState {
    step(
        &paying(AttemptMode::Immediate),
        outcome(1, ProviderOutcome::Paid),
    )
    .0
}

fn lines(entries: &[(&str, u32)]) -> BTreeMap<String, u32> {
    entries
        .iter()
        .map(|(key, quantity)| ((*key).to_owned(), *quantity))
        .collect()
}

fn cancel(id: &str, entries: &[(&str, u32)]) -> SessionEvent {
    SessionEvent::CancelLines {
        cancellation_id: id.into(),
        lines: lines(entries),
    }
}

fn refunded(cancellation_id: &str, operation_id: &str, amount: i64) -> SessionEvent {
    SessionEvent::RefundSucceeded {
        cancellation_id: cancellation_id.into(),
        operation_id: operation_id.into(),
        amount: money(amount),
    }
}

fn requote(id: &str, quote: Quote) -> SessionEvent {
    SessionEvent::Requote {
        requote_id: id.into(),
        quote,
        refund_by_hand: false,
    }
}

fn applied(id: &str) -> SessionEffect {
    SessionEffect::ApplyRequote {
        requote_id: id.into(),
    }
}

fn queued(id: &str) -> SessionEffect {
    SessionEffect::Cancellation {
        cancellation_id: id.into(),
        effect: CancellationEffect::QueueObligationOperations,
    }
}

/// What a paid session owes back per id, and what is due by hand.
fn ledger(state: &SessionState) -> (Vec<(&str, i64)>, i64) {
    let SessionStage::Paid {
        cancellations, due, ..
    } = &state.stage
    else {
        panic!("expected a paid session");
    };
    let owed = cancellations
        .iter()
        .map(|(id, cancellation)| {
            let total = match &cancellation.state {
                CancellationState::Recorded { obligations_total }
                | CancellationState::Applied {
                    obligations_total, ..
                }
                | CancellationState::Settled {
                    obligations_total, ..
                } => obligations_total.minor(),
            };
            (id.as_str(), total)
        })
        .collect();
    (owed, due.minor())
}

/// What a paid session left uncollected.
fn uncollected(state: &SessionState) -> i64 {
    let SessionStage::Paid { uncollected, .. } = &state.stage else {
        panic!("expected a paid session");
    };
    uncollected.minor()
}

/// Two tours at `unit` each plus one lunch at 30.00: 100.00 at 35.00.
fn hundred(unit: i64) -> Quote {
    quote(
        eur(),
        Rounding::PerUnit,
        &[line("tour", 2, unit), line("lunch", 1, 3_000)],
        &[],
    )
    .unwrap()
}

/// A session on `hundred(3_500)` authorized for 100.00, of which `amount`
/// was captured.
fn partly_captured(amount: i64) -> SessionState {
    let (state, _) = SessionState::open(ID.into(), hundred(3_500)).unwrap();
    let (state, _) = step(&state, pay(AttemptMode::Authorize, hundred(3_500)));
    let authorized = VerifiedEvidence {
        amount: money(10_000),
        ..evidence(1, ProviderOutcome::Authorized, "tx_1")
    };
    let (state, _) = step(
        &state,
        attempt(1, AttemptEvent::VerifiedOutcome(authorized)),
    );
    let (state, _) = step(
        &state,
        attempt(
            1,
            AttemptEvent::AcquireClaim {
                operation_id: "cap_1".into(),
                kind: ClaimKind::Capture,
            },
        ),
    );
    step(
        &state,
        attempt(
            1,
            AttemptEvent::CaptureSucceeded {
                operation_id: "cap_1".into(),
                captured: money(amount),
            },
        ),
    )
    .0
}

fn holds(kind: fn(String) -> SessionEffect) -> SessionEffect {
    kind(ID.into())
}

fn acquire(session_id: String) -> SessionEffect {
    SessionEffect::AcquireHolds { session_id }
}
fn extend(session_id: String) -> SessionEffect {
    SessionEffect::ExtendHolds { session_id }
}
fn release(session_id: String) -> SessionEffect {
    SessionEffect::ReleaseHolds { session_id }
}
fn convert(session_id: String) -> SessionEffect {
    SessionEffect::ConvertHolds { session_id }
}

fn refused(state: &SessionState, event: SessionEvent, error: TransitionError) {
    assert_eq!(transition_session(state, event), Err(error));
}

#[test]
fn open_acquires_holds_on_the_accepted_quote() {
    let (state, effects) = SessionState::open(ID.into(), priced(5_000)).unwrap();
    assert_eq!(state.quote, priced(5_000));
    assert_eq!(state.revision, 1);
    assert!(state.attempts.is_empty());
    assert_eq!(state.stage, SessionStage::Quoted { offered: None });
    assert_eq!(effects, [holds(acquire)]);
    assert_eq!(
        SessionState::open(String::new(), priced(5_000)),
        Err(TransitionError::InvalidTransition)
    );
}

#[test]
fn a_differing_requote_is_offered_instead_of_starting_an_attempt() {
    let (state, effects) = step(&open(), pay(AttemptMode::Immediate, priced(5_500)));
    assert_eq!(
        effects,
        [SessionEffect::RequestQuoteAcceptance { revision: 2 }]
    );
    assert_eq!(state.revision, 2);
    assert_eq!(state.quote, priced(5_000));
    assert_eq!(
        state.stage,
        SessionStage::Quoted {
            offered: Some(priced(5_500))
        }
    );
    assert!(state.attempts.is_empty());
}

#[test]
fn an_unchanged_requote_starts_an_attempt_with_the_session_reference() {
    let (state, effects) = step(&open(), pay(AttemptMode::Immediate, priced(5_000)));
    assert_eq!(state.stage, SessionStage::Paying);
    assert_eq!(
        effects,
        [
            holds(extend),
            SessionEffect::Attempt {
                number: 1,
                effect: AttemptEffect::StartProviderOperation
            }
        ]
    );
    let AttemptState::Pending { mode, expected, .. } = &state.attempts[0] else {
        panic!("expected a pending attempt");
    };
    assert_eq!(*mode, AttemptMode::Immediate);
    assert_eq!(expected.amount, money(11_500));
    assert_eq!(expected.account, "acct_1");
    assert_eq!(expected.reference, "checkout-17-1");
}

#[test]
fn a_free_quote_pays_at_once_and_converts_the_holds() {
    let (state, _) = SessionState::open(ID.into(), free()).unwrap();
    let (state, effects) = step(&state, pay(AttemptMode::Free, free()));
    assert_eq!(
        state.stage,
        SessionStage::Paid {
            cancellations: BTreeMap::new(),
            due: money(0),
            uncollected: money(0)
        }
    );
    assert_eq!(
        effects,
        [
            SessionEffect::Attempt {
                number: 1,
                effect: AttemptEffect::FinalizeOrder
            },
            holds(convert)
        ]
    );
    // The mode's amount rule still applies.
    refused(
        &open(),
        pay(AttemptMode::Free, priced(5_000)),
        TransitionError::InvalidTransition,
    );
}

#[test]
fn accepting_the_offered_revision_replaces_the_quote_and_reacquires_holds() {
    let (offered, _) = step(&open(), pay(AttemptMode::Immediate, priced(5_500)));
    let (state, effects) = step(&offered, SessionEvent::AcceptQuote { revision: 2 });
    assert_eq!(state.quote, priced(5_500));
    assert_eq!(state.revision, 2);
    assert_eq!(state.stage, SessionStage::Quoted { offered: None });
    assert_eq!(effects, [holds(acquire)]);

    // A stale revision and a replayed accept are refused.
    refused(
        &offered,
        SessionEvent::AcceptQuote { revision: 1 },
        TransitionError::InvalidTransition,
    );
    refused(
        &state,
        SessionEvent::AcceptQuote { revision: 2 },
        TransitionError::InvalidTransition,
    );

    // The next payment uses the accepted re-quote's total.
    let (state, _) = step(&state, pay(AttemptMode::Immediate, priced(5_500)));
    let AttemptState::Pending { expected, .. } = &state.attempts[0] else {
        panic!("expected a pending attempt");
    };
    assert_eq!(expected.amount, money(12_500));
}

#[test]
fn a_paid_attempt_pays_the_session_and_converts_the_holds() {
    let (state, effects) = step(
        &paying(AttemptMode::Immediate),
        outcome(1, ProviderOutcome::Paid),
    );
    assert!(matches!(state.stage, SessionStage::Paid { .. }));
    assert_eq!(
        effects,
        [
            SessionEffect::Attempt {
                number: 1,
                effect: AttemptEffect::FinalizeOrder
            },
            holds(convert)
        ]
    );
}

#[test]
fn a_failed_attempt_returns_to_quoted_and_the_retry_gets_a_new_reference() {
    let (state, effects) = step(
        &paying(AttemptMode::Immediate),
        outcome(1, ProviderOutcome::Failed),
    );
    assert_eq!(state.stage, SessionStage::Quoted { offered: None });
    assert_eq!(
        effects,
        [SessionEffect::Attempt {
            number: 1,
            effect: AttemptEffect::ReleaseAttempt
        }]
    );

    let (state, _) = step(&state, pay(AttemptMode::Immediate, priced(5_000)));
    assert_eq!(state.attempts.len(), 2);
    // Evidence for the first attempt never matches the second.
    let stray = VerifiedEvidence {
        reference: "checkout-17-1".into(),
        ..evidence(2, ProviderOutcome::Paid, "tx_1")
    };
    refused(
        &state,
        attempt(2, AttemptEvent::VerifiedOutcome(stray)),
        TransitionError::EvidenceMismatch,
    );
    let (state, _) = step(&state, outcome(2, ProviderOutcome::Paid));
    assert!(matches!(state.stage, SessionStage::Paid { .. }));
}

#[test]
fn an_attempt_that_stays_active_keeps_the_session_paying() {
    let (state, effects) = step(
        &paying(AttemptMode::Authorize),
        outcome(1, ProviderOutcome::Authorized),
    );
    assert_eq!(state.stage, SessionStage::Paying);
    assert!(matches!(state.attempts[0], AttemptState::Authorized { .. }));
    assert_eq!(
        effects,
        [SessionEffect::Attempt {
            number: 1,
            effect: AttemptEffect::CreateProvisionalOrder
        }]
    );
}

#[test]
fn a_late_payment_on_an_ended_attempt_compensates_in_any_stage() {
    let (failed, _) = step(
        &paying(AttemptMode::Immediate),
        outcome(1, ProviderOutcome::Failed),
    );
    let (expired, _) = step(&failed, SessionEvent::Expire);
    let late = attempt(
        1,
        AttemptEvent::VerifiedLatePayment(evidence(1, ProviderOutcome::Paid, "tx_9")),
    );
    let (state, effects) = step(&expired, late.clone());
    assert_eq!(state, expired);
    assert_eq!(
        effects,
        [SessionEffect::Attempt {
            number: 1,
            effect: AttemptEffect::StartCompensationRefund {
                amount: money(11_500),
                provider_tx_id: "tx_9".into()
            }
        }]
    );

    // Also after a second attempt paid the session.
    let (retry, _) = step(&failed, pay(AttemptMode::Immediate, priced(5_000)));
    let (paid, _) = step(&retry, outcome(2, ProviderOutcome::Paid));
    let (state, effects) = step(&paid, late);
    assert_eq!(state, paid);
    assert_eq!(effects.len(), 1);
}

#[test]
fn expire_and_cancel_release_the_holds() {
    let (offered, _) = step(&open(), pay(AttemptMode::Immediate, priced(5_500)));
    for (event, stage) in [
        (SessionEvent::Expire, SessionStage::Expired),
        (SessionEvent::Cancel, SessionStage::Cancelled),
    ] {
        for state in [open(), offered.clone()] {
            let (next, effects) = step(&state, event.clone());
            assert_eq!(next.stage, stage);
            assert_eq!(effects, [holds(release)]);
            // Terminal: nothing but late payments moves it.
            refused(&next, event.clone(), TransitionError::InvalidTransition);
            refused(
                &next,
                pay(AttemptMode::Immediate, priced(5_000)),
                TransitionError::InvalidTransition,
            );
        }
    }
}

#[test]
fn expire_and_cancel_are_refused_while_money_may_move_or_after_payment() {
    let pending = paying(AttemptMode::Immediate);
    let requires_action = step(&pending, outcome(1, ProviderOutcome::RequiresAction)).0;
    let unknown = step(&pending, attempt(1, AttemptEvent::SendAmbiguous)).0;
    let invoice = paying(AttemptMode::Invoice);
    for state in [pending, requires_action, unknown, invoice, paid()] {
        refused(
            &state,
            SessionEvent::Expire,
            TransitionError::InvalidTransition,
        );
        refused(
            &state,
            SessionEvent::Cancel,
            TransitionError::InvalidTransition,
        );
    }
    refused(
        &authorized(),
        SessionEvent::Expire,
        TransitionError::InvalidTransition,
    );
}

fn authorized() -> SessionState {
    step(
        &paying(AttemptMode::Authorize),
        outcome(1, ProviderOutcome::Authorized),
    )
    .0
}

/// An authorized session the customer cancelled: the claim is held and
/// the void is on its way.
fn cancelling() -> SessionState {
    step(&authorized(), SessionEvent::Cancel).0
}

const CANCEL_OP: &str = "checkout-17-1-cancel";

#[test]
fn cancel_on_an_authorized_attempt_claims_it_and_starts_the_void() {
    let (state, effects) = step(&authorized(), SessionEvent::Cancel);
    assert_eq!(state.stage, SessionStage::Paying);
    let Some(AttemptState::Authorized {
        claim: Some(claim), ..
    }) = state.attempts.last()
    else {
        panic!("the attempt lost its authorization");
    };
    assert_eq!(claim.operation_id, CANCEL_OP);
    assert_eq!(claim.kind, ClaimKind::Cancellation);
    assert_eq!(
        effects,
        [SessionEffect::StartCancellationVoid {
            number: 1,
            operation_id: CANCEL_OP.into(),
            provider_tx_id: "tx_1".into(),
        }]
    );
}

#[test]
fn cancel_is_refused_while_a_claim_is_held() {
    let capturing = step(
        &authorized(),
        attempt(
            1,
            AttemptEvent::AcquireClaim {
                operation_id: "op_capture".into(),
                kind: ClaimKind::Capture,
            },
        ),
    )
    .0;
    refused(
        &capturing,
        SessionEvent::Cancel,
        TransitionError::ClaimConflict,
    );
    refused(
        &cancelling(),
        SessionEvent::Cancel,
        TransitionError::ClaimConflict,
    );
}

#[test]
fn a_void_under_the_cancel_claim_cancels_the_session_and_releases_the_holds() {
    let void = attempt(
        1,
        AttemptEvent::VoidSucceeded {
            operation_id: CANCEL_OP.into(),
        },
    );
    let (state, effects) = step(&cancelling(), void.clone());
    assert_eq!(state.stage, SessionStage::Cancelled);
    assert!(matches!(
        state.attempts.last(),
        Some(AttemptState::Cancelled { .. })
    ));
    assert_eq!(
        effects,
        [
            SessionEffect::Attempt {
                number: 1,
                effect: AttemptEffect::UnwindProvisionalOrder,
            },
            holds(release),
        ]
    );
    refused(&state, void, TransitionError::InvalidTransition);
}

#[test]
fn a_capture_found_under_the_cancel_claim_is_refunded_and_cancels_the_session() {
    let found = attempt(
        1,
        AttemptEvent::FoundCaptured {
            captured: money(11_500),
        },
    );
    let (state, effects) = step(&cancelling(), found);
    assert_eq!(state.stage, SessionStage::Cancelled);
    assert_eq!(
        effects,
        [
            SessionEffect::Attempt {
                number: 1,
                effect: AttemptEffect::StartCompensationRefund {
                    amount: money(11_500),
                    provider_tx_id: "tx_1".into(),
                },
            },
            SessionEffect::Attempt {
                number: 1,
                effect: AttemptEffect::UnwindProvisionalOrder,
            },
            holds(release),
        ]
    );
}

#[test]
fn a_capture_found_by_a_staff_void_pays_the_session() {
    let voiding = step(
        &authorized(),
        attempt(
            1,
            AttemptEvent::AcquireClaim {
                operation_id: "op_void".into(),
                kind: ClaimKind::Void,
            },
        ),
    )
    .0;
    let found = attempt(
        1,
        AttemptEvent::FoundCaptured {
            captured: money(11_500),
        },
    );
    let (state, effects) = step(&voiding, found);
    assert!(matches!(state.stage, SessionStage::Paid { .. }));
    assert_eq!(
        effects,
        [
            SessionEffect::Attempt {
                number: 1,
                effect: AttemptEffect::FinalizeOrder,
            },
            holds(convert),
        ]
    );
}

#[test]
fn a_failed_void_under_the_cancel_claim_keeps_the_claim_for_a_retry() {
    let failed = attempt(
        1,
        AttemptEvent::ClaimedOperationFailed {
            operation_id: CANCEL_OP.into(),
        },
    );
    let (state, effects) = step(&cancelling(), failed);
    assert_eq!(state, cancelling());
    assert!(effects.is_empty());
    // A capture can't sneak in once the customer cancelled.
    refused(
        &state,
        attempt(
            1,
            AttemptEvent::CaptureSucceeded {
                operation_id: CANCEL_OP.into(),
                captured: money(11_500),
            },
        ),
        TransitionError::ClaimConflict,
    );
}

#[test]
fn start_payment_is_refused_while_paying_or_while_a_requote_waits() {
    refused(
        &paying(AttemptMode::Immediate),
        pay(AttemptMode::Immediate, priced(5_000)),
        TransitionError::InvalidTransition,
    );
    let (offered, _) = step(&open(), pay(AttemptMode::Immediate, priced(5_500)));
    refused(
        &offered,
        pay(AttemptMode::Immediate, priced(5_500)),
        TransitionError::InvalidTransition,
    );
    refused(
        &paid(),
        pay(AttemptMode::Immediate, priced(5_000)),
        TransitionError::InvalidTransition,
    );
}

#[test]
fn cancel_lines_applies_a_cancellation_against_the_frozen_quote() {
    let (state, effects) = step(&paid(), cancel("c1", &[("tour", 1)]));
    assert_eq!(
        effects,
        [
            SessionEffect::Cancellation {
                cancellation_id: "c1".into(),
                effect: CancellationEffect::ApplyOrderCancellation
            },
            SessionEffect::Cancellation {
                cancellation_id: "c1".into(),
                effect: CancellationEffect::QueueObligationOperations
            }
        ]
    );
    let SessionStage::Paid { cancellations, .. } = &state.stage else {
        panic!("expected a paid session");
    };
    assert_eq!(
        cancellations["c1"],
        OrderCancellation {
            lines: lines(&[("tour", 1)]),
            revision: 1,
            state: CancellationState::Applied {
                obligations_total: money(5_000),
                settled_obligations: BTreeMap::new()
            }
        }
    );
}

#[test]
fn a_replayed_cancellation_changes_nothing() {
    let (state, _) = step(&paid(), cancel("c1", &[("tour", 1)]));
    assert_eq!(
        step(&state, cancel("c1", &[("tour", 1)])),
        (state.clone(), vec![])
    );
    refused(
        &state,
        cancel("c1", &[("tour", 2)]),
        TransitionError::InvalidTransition,
    );
}

#[test]
fn cancel_lines_never_cancels_more_than_the_quote_holds() {
    let (state, _) = step(&paid(), cancel("c1", &[("tour", 2)]));
    refused(
        &state,
        cancel("c2", &[("tour", 1)]),
        TransitionError::OverSettlement,
    );
    for bad in [
        cancel("c2", &[("boat", 1)]),
        cancel("c2", &[("lunch", 0)]),
        cancel("c2", &[]),
        cancel("", &[("lunch", 1)]),
    ] {
        refused(&state, bad, TransitionError::InvalidTransition);
    }
    refused(
        &paying(AttemptMode::Immediate),
        cancel("c1", &[("tour", 1)]),
        TransitionError::InvalidTransition,
    );
}

#[test]
fn a_refund_settles_the_cancellation_and_counts_on_the_paid_attempt() {
    let (state, _) = step(&paid(), cancel("c1", &[("tour", 1)]));
    let (part, effects) = step(&state, refunded("c1", "op_1", 2_000));
    assert!(effects.is_empty());
    let (done, effects) = step(&part, refunded("c1", "op_2", 3_000));
    assert_eq!(
        effects,
        [SessionEffect::Cancellation {
            cancellation_id: "c1".into(),
            effect: CancellationEffect::MarkCancellationSettled
        }]
    );
    assert_eq!(done.attempts[0].refunded(), Some(money(5_000)));
    let SessionStage::Paid { cancellations, .. } = &done.stage else {
        panic!("expected a paid session");
    };
    assert!(matches!(
        cancellations["c1"].state,
        CancellationState::Settled { .. }
    ));

    // Replays change nothing, also after settling.
    assert_eq!(
        step(&done, refunded("c1", "op_1", 2_000)),
        (done.clone(), vec![])
    );
    refused(
        &done,
        refunded("c1", "op_1", 1_000),
        TransitionError::InvalidTransition,
    );
    // Over the cancellation's total.
    refused(
        &part,
        refunded("c1", "op_2", 3_001),
        TransitionError::OverSettlement,
    );
    // A refund id from another cancellation is not counted twice.
    let (two, _) = step(&part, cancel("c2", &[("lunch", 1)]));
    refused(
        &two,
        refunded("c2", "op_1", 2_000),
        TransitionError::InvalidTransition,
    );
    refused(
        &two,
        refunded("c9", "op_9", 100),
        TransitionError::InvalidTransition,
    );
}

#[test]
fn a_partial_capture_leaves_its_shortfall_uncollected() {
    let state = partly_captured(8_000);
    assert_eq!(
        state.stage,
        SessionStage::Paid {
            cancellations: BTreeMap::new(),
            due: money(0),
            uncollected: money(2_000)
        }
    );
}

#[test]
fn a_full_payment_leaves_nothing_uncollected() {
    assert_eq!(uncollected(&paid()), 0);
    assert_eq!(uncollected(&partly_captured(10_000)), 0);
    let settle = attempt(
        1,
        AttemptEvent::RecordSettlement {
            amount: money(11_500),
            reference: "bank_1".into(),
        },
    );
    assert_eq!(
        uncollected(&step(&paying(AttemptMode::Invoice), settle).0),
        0
    );
}

#[test]
fn a_cancellation_after_a_partial_capture_refunds_only_what_was_collected() {
    // 100.00 authorized, 80.00 captured: the 30.00 lunch takes the 20.00
    // left uncollected and refunds 10.00.
    let (state, effects) = step(&partly_captured(8_000), cancel("c1", &[("lunch", 1)]));
    assert_eq!(effects.last(), Some(&queued("c1")));
    assert_eq!(ledger(&state), (vec![("c1", 1_000)], 0));
    assert_eq!(uncollected(&state), 0);

    // With nothing left uncollected, a tour refunds in full.
    let (state, _) = step(&state, cancel("c2", &[("tour", 1)]));
    assert_eq!(ledger(&state), (vec![("c1", 1_000), ("c2", 3_500)], 0));

    // `captured` still caps the refunds of a state that lost its
    // uncollected amount.
    let mut lost = partly_captured(8_000);
    if let SessionStage::Paid { uncollected, .. } = &mut lost.stage {
        *uncollected = money(0);
    }
    refused(
        &lost,
        cancel("c1", &[("tour", 2), ("lunch", 1)]),
        TransitionError::OverSettlement,
    );
}

#[test]
fn a_lower_requote_refunds_the_difference_under_its_id() {
    // 115.00 paid, the order now costs 105.00.
    let (state, effects) = step(&paid(), requote("q1", priced(4_500)));
    assert_eq!(effects, [applied("q1"), queued("q1")]);
    assert_eq!(state.quote, priced(4_500));
    assert_eq!(state.revision, 2);
    assert_eq!(
        state.requotes["q1"],
        RequoteRecord {
            revision: 2,
            total: money(10_500),
            refund_by_hand: false,
        }
    );
    let SessionStage::Paid {
        cancellations, due, ..
    } = &state.stage
    else {
        panic!("expected a paid session");
    };
    assert_eq!(*due, money(0));
    assert_eq!(
        cancellations["q1"],
        OrderCancellation {
            lines: BTreeMap::new(),
            revision: 2,
            state: CancellationState::Applied {
                obligations_total: money(1_000),
                settled_obligations: BTreeMap::new()
            }
        }
    );

    // The refund settles like a cancellation's, and the attempt keeps the
    // amount it was paid with.
    let (done, effects) = step(&state, refunded("q1", "op_1", 1_000));
    assert_eq!(
        effects,
        [SessionEffect::Cancellation {
            cancellation_id: "q1".into(),
            effect: CancellationEffect::MarkCancellationSettled
        }]
    );
    assert_eq!(done.attempts[0].refunded(), Some(money(1_000)));
    assert_eq!(
        step(&done, outcome(1, ProviderOutcome::Paid)),
        (done.clone(), vec![])
    );
}

#[test]
fn a_higher_requote_is_due_by_hand_and_never_refunded() {
    // 115.00 paid, the order now costs 135.00: 20.00 due, nothing collected.
    let (raised, effects) = step(&paid(), requote("q1", priced(6_000)));
    assert_eq!(effects, [applied("q1")]);
    assert_eq!(ledger(&raised), (vec![], 2_000));

    // Back to the paid price: the due amount goes, no refund.
    let (back, effects) = step(&raised, requote("q2", priced(5_000)));
    assert_eq!(effects, [applied("q2")]);
    assert_eq!(ledger(&back), (vec![], 0));

    // Below the paid price: only what was collected is refunded.
    let (lower, effects) = step(&raised, requote("q2", priced(4_500)));
    assert_eq!(effects, [applied("q2"), queued("q2")]);
    assert_eq!(ledger(&lower), (vec![("q2", 1_000)], 0));

    // A cancellation takes its money off the due amount first: the 15.00
    // lunch refunds nothing, a 60.00 tour refunds 40.00.
    let (state, effects) = step(&raised, cancel("c1", &[("lunch", 1)]));
    assert_eq!(
        effects,
        [SessionEffect::Cancellation {
            cancellation_id: "c1".into(),
            effect: CancellationEffect::ApplyOrderCancellation
        }]
    );
    assert_eq!(ledger(&state), (vec![("c1", 0)], 500));
    let (state, _) = step(&raised, cancel("c1", &[("tour", 1)]));
    assert_eq!(ledger(&state), (vec![("c1", 4_000)], 0));
}

#[test]
fn cancellations_after_a_requote_allocate_against_the_new_quote() {
    // One tour cancelled and refunded, then the rest moves to a dearer date.
    let (state, _) = step(&paid(), cancel("c1", &[("tour", 1)]));
    let (state, _) = step(&state, refunded("c1", "op_1", 5_000));
    let rest = quote(
        eur(),
        Rounding::PerUnit,
        &[line("tour", 1, 5_200), line("lunch", 1, 1_500)],
        &[],
    )
    .unwrap();
    // 65.00 was left of the old quote, the new one costs 67.00.
    let (state, _) = step(&state, requote("q1", rest));
    assert_eq!(ledger(&state), (vec![("c1", 5_000)], 200));

    // The earlier cancellation is no history against the new quote: its one
    // tour can be cancelled, at the new price, and no more than that.
    let (state, _) = step(&state, cancel("c2", &[("tour", 1)]));
    assert_eq!(ledger(&state), (vec![("c1", 5_000), ("c2", 5_000)], 0));
    refused(
        &state,
        cancel("c3", &[("tour", 1)]),
        TransitionError::OverSettlement,
    );

    // A lower requote counts what the new quote's cancellations took off.
    let lunch = quote(eur(), Rounding::PerUnit, &[line("lunch", 1, 1_200)], &[]).unwrap();
    let (state, _) = step(&state, requote("q2", lunch));
    assert_eq!(
        ledger(&state),
        (vec![("c1", 5_000), ("c2", 5_000), ("q2", 300)], 0)
    );
}

#[test]
fn a_replayed_requote_changes_nothing() {
    let (first, _) = step(&paid(), requote("q1", priced(4_500)));
    assert_eq!(
        step(&first, requote("q1", priced(4_500))),
        (first.clone(), vec![])
    );
    refused(
        &first,
        requote("q1", priced(4_000)),
        TransitionError::InvalidTransition,
    );
    // The refund route is part of the requote.
    let by_hand = SessionEvent::Requote {
        requote_id: "q1".into(),
        quote: priced(4_500),
        refund_by_hand: true,
    };
    refused(&first, by_hand, TransitionError::InvalidTransition);

    // A superseded requote is still a replay, known by its total.
    let (second, _) = step(&first, requote("q2", priced(5_000)));
    assert_eq!(
        step(&second, requote("q1", priced(4_500))),
        (second.clone(), vec![])
    );
    refused(
        &second,
        requote("q1", priced(5_000)),
        TransitionError::InvalidTransition,
    );

    // Requotes and cancellations share their ids.
    let (state, _) = step(&second, cancel("c1", &[("lunch", 1)]));
    for taken in [
        requote("c1", priced(4_500)),
        requote("", priced(4_500)),
        cancel("q1", &[("lunch", 1)]),
        cancel("q2", &[("lunch", 1)]),
    ] {
        refused(&state, taken, TransitionError::InvalidTransition);
    }
}

#[test]
fn a_lower_requote_after_a_partial_capture_refunds_nothing_uncollected() {
    // 100.00 authorized, 80.00 captured, the order now costs 85.00: the
    // 15.00 comes off the 20.00 left uncollected.
    let (state, effects) = step(&partly_captured(8_000), requote("q1", hundred(2_750)));
    assert_eq!(effects, [applied("q1")]);
    assert_eq!(ledger(&state), (vec![], 0));
    assert_eq!(uncollected(&state), 500);

    // 15.00 more takes the last 5.00 and refunds 10.00.
    let (state, effects) = step(&state, requote("q2", hundred(2_000)));
    assert_eq!(effects, [applied("q2"), queued("q2")]);
    assert_eq!(ledger(&state), (vec![("q2", 1_000)], 0));
    assert_eq!(uncollected(&state), 0);
}

#[test]
fn a_higher_requote_leaves_uncollected_alone() {
    // 100.00 authorized, 80.00 captured, the order now costs 115.00.
    let (raised, effects) = step(&partly_captured(8_000), requote("q1", hundred(4_250)));
    assert_eq!(effects, [applied("q1")]);
    assert_eq!(ledger(&raised), (vec![], 1_500));
    assert_eq!(uncollected(&raised), 2_000);

    // Down to 90.00: the 25.00 takes the 15.00 due, then 10.00 of the
    // uncollected 20.00, and refunds nothing.
    let (state, effects) = step(&raised, requote("q2", hundred(3_000)));
    assert_eq!(effects, [applied("q2")]);
    assert_eq!(ledger(&state), (vec![], 0));
    assert_eq!(uncollected(&state), 1_000);
}

#[test]
fn only_a_paid_session_or_a_pending_invoice_takes_a_requote() {
    let authorized = step(
        &paying(AttemptMode::Authorize),
        outcome(1, ProviderOutcome::Authorized),
    )
    .0;
    for state in [
        open(),
        paying(AttemptMode::Immediate),
        authorized,
        step(&open(), SessionEvent::Expire).0,
        step(&open(), SessionEvent::Cancel).0,
    ] {
        refused(
            &state,
            requote("q1", priced(4_500)),
            TransitionError::InvalidTransition,
        );
    }
    // A quote in another currency never replaces this one.
    let usd = Currency::new("USD", 2).unwrap();
    let mut dollars = line("tour", 1, 5_000);
    dollars.unit_gross = Money::new(5_000, usd);
    let dollars = quote(usd, Rounding::PerUnit, &[dollars], &[]).unwrap();
    refused(
        &paid(),
        requote("q1", dollars),
        TransitionError::InvalidTransition,
    );
}

#[test]
fn a_requote_changes_what_a_pending_invoice_is_due_for() {
    let settle = |amount, reference: &str| {
        attempt(
            1,
            AttemptEvent::RecordSettlement {
                amount: money(amount),
                reference: reference.into(),
            },
        )
    };
    let (part, _) = step(&paying(AttemptMode::Invoice), settle(10_000, "bank_1"));

    // Raised to 125.00: the invoice stays open for the new amount, and the
    // settlement stays counted.
    let (raised, effects) = step(&part, requote("q1", priced(5_500)));
    assert_eq!(effects, [holds(acquire), applied("q1")]);
    assert_eq!(raised.stage, SessionStage::Paying);
    assert_eq!(raised.quote, priced(5_500));
    assert_eq!(raised.attempts[0].settled(), Some(money(10_000)));
    assert_eq!(
        step(&raised, requote("q1", priced(5_500))),
        (raised.clone(), vec![])
    );
    let (state, _) = step(&raised, settle(2_500, "bank_2"));
    assert_eq!(ledger(&state), (vec![], 0));

    // Lowered to 105.00, still above what is settled: open for the rest.
    let (lowered, _) = step(&part, requote("q1", priced(4_500)));
    assert_eq!(lowered.stage, SessionStage::Paying);
    refused(
        &lowered,
        settle(501, "bank_2"),
        TransitionError::OverSettlement,
    );

    // Lowered to 95.00, below what is settled: paid, and the 5.00 settled
    // beyond it is owed back like any refund.
    let (state, effects) = step(&part, requote("q1", priced(4_000)));
    assert_eq!(
        effects,
        [
            holds(acquire),
            applied("q1"),
            SessionEffect::Attempt {
                number: 1,
                effect: AttemptEffect::MarkOrderPaid
            },
            holds(convert),
            queued("q1")
        ]
    );
    assert_eq!(ledger(&state), (vec![("q1", 500)], 0));
    let (state, _) = step(&state, refunded("q1", "transfer_1", 500));
    assert_eq!(state.attempts[0].refunded(), Some(money(500)));

    // An invoice needs an amount: cancel it in full instead.
    refused(
        &part,
        requote("q1", free()),
        TransitionError::InvalidTransition,
    );
}

#[test]
fn forwarding_refuses_events_the_session_owns_or_cannot_model() {
    let paid = paid();
    refused(
        &paid,
        attempt(
            1,
            AttemptEvent::RecordRefund {
                amount: money(100),
                operation_id: "op_1".into(),
            },
        ),
        TransitionError::InvalidTransition,
    );
    refused(
        &paying(AttemptMode::Invoice),
        attempt(
            1,
            AttemptEvent::CancelInvoice {
                new_amount_due: money(5_000),
                refund_id: "r1".into(),
            },
        ),
        TransitionError::InvalidTransition,
    );
    refused(
        &paying(AttemptMode::Invoice),
        attempt(
            1,
            AttemptEvent::RepriceInvoice {
                amount: money(9_000),
            },
        ),
        TransitionError::InvalidTransition,
    );
    let authorized = step(
        &paying(AttemptMode::Authorize),
        outcome(1, ProviderOutcome::Authorized),
    )
    .0;
    refused(
        &authorized,
        attempt(
            1,
            AttemptEvent::AcquireClaim {
                operation_id: "op_1".into(),
                kind: ClaimKind::Cancellation,
            },
        ),
        TransitionError::InvalidTransition,
    );
    for number in [0, 2, u32::MAX] {
        refused(
            &paid,
            attempt(number, AttemptEvent::SendAmbiguous),
            TransitionError::InvalidTransition,
        );
    }
}

#[test]
fn an_invoice_pays_on_full_settlement_or_returns_to_quoted_when_cancelled() {
    let invoice = paying(AttemptMode::Invoice);
    let settle = |amount, reference: &str| {
        attempt(
            1,
            AttemptEvent::RecordSettlement {
                amount: money(amount),
                reference: reference.into(),
            },
        )
    };
    let (part, _) = step(&invoice, settle(1_500, "bank_1"));
    assert_eq!(part.stage, SessionStage::Paying);
    let (state, effects) = step(&part, settle(10_000, "bank_2"));
    assert!(matches!(state.stage, SessionStage::Paid { .. }));
    assert_eq!(
        effects,
        [
            SessionEffect::Attempt {
                number: 1,
                effect: AttemptEffect::MarkOrderPaid
            },
            holds(convert)
        ]
    );

    let full = attempt(
        1,
        AttemptEvent::CancelInvoice {
            new_amount_due: money(0),
            refund_id: "r1".into(),
        },
    );
    let (state, effects) = step(&part, full);
    assert_eq!(state.stage, SessionStage::Quoted { offered: None });
    assert_eq!(
        effects,
        [SessionEffect::Attempt {
            number: 1,
            effect: AttemptEffect::RecordManualRefund {
                amount: money(1_500),
                refund_id: "r1".into()
            }
        }]
    );
}

#[test]
fn a_stored_state_that_breaks_an_invariant_fails_its_next_transition() {
    let paying = paying(AttemptMode::Immediate);
    let paid = paid();
    let mut wrong_reference = paying.clone();
    wrong_reference.id = "checkout-18".into();
    let mut empty_id = open();
    empty_id.id = String::new();
    let mut revision_zero = open();
    revision_zero.revision = 0;
    let mut paying_without_attempt = open();
    paying_without_attempt.stage = SessionStage::Paying;
    let mut quoted_with_active = paying.clone();
    quoted_with_active.stage = SessionStage::Quoted { offered: None };
    let mut paid_on_another_quote = paid.clone();
    paid_on_another_quote.quote = priced(5_500);
    let mut two_active = paying.clone();
    let mut second = paying.attempts[0].clone();
    if let AttemptState::Pending { expected, .. } = &mut second {
        expected.reference = format!("{ID}-2");
    }
    two_active.attempts.push(second);
    let requoted = step(&paid, requote("q1", priced(4_500))).0;
    let mut requoted_on_another_quote = requoted.clone();
    requoted_on_another_quote.quote = priced(5_000);
    let mut negative_due = requoted;
    if let SessionStage::Paid { due, .. } = &mut negative_due.stage {
        *due = money(-1);
    }
    let mut negative_uncollected = paid.clone();
    if let SessionStage::Paid { uncollected, .. } = &mut negative_uncollected.stage {
        *uncollected = money(-1);
    }
    let mut uncollected_in_dollars = paid.clone();
    if let SessionStage::Paid { uncollected, .. } = &mut uncollected_in_dollars.stage {
        *uncollected = Money::new(0, Currency::new("USD", 2).unwrap());
    }

    for state in [
        wrong_reference,
        empty_id,
        revision_zero,
        paying_without_attempt,
        quoted_with_active,
        paid_on_another_quote,
        two_active,
        requoted_on_another_quote,
        negative_due,
        negative_uncollected,
        uncollected_in_dollars,
    ] {
        refused(
            &state,
            attempt(1, AttemptEvent::SendAmbiguous),
            TransitionError::InvalidTransition,
        );
        refused(
            &state,
            SessionEvent::Expire,
            TransitionError::InvalidTransition,
        );
    }
}

#[cfg(feature = "serde")]
mod serde {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn a_paid_session_round_trips_with_snake_case_tags() {
        let (state, _) = step(&paid(), cancel("c1", &[("tour", 1)]));
        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(json["id"], "checkout-17");
        assert_eq!(json["revision"], 1);
        assert_eq!(json["quote"]["schema_version"], 1);
        assert_eq!(json["attempts"][0]["type"], "paid");
        assert_eq!(json["stage"]["type"], "paid");
        assert_eq!(
            json["stage"]["cancellations"]["c1"]["lines"],
            json!({"tour": 1})
        );
        assert_eq!(
            json["stage"]["cancellations"]["c1"]["state"]["type"],
            "applied"
        );
        let back: SessionState = serde_json::from_value(json).unwrap();
        assert_eq!(back, state);
    }

    #[test]
    fn a_requoted_session_round_trips_with_its_records() {
        let (state, effects) = step(&paid(), requote("q1", priced(5_500)));
        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(json["revision"], 2);
        assert_eq!(
            json["requotes"],
            json!({"q1": {"revision": 2, "total": serde_json::to_value(money(12_500)).unwrap(), "refund_by_hand": false}})
        );
        assert_eq!(
            json["stage"]["due"],
            serde_json::to_value(money(1_000)).unwrap()
        );
        assert_eq!(
            json["stage"]["uncollected"],
            serde_json::to_value(money(0)).unwrap()
        );
        let back: SessionState = serde_json::from_value(json).unwrap();
        assert_eq!(back, state);

        assert_eq!(
            serde_json::to_value(&effects).unwrap(),
            json!([{"type": "apply_requote", "requote_id": "q1"}])
        );
        let event = serde_json::to_value(requote("q1", priced(5_500))).unwrap();
        assert_eq!(event["type"], "requote");
        assert_eq!(event["requote_id"], "q1");
        assert_eq!(event["quote"]["schema_version"], 1);
    }

    #[test]
    fn events_and_effects_wrap_lifecycle_values_under_a_key() {
        let event = attempt(1, AttemptEvent::SendAmbiguous);
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            json!({"type": "attempt", "number": 1, "event": {"type": "send_ambiguous"}})
        );
        let effect = SessionEffect::Cancellation {
            cancellation_id: "c1".into(),
            effect: CancellationEffect::ApplyOrderCancellation,
        };
        assert_eq!(
            serde_json::to_value(&effect).unwrap(),
            json!({"type": "cancellation", "cancellation_id": "c1", "effect": "apply_order_cancellation"})
        );
        assert_eq!(
            serde_json::to_value(SessionEvent::Expire).unwrap(),
            json!({"type": "expire"})
        );
        assert_eq!(
            serde_json::to_value(holds(release)).unwrap(),
            json!({"type": "release_holds", "session_id": "checkout-17"})
        );
        let void = SessionEffect::StartCancellationVoid {
            number: 1,
            operation_id: "checkout-17-1-cancel".into(),
            provider_tx_id: "tx_1".into(),
        };
        assert_eq!(
            serde_json::to_value(&void).unwrap(),
            json!({"type": "start_cancellation_void", "number": 1, "operation_id": "checkout-17-1-cancel", "provider_tx_id": "tx_1"})
        );
        for value in [event, SessionEvent::AcceptQuote { revision: 2 }] {
            let json = serde_json::to_string(&value).unwrap();
            assert_eq!(serde_json::from_str::<SessionEvent>(&json).unwrap(), value);
        }
    }

    #[test]
    fn the_offered_key_is_required_and_null_when_empty() {
        let json = serde_json::to_value(open()).unwrap();
        assert_eq!(json["stage"], json!({"type": "quoted", "offered": null}));

        let mut missing = json.clone();
        missing["stage"] = json!({"type": "quoted"});
        assert!(serde_json::from_value::<SessionState>(missing).is_err());

        let mut paying = json;
        paying["stage"] = json!({"type": "paying"});
        paying["unknown"] = Value::Bool(true);
        let state: SessionState = serde_json::from_value(paying).unwrap();
        assert_eq!(state.stage, SessionStage::Paying);
        // Loads without cross-field checks, then fails its next transition.
        refused(
            &state,
            SessionEvent::Expire,
            TransitionError::InvalidTransition,
        );
    }

    #[test]
    fn a_tampered_quote_fails_to_load() {
        let json = serde_json::to_string(&open()).unwrap();
        let tampered = json.replacen(r#""total":11500"#, r#""total":9000"#, 1);
        assert_ne!(tampered, json);
        assert!(serde_json::from_str::<SessionState>(&tampered).is_err());
    }
}
