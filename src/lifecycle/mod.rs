//! Pure, deterministic payment lifecycle state machines.
//!
//! Three machines model the financial side of an order:
//! [`transition_attempt`] for one payment attempt, [`transition_operation`]
//! for one outbound provider call and [`transition_cancellation`] for the
//! money owed back after a
//! cancellation. Every transition takes the current state and an event and
//! returns the next state plus the effects the consumer must run, or a
//! [`TransitionError`] that changes nothing.
//!
//! Nothing here performs I/O. The consumer persists states inside its own
//! transaction and runs the returned effects outside it.
//!
//! ```
//! use orderable::lifecycle::{
//!     AttemptEffect, AttemptEvent, AttemptMode, AttemptState, ExpectedPayment, ProviderOutcome,
//!     VerifiedEvidence, transition_attempt,
//! };
//! use orderable::{Currency, Money};
//!
//! let eur = Currency::new("EUR", 2)?;
//! let expected = ExpectedPayment {
//!     amount: Money::new(4_900, eur),
//!     account: "acct_1".into(),
//!     reference: "order-17".into(),
//! };
//! let (pending, _) = AttemptState::start(AttemptMode::Immediate, expected)?;
//!
//! let evidence = VerifiedEvidence {
//!     amount: Money::new(4_900, eur),
//!     account: "acct_1".into(),
//!     reference: "order-17".into(),
//!     provider_tx_id: "tx_1".into(),
//!     outcome: ProviderOutcome::Paid,
//! };
//! let (paid, effects) = transition_attempt(&pending, AttemptEvent::VerifiedOutcome(evidence))?;
//! assert!(matches!(paid, AttemptState::Paid { .. }));
//! assert_eq!(effects, vec![AttemptEffect::FinalizeOrder]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::fmt;

use crate::Money;

mod attempt;
mod cancellation;
mod operation;

pub use attempt::{
    AttemptClaim, AttemptEffect, AttemptEvent, AttemptMode, AttemptState, ClaimKind,
    transition_attempt,
};
pub use cancellation::{
    CancellationEffect, CancellationEvent, CancellationState, transition_cancellation,
};
pub use operation::{
    OperationEffect, OperationEvent, OperationKind, OperationState, transition_operation,
};

/// Why a lifecycle transition was refused. A refused transition never changes
/// state and emits no effects.
///
/// ```
/// use orderable::lifecycle::{OperationEvent, OperationState, TransitionError, transition_operation};
///
/// let result = transition_operation(&OperationState::Unknown, OperationEvent::Dispatch);
/// assert_eq!(result, Err(TransitionError::AlreadyDispatched));
/// assert_eq!(TransitionError::AlreadyDispatched.to_string(), "operation already dispatched");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransitionError {
    /// The event is not allowed in this state, or one of its guards does not
    /// hold, for example a non-positive amount or an amount in another
    /// currency.
    InvalidTransition,
    /// Verified evidence or an approval reference does not match the expected
    /// amount, currency, account or reference.
    EvidenceMismatch,
    /// `Dispatch` was sent to an operation that already left `Queued`.
    AlreadyDispatched,
    /// A claim on an authorized attempt is already held, is missing, or
    /// belongs to another operation or kind.
    ClaimConflict,
    /// An amount would push a settled, captured, refunded or obligation total
    /// past its limit.
    OverSettlement,
}

impl fmt::Display for TransitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidTransition => "invalid transition",
            Self::EvidenceMismatch => "evidence does not match the expected payment",
            Self::AlreadyDispatched => "operation already dispatched",
            Self::ClaimConflict => "claim conflict",
            Self::OverSettlement => "amount exceeds the remaining total",
        })
    }
}

impl std::error::Error for TransitionError {}

/// The payment an attempt expects, persisted when the attempt starts.
///
/// ```
/// use orderable::lifecycle::ExpectedPayment;
/// use orderable::{Currency, Money};
///
/// let expected = ExpectedPayment {
///     amount: Money::new(4_900, Currency::new("EUR", 2)?),
///     account: "acct_1".into(),
///     reference: "order-17".into(),
/// };
/// assert_eq!(expected.amount.minor(), 4_900);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ExpectedPayment {
    /// Amount and currency the provider must report.
    pub amount: Money,
    /// Merchant or provider account the payment must reach.
    pub account: String,
    /// Reference the provider must echo back.
    pub reference: String,
}

/// Provider evidence the consumer built only after authenticating and
/// verifying a provider response or webhook.
///
/// ```
/// use orderable::lifecycle::{ProviderOutcome, VerifiedEvidence};
/// use orderable::{Currency, Money};
///
/// let evidence = VerifiedEvidence {
///     amount: Money::new(4_900, Currency::new("EUR", 2)?),
///     account: "acct_1".into(),
///     reference: "order-17".into(),
///     provider_tx_id: "tx_1".into(),
///     outcome: ProviderOutcome::Paid,
/// };
/// assert_eq!(evidence.outcome, ProviderOutcome::Paid);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct VerifiedEvidence {
    /// Amount and currency the provider reported.
    pub amount: Money,
    /// Account the provider reported.
    pub account: String,
    /// Reference the provider reported.
    pub reference: String,
    /// Provider transaction id, the idempotency key for compensation.
    pub provider_tx_id: String,
    /// What the provider says happened.
    pub outcome: ProviderOutcome,
}

impl VerifiedEvidence {
    /// Amount equality covers both minor units and currency.
    pub(crate) fn matches(&self, expected: &ExpectedPayment) -> bool {
        self.amount == expected.amount
            && self.account == expected.account
            && self.reference == expected.reference
    }
}

/// What a provider reports about a payment.
///
/// ```
/// use orderable::lifecycle::ProviderOutcome;
///
/// assert_ne!(ProviderOutcome::Authorized, ProviderOutcome::Paid);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum ProviderOutcome {
    /// Still processing.
    Pending,
    /// The customer must act, for example a 3-D Secure challenge.
    RequiresAction,
    /// Funds are held but not captured.
    Authorized,
    /// Funds are captured.
    Paid,
    /// The payment failed.
    Failed,
    /// The payment was cancelled.
    Cancelled,
}

/// Adds a positive `amount` to a non-negative `current` as long as all three
/// share a currency and the sum stays within `limit`.
///
/// Sums run in `i128`, so a corrupt stored total cannot overflow.
pub(crate) fn add_within(
    current: Money,
    amount: Money,
    limit: Money,
) -> Result<Money, TransitionError> {
    let currency = limit.currency();
    if amount.currency() != currency
        || current.currency() != currency
        || amount.minor() <= 0
        || current.is_negative()
    {
        return Err(TransitionError::InvalidTransition);
    }
    let sum = i128::from(current.minor()) + i128::from(amount.minor());
    if sum > i128::from(limit.minor()) {
        return Err(TransitionError::OverSettlement);
    }
    let sum = i64::try_from(sum).map_err(|_| TransitionError::OverSettlement)?;
    Ok(Money::new(sum, currency))
}
