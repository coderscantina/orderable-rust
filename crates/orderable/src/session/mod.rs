//! The pure checkout session state machine.
//!
//! A session holds the frozen [`Quote`] the customer accepted, runs payment
//! attempts one after another with at most one active, asks the customer to
//! accept a server re-quote that differs, emits hold effects, expires only
//! when the consumer says so, and owns cancellations and refunds after
//! payment. It composes the [`lifecycle`](crate::lifecycle) machines: every
//! attempt is an [`AttemptState`] driven by [`transition_attempt`] and every
//! cancellation a [`CancellationState`] driven by [`transition_cancellation`].
//!
//! Nothing here performs I/O or reads a clock. The consumer persists the
//! state in its own transaction and runs the effects in order outside it.
//!
//! ```
//! use orderable::lifecycle::{AttemptEvent, AttemptMode, ProviderOutcome, VerifiedEvidence};
//! use orderable::session::{SessionEvent, SessionStage, SessionState, transition_session};
//! # use orderable::*;
//! # let eur = Currency::new("EUR", 2)?;
//! # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
//! # let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
//! # let accepted = quote(eur, Rounding::PerUnit, &[line.clone()], &[])?;
//! # let recomputed = quote(eur, Rounding::PerUnit, &[line], &[])?;
//!
//! let (session, _) = SessionState::open("checkout-17".into(), accepted)?;
//! let pay = SessionEvent::StartPayment {
//!     mode: AttemptMode::Immediate,
//!     account: "acct_1".into(),
//!     quote: recomputed,
//! };
//! let (session, _) = transition_session(&session, pay)?;
//! assert_eq!(session.stage, SessionStage::Paying);
//!
//! // The first attempt expects the reference "checkout-17-1".
//! let evidence = VerifiedEvidence {
//!     amount: Money::new(10_000, eur),
//!     account: "acct_1".into(),
//!     reference: "checkout-17-1".into(),
//!     provider_tx_id: "tx_1".into(),
//!     outcome: ProviderOutcome::Paid,
//! };
//! let paid = SessionEvent::Attempt { number: 1, event: AttemptEvent::VerifiedOutcome(evidence) };
//! let (session, _) = transition_session(&session, paid)?;
//! assert!(matches!(session.stage, SessionStage::Paid { .. }));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::collections::BTreeMap;

use crate::lifecycle::{
    AttemptClaim, AttemptEffect, AttemptEvent, AttemptMode, AttemptState, CancellationEffect,
    CancellationEvent, CancellationState, ClaimKind, ExpectedPayment, TransitionError,
    transition_attempt, transition_cancellation,
};
use crate::{Error, Money, Quote, RefundLine, allocate_refund, diff};

/// A checkout session: the accepted quote, every payment attempt and the
/// current stage.
///
/// States are plain data. Every transition first checks the stored state, so
/// one that breaks an invariant fails its next transition instead of moving.
///
/// ```
/// use orderable::session::{SessionEffect, SessionStage, SessionState};
/// # use orderable::*;
/// # let eur = Currency::new("EUR", 2)?;
/// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// # let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
/// # let accepted = quote(eur, Rounding::PerUnit, &[line], &[])?;
///
/// let (session, effects) = SessionState::open("checkout-17".into(), accepted)?;
/// assert_eq!(session.revision, 1);
/// assert!(session.attempts.is_empty());
/// assert_eq!(session.stage, SessionStage::Quoted { offered: None });
/// assert_eq!(effects, [SessionEffect::AcquireHolds { session_id: "checkout-17".into() }]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SessionState {
    /// The consumer's session id, never empty. Attempt `n` expects the
    /// payment reference `{id}-{n}`.
    pub id: String,
    /// The frozen quote the customer accepted.
    pub quote: Quote,
    /// Revision of the newest quote, starting at 1. Every re-quote offered
    /// to the customer adds 1.
    pub revision: u32,
    /// Every payment attempt in start order; attempt `n` is `attempts[n - 1]`.
    /// Only the last one can be active.
    pub attempts: Vec<AttemptState>,
    /// Where the checkout stands.
    pub stage: SessionStage,
}

/// Where a checkout session stands.
///
/// ```
/// use orderable::session::SessionStage;
///
/// assert_ne!(SessionStage::Paying, SessionStage::Expired);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "type", rename_all = "snake_case")
)]
pub enum SessionStage {
    /// No attempt is active. The customer can pay, or accept an offered
    /// re-quote first.
    Quoted {
        /// A server re-quote that differs from the accepted quote and waits
        /// for [`SessionEvent::AcceptQuote`]. The key is required when
        /// deserializing, `null` when nothing is offered.
        #[cfg_attr(feature = "serde", serde(deserialize_with = "Option::deserialize"))]
        offered: Option<Quote>,
    },
    /// The last attempt is active: pending, waiting for the customer,
    /// unknown or authorized.
    Paying,
    /// The last attempt is paid. Cancellations and refunds happen here.
    Paid {
        /// Cancellations after payment by cancellation id.
        cancellations: BTreeMap<String, OrderCancellation>,
    },
    /// The consumer expired the session. Terminal.
    Expired,
    /// The customer cancelled the checkout before paying, or cancelled an
    /// authorization that was then voided or refunded. Terminal.
    Cancelled,
}

/// One cancellation of a paid session: the line quantities it cancelled and
/// the lifecycle cancellation tracking the money owed back.
///
/// ```
/// use std::collections::BTreeMap;
/// use orderable::lifecycle::CancellationState;
/// use orderable::session::OrderCancellation;
/// use orderable::{Currency, Money};
///
/// let cancellation = OrderCancellation {
///     lines: BTreeMap::from([("tour".to_owned(), 1)]),
///     state: CancellationState::Recorded { obligations_total: Money::new(5_000, Currency::new("EUR", 2)?) },
/// };
/// assert_eq!(cancellation.lines["tour"], 1);
/// # Ok::<(), orderable::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OrderCancellation {
    /// Cancelled quantity by line key.
    pub lines: BTreeMap<String, u32>,
    /// The refunds this cancellation owes, settled by
    /// [`SessionEvent::RefundSucceeded`].
    pub state: CancellationState,
}

/// Something that happened to a checkout session.
///
/// ```
/// use orderable::lifecycle::AttemptEvent;
/// use orderable::session::SessionEvent;
///
/// let event = SessionEvent::Attempt { number: 1, event: AttemptEvent::SendAmbiguous };
/// assert_ne!(event, SessionEvent::Expire);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "type", rename_all = "snake_case")
)]
pub enum SessionEvent {
    /// The customer commits to pay. A `quote` that differs from the accepted
    /// one is offered for acceptance instead of starting an attempt.
    StartPayment {
        /// How the attempt collects money.
        mode: AttemptMode,
        /// Merchant or provider account the payment must reach.
        account: String,
        /// The server's recomputation of the accepted quote at pay time.
        quote: Quote,
    },
    /// The customer accepted the offered re-quote.
    AcceptQuote {
        /// Revision of the re-quote the customer saw.
        revision: u32,
    },
    /// An event for attempt `number`, forwarded to
    /// [`transition_attempt`]. Refunds go through
    /// [`SessionEvent::RefundSucceeded`] instead of `RecordRefund`.
    Attempt {
        /// The 1-based attempt number.
        number: u32,
        /// The attempt event.
        event: AttemptEvent,
    },
    /// The consumer decided the session timed out. Refused while an attempt
    /// is active or after payment.
    Expire,
    /// The customer cancelled the checkout before paying. With no attempt
    /// active the session ends `Cancelled`. On an `Authorized` attempt with
    /// no claim it takes a `Cancellation` claim and emits
    /// [`SessionEffect::StartCancellationVoid`]; the session ends once the
    /// void settles. Refused while an attempt in any other state is active,
    /// while a claim is held (`ClaimConflict`) and after payment.
    Cancel,
    /// Cancel line quantities of the paid order.
    CancelLines {
        /// The cancellation's idempotency key.
        cancellation_id: String,
        /// Quantity to cancel by line key.
        lines: BTreeMap<String, u32>,
    },
    /// A refund operation for a cancellation succeeded.
    RefundSucceeded {
        /// The cancellation the refund belongs to.
        cancellation_id: String,
        /// The refund operation, the idempotency key.
        operation_id: String,
        /// Refunded amount.
        amount: Money,
    },
}

/// Work the consumer runs, in order, after persisting a transition.
///
/// ```
/// use orderable::lifecycle::AttemptEffect;
/// use orderable::session::SessionEffect;
///
/// let effect = SessionEffect::Attempt { number: 1, effect: AttemptEffect::StartProviderOperation };
/// assert_ne!(effect, SessionEffect::ReleaseHolds { session_id: "checkout-17".into() });
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "type", rename_all = "snake_case")
)]
pub enum SessionEffect {
    /// Make the session's holds match the accepted quote's lines.
    AcquireHolds {
        /// The session that holds the inventory.
        session_id: String,
    },
    /// Keep the session's holds long enough to cover the payment window.
    ExtendHolds {
        /// The session that holds the inventory.
        session_id: String,
    },
    /// Release the session's holds.
    ReleaseHolds {
        /// The session that holds the inventory.
        session_id: String,
    },
    /// The session is paid: its holds become the order's.
    ConvertHolds {
        /// The session that holds the inventory.
        session_id: String,
    },
    /// Show the customer the offered re-quote and ask them to accept it.
    RequestQuoteAcceptance {
        /// Revision the customer accepts with [`SessionEvent::AcceptQuote`].
        revision: u32,
    },
    /// An effect of attempt `number`.
    Attempt {
        /// The 1-based attempt number.
        number: u32,
        /// The attempt effect.
        effect: AttemptEffect,
    },
    /// Void the authorization of attempt `number` under the `Cancellation`
    /// claim [`SessionEvent::Cancel`] took. Queue the void with
    /// `operation_id` as its id and idempotency key, and report its result
    /// as `VoidSucceeded`, `FoundCaptured` or `ClaimedOperationFailed` with
    /// that id. The id is `{session_id}-{number}-cancel`.
    ///
    /// ```
    /// use orderable::session::SessionEffect;
    ///
    /// let effect = SessionEffect::StartCancellationVoid {
    ///     number: 1,
    ///     operation_id: "checkout-17-1-cancel".into(),
    ///     provider_tx_id: "tx_1".into(),
    /// };
    /// assert!(matches!(effect, SessionEffect::StartCancellationVoid { number: 1, .. }));
    /// ```
    StartCancellationVoid {
        /// The 1-based attempt number.
        number: u32,
        /// The claim's operation id, `{session_id}-{number}-cancel`.
        operation_id: String,
        /// The authorization to void.
        provider_tx_id: String,
    },
    /// An effect of a cancellation after payment.
    Cancellation {
        /// The cancellation the effect belongs to.
        cancellation_id: String,
        /// The cancellation effect.
        effect: CancellationEffect,
    },
}

type Transition = Result<(SessionState, Vec<SessionEffect>), TransitionError>;

impl SessionState {
    /// Opens a session on the quote the customer accepted and acquires its
    /// holds. An empty `id` returns [`TransitionError::InvalidTransition`].
    ///
    /// ```
    /// use orderable::lifecycle::TransitionError;
    /// use orderable::session::SessionState;
    /// # use orderable::*;
    /// # let eur = Currency::new("EUR", 2)?;
    /// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
    /// # let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
    /// # let accepted = quote(eur, Rounding::PerUnit, &[line], &[])?;
    ///
    /// assert_eq!(SessionState::open(String::new(), accepted.clone()), Err(TransitionError::InvalidTransition));
    /// let (session, _) = SessionState::open("checkout-17".into(), accepted)?;
    /// assert_eq!(session.id, "checkout-17");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn open(id: String, quote: Quote) -> Transition {
        if id.is_empty() {
            return Err(TransitionError::InvalidTransition);
        }
        let effects = vec![SessionEffect::AcquireHolds {
            session_id: id.clone(),
        }];
        let state = Self {
            id,
            quote,
            revision: 1,
            attempts: Vec::new(),
            stage: SessionStage::Quoted { offered: None },
        };
        Ok((state, effects))
    }
}

/// Applies `event` to a session and returns the next state and the effects
/// to run in order. Pairs outside the session contract's table return
/// [`TransitionError::InvalidTransition`]; errors from the composed attempt
/// and cancellation machines pass through.
///
/// A re-quote that differs from the accepted quote starts no attempt: the
/// session offers it and waits for [`SessionEvent::AcceptQuote`].
///
/// ```
/// use orderable::lifecycle::AttemptMode;
/// use orderable::session::{SessionEffect, SessionEvent, SessionStage, SessionState, transition_session};
/// # use orderable::*;
/// # let eur = Currency::new("EUR", 2)?;
/// # let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
/// # let ticket = |unit: i64| Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(unit, eur), tax: TaxPolicy::Inclusive(vat.clone()), discount_base_cap: None };
/// # let accepted = quote(eur, Rounding::PerUnit, &[ticket(5_000)], &[])?;
/// # let repriced = quote(eur, Rounding::PerUnit, &[ticket(5_500)], &[])?;
///
/// let (session, _) = SessionState::open("checkout-17".into(), accepted)?;
/// let pay = |quote: Quote| SessionEvent::StartPayment {
///     mode: AttemptMode::Immediate,
///     account: "acct_1".into(),
///     quote,
/// };
///
/// // The price changed since the customer accepted: ask again.
/// let (session, effects) = transition_session(&session, pay(repriced.clone()))?;
/// assert_eq!(effects, [SessionEffect::RequestQuoteAcceptance { revision: 2 }]);
/// assert!(session.attempts.is_empty());
///
/// let (session, _) = transition_session(&session, SessionEvent::AcceptQuote { revision: 2 })?;
/// let (session, _) = transition_session(&session, pay(repriced))?;
/// assert_eq!(session.stage, SessionStage::Paying);
/// assert_eq!(session.attempts.len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn transition_session(state: &SessionState, event: SessionEvent) -> Transition {
    use SessionEvent as E;
    use SessionStage as S;

    check(state)?;
    match (&state.stage, event) {
        (
            S::Quoted { offered: None },
            E::StartPayment {
                mode,
                account,
                quote,
            },
        ) => start_payment(state, mode, account, quote),
        (
            S::Quoted {
                offered: Some(offered),
            },
            E::AcceptQuote { revision },
        ) if revision == state.revision => {
            let next = SessionState {
                quote: offered.clone(),
                stage: S::Quoted { offered: None },
                ..state.clone()
            };
            let effects = vec![SessionEffect::AcquireHolds {
                session_id: state.id.clone(),
            }];
            Ok((next, effects))
        }
        (_, E::Attempt { number, event }) => forward(state, number, event),
        (S::Quoted { .. }, E::Expire) => end(state, S::Expired),
        (S::Quoted { .. }, E::Cancel) => end(state, S::Cancelled),
        (S::Paying, E::Cancel) => cancel_authorized(state),
        (
            S::Paid { cancellations },
            E::CancelLines {
                cancellation_id,
                lines,
            },
        ) => cancel_lines(state, cancellations, cancellation_id, lines),
        (
            S::Paid { cancellations },
            E::RefundSucceeded {
                cancellation_id,
                operation_id,
                amount,
            },
        ) => refund(state, cancellations, cancellation_id, operation_id, amount),
        _ => Err(TransitionError::InvalidTransition),
    }
}

/// Where an attempt stands as far as the session is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Money may still move: `Pending`, `RequiresAction`, `Unknown`,
    /// `Authorized`.
    Active,
    /// `Paid`.
    Paid,
    /// `Failed` or `Cancelled`.
    Ended,
}

fn phase(attempt: &AttemptState) -> Phase {
    match attempt {
        AttemptState::Pending { .. }
        | AttemptState::RequiresAction { .. }
        | AttemptState::Unknown { .. }
        | AttemptState::Authorized { .. } => Phase::Active,
        AttemptState::Paid { .. } => Phase::Paid,
        AttemptState::Failed { .. } | AttemptState::Cancelled { .. } => Phase::Ended,
    }
}

fn expected(attempt: &AttemptState) -> &ExpectedPayment {
    match attempt {
        AttemptState::Pending { expected, .. }
        | AttemptState::RequiresAction { expected, .. }
        | AttemptState::Unknown { expected, .. }
        | AttemptState::Authorized { expected, .. }
        | AttemptState::Paid { expected, .. }
        | AttemptState::Failed { expected, .. }
        | AttemptState::Cancelled { expected, .. } => expected,
    }
}

/// The payment reference attempt `number` of session `id` expects.
fn reference(id: &str, number: usize) -> String {
    format!("{id}-{number}")
}

/// The operation id of the `Cancellation` claim `Cancel` takes on attempt
/// `number`.
fn cancellation_operation(id: &str, number: u32) -> String {
    format!("{id}-{number}-cancel")
}

/// Whether `attempt` is held by a `Cancellation` claim.
fn cancelling(attempt: &AttemptState) -> bool {
    matches!(
        attempt,
        AttemptState::Authorized {
            claim: Some(AttemptClaim {
                kind: ClaimKind::Cancellation,
                ..
            }),
            ..
        }
    )
}

/// Refuses a stored state that breaks one of the contract's stored state
/// checks, so it cannot transition.
fn check(state: &SessionState) -> Result<(), TransitionError> {
    let references = state
        .attempts
        .iter()
        .enumerate()
        .all(|(index, attempt)| expected(attempt).reference == reference(&state.id, index + 1));
    let (last, earlier) = match state.attempts.split_last() {
        Some((last, earlier)) => (Some(last), earlier),
        None => (None, &[][..]),
    };
    let earlier_ended = earlier.iter().all(|attempt| phase(attempt) == Phase::Ended);
    let last_is = |wanted: Phase| {
        last.is_some_and(|attempt| {
            phase(attempt) == wanted && expected(attempt).amount == state.quote.total()
        })
    };
    let stage = match state.stage {
        SessionStage::Quoted { .. } | SessionStage::Expired | SessionStage::Cancelled => {
            last.is_none_or(|attempt| phase(attempt) == Phase::Ended)
        }
        SessionStage::Paying => last_is(Phase::Active),
        SessionStage::Paid { .. } => last_is(Phase::Paid),
    };
    if state.id.is_empty() || state.revision == 0 || !references || !earlier_ended || !stage {
        return Err(TransitionError::InvalidTransition);
    }
    Ok(())
}

fn start_payment(
    state: &SessionState,
    mode: AttemptMode,
    account: String,
    quote: Quote,
) -> Transition {
    if !diff(&state.quote, &quote).is_empty() {
        let revision = state
            .revision
            .checked_add(1)
            .ok_or(TransitionError::InvalidTransition)?;
        let next = SessionState {
            revision,
            stage: SessionStage::Quoted {
                offered: Some(quote),
            },
            ..state.clone()
        };
        return Ok((
            next,
            vec![SessionEffect::RequestQuoteAcceptance { revision }],
        ));
    }

    let index = state.attempts.len() + 1;
    let number = u32::try_from(index).map_err(|_| TransitionError::InvalidTransition)?;
    let expected = ExpectedPayment {
        amount: state.quote.total(),
        account,
        reference: reference(&state.id, index),
    };
    let (attempt, attempt_effects) = AttemptState::start(mode, expected)?;
    let paid = phase(&attempt) == Phase::Paid;

    let mut next = state.clone();
    next.attempts.push(attempt);
    let mut effects = Vec::with_capacity(attempt_effects.len() + 1);
    if !paid {
        effects.push(SessionEffect::ExtendHolds {
            session_id: state.id.clone(),
        });
    }
    effects.extend(
        attempt_effects
            .into_iter()
            .map(|effect| SessionEffect::Attempt { number, effect }),
    );
    if paid {
        next.stage = paid_stage();
        effects.push(SessionEffect::ConvertHolds {
            session_id: state.id.clone(),
        });
    } else {
        next.stage = SessionStage::Paying;
    }
    Ok((next, effects))
}

fn paid_stage() -> SessionStage {
    SessionStage::Paid {
        cancellations: BTreeMap::new(),
    }
}

fn forward(state: &SessionState, number: u32, event: AttemptEvent) -> Transition {
    let index = usize::try_from(number)
        .ok()
        .and_then(|number| number.checked_sub(1))
        .filter(|index| *index < state.attempts.len())
        .ok_or(TransitionError::InvalidTransition)?;
    let refused = match &event {
        AttemptEvent::RecordRefund { .. } => true,
        AttemptEvent::CancelInvoice { new_amount_due, .. } => !new_amount_due.is_zero(),
        AttemptEvent::AcquireClaim { kind, .. } => *kind == ClaimKind::Cancellation,
        _ => false,
    };
    if refused {
        return Err(TransitionError::InvalidTransition);
    }

    let previous = &state.attempts[index];
    let (attempt, attempt_effects) = transition_attempt(previous, event)?;
    let mut effects: Vec<_> = attempt_effects
        .into_iter()
        .map(|effect| SessionEffect::Attempt { number, effect })
        .collect();
    let mut next = state.clone();
    let active = state.stage == SessionStage::Paying && index + 1 == state.attempts.len();
    if active {
        match phase(&attempt) {
            Phase::Active => {}
            Phase::Paid => {
                next.stage = paid_stage();
                effects.push(SessionEffect::ConvertHolds {
                    session_id: state.id.clone(),
                });
            }
            // The customer cancelled: the void or the refund of a capture
            // found after all ends the session, and the order goes too.
            Phase::Ended if cancelling(previous) => {
                next.stage = SessionStage::Cancelled;
                effects.push(SessionEffect::Attempt {
                    number,
                    effect: AttemptEffect::UnwindProvisionalOrder,
                });
                effects.push(SessionEffect::ReleaseHolds {
                    session_id: state.id.clone(),
                });
            }
            Phase::Ended => next.stage = SessionStage::Quoted { offered: None },
        }
    } else if phase(&attempt) != phase(previous) {
        // An attempt that is not active never changes phase under the
        // lifecycle contract; refuse rather than desync the stage.
        return Err(TransitionError::InvalidTransition);
    }
    next.attempts[index] = attempt;
    Ok((next, effects))
}

/// `Cancel` on a paying session: takes a `Cancellation` claim on the
/// authorized last attempt and asks for its void.
fn cancel_authorized(state: &SessionState) -> Transition {
    let (Some(last), Ok(number)) = (state.attempts.last(), u32::try_from(state.attempts.len()))
    else {
        return Err(TransitionError::InvalidTransition);
    };
    let AttemptState::Authorized { provider_tx_id, .. } = last else {
        return Err(TransitionError::InvalidTransition);
    };
    let operation_id = cancellation_operation(&state.id, number);
    let (attempt, _) = transition_attempt(
        last,
        AttemptEvent::AcquireClaim {
            operation_id: operation_id.clone(),
            kind: ClaimKind::Cancellation,
        },
    )?;
    let effects = vec![SessionEffect::StartCancellationVoid {
        number,
        operation_id,
        provider_tx_id: provider_tx_id.clone(),
    }];
    let mut next = state.clone();
    next.attempts[state.attempts.len() - 1] = attempt;
    Ok((next, effects))
}

fn end(state: &SessionState, stage: SessionStage) -> Transition {
    let next = SessionState {
        stage,
        ..state.clone()
    };
    let effects = vec![SessionEffect::ReleaseHolds {
        session_id: state.id.clone(),
    }];
    Ok((next, effects))
}

/// The paid attempt of a session in `Paid`, which [`check`] guarantees.
fn paid_attempt(state: &SessionState) -> Result<&AttemptState, TransitionError> {
    state
        .attempts
        .last()
        .filter(|attempt| phase(attempt) == Phase::Paid)
        .ok_or(TransitionError::InvalidTransition)
}

fn obligations_total(cancellation: &CancellationState) -> Money {
    match cancellation {
        CancellationState::Recorded { obligations_total }
        | CancellationState::Applied {
            obligations_total, ..
        }
        | CancellationState::Settled {
            obligations_total, ..
        } => *obligations_total,
    }
}

fn refund_lines(lines: &BTreeMap<String, u32>) -> impl Iterator<Item = RefundLine> + '_ {
    lines.iter().map(|(line_key, quantity)| RefundLine {
        line_key: line_key.clone(),
        quantity: *quantity,
    })
}

fn cancel_lines(
    state: &SessionState,
    cancellations: &BTreeMap<String, OrderCancellation>,
    cancellation_id: String,
    lines: BTreeMap<String, u32>,
) -> Transition {
    if cancellation_id.is_empty() || lines.is_empty() {
        return Err(TransitionError::InvalidTransition);
    }
    if let Some(existing) = cancellations.get(&cancellation_id) {
        return if existing.lines == lines {
            Ok((state.clone(), vec![]))
        } else {
            Err(TransitionError::InvalidTransition)
        };
    }

    let history: Vec<_> = cancellations
        .values()
        .flat_map(|cancellation| refund_lines(&cancellation.lines))
        .collect();
    let request: Vec<_> = refund_lines(&lines).collect();
    let plan = allocate_refund(&state.quote, &history, &request).map_err(|error| match error {
        Error::OverRefund => TransitionError::OverSettlement,
        _ => TransitionError::InvalidTransition,
    })?;
    let gross = plan.gross();

    let AttemptState::Paid { captured, .. } = paid_attempt(state)? else {
        return Err(TransitionError::InvalidTransition);
    };
    let mut committed = i128::from(gross.minor());
    for cancellation in cancellations.values() {
        let total = obligations_total(&cancellation.state);
        if total.currency() != captured.currency() || total.is_negative() {
            return Err(TransitionError::InvalidTransition);
        }
        committed += i128::from(total.minor());
    }
    if gross.currency() != captured.currency() {
        return Err(TransitionError::InvalidTransition);
    }
    if committed > i128::from(captured.minor()) {
        return Err(TransitionError::OverSettlement);
    }

    let recorded = CancellationState::Recorded {
        obligations_total: gross,
    };
    let (cancellation, cancellation_effects) =
        transition_cancellation(&recorded, CancellationEvent::Apply)?;
    let effects = cancellation_effects
        .into_iter()
        .map(|effect| SessionEffect::Cancellation {
            cancellation_id: cancellation_id.clone(),
            effect,
        })
        .collect();
    let mut cancellations = cancellations.clone();
    cancellations.insert(
        cancellation_id,
        OrderCancellation {
            lines,
            state: cancellation,
        },
    );
    let next = SessionState {
        stage: SessionStage::Paid { cancellations },
        ..state.clone()
    };
    Ok((next, effects))
}

fn refund(
    state: &SessionState,
    cancellations: &BTreeMap<String, OrderCancellation>,
    cancellation_id: String,
    operation_id: String,
    amount: Money,
) -> Transition {
    let cancellation = cancellations
        .get(&cancellation_id)
        .ok_or(TransitionError::InvalidTransition)?;
    let attempt = paid_attempt(state)?;
    let on_attempt = matches!(attempt, AttemptState::Paid { refunds, .. } if refunds.contains_key(&operation_id));
    let on_cancellation = match &cancellation.state {
        CancellationState::Applied {
            settled_obligations,
            ..
        }
        | CancellationState::Settled {
            settled_obligations,
            ..
        } => settled_obligations.contains_key(&operation_id),
        CancellationState::Recorded { .. } => false,
    };
    if on_attempt != on_cancellation {
        return Err(TransitionError::InvalidTransition);
    }

    let (attempt, _) = transition_attempt(
        attempt,
        AttemptEvent::RecordRefund {
            amount,
            operation_id: operation_id.clone(),
        },
    )?;
    let (cancellation_state, cancellation_effects) = transition_cancellation(
        &cancellation.state,
        CancellationEvent::ObligationSucceeded {
            amount,
            operation_id,
        },
    )?;
    let effects = cancellation_effects
        .into_iter()
        .map(|effect| SessionEffect::Cancellation {
            cancellation_id: cancellation_id.clone(),
            effect,
        })
        .collect();

    let mut cancellations = cancellations.clone();
    cancellations.insert(
        cancellation_id,
        OrderCancellation {
            lines: cancellation.lines.clone(),
            state: cancellation_state,
        },
    );
    let mut next = state.clone();
    if let Some(last) = next.attempts.last_mut() {
        *last = attempt;
    }
    next.stage = SessionStage::Paid { cancellations };
    Ok((next, effects))
}
