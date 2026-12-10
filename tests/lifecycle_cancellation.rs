use orderable::lifecycle::{
    CancellationEffect as Fx, CancellationEvent as E, CancellationState as S, TransitionError,
    transition_cancellation,
};
use orderable::{Currency, Money};

fn m(minor: i64) -> Money {
    Money::new(minor, Currency::new("EUR", 2).unwrap())
}

fn applied(settled: i64) -> S {
    S::Applied {
        obligations_total: m(10_000),
        obligations_settled: m(settled),
    }
}

fn succeeded(minor: i64) -> E {
    E::ObligationSucceeded { amount: m(minor) }
}

#[test]
fn apply_with_obligations_queues_operations() {
    let recorded = S::Recorded {
        obligations_total: m(10_000),
    };
    assert_eq!(
        transition_cancellation(&recorded, E::Apply),
        Ok((
            applied(0),
            vec![Fx::ApplyOrderCancellation, Fx::QueueObligationOperations]
        ))
    );
}

#[test]
fn apply_without_obligations_settles_immediately() {
    let recorded = S::Recorded {
        obligations_total: m(0),
    };
    assert_eq!(
        transition_cancellation(&recorded, E::Apply),
        Ok((
            S::Settled {
                obligations_total: m(0)
            },
            vec![Fx::ApplyOrderCancellation]
        ))
    );
}

#[test]
fn apply_refuses_negative_obligations() {
    let recorded = S::Recorded {
        obligations_total: m(-1),
    };
    assert_eq!(
        transition_cancellation(&recorded, E::Apply),
        Err(TransitionError::InvalidTransition)
    );
}

#[test]
fn partial_obligation_stays_applied() {
    assert_eq!(
        transition_cancellation(&applied(2_000), succeeded(3_000)),
        Ok((applied(5_000), vec![]))
    );
}

#[test]
fn last_obligation_settles_the_cancellation() {
    assert_eq!(
        transition_cancellation(&applied(6_000), succeeded(4_000)),
        Ok((
            S::Settled {
                obligations_total: m(10_000)
            },
            vec![Fx::MarkCancellationSettled]
        ))
    );
}

#[test]
fn obligations_never_exceed_the_total() {
    assert_eq!(
        transition_cancellation(&applied(6_000), succeeded(4_001)),
        Err(TransitionError::OverSettlement)
    );
    assert_eq!(
        transition_cancellation(&applied(6_000), succeeded(0)),
        Err(TransitionError::InvalidTransition)
    );
}

#[test]
fn representative_illegal_transitions_are_refused() {
    let settled = S::Settled {
        obligations_total: m(10_000),
    };
    let recorded = S::Recorded {
        obligations_total: m(10_000),
    };
    for (state, event) in [
        (recorded, succeeded(1)),
        (applied(0), E::Apply),
        (settled.clone(), E::Apply),
        (settled, succeeded(1)),
    ] {
        assert_eq!(
            transition_cancellation(&state, event),
            Err(TransitionError::InvalidTransition)
        );
    }
}

#[cfg(feature = "serde")]
#[test]
fn serde_uses_snake_case_tags_and_integer_minor_units() {
    let json = serde_json::to_string(&applied(2_000)).unwrap();
    assert_eq!(
        json,
        r#"{"type":"applied","obligations_total":{"minor":10000,"currency":{"code":"EUR","exponent":2}},"obligations_settled":{"minor":2000,"currency":{"code":"EUR","exponent":2}}}"#
    );
    assert_eq!(serde_json::from_str::<S>(&json).unwrap(), applied(2_000));
    assert_eq!(
        serde_json::to_string(&Fx::MarkCancellationSettled).unwrap(),
        r#""mark_cancellation_settled""#
    );
    assert_eq!(
        serde_json::from_str::<E>(r#"{"type":"apply"}"#).unwrap(),
        E::Apply
    );
}
