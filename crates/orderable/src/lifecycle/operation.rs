//! The outbound operation machine: one financial call to a provider or one
//! audited offline entry.
//!
//! An operation is dispatched at most once. A timed-out or ambiguous send
//! becomes `Unknown` and is reconciled, never resent. The one way back to
//! `Queued` is `NotSent`, for a request the transport proves never left.
//!
//! ```
//! use orderable::lifecycle::{OperationEvent, OperationState, TransitionError, transition_operation};
//!
//! let (sending, _) = transition_operation(&OperationState::Queued, OperationEvent::Dispatch)?;
//! let (unknown, _) = transition_operation(&sending, OperationEvent::TimeoutOrAmbiguous)?;
//! assert_eq!(unknown, OperationState::Unknown);
//! assert_eq!(
//!     transition_operation(&unknown, OperationEvent::Dispatch),
//!     Err(TransitionError::AlreadyDispatched)
//! );
//! # Ok::<(), TransitionError>(())
//! ```

use super::TransitionError;

/// What an operation does. The consumer stores it next to the state; the
/// transitions are the same for every kind.
///
/// ```
/// use orderable::lifecycle::OperationKind;
///
/// assert_ne!(OperationKind::Capture, OperationKind::Refund);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum OperationKind {
    /// An immediate payment.
    Payment,
    /// An authorization.
    Authorization,
    /// Confirmation of a customer-approved action.
    Confirm,
    /// Capture of authorized funds.
    Capture,
    /// Void of an authorization.
    Void,
    /// Cancellation of a provider attempt.
    CancelAttempt,
    /// A refund.
    Refund,
    /// An audited offline settlement entry.
    Settlement,
}

/// The state of an operation.
///
/// ```
/// use orderable::lifecycle::OperationState;
///
/// assert_ne!(OperationState::Queued, OperationState::Sending);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum OperationState {
    /// Waiting to be sent.
    Queued,
    /// Persisted as sending; the call may be in flight.
    Sending,
    /// The provider accepted the call and has not finished it.
    Pending,
    /// The call succeeded. Terminal.
    Succeeded,
    /// The call failed. Terminal.
    Failed,
    /// The outcome is ambiguous and must be reconciled.
    Unknown,
}

/// Something that happened to an operation.
///
/// ```
/// use orderable::lifecycle::OperationEvent;
///
/// let event = OperationEvent::OperatorResolved { succeeded: true };
/// assert_ne!(event, OperationEvent::Dispatch);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "type", rename_all = "snake_case")
)]
pub enum OperationEvent {
    /// The consumer is about to send the call.
    Dispatch,
    /// The transport proves the request never left (connect failure, DNS,
    /// local validation), so the operation may be sent again.
    NotSent,
    /// The provider accepted the call for asynchronous processing.
    ProviderAccepted,
    /// The provider reported success.
    ProviderSucceeded,
    /// The provider reported failure.
    ProviderFailed,
    /// The call timed out or its answer was ambiguous.
    TimeoutOrAmbiguous,
    /// Verified provider evidence shows success.
    ReconcileSucceeded,
    /// Verified provider evidence shows failure. A lookup that finds nothing
    /// while the call may still be in flight is not failure evidence.
    ReconcileFailed,
    /// An audited operator resolved an unknown operation.
    OperatorResolved {
        /// Whether the operator found the call succeeded.
        succeeded: bool,
    },
}

/// Work the consumer runs after persisting a transition.
///
/// ```
/// use orderable::lifecycle::OperationEffect;
///
/// assert_ne!(OperationEffect::PersistBeforeSend, OperationEffect::ScheduleReconciliation);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum OperationEffect {
    /// Commit the `Sending` state before making the call.
    PersistBeforeSend,
    /// Reconcile the ambiguous call with the provider later.
    ScheduleReconciliation,
}

/// Applies `event` to an operation and returns the next state and the effects
/// to run. `Dispatch` outside `Queued` returns
/// [`TransitionError::AlreadyDispatched`]; any other pair outside the table
/// returns [`TransitionError::InvalidTransition`].
///
/// ```
/// use orderable::lifecycle::{OperationEffect, OperationEvent, OperationState, transition_operation};
///
/// let (state, effects) = transition_operation(&OperationState::Queued, OperationEvent::Dispatch)?;
/// assert_eq!(state, OperationState::Sending);
/// assert_eq!(effects, vec![OperationEffect::PersistBeforeSend]);
/// # Ok::<(), orderable::lifecycle::TransitionError>(())
/// ```
pub fn transition_operation(
    state: &OperationState,
    event: OperationEvent,
) -> Result<(OperationState, Vec<OperationEffect>), TransitionError> {
    use OperationEvent as E;
    use OperationState as S;

    let next = match (state, event) {
        (S::Queued, E::Dispatch) => {
            return Ok((S::Sending, vec![OperationEffect::PersistBeforeSend]));
        }
        (_, E::Dispatch) => return Err(TransitionError::AlreadyDispatched),
        (S::Sending, E::NotSent) => S::Queued,
        (S::Sending, E::TimeoutOrAmbiguous) => {
            return Ok((S::Unknown, vec![OperationEffect::ScheduleReconciliation]));
        }
        (S::Sending, E::ProviderAccepted) => S::Pending,
        (S::Sending, E::ProviderSucceeded) => S::Succeeded,
        (S::Sending, E::ProviderFailed) => S::Failed,
        (S::Pending | S::Unknown, E::ReconcileSucceeded) => S::Succeeded,
        (S::Pending | S::Unknown, E::ReconcileFailed) => S::Failed,
        (S::Unknown, E::OperatorResolved { succeeded: true }) => S::Succeeded,
        (S::Unknown, E::OperatorResolved { succeeded: false }) => S::Failed,
        _ => return Err(TransitionError::InvalidTransition),
    };
    Ok((next, vec![]))
}
