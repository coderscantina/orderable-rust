use orderable::lifecycle::{
    OperationEffect as Fx, OperationEvent as E, OperationState as S, TransitionError,
    transition_operation,
};

const STATES: [S; 6] = [
    S::Queued,
    S::Sending,
    S::Pending,
    S::Succeeded,
    S::Failed,
    S::Unknown,
];

fn step(state: S, event: E) -> Result<(S, Vec<Fx>), TransitionError> {
    transition_operation(&state, event)
}

#[test]
fn dispatch_from_queued_persists_before_send() {
    assert_eq!(
        step(S::Queued, E::Dispatch),
        Ok((S::Sending, vec![Fx::PersistBeforeSend]))
    );
}

#[test]
fn sending_follows_the_provider_answer() {
    assert_eq!(
        step(S::Sending, E::ProviderAccepted),
        Ok((S::Pending, vec![]))
    );
    assert_eq!(
        step(S::Sending, E::ProviderSucceeded),
        Ok((S::Succeeded, vec![]))
    );
    assert_eq!(step(S::Sending, E::ProviderFailed), Ok((S::Failed, vec![])));
}

#[test]
fn a_request_that_never_left_queues_again() {
    assert_eq!(step(S::Sending, E::NotSent), Ok((S::Queued, vec![])));
    for state in [S::Queued, S::Pending, S::Succeeded, S::Failed, S::Unknown] {
        assert_eq!(
            step(state, E::NotSent),
            Err(TransitionError::InvalidTransition),
            "{state:?}"
        );
    }
}

#[test]
fn timeout_or_ambiguous_send_becomes_unknown() {
    assert_eq!(
        step(S::Sending, E::TimeoutOrAmbiguous),
        Ok((S::Unknown, vec![Fx::ScheduleReconciliation]))
    );
}

#[test]
fn reconciliation_resolves_pending_and_unknown() {
    for state in [S::Pending, S::Unknown] {
        assert_eq!(
            step(state, E::ReconcileSucceeded),
            Ok((S::Succeeded, vec![]))
        );
        assert_eq!(step(state, E::ReconcileFailed), Ok((S::Failed, vec![])));
    }
}

#[test]
fn operator_resolves_unknown() {
    assert_eq!(
        step(S::Unknown, E::OperatorResolved { succeeded: true }),
        Ok((S::Succeeded, vec![]))
    );
    assert_eq!(
        step(S::Unknown, E::OperatorResolved { succeeded: false }),
        Ok((S::Failed, vec![]))
    );
}

#[test]
fn dispatch_is_refused_outside_queued() {
    for state in &STATES[1..] {
        assert_eq!(
            step(*state, E::Dispatch),
            Err(TransitionError::AlreadyDispatched),
            "{state:?}"
        );
    }
}

#[test]
fn representative_illegal_transitions_are_refused() {
    let invalid = [
        (S::Queued, E::ProviderSucceeded),
        (S::Queued, E::ReconcileSucceeded),
        (S::Pending, E::TimeoutOrAmbiguous),
        (S::Pending, E::OperatorResolved { succeeded: true }),
        (S::Unknown, E::ProviderFailed),
        (S::Succeeded, E::ReconcileFailed),
        (S::Failed, E::ReconcileSucceeded),
        (S::Sending, E::ReconcileFailed),
    ];
    for (state, event) in invalid {
        assert_eq!(
            step(state, event),
            Err(TransitionError::InvalidTransition),
            "{state:?} {event:?}"
        );
    }
}

#[cfg(feature = "serde")]
#[test]
fn serde_uses_snake_case_names() {
    use orderable::lifecycle::OperationKind;

    assert_eq!(serde_json::to_string(&S::Unknown).unwrap(), r#""unknown""#);
    assert_eq!(
        serde_json::to_string(&OperationKind::CancelAttempt).unwrap(),
        r#""cancel_attempt""#
    );
    assert_eq!(
        serde_json::to_string(&Fx::PersistBeforeSend).unwrap(),
        r#""persist_before_send""#
    );
    let event = E::OperatorResolved { succeeded: false };
    let json = serde_json::to_string(&event).unwrap();
    assert_eq!(json, r#"{"type":"operator_resolved","succeeded":false}"#);
    assert_eq!(serde_json::from_str::<E>(&json).unwrap(), event);
    assert_eq!(
        serde_json::from_str::<E>(r#"{"type":"dispatch"}"#).unwrap(),
        E::Dispatch
    );
}
