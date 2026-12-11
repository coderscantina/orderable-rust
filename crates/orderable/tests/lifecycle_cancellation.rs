use std::collections::BTreeMap;

use orderable::lifecycle::{
    CancellationEffect as Fx, CancellationEvent as E, CancellationState as S, TransitionError,
    transition_cancellation,
};
use orderable::{Currency, Money};

fn m(minor: i64) -> Money {
    Money::new(minor, Currency::new("EUR", 2).unwrap())
}

fn keyed(entries: &[(&str, i64)]) -> BTreeMap<String, Money> {
    entries
        .iter()
        .map(|&(id, minor)| (id.to_owned(), m(minor)))
        .collect()
}

fn applied(settled: &[(&str, i64)]) -> S {
    S::Applied {
        obligations_total: m(10_000),
        settled_obligations: keyed(settled),
    }
}

fn settled(entries: &[(&str, i64)]) -> S {
    S::Settled {
        obligations_total: m(10_000),
        settled_obligations: keyed(entries),
    }
}

fn succeeded(minor: i64, operation_id: &str) -> E {
    E::ObligationSucceeded {
        amount: m(minor),
        operation_id: operation_id.into(),
    }
}

#[test]
fn apply_with_obligations_queues_operations() {
    let recorded = S::Recorded {
        obligations_total: m(10_000),
    };
    assert_eq!(
        transition_cancellation(&recorded, E::Apply),
        Ok((
            applied(&[]),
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
                obligations_total: m(0),
                settled_obligations: keyed(&[]),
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
        transition_cancellation(&applied(&[("op_1", 2_000)]), succeeded(3_000, "op_2")),
        Ok((applied(&[("op_1", 2_000), ("op_2", 3_000)]), vec![]))
    );
}

#[test]
fn last_obligation_settles_the_cancellation() {
    assert_eq!(
        transition_cancellation(&applied(&[("op_1", 6_000)]), succeeded(4_000, "op_2")),
        Ok((
            settled(&[("op_1", 6_000), ("op_2", 4_000)]),
            vec![Fx::MarkCancellationSettled]
        ))
    );
}

#[test]
fn obligation_replayed_after_settling_is_a_no_op() {
    let state = settled(&[("op_1", 6_000), ("op_2", 4_000)]);
    assert_eq!(
        transition_cancellation(&state, succeeded(4_000, "op_2")),
        Ok((state.clone(), vec![]))
    );
    for event in [
        succeeded(3_000, "op_2"),
        succeeded(4_000, "op_3"),
        succeeded(4_000, ""),
    ] {
        assert_eq!(
            transition_cancellation(&state, event),
            Err(TransitionError::InvalidTransition)
        );
    }
    assert_eq!(state.obligations_settled(), Some(m(10_000)));
}

#[test]
fn obligations_never_exceed_the_total() {
    let state = applied(&[("op_1", 6_000)]);
    assert_eq!(
        transition_cancellation(&state, succeeded(4_001, "op_2")),
        Err(TransitionError::OverSettlement)
    );
    assert_eq!(
        transition_cancellation(&state, succeeded(0, "op_2")),
        Err(TransitionError::InvalidTransition)
    );
}

#[test]
fn replayed_obligation_is_counted_once() {
    let state = applied(&[("op_1", 6_000)]);
    assert_eq!(
        transition_cancellation(&state, succeeded(6_000, "op_1")),
        Ok((state.clone(), vec![]))
    );
    for event in [succeeded(4_000, "op_1"), succeeded(4_000, "")] {
        assert_eq!(
            transition_cancellation(&state, event),
            Err(TransitionError::InvalidTransition)
        );
    }
    assert_eq!(state.obligations_settled(), Some(m(6_000)));
}

#[test]
fn corrupt_stored_obligations_are_refused() {
    let state = applied(&[("op_1", -1_000)]);
    assert_eq!(state.obligations_settled(), None);
    assert_eq!(
        transition_cancellation(&state, succeeded(1_000, "op_2")),
        Err(TransitionError::InvalidTransition)
    );
}

#[test]
fn representative_illegal_transitions_are_refused() {
    let settled = settled(&[]);
    let recorded = S::Recorded {
        obligations_total: m(10_000),
    };
    for (state, event) in [
        (recorded, succeeded(1, "op_1")),
        (applied(&[]), E::Apply),
        (settled.clone(), E::Apply),
        (settled, succeeded(1, "op_1")),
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
    let state = applied(&[("op_1", 2_000)]);
    let json = serde_json::to_string(&state).unwrap();
    assert_eq!(
        json,
        r#"{"type":"applied","obligations_total":{"minor":10000,"currency":{"code":"EUR","exponent":2}},"settled_obligations":{"op_1":{"minor":2000,"currency":{"code":"EUR","exponent":2}}}}"#
    );
    assert_eq!(serde_json::from_str::<S>(&json).unwrap(), state);
    let state = settled(&[("op_1", 10_000)]);
    let json = serde_json::to_string(&state).unwrap();
    assert_eq!(
        json,
        r#"{"type":"settled","obligations_total":{"minor":10000,"currency":{"code":"EUR","exponent":2}},"settled_obligations":{"op_1":{"minor":10000,"currency":{"code":"EUR","exponent":2}}}}"#
    );
    assert_eq!(serde_json::from_str::<S>(&json).unwrap(), state);
    assert_eq!(
        serde_json::to_string(&Fx::MarkCancellationSettled).unwrap(),
        r#""mark_cancellation_settled""#
    );
    assert_eq!(
        serde_json::from_str::<E>(r#"{"type":"apply"}"#).unwrap(),
        E::Apply
    );
}
