//! The payment attempt machine: one attempt to collect payment for an order.
//!
//! ```
//! use orderable::lifecycle::{AttemptEffect, AttemptEvent, AttemptMode, AttemptState, ExpectedPayment, transition_attempt};
//! use orderable::{Currency, Money};
//!
//! let eur = Currency::new("EUR", 2)?;
//! let expected = ExpectedPayment {
//!     amount: Money::new(4_900, eur),
//!     account: "acct_1".into(),
//!     reference: "order-17".into(),
//! };
//! let (pending, _) = AttemptState::start(AttemptMode::Immediate, expected)?;
//! let (unknown, effects) = transition_attempt(&pending, AttemptEvent::SendAmbiguous)?;
//! assert!(matches!(unknown, AttemptState::Unknown { .. }));
//! assert_eq!(effects, vec![AttemptEffect::ScheduleReconciliation]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use super::{
    ExpectedPayment, Keyed, ProviderOutcome, TransitionError, VerifiedEvidence, add_within, record,
    replayed, sum,
};
use crate::Money;

/// How an attempt collects money.
///
/// ```
/// use orderable::lifecycle::AttemptMode;
///
/// assert_ne!(AttemptMode::Immediate, AttemptMode::Authorize);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum AttemptMode {
    /// Charges immediately. The order finalizes on `Paid`.
    Immediate,
    /// Authorizes first, then captures once or unwinds through a void or
    /// expiry.
    Authorize,
    /// Offline invoice. The order is created unpaid and staff record
    /// settlements.
    Invoice,
    /// Zero-amount checkout that starts in `Paid`.
    Free,
}

impl AttemptMode {
    fn is_provider(self) -> bool {
        matches!(self, Self::Immediate | Self::Authorize)
    }
}

/// What a claim on an authorized attempt is for.
///
/// ```
/// use orderable::lifecycle::ClaimKind;
///
/// assert_ne!(ClaimKind::Capture, ClaimKind::Void);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum ClaimKind {
    /// A capture of the authorized funds.
    Capture,
    /// A void of the authorization.
    Void,
    /// A void on behalf of a full order cancellation. Never released; a
    /// capture found under it is refunded.
    Cancellation,
    /// A void after the authorization expired.
    Expiry,
}

/// The one operation allowed to settle or unwind an authorized attempt.
///
/// ```
/// use orderable::lifecycle::{AttemptClaim, ClaimKind};
///
/// let claim = AttemptClaim { operation_id: "op_1".into(), kind: ClaimKind::Capture };
/// assert_eq!(claim.kind, ClaimKind::Capture);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AttemptClaim {
    /// The consumer's id for the claiming operation.
    pub operation_id: String,
    /// What the claiming operation does.
    pub kind: ClaimKind,
}

/// The state of a payment attempt.
///
/// States are plain data. Every transition re-checks the guards it relies
/// on, so a stored state that breaks an invariant fails its next transition.
///
/// ```
/// use orderable::lifecycle::{AttemptMode, AttemptState, ExpectedPayment};
/// use orderable::{Currency, Money};
///
/// let eur = Currency::new("EUR", 2)?;
/// let expected = ExpectedPayment {
///     amount: Money::new(0, eur),
///     account: "acct_1".into(),
///     reference: "order-17".into(),
/// };
/// let (state, _) = AttemptState::start(AttemptMode::Free, expected)?;
/// assert!(matches!(state, AttemptState::Paid { provider_tx_id: None, .. }));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "type", rename_all = "snake_case")
)]
pub enum AttemptState {
    /// Waiting for the provider, or for invoice settlements.
    Pending {
        /// Attempt mode.
        mode: AttemptMode,
        /// Expected payment.
        expected: ExpectedPayment,
        /// Invoice settlements by reference, empty for other modes. Their sum
        /// is [`AttemptState::settled`].
        settlements: Keyed,
    },
    /// The customer must act before the provider can continue.
    RequiresAction {
        /// Attempt mode.
        mode: AttemptMode,
        /// Expected payment.
        expected: ExpectedPayment,
    },
    /// A send was ambiguous. Only verified evidence or a verified cancel
    /// leaves this state.
    Unknown {
        /// Attempt mode.
        mode: AttemptMode,
        /// Expected payment.
        expected: ExpectedPayment,
    },
    /// Funds are authorized (always [`AttemptMode::Authorize`]).
    Authorized {
        /// Expected payment.
        expected: ExpectedPayment,
        /// The authorizing provider transaction.
        provider_tx_id: String,
        /// The operation allowed to capture or void, if any. The key is
        /// required when deserializing, `null` when there is no claim.
        #[cfg_attr(feature = "serde", serde(deserialize_with = "Option::deserialize"))]
        claim: Option<AttemptClaim>,
    },
    /// Money is collected. Terminal apart from refunds.
    Paid {
        /// Attempt mode.
        mode: AttemptMode,
        /// Expected payment.
        expected: ExpectedPayment,
        /// Amount collected.
        captured: Money,
        /// Invoice settlements by reference, carried over from `Pending` so a
        /// replayed settlement stays a no-op. Empty for other modes.
        settlements: Keyed,
        /// Refunds by operation or refund id. Their sum,
        /// [`AttemptState::refunded`], never exceeds `captured`.
        refunds: Keyed,
        /// Paying or captured provider transaction, `None` for free and
        /// invoice attempts. The key is required when deserializing.
        #[cfg_attr(feature = "serde", serde(deserialize_with = "Option::deserialize"))]
        provider_tx_id: Option<String>,
    },
    /// The attempt failed. Terminal.
    Failed {
        /// Attempt mode.
        mode: AttemptMode,
        /// Expected payment.
        expected: ExpectedPayment,
    },
    /// The attempt was cancelled. Terminal.
    Cancelled {
        /// Attempt mode.
        mode: AttemptMode,
        /// Expected payment.
        expected: ExpectedPayment,
    },
}

/// Something that happened to a payment attempt.
///
/// ```
/// use orderable::lifecycle::AttemptEvent;
/// use orderable::{Currency, Money};
///
/// let event = AttemptEvent::RecordRefund {
///     amount: Money::new(500, Currency::new("EUR", 2)?),
///     operation_id: "refund_1".into(),
/// };
/// assert!(matches!(event, AttemptEvent::RecordRefund { .. }));
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "type", rename_all = "snake_case")
)]
pub enum AttemptEvent {
    /// Staff recorded an invoice settlement.
    RecordSettlement {
        /// Settled amount.
        amount: Money,
        /// Bank or audit reference of the settlement, its idempotency key.
        reference: String,
    },
    /// The invoice order was cancelled in full (`new_amount_due == 0`) or in
    /// part.
    CancelInvoice {
        /// What the customer still owes for the kept part of the order.
        new_amount_due: Money,
        /// Idempotency key of the manual refund this cancellation may record.
        /// Required even when nothing is refunded.
        refund_id: String,
    },
    /// The invoice order was repriced: `amount` replaces `expected.amount`,
    /// lower or higher. Settlements stay counted, and an invoice already
    /// settled up to `amount` is paid with everything settled as `captured`.
    RepriceInvoice {
        /// What the whole order costs now, above zero.
        amount: Money,
    },
    /// Verified provider evidence arrived. Capture confirmations go through
    /// [`AttemptEvent::CaptureSucceeded`] instead: a capture with its own
    /// transaction id would read as a second charge here.
    VerifiedOutcome(VerifiedEvidence),
    /// Verified evidence of a payment or authorization arrived, but the
    /// order's holds expired and could not be reacquired.
    VerifiedOutcomeWithoutResources(VerifiedEvidence),
    /// The customer approved the required action.
    ConfirmApproval {
        /// Reference returned with the approval.
        reference: String,
    },
    /// Sending to the provider timed out or returned an ambiguous answer.
    SendAmbiguous,
    /// The consumer verified that no provider charge exists.
    VerifiedCancel,
    /// An operation claims the authorized attempt.
    AcquireClaim {
        /// The consumer's id for the claiming operation.
        operation_id: String,
        /// What the claiming operation does.
        kind: ClaimKind,
    },
    /// The claimed capture succeeded.
    CaptureSucceeded {
        /// The claiming operation.
        operation_id: String,
        /// Amount captured.
        captured: Money,
    },
    /// The claimed void succeeded.
    VoidSucceeded {
        /// The claiming operation.
        operation_id: String,
    },
    /// A staff, expiry or cancellation void found that the authorization was
    /// captured after all.
    FoundCaptured {
        /// Amount captured.
        captured: Money,
    },
    /// The claiming operation failed.
    ClaimedOperationFailed {
        /// The claiming operation.
        operation_id: String,
    },
    /// A refund of a paid attempt succeeded.
    RecordRefund {
        /// Refunded amount.
        amount: Money,
        /// The refund operation, the idempotency key.
        operation_id: String,
    },
    /// Verified evidence arrived for an attempt that already failed or was
    /// cancelled.
    VerifiedLatePayment(VerifiedEvidence),
}

/// Work the consumer runs after persisting a transition.
///
/// ```
/// use orderable::lifecycle::AttemptEffect;
///
/// let effect = AttemptEffect::StartCompensationVoid { provider_tx_id: "tx_2".into() };
/// assert_ne!(effect, AttemptEffect::FinalizeOrder);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "type", rename_all = "snake_case")
)]
pub enum AttemptEffect {
    /// Finalize the paid order.
    FinalizeOrder,
    /// Create the order unpaid for an invoice.
    CreateUnpaidOrder,
    /// Start the provider payment or authorization operation.
    StartProviderOperation,
    /// Mark the invoice order paid.
    MarkOrderPaid,
    /// Record a manual refund of overpaid invoice money.
    RecordManualRefund {
        /// Amount to refund.
        amount: Money,
        /// The refund's idempotency key, from `CancelInvoice`.
        refund_id: String,
    },
    /// Create the order provisionally while funds are authorized.
    CreateProvisionalOrder,
    /// Release the attempt and whatever it holds.
    ReleaseAttempt,
    /// Refund an unwanted charge. Idempotent by `provider_tx_id`.
    StartCompensationRefund {
        /// Amount to refund.
        amount: Money,
        /// The charge to refund, the idempotency key.
        provider_tx_id: String,
    },
    /// Void an unwanted authorization. Idempotent by `provider_tx_id`.
    StartCompensationVoid {
        /// The authorization to void, the idempotency key.
        provider_tx_id: String,
    },
    /// Start the operation that confirms the approved action.
    StartConfirmOperation,
    /// Reconcile the ambiguous send with the provider later.
    ScheduleReconciliation,
    /// Unwind the provisional order.
    UnwindProvisionalOrder,
}

type Transition = Result<(AttemptState, Vec<AttemptEffect>), TransitionError>;

impl AttemptState {
    /// Starts an attempt. `Free` needs a zero amount and starts `Paid`; the
    /// other modes need a positive amount and start `Pending`. Anything else
    /// returns [`TransitionError::InvalidTransition`].
    ///
    /// ```
    /// use orderable::lifecycle::{AttemptEffect, AttemptMode, AttemptState, ExpectedPayment};
    /// use orderable::{Currency, Money};
    ///
    /// let expected = ExpectedPayment {
    ///     amount: Money::new(4_900, Currency::new("EUR", 2)?),
    ///     account: "acct_1".into(),
    ///     reference: "invoice-17".into(),
    /// };
    /// let (state, effects) = AttemptState::start(AttemptMode::Invoice, expected)?;
    /// assert!(matches!(state, AttemptState::Pending { mode: AttemptMode::Invoice, .. }));
    /// assert_eq!(effects, vec![AttemptEffect::CreateUnpaidOrder]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn start(mode: AttemptMode, expected: ExpectedPayment) -> Transition {
        let minor = expected.amount.minor();
        match mode {
            AttemptMode::Free if minor == 0 => Ok((
                Self::Paid {
                    mode,
                    captured: expected.amount,
                    settlements: Keyed::new(),
                    refunds: Keyed::new(),
                    provider_tx_id: None,
                    expected,
                },
                vec![AttemptEffect::FinalizeOrder],
            )),
            AttemptMode::Invoice if minor > 0 => Ok((
                Self::Pending {
                    mode,
                    expected,
                    settlements: Keyed::new(),
                },
                vec![AttemptEffect::CreateUnpaidOrder],
            )),
            AttemptMode::Immediate | AttemptMode::Authorize if minor > 0 => Ok((
                Self::Pending {
                    mode,
                    expected,
                    settlements: Keyed::new(),
                },
                vec![AttemptEffect::StartProviderOperation],
            )),
            _ => Err(TransitionError::InvalidTransition),
        }
    }

    /// Invoice settlements so far, the sum of `settlements` on `Pending` or
    /// `Paid`. `None` in other states or when a stored entry is not positive, is in
    /// another currency, or the sum does not fit `i64`.
    ///
    /// ```
    /// use orderable::lifecycle::{AttemptEvent, AttemptMode, AttemptState, ExpectedPayment, transition_attempt};
    /// use orderable::{Currency, Money};
    ///
    /// let eur = Currency::new("EUR", 2)?;
    /// let expected = ExpectedPayment {
    ///     amount: Money::new(4_900, eur),
    ///     account: "acct_1".into(),
    ///     reference: "invoice-17".into(),
    /// };
    /// let (pending, _) = AttemptState::start(AttemptMode::Invoice, expected)?;
    /// let settle = AttemptEvent::RecordSettlement {
    ///     amount: Money::new(900, eur),
    ///     reference: "bank-1".into(),
    /// };
    /// let (pending, _) = transition_attempt(&pending, settle.clone())?;
    /// // A replayed settlement is not counted twice.
    /// let (pending, _) = transition_attempt(&pending, settle)?;
    /// assert_eq!(pending.settled(), Some(Money::new(900, eur)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn settled(&self) -> Option<Money> {
        match self {
            Self::Pending {
                expected,
                settlements,
                ..
            }
            | Self::Paid {
                expected,
                settlements,
                ..
            } => sum(settlements, expected.amount.currency()).ok(),
            _ => None,
        }
    }

    /// Money refunded so far, the sum of `Paid.refunds`. `None` outside
    /// `Paid` or when a stored entry is not positive, is in another currency,
    /// or the sum does not fit `i64`.
    ///
    /// ```
    /// use orderable::lifecycle::{AttemptEvent, AttemptMode, AttemptState, ExpectedPayment, transition_attempt};
    /// use orderable::{Currency, Money};
    ///
    /// let eur = Currency::new("EUR", 2)?;
    /// let paid = AttemptState::Paid {
    ///     mode: AttemptMode::Immediate,
    ///     expected: ExpectedPayment {
    ///         amount: Money::new(4_900, eur),
    ///         account: "acct_1".into(),
    ///         reference: "order-17".into(),
    ///     },
    ///     captured: Money::new(4_900, eur),
    ///     settlements: Default::default(),
    ///     refunds: Default::default(),
    ///     provider_tx_id: Some("tx_1".into()),
    /// };
    /// let refund = AttemptEvent::RecordRefund {
    ///     amount: Money::new(1_000, eur),
    ///     operation_id: "refund_1".into(),
    /// };
    /// let (paid, _) = transition_attempt(&paid, refund)?;
    /// assert_eq!(paid.refunded(), Some(Money::new(1_000, eur)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn refunded(&self) -> Option<Money> {
        match self {
            Self::Paid {
                expected, refunds, ..
            } => sum(refunds, expected.amount.currency()).ok(),
            _ => None,
        }
    }

    fn expected(&self) -> &ExpectedPayment {
        match self {
            Self::Pending { expected, .. }
            | Self::RequiresAction { expected, .. }
            | Self::Unknown { expected, .. }
            | Self::Authorized { expected, .. }
            | Self::Paid { expected, .. }
            | Self::Failed { expected, .. }
            | Self::Cancelled { expected, .. } => expected,
        }
    }
}

/// Applies `event` to an attempt and returns the next state and the effects
/// to run, following the attempt table in the lifecycle contract.
///
/// Events carrying [`VerifiedEvidence`] are checked against the expected
/// payment first, in every state: any mismatch returns
/// [`TransitionError::EvidenceMismatch`]. A charge for another amount
/// therefore never moves or compensates through the machine; the consumer
/// needs a manual refund path for it.
///
/// Settlements, refunds and the manual refund of `CancelInvoice` are keyed by
/// id. Replaying an id with the same amount returns the state unchanged with
/// no effects, also after the settlement that paid the invoice in full; with
/// another amount it returns [`TransitionError::InvalidTransition`].
///
/// ```
/// use orderable::lifecycle::{
///     AttemptEffect, AttemptEvent, AttemptMode, AttemptState, ExpectedPayment, ProviderOutcome,
///     VerifiedEvidence, transition_attempt,
/// };
/// use orderable::{Currency, Money};
///
/// let eur = Currency::new("EUR", 2)?;
/// let expected = ExpectedPayment {
///     amount: Money::new(4_900, eur),
///     account: "acct_1".into(),
///     reference: "order-17".into(),
/// };
/// let cancelled = AttemptState::Cancelled { mode: AttemptMode::Immediate, expected };
/// let late = VerifiedEvidence {
///     amount: Money::new(4_900, eur),
///     account: "acct_1".into(),
///     reference: "order-17".into(),
///     provider_tx_id: "tx_9".into(),
///     outcome: ProviderOutcome::Paid,
/// };
/// let (state, effects) = transition_attempt(&cancelled, AttemptEvent::VerifiedLatePayment(late))?;
/// assert_eq!(state, cancelled);
/// assert_eq!(
///     effects,
///     vec![AttemptEffect::StartCompensationRefund {
///         amount: Money::new(4_900, eur),
///         provider_tx_id: "tx_9".into(),
///     }]
/// );
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn transition_attempt(state: &AttemptState, event: AttemptEvent) -> Transition {
    use AttemptEffect as Fx;
    use AttemptEvent as E;
    use AttemptState as S;
    use TransitionError::{ClaimConflict, EvidenceMismatch, InvalidTransition};

    if let E::VerifiedOutcome(evidence)
    | E::VerifiedOutcomeWithoutResources(evidence)
    | E::VerifiedLatePayment(evidence) = &event
        && !evidence.matches(state.expected())
    {
        return Err(EvidenceMismatch);
    }

    match (state, event) {
        (
            S::Pending {
                mode: mode @ AttemptMode::Invoice,
                expected,
                settlements,
            },
            E::RecordSettlement { amount, reference },
        ) => {
            let Some((settlements, settled)) =
                record(settlements, reference, amount, expected.amount)?
            else {
                return Ok((state.clone(), vec![]));
            };
            if settled == expected.amount {
                Ok((
                    S::Paid {
                        mode: *mode,
                        expected: expected.clone(),
                        captured: expected.amount,
                        settlements,
                        refunds: Keyed::new(),
                        provider_tx_id: None,
                    },
                    vec![Fx::MarkOrderPaid],
                ))
            } else {
                Ok((
                    S::Pending {
                        mode: *mode,
                        expected: expected.clone(),
                        settlements,
                    },
                    vec![],
                ))
            }
        }
        (
            S::Pending {
                mode: mode @ AttemptMode::Invoice,
                expected,
                settlements,
            },
            E::CancelInvoice {
                new_amount_due: due,
                refund_id,
            },
        ) => cancel_invoice(*mode, expected, settlements, due, refund_id),
        (
            S::Pending {
                mode: mode @ AttemptMode::Invoice,
                expected,
                settlements,
            },
            E::RepriceInvoice { amount },
        ) => reprice_invoice(*mode, expected, settlements, amount),

        (
            S::Pending { mode, expected, .. }
            | S::RequiresAction { mode, expected }
            | S::Unknown { mode, expected },
            E::VerifiedOutcome(evidence),
        ) if mode.is_provider() => provider_outcome(*mode, expected, evidence),
        (
            S::Pending { mode, expected, .. }
            | S::RequiresAction { mode, expected }
            | S::Unknown { mode, expected },
            E::VerifiedOutcomeWithoutResources(evidence),
        ) if mode.is_provider() => {
            let effect = compensation(evidence)?;
            Ok((
                S::Cancelled {
                    mode: *mode,
                    expected: expected.clone(),
                },
                vec![effect],
            ))
        }
        (S::RequiresAction { mode, expected }, E::ConfirmApproval { reference })
            if mode.is_provider() =>
        {
            if reference != expected.reference {
                return Err(EvidenceMismatch);
            }
            Ok((
                S::Pending {
                    mode: *mode,
                    expected: expected.clone(),
                    settlements: Keyed::new(),
                },
                vec![Fx::StartConfirmOperation],
            ))
        }
        (
            S::Pending { mode, expected, .. } | S::RequiresAction { mode, expected },
            E::SendAmbiguous,
        ) if mode.is_provider() => Ok((
            S::Unknown {
                mode: *mode,
                expected: expected.clone(),
            },
            vec![Fx::ScheduleReconciliation],
        )),
        (
            S::Pending { mode, expected, .. }
            | S::RequiresAction { mode, expected }
            | S::Unknown { mode, expected },
            E::VerifiedCancel,
        ) if mode.is_provider() => Ok((
            S::Cancelled {
                mode: *mode,
                expected: expected.clone(),
            },
            vec![Fx::ReleaseAttempt],
        )),

        (S::Authorized { provider_tx_id, .. }, E::VerifiedOutcome(evidence)) => {
            if evidence.provider_tx_id != *provider_tx_id {
                Ok((state.clone(), vec![compensation(evidence)?]))
            } else if evidence.outcome == ProviderOutcome::Authorized {
                Ok((state.clone(), vec![]))
            } else {
                Err(InvalidTransition)
            }
        }
        (
            S::Paid {
                mode: AttemptMode::Invoice,
                expected,
                settlements,
                ..
            },
            E::RecordSettlement { amount, reference },
        ) => {
            replayed(settlements, &reference, amount, expected.amount.currency())?;
            Ok((state.clone(), vec![]))
        }
        (S::Paid { provider_tx_id, .. }, E::VerifiedOutcome(evidence)) => {
            let duplicate = provider_tx_id.as_deref() == Some(evidence.provider_tx_id.as_str())
                && matches!(
                    evidence.outcome,
                    ProviderOutcome::Paid | ProviderOutcome::Authorized
                );
            if duplicate {
                Ok((state.clone(), vec![]))
            } else {
                Ok((state.clone(), vec![compensation(evidence)?]))
            }
        }

        (
            S::Authorized {
                expected,
                provider_tx_id,
                claim: None,
            },
            E::AcquireClaim { operation_id, kind },
        ) => Ok((
            S::Authorized {
                expected: expected.clone(),
                provider_tx_id: provider_tx_id.clone(),
                claim: Some(AttemptClaim { operation_id, kind }),
            },
            vec![],
        )),
        (S::Authorized { claim: Some(_), .. }, E::AcquireClaim { .. }) => Err(ClaimConflict),
        (
            S::Authorized {
                expected,
                provider_tx_id,
                claim,
            },
            E::CaptureSucceeded {
                operation_id,
                captured,
            },
        ) => {
            held(claim, Some(&operation_id), &[ClaimKind::Capture])?;
            captured_paid(expected, provider_tx_id, captured)
        }
        (
            S::Authorized {
                expected, claim, ..
            },
            E::VoidSucceeded { operation_id },
        ) => {
            let kind = held(
                claim,
                Some(&operation_id),
                &[ClaimKind::Void, ClaimKind::Cancellation, ClaimKind::Expiry],
            )?;
            let effects = if kind == ClaimKind::Cancellation {
                vec![]
            } else {
                vec![Fx::UnwindProvisionalOrder]
            };
            Ok((
                S::Cancelled {
                    mode: AttemptMode::Authorize,
                    expected: expected.clone(),
                },
                effects,
            ))
        }
        (
            S::Authorized {
                expected,
                provider_tx_id,
                claim,
            },
            E::FoundCaptured { captured },
        ) => {
            let kind = held(
                claim,
                None,
                &[ClaimKind::Void, ClaimKind::Cancellation, ClaimKind::Expiry],
            )?;
            if kind != ClaimKind::Cancellation {
                return captured_paid(expected, provider_tx_id, captured);
            }
            let amount = add_within(zero(expected), captured, expected.amount)?;
            Ok((
                S::Cancelled {
                    mode: AttemptMode::Authorize,
                    expected: expected.clone(),
                },
                vec![Fx::StartCompensationRefund {
                    amount,
                    provider_tx_id: provider_tx_id.clone(),
                }],
            ))
        }
        (
            S::Authorized {
                expected,
                provider_tx_id,
                claim,
            },
            E::ClaimedOperationFailed { operation_id },
        ) => {
            let kind = held(
                claim,
                Some(&operation_id),
                &[
                    ClaimKind::Capture,
                    ClaimKind::Void,
                    ClaimKind::Cancellation,
                    ClaimKind::Expiry,
                ],
            )?;
            if kind == ClaimKind::Cancellation {
                return Ok((state.clone(), vec![]));
            }
            Ok((
                S::Authorized {
                    expected: expected.clone(),
                    provider_tx_id: provider_tx_id.clone(),
                    claim: None,
                },
                vec![],
            ))
        }

        (
            S::Paid {
                mode,
                expected,
                captured,
                settlements,
                refunds,
                provider_tx_id,
            },
            E::RecordRefund {
                amount,
                operation_id,
            },
        ) => match record(refunds, operation_id, amount, *captured)? {
            Some((refunds, _)) => Ok((
                S::Paid {
                    mode: *mode,
                    expected: expected.clone(),
                    captured: *captured,
                    settlements: settlements.clone(),
                    refunds,
                    provider_tx_id: provider_tx_id.clone(),
                },
                vec![],
            )),
            None => Ok((state.clone(), vec![])),
        },

        (S::Failed { .. } | S::Cancelled { .. }, E::VerifiedLatePayment(evidence)) => {
            Ok((state.clone(), vec![compensation(evidence)?]))
        }

        _ => Err(InvalidTransition),
    }
}

fn zero(expected: &ExpectedPayment) -> Money {
    Money::new(0, expected.amount.currency())
}

/// Maps a matching provider outcome on `Pending`, `RequiresAction` or
/// `Unknown` to the next state.
fn provider_outcome(
    mode: AttemptMode,
    expected: &ExpectedPayment,
    evidence: VerifiedEvidence,
) -> Transition {
    let expected = expected.clone();
    Ok(match evidence.outcome {
        ProviderOutcome::Pending => (
            AttemptState::Pending {
                mode,
                expected,
                settlements: Keyed::new(),
            },
            vec![],
        ),
        ProviderOutcome::RequiresAction => {
            (AttemptState::RequiresAction { mode, expected }, vec![])
        }
        ProviderOutcome::Authorized if mode == AttemptMode::Authorize => (
            AttemptState::Authorized {
                expected,
                provider_tx_id: evidence.provider_tx_id,
                claim: None,
            },
            vec![AttemptEffect::CreateProvisionalOrder],
        ),
        ProviderOutcome::Authorized => return Err(TransitionError::InvalidTransition),
        ProviderOutcome::Paid => (
            AttemptState::Paid {
                mode,
                captured: expected.amount,
                settlements: Keyed::new(),
                refunds: Keyed::new(),
                provider_tx_id: Some(evidence.provider_tx_id),
                expected,
            },
            vec![AttemptEffect::FinalizeOrder],
        ),
        ProviderOutcome::Failed => (
            AttemptState::Failed { mode, expected },
            vec![AttemptEffect::ReleaseAttempt],
        ),
        ProviderOutcome::Cancelled => (
            AttemptState::Cancelled { mode, expected },
            vec![AttemptEffect::ReleaseAttempt],
        ),
    })
}

fn cancel_invoice(
    mode: AttemptMode,
    expected: &ExpectedPayment,
    settlements: &Keyed,
    due: Money,
    refund_id: String,
) -> Transition {
    let currency = expected.amount.currency();
    if due.currency() != currency || refund_id.is_empty() {
        return Err(TransitionError::InvalidTransition);
    }
    let settled = sum(settlements, currency)?;
    let refund = |amount| AttemptEffect::RecordManualRefund {
        amount,
        refund_id: refund_id.clone(),
    };
    if due.is_zero() {
        let effects = if settled.minor() > 0 {
            vec![refund(settled)]
        } else {
            vec![]
        };
        let expected = expected.clone();
        return Ok((AttemptState::Cancelled { mode, expected }, effects));
    }
    if due.is_negative() || due.minor() >= expected.amount.minor() {
        return Err(TransitionError::InvalidTransition);
    }
    let expected = ExpectedPayment {
        amount: due,
        ..expected.clone()
    };
    if settled.minor() < due.minor() {
        return Ok((
            AttemptState::Pending {
                mode,
                expected,
                settlements: settlements.clone(),
            },
            vec![],
        ));
    }
    // Both are positive here, so the difference cannot overflow.
    let excess = Money::new(settled.minor() - due.minor(), currency);
    let mut effects = vec![AttemptEffect::MarkOrderPaid];
    let mut refunds = Keyed::new();
    if excess.minor() > 0 {
        effects.push(refund(excess));
        refunds.insert(refund_id, excess);
    }
    Ok((
        AttemptState::Paid {
            mode,
            expected,
            captured: settled,
            settlements: settlements.clone(),
            refunds,
            provider_tx_id: None,
        },
        effects,
    ))
}

/// Sets a pending invoice's amount to `amount`. Money settled beyond it stays
/// in `captured` for the consumer to refund.
fn reprice_invoice(
    mode: AttemptMode,
    expected: &ExpectedPayment,
    settlements: &Keyed,
    amount: Money,
) -> Transition {
    let currency = expected.amount.currency();
    if amount.currency() != currency || amount.minor() <= 0 {
        return Err(TransitionError::InvalidTransition);
    }
    let settled = sum(settlements, currency)?;
    let expected = ExpectedPayment {
        amount,
        ..expected.clone()
    };
    let settlements = settlements.clone();
    if settled.minor() < amount.minor() {
        return Ok((
            AttemptState::Pending {
                mode,
                expected,
                settlements,
            },
            vec![],
        ));
    }
    Ok((
        AttemptState::Paid {
            mode,
            expected,
            captured: settled,
            settlements,
            refunds: Keyed::new(),
            provider_tx_id: None,
        },
        vec![AttemptEffect::MarkOrderPaid],
    ))
}

/// Returns the held claim's kind if a claim is held, matches `operation_id`
/// when given, and has one of `kinds`.
fn held(
    claim: &Option<AttemptClaim>,
    operation_id: Option<&str>,
    kinds: &[ClaimKind],
) -> Result<ClaimKind, TransitionError> {
    match claim {
        Some(claim)
            if operation_id.is_none_or(|id| id == claim.operation_id)
                && kinds.contains(&claim.kind) =>
        {
            Ok(claim.kind)
        }
        _ => Err(TransitionError::ClaimConflict),
    }
}

fn captured_paid(expected: &ExpectedPayment, provider_tx_id: &str, captured: Money) -> Transition {
    let captured = add_within(zero(expected), captured, expected.amount)?;
    Ok((
        AttemptState::Paid {
            mode: AttemptMode::Authorize,
            expected: expected.clone(),
            captured,
            settlements: Keyed::new(),
            refunds: Keyed::new(),
            provider_tx_id: Some(provider_tx_id.to_owned()),
        },
        vec![AttemptEffect::FinalizeOrder],
    ))
}

/// The compensation for an unwanted charge or authorization, keyed by its
/// provider transaction.
fn compensation(evidence: VerifiedEvidence) -> Result<AttemptEffect, TransitionError> {
    match evidence.outcome {
        ProviderOutcome::Paid => Ok(AttemptEffect::StartCompensationRefund {
            amount: evidence.amount,
            provider_tx_id: evidence.provider_tx_id,
        }),
        ProviderOutcome::Authorized => Ok(AttemptEffect::StartCompensationVoid {
            provider_tx_id: evidence.provider_tx_id,
        }),
        _ => Err(TransitionError::InvalidTransition),
    }
}
