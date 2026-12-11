//! The outbox runner, provider calls through the `Operation` machine, and
//! the reconciliation and expiry passes the jobs run.

use laravel::db;
use laravel::time::ToSpan;
use orderable::Money;
use orderable::lifecycle::{
    AttemptEvent, OperationEvent, OperationState, TransitionError, transition_operation,
};
use orderable::session::SessionEvent;
use orderable_provider::{
    CaptureRequest, ConfirmRequest, NextAction, OperationLookup, OperationOutcome, OperationResult,
    ProviderError, RefundRequest, StartRequest, Started, VerifiedEvidence, VoidRequest,
};

use crate::checkout::{Checkout, CheckoutError, provider_failed, refused};
use crate::hooks::AppEffect;
use crate::store::{self, OperationRequest, OperationRow};

/// What a provider answered to a send.
enum Answer {
    Started(Result<Started, ProviderError>),
    Confirmed(Result<VerifiedEvidence, ProviderError>),
    Operation(Result<OperationResult, ProviderError>),
}

/// What an answer means for the operation and the session.
enum Recording {
    /// Apply `event` to the operation, then `follow_up` to the session.
    Apply {
        event: OperationEvent,
        provider_op_ref: Option<String>,
        redirect_url: Option<String>,
        follow_up: Option<SessionEvent>,
    },
    /// The request never left: `NotSent` back to `Queued`, and fail the
    /// run so the outbox row stays pending.
    Requeue(ProviderError),
    /// Unclear what happened: stay `Sending` until reconciliation takes it.
    Leave(ProviderError),
}

impl Checkout {
    /// Runs the session's pending outbox rows in order and stops at the first
    /// failure, which stays pending with its error.
    pub(crate) async fn run_effects(&self, session_id: &str) -> laravel::Result<()> {
        while let Some(next) = store::next_effect(session_id).await? {
            let result = match &next.operation_id {
                Some(operation_id) => self.run_operation(next.id, operation_id).await,
                None => self.run_hook(next.id, session_id).await,
            };
            if let Err(error) = result {
                store::fail_effect(next.id, &error).await?;
                return Err(error);
            }
        }
        Ok(())
    }

    /// Claims the row and runs the app's hook in one transaction.
    async fn run_hook(&self, effect_id: i64, session_id: &str) -> laravel::Result<()> {
        db::transaction(async |tx| {
            if !store::claim_effect(tx, effect_id).await? {
                return Ok(());
            }
            let effect = store::effect(tx, effect_id).await?;
            let session = store::find_session(tx, session_id)
                .await?
                .ok_or(CheckoutError::SessionNotFound)?;
            let effect = AppEffect {
                id: effect_id,
                session,
                effect,
            };
            self.hooks.run(&effect).await
        })
        .await
    }

    /// Persists `Sending`, calls the provider, records the answer. An
    /// operation past `Queued` is never sent again.
    async fn run_operation(&self, effect_id: i64, operation_id: &str) -> laravel::Result<()> {
        let dispatched = db::transaction(async |tx| {
            let row = store::lock_operation(tx, operation_id).await?;
            self.provider(&row.provider)?;
            match transition_operation(&row.state()?, OperationEvent::Dispatch) {
                Ok((sending, _)) => {
                    store::update_operation(tx, operation_id, sending, None, None).await?;
                    Ok(Some(row))
                }
                Err(TransitionError::AlreadyDispatched) => {
                    store::claim_effect(tx, effect_id).await?;
                    Ok(None)
                }
                Err(error) => Err(refused(error)),
            }
        })
        .await?;
        let Some(row) = dispatched else {
            return Ok(());
        };
        let answer = self.send(&row).await?;
        let recording = recording(&row, answer);
        self.record(Some(effect_id), &row, OperationState::Sending, recording)
            .await
            .map(drop)
    }

    async fn send(&self, row: &OperationRow) -> laravel::Result<Answer> {
        let provider = self.provider(&row.provider)?;
        let idempotency_key = row.id.clone();
        Ok(match &row.request {
            OperationRequest::Start {
                mode,
                expected,
                return_url,
                cancel_url,
                description,
            } => {
                let request = StartRequest {
                    mode: *mode,
                    expected: expected.clone(),
                    idempotency_key,
                    return_url: return_url.clone(),
                    cancel_url: cancel_url.clone(),
                    description: description.clone(),
                };
                Answer::Started(provider.start(&request).await)
            }
            OperationRequest::Confirm {
                expected,
                provider_ref,
            } => {
                let request = ConfirmRequest {
                    expected: expected.clone(),
                    provider_ref: provider_ref.clone(),
                    idempotency_key,
                };
                Answer::Confirmed(provider.confirm(&request).await)
            }
            OperationRequest::Capture {
                provider_tx_id,
                amount,
            } => {
                let request = CaptureRequest {
                    provider_tx_id: provider_tx_id.clone(),
                    amount: *amount,
                    idempotency_key,
                };
                Answer::Operation(provider.capture(&request).await)
            }
            OperationRequest::Refund {
                provider_tx_id,
                amount,
            } => {
                let request = RefundRequest {
                    provider_tx_id: provider_tx_id.clone(),
                    amount: *amount,
                    idempotency_key,
                };
                Answer::Operation(provider.refund(&request).await)
            }
            OperationRequest::Void { provider_tx_id, .. } => {
                let request = VoidRequest {
                    provider_tx_id: provider_tx_id.clone(),
                    idempotency_key,
                };
                Answer::Operation(provider.void(&request).await)
            }
        })
    }

    /// Records what happened to an operation that was in `from`, marks the
    /// outbox row done, and feeds the follow-up to the session in a
    /// savepoint. Returns the outbox rows the follow-up wrote.
    async fn record(
        &self,
        effect_id: Option<i64>,
        row: &OperationRow,
        from: OperationState,
        recording: Recording,
    ) -> laravel::Result<usize> {
        let (event, provider_op_ref, redirect_url, follow_up) = match recording {
            Recording::Apply {
                event,
                provider_op_ref,
                redirect_url,
                follow_up,
            } => (event, provider_op_ref, redirect_url, follow_up),
            Recording::Requeue(error) => {
                db::transaction(async |tx| {
                    if store::lock_operation(tx, &row.id).await?.state()? == from {
                        let (queued, _) = transition_operation(&from, OperationEvent::NotSent)
                            .map_err(refused)?;
                        store::update_operation(tx, &row.id, queued, None, None).await?;
                    }
                    Ok(())
                })
                .await?;
                return Err(provider_failed(error));
            }
            Recording::Leave(error) => {
                if let Some(effect_id) = effect_id {
                    db::transaction(async |tx| store::claim_effect(tx, effect_id).await).await?;
                }
                laravel::report(provider_failed(error));
                return Ok(0);
            }
        };
        let (next, _) = transition_operation(&from, event).map_err(refused)?;
        self.transact(async |tx| {
            let current = store::lock_operation(tx, &row.id).await?;
            if let Some(effect_id) = effect_id {
                store::claim_effect(tx, effect_id).await?;
            }
            if current.state()? != from {
                laravel::report(laravel::Error::msg(format!(
                    "operation {} answered after it left {}",
                    row.id,
                    store::state_name(from)
                )));
                return Ok(0);
            }
            store::update_operation(
                tx,
                &row.id,
                next,
                provider_op_ref.as_deref(),
                redirect_url.as_deref(),
            )
            .await?;
            let Some(event) = follow_up.clone() else {
                return Ok(0);
            };
            let mut savepoint = tx.begin().await?;
            match self
                .apply_with(&mut savepoint, &row.session_id, |_| Some(event), None)
                .await
            {
                Ok(applied) => {
                    savepoint.commit().await?;
                    Ok(applied.recorded)
                }
                Err(error) if error.downcast_ref::<TransitionError>().is_some() => {
                    savepoint.rollback().await?;
                    laravel::report(error.context(format!(
                        "operation {} succeeded, but its session refused the follow-up",
                        row.id
                    )));
                    Ok(0)
                }
                Err(error) => Err(error),
            }
        })
        .await
    }

    /// One reconciliation pass, as the `Reconcile` job runs it. Errors are
    /// reported per item.
    pub(crate) async fn reconcile(&self) -> laravel::Result<()> {
        let cutoff = laravel::now().checked_sub(*self.config.sending_timeout)?;
        let stale = db::query!(
            "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
             FROM orderable_operations WHERE state = 'sending' AND updated_at < {cutoff}"
        )
        .select_as::<OperationRow>()
        .await?;
        for row in stale {
            let recording = Recording::Apply {
                event: OperationEvent::TimeoutOrAmbiguous,
                provider_op_ref: None,
                redirect_url: None,
                follow_up: ambiguous_follow_up(&row),
            };
            let recorded = self
                .record(None, &row, OperationState::Sending, recording)
                .await;
            self.after_reconcile(&row.session_id, recorded).await;
        }

        let open = db::query!(
            "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
             FROM orderable_operations
             WHERE (state IN ('pending', 'unknown') AND kind IN ('capture', 'refund', 'void'))
                OR (state = 'unknown' AND kind IN ('payment', 'authorization'))"
        )
        .select_as::<OperationRow>()
        .await?;
        for row in open {
            let recorded = match row.request {
                OperationRequest::Start { .. } => self.restart(&row).await,
                _ => self.reconcile_operation(&row).await,
            };
            self.after_reconcile(&row.session_id, recorded).await;
        }

        let paying = db::query!("SELECT id FROM orderable_sessions WHERE stage = 'paying'")
            .select_as::<String>()
            .await?;
        for session_id in paying {
            if let Err(error) = self.refresh_last(&session_id, false).await {
                laravel::report(error);
            }
        }

        let quiet = laravel::now().checked_sub(1.minute())?;
        let waiting = db::query!(
            "SELECT DISTINCT session_id FROM orderable_effects
             WHERE status = 'pending' AND updated_at < {quiet}"
        )
        .select_as::<String>()
        .await?;
        for session_id in waiting {
            if let Err(error) = self.run_effects(&session_id).await {
                laravel::report(error);
            }
        }
        Ok(())
    }

    /// Sends an ambiguous start again with its idempotency key. Starting
    /// never moves money and providers replay a create with the same key, so
    /// the answer settles the operation. Another ambiguous answer, or one
    /// that never left, keeps it `Unknown` for the next pass.
    async fn restart(&self, row: &OperationRow) -> laravel::Result<usize> {
        let Answer::Started(answer) = self.send(row).await? else {
            return Ok(0);
        };
        let recording = match answer {
            Ok(started) => started_recording(row, started, OperationEvent::ReconcileSucceeded),
            Err(ProviderError::Ambiguous | ProviderError::NotSent) => return Ok(0),
            Err(error) => match refusal(row, &error, OperationEvent::ReconcileFailed) {
                Some(recording) => recording,
                None => return Err(provider_failed(error)),
            },
        };
        self.record(None, row, OperationState::Unknown, recording)
            .await
    }

    /// Looks a capture, refund or void up and records a final answer.
    /// `Ok(None)` and a pending answer change nothing.
    async fn reconcile_operation(&self, row: &OperationRow) -> laravel::Result<usize> {
        let (provider_tx_id, currency) = match &row.request {
            OperationRequest::Capture {
                provider_tx_id,
                amount,
            }
            | OperationRequest::Refund {
                provider_tx_id,
                amount,
            } => (provider_tx_id, amount.currency()),
            OperationRequest::Void {
                provider_tx_id,
                currency,
                ..
            } => (provider_tx_id, *currency),
            OperationRequest::Start { .. } | OperationRequest::Confirm { .. } => return Ok(0),
        };
        let lookup = OperationLookup {
            kind: row.kind()?,
            provider_tx_id: provider_tx_id.clone(),
            idempotency_key: row.id.clone(),
            provider_op_ref: row.provider_op_ref.clone(),
            currency,
        };
        let result = self
            .provider(&row.provider)?
            .lookup_operation(&lookup)
            .await
            .map_err(provider_failed)?;
        let Some(result) = result else {
            return Ok(0);
        };
        let Some(event) = result.outcome.reconcile_event() else {
            return Ok(0);
        };
        let recording = Recording::Apply {
            event,
            follow_up: operation_follow_up(row, result.outcome, result.amount),
            provider_op_ref: result.provider_op_ref,
            redirect_url: None,
        };
        self.record(None, row, row.state()?, recording).await
    }

    async fn after_reconcile(&self, session_id: &str, recorded: laravel::Result<usize>) {
        match recorded {
            Ok(0) => {}
            Ok(_) => self.dispatch(session_id).await,
            Err(error) => laravel::report(error),
        }
    }

    /// One expiry pass, as the `ExpireSessions` job runs it. A session that
    /// refuses is reported with its id.
    pub(crate) async fn expire(&self) -> laravel::Result<()> {
        let cutoff = laravel::now().checked_sub(*self.config.session_ttl)?;
        let sessions = db::query!(
            "SELECT id FROM orderable_sessions
             WHERE stage IN ('quoted', 'paying') AND created_at < {cutoff}"
        )
        .select_as::<String>()
        .await?;
        for session_id in sessions {
            if let Err(error) = self.apply(&session_id, SessionEvent::Expire).await {
                laravel::report(
                    error.context(format!("checkout session {session_id} did not expire")),
                );
            }
        }
        Ok(())
    }
}

/// What a send's answer means, per the contract's provider call table.
fn recording(row: &OperationRow, answer: Answer) -> Recording {
    let error = match answer {
        Answer::Started(Ok(started)) => {
            return started_recording(row, started, OperationEvent::ProviderSucceeded);
        }
        Answer::Confirmed(Ok(evidence)) => {
            return Recording::Apply {
                event: OperationEvent::ProviderSucceeded,
                provider_op_ref: None,
                redirect_url: None,
                follow_up: attempt_event(row, AttemptEvent::VerifiedOutcome(evidence)),
            };
        }
        Answer::Operation(Ok(result)) => {
            return Recording::Apply {
                event: result.outcome.send_event(),
                follow_up: operation_follow_up(row, result.outcome, result.amount),
                provider_op_ref: result.provider_op_ref,
                redirect_url: None,
            };
        }
        Answer::Started(Err(error))
        | Answer::Confirmed(Err(error))
        | Answer::Operation(Err(error)) => error,
    };
    match error {
        ProviderError::NotSent => Recording::Requeue(error),
        ProviderError::Ambiguous => Recording::Apply {
            event: OperationEvent::TimeoutOrAmbiguous,
            provider_op_ref: None,
            redirect_url: None,
            follow_up: ambiguous_follow_up(row),
        },
        error => {
            refusal(row, &error, OperationEvent::ProviderFailed).unwrap_or(Recording::Leave(error))
        }
    }
}

/// A start the provider answered: its payment, redirect and any evidence.
fn started_recording(row: &OperationRow, started: Started, event: OperationEvent) -> Recording {
    let redirect_url = match started.next {
        NextAction::Redirect { url } => Some(url),
        NextAction::None => None,
    };
    Recording::Apply {
        event,
        provider_op_ref: Some(started.provider_ref),
        redirect_url,
        follow_up: started
            .evidence
            .and_then(|evidence| attempt_event(row, AttemptEvent::VerifiedOutcome(evidence))),
    }
}

/// A provider that definitely did nothing: a decline, or a request it
/// rejected (reported, since it is a bug or a configuration problem). The
/// operation fails with `event`; a refused start cancels its attempt, since
/// starting never moves money. `None` for errors that say nothing about the
/// outcome.
fn refusal(row: &OperationRow, error: &ProviderError, event: OperationEvent) -> Option<Recording> {
    match error {
        ProviderError::Declined { .. } => {}
        ProviderError::InvalidRequest | ProviderError::Unauthorized => {
            laravel::report(provider_failed(error.clone()));
        }
        _ => return None,
    }
    let follow_up = match row.request {
        OperationRequest::Start { .. } => attempt_event(row, AttemptEvent::VerifiedCancel),
        OperationRequest::Confirm { .. } => None,
        _ => operation_follow_up(row, OperationOutcome::Failed, None),
    };
    Some(Recording::Apply {
        event,
        provider_op_ref: None,
        redirect_url: None,
        follow_up,
    })
}

/// An ambiguous confirm makes its attempt `Unknown` until a lookup settles
/// it. An ambiguous start leaves the attempt `Pending`: reconciliation
/// sends the start again.
fn ambiguous_follow_up(row: &OperationRow) -> Option<SessionEvent> {
    match row.request {
        OperationRequest::Confirm { .. } => attempt_event(row, AttemptEvent::SendAmbiguous),
        _ => None,
    }
}

fn attempt_event(row: &OperationRow, event: AttemptEvent) -> Option<SessionEvent> {
    row.attempt()
        .map(|number| SessionEvent::Attempt { number, event })
}

/// What a final capture, refund or void answer means for the session: a
/// claimed capture or void settles or releases its claim, a cancellation
/// refund that succeeded settles its obligation, with the provider's amount
/// when it reports one. Compensations change nothing.
fn operation_follow_up(
    row: &OperationRow,
    outcome: OperationOutcome,
    amount: Option<Money>,
) -> Option<SessionEvent> {
    let operation_id = row.id.clone();
    match (&row.request, outcome) {
        (OperationRequest::Refund { amount: asked, .. }, OperationOutcome::Succeeded) => {
            Some(SessionEvent::RefundSucceeded {
                cancellation_id: row.cancellation_id.clone()?,
                operation_id,
                amount: amount.unwrap_or(*asked),
            })
        }
        (OperationRequest::Capture { amount: asked, .. }, OperationOutcome::Succeeded) => {
            attempt_event(
                row,
                AttemptEvent::CaptureSucceeded {
                    operation_id,
                    captured: amount.unwrap_or(*asked),
                },
            )
        }
        (OperationRequest::Void { claimed: true, .. }, OperationOutcome::Succeeded) => {
            attempt_event(row, AttemptEvent::VoidSucceeded { operation_id })
        }
        (
            OperationRequest::Capture { .. } | OperationRequest::Void { claimed: true, .. },
            OperationOutcome::Failed,
        ) => attempt_event(row, AttemptEvent::ClaimedOperationFailed { operation_id }),
        _ => None,
    }
}
