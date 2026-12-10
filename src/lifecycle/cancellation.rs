//! The cancellation machine: the financial side of a full or partial order
//! cancellation, `Recorded -> Applied -> Settled`.
//!
//! The consumer computes `obligations_total`, the money to void or refund,
//! with [`allocate_refund`](crate::allocate_refund) against the frozen quote. Failed voids or refunds
//! stay visible on their own operations; the cancellation waits in `Applied`
//! until the money settles.
//!
//! ```
//! use orderable::lifecycle::{CancellationEvent, CancellationState, transition_cancellation};
//! use orderable::{Currency, Money};
//!
//! let eur = Currency::new("EUR", 2)?;
//! let recorded = CancellationState::Recorded { obligations_total: Money::new(1_000, eur) };
//! let (applied, _) = transition_cancellation(&recorded, CancellationEvent::Apply)?;
//! let (settled, _) = transition_cancellation(
//!     &applied,
//!     CancellationEvent::ObligationSucceeded { amount: Money::new(1_000, eur) },
//! )?;
//! assert!(matches!(settled, CancellationState::Settled { .. }));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use super::{TransitionError, add_within};
use crate::Money;

/// The state of a cancellation.
///
/// ```
/// use orderable::lifecycle::CancellationState;
/// use orderable::{Currency, Money};
///
/// let state = CancellationState::Recorded { obligations_total: Money::new(0, Currency::new("EUR", 2)?) };
/// assert!(matches!(state, CancellationState::Recorded { .. }));
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "type", rename_all = "snake_case")
)]
pub enum CancellationState {
    /// The plan is recorded but not yet applied.
    Recorded {
        /// Money to void or refund.
        obligations_total: Money,
    },
    /// The business cancellation is applied; voids or refunds are tracked.
    Applied {
        /// Money to void or refund.
        obligations_total: Money,
        /// Money voided or refunded so far, never above `obligations_total`.
        obligations_settled: Money,
    },
    /// Every financial obligation succeeded. Terminal.
    Settled {
        /// Money voided or refunded.
        obligations_total: Money,
    },
}

/// Something that happened to a cancellation.
///
/// ```
/// use orderable::lifecycle::CancellationEvent;
/// use orderable::{Currency, Money};
///
/// let event = CancellationEvent::ObligationSucceeded { amount: Money::new(500, Currency::new("EUR", 2)?) };
/// assert_ne!(event, CancellationEvent::Apply);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "type", rename_all = "snake_case")
)]
pub enum CancellationEvent {
    /// Apply the business cancellation. The consumer first checks that no
    /// capture is `Pending` or `Unknown` and, for a full cancellation of an
    /// authorized attempt, that it holds a `Cancellation` claim.
    Apply,
    /// A void or refund operation for this cancellation succeeded.
    ObligationSucceeded {
        /// Amount voided or refunded.
        amount: Money,
    },
}

/// Work the consumer runs after persisting a transition.
///
/// ```
/// use orderable::lifecycle::CancellationEffect;
///
/// assert_ne!(CancellationEffect::ApplyOrderCancellation, CancellationEffect::MarkCancellationSettled);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum CancellationEffect {
    /// Apply the order change.
    ApplyOrderCancellation,
    /// Queue the void or refund operations.
    QueueObligationOperations,
    /// Mark the cancellation settled.
    MarkCancellationSettled,
}

/// Applies `event` to a cancellation and returns the next state and the
/// effects to run. Pairs outside the table return
/// [`TransitionError::InvalidTransition`]; an obligation above what remains
/// returns [`TransitionError::OverSettlement`].
///
/// ```
/// use orderable::lifecycle::{CancellationEffect, CancellationEvent, CancellationState, transition_cancellation};
/// use orderable::{Currency, Money};
///
/// let recorded = CancellationState::Recorded { obligations_total: Money::new(0, Currency::new("EUR", 2)?) };
/// let (state, effects) = transition_cancellation(&recorded, CancellationEvent::Apply)?;
/// assert!(matches!(state, CancellationState::Settled { .. }));
/// assert_eq!(effects, vec![CancellationEffect::ApplyOrderCancellation]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn transition_cancellation(
    state: &CancellationState,
    event: CancellationEvent,
) -> Result<(CancellationState, Vec<CancellationEffect>), TransitionError> {
    use CancellationEffect as Fx;
    use CancellationEvent as E;
    use CancellationState as S;

    match (state, event) {
        (S::Recorded { obligations_total }, E::Apply) => {
            let obligations_total = *obligations_total;
            if obligations_total.is_negative() {
                Err(TransitionError::InvalidTransition)
            } else if obligations_total.is_zero() {
                Ok((
                    S::Settled { obligations_total },
                    vec![Fx::ApplyOrderCancellation],
                ))
            } else {
                Ok((
                    S::Applied {
                        obligations_total,
                        obligations_settled: Money::new(0, obligations_total.currency()),
                    },
                    vec![Fx::ApplyOrderCancellation, Fx::QueueObligationOperations],
                ))
            }
        }
        (
            S::Applied {
                obligations_total,
                obligations_settled,
            },
            E::ObligationSucceeded { amount },
        ) => {
            let obligations_total = *obligations_total;
            let obligations_settled = add_within(*obligations_settled, amount, obligations_total)?;
            if obligations_settled == obligations_total {
                Ok((
                    S::Settled { obligations_total },
                    vec![Fx::MarkCancellationSettled],
                ))
            } else {
                Ok((
                    S::Applied {
                        obligations_total,
                        obligations_settled,
                    },
                    vec![],
                ))
            }
        }
        _ => Err(TransitionError::InvalidTransition),
    }
}
