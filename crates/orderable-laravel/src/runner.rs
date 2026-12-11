//! The outbox runner, provider calls through the `Operation` machine, and
//! the reconciliation and expiry passes the jobs run.

use laravel::db::{self, Transaction};
use laravel::time::ToSpan;
use orderable::Money;
use orderable::lifecycle::{
    AttemptEvent, AttemptMode, AttemptState, ClaimKind, ExpectedPayment, OperationEvent,
    OperationKind, OperationState, ProviderOutcome, TransitionError, transition_operation,
};
use orderable::session::{SessionEvent, SessionStage, SessionState};
use orderable_provider::{
    CancelStartRequest, CaptureRequest, ConfirmRequest, NextAction, OperationLookup,
    OperationOutcome, OperationResult, PaymentToken, ProviderError, RefundRequest, StartRequest,
    Started, VerifiedEvidence, VoidRequest,
};

use crate::checkout::{
    Checkout, CheckoutError, attempt, attempt_number, claim_voids, confirming, evidence_event,
    provider_failed, refused, report, resolve_operations,
};
use crate::hooks::AppEffect;
use crate::store::{self, NewOperation, OperationRequest, OperationRow};

/// The most rows each step of a reconciliation or expiry pass takes, oldest
/// `updated_at` first. The rest wait for the next pass.
const PASS_LIMIT: i64 = 100;

/// What a provider answered to a send.
enum Answer {
    Started(Result<Started, ProviderError>),
    Confirmed(Result<VerifiedEvidence, ProviderError>),
    Operation(Result<OperationResult, ProviderError>),
    Cancelled(Result<(), ProviderError>),
}

/// What the dispatch step found.
enum Dispatched {
    /// This run owns the send.
    Send(Box<OperationRow>),
    /// Another run is sending the operation: leave its outbox row and stop,
    /// so the effects after it keep their order.
    InFlight,
    /// The operation is past sending; its outbox row is done.
    Settled,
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

/// An operation's final answer, for [`Checkout::settle`].
struct Settle<'a> {
    next: OperationState,
    provider_op_ref: Option<&'a str>,
    redirect_url: Option<&'a str>,
    follow_up: Option<SessionEvent>,
}

impl Checkout {
    /// Runs the session's pending outbox rows in order and stops at the first
    /// failure, which stays pending with its error.
    /// A row whose operation another run is sending ends the run quietly;
    /// that run continues with the rows after it.
    pub(crate) async fn run_effects(&self, session_id: &str) -> laravel::Result<()> {
        while let Some(next) = store::next_effect(session_id).await? {
            let result = match &next.operation_id {
                Some(operation_id) => self.run_operation(next.id, operation_id).await,
                None => self.run_hook(next.id, session_id).await.map(|()| true),
            };
            match result {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(error) => {
                    store::fail_effect(next.id, &error).await?;
                    return Err(error);
                }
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
    /// operation past `Queued` is never sent again. Returns `false` when
    /// another run is sending it, so this run stops.
    async fn run_operation(&self, effect_id: i64, operation_id: &str) -> laravel::Result<bool> {
        let dispatched = db::transaction(async |tx| {
            let row = store::lock_operation(tx, operation_id).await?;
            self.provider(&row.provider)?;
            let state = row.state()?;
            match transition_operation(&state, OperationEvent::Dispatch) {
                Ok((sending, _)) => {
                    store::update_operation(tx, operation_id, sending, None, None).await?;
                    Ok(Dispatched::Send(Box::new(row)))
                }
                Err(TransitionError::AlreadyDispatched) if state == OperationState::Sending => {
                    Ok(Dispatched::InFlight)
                }
                Err(TransitionError::AlreadyDispatched) => {
                    store::claim_effect(tx, effect_id).await?;
                    Ok(Dispatched::Settled)
                }
                Err(error) => Err(refused(error)),
            }
        })
        .await?;
        let row = match dispatched {
            Dispatched::Send(row) => *row,
            Dispatched::InFlight => return Ok(false),
            Dispatched::Settled => return Ok(true),
        };
        let answer = self.send(&row).await?;
        let recording = self.check_failed_void(&row, recording(&row, answer)).await;
        self.record(Some(effect_id), &row, OperationState::Sending, recording)
            .await
            .map(|_| true)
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
                payment_token,
            } => {
                let request = StartRequest {
                    mode: *mode,
                    expected: expected.clone(),
                    idempotency_key,
                    return_url: return_url.clone(),
                    cancel_url: cancel_url.clone(),
                    description: description.clone(),
                    payment_token: payment_token.clone().map(PaymentToken),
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
            OperationRequest::CancelStart { provider_ref } => {
                let request = CancelStartRequest {
                    provider_ref: provider_ref.clone(),
                    idempotency_key,
                };
                Answer::Cancelled(provider.cancel_start(&request).await)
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
                        store::requeue_effects(tx, &row.id).await?;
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
                report(provider_failed(error));
                return Ok(0);
            }
        };
        let (next, _) = transition_operation(&from, event).map_err(refused)?;
        self.transact(async |tx| {
            store::lock_session(tx, &row.session_id).await?;
            let current = store::lock_operation(tx, &row.id).await?;
            if let Some(effect_id) = effect_id {
                store::claim_effect(tx, effect_id).await?;
            }
            if current.state()? != from {
                report(laravel::Error::msg(format!(
                    "operation {} answered after it left {}",
                    row.id,
                    store::state_name(from)
                )));
                return Ok(0);
            }
            let answer = Settle {
                next,
                provider_op_ref: provider_op_ref.as_deref(),
                redirect_url: redirect_url.as_deref(),
                follow_up: follow_up.clone(),
            };
            self.settle(tx, row, answer).await
        })
        .await
    }

    /// Writes an operation's new state and feeds the follow-up to its
    /// session in a savepoint. A refused follow-up is reported and rolled
    /// back alone. The caller holds the session and operation locks, in that
    /// order.
    async fn settle(
        &self,
        tx: &mut Transaction<'_>,
        row: &OperationRow,
        answer: Settle<'_>,
    ) -> laravel::Result<usize> {
        store::update_operation(
            tx,
            &row.id,
            answer.next,
            answer.provider_op_ref,
            answer.redirect_url,
        )
        .await?;
        let Some(event) = answer.follow_up else {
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
                report(error.context(format!(
                    "operation {} settled, but its session refused the follow-up",
                    row.id
                )));
                Ok(0)
            }
            Err(error) => Err(error),
        }
    }

    /// Settles an operation stuck in `Unknown` by an audited operator
    /// decision, after checking with the provider by hand. Reconciliation
    /// reports every `Unknown` operation the provider can't settle (a
    /// capture, refund or void it has no record of, a confirm or
    /// cancel-attempt no lookup settled) once it is older than
    /// `ORDERABLE_SENDING_TIMEOUT`; this is how they end.
    ///
    /// The operation becomes `Succeeded` or `Failed` through the core's
    /// `OperatorResolved`, and its session gets the same follow-up a provider
    /// answer would send: a resolved capture settles or releases its claim,
    /// a resolved cancellation refund settles its obligation, a failed start
    /// cancels its attempt. The operation is never sent again. An unknown id
    /// is a `404` wrapping [`CheckoutError::OperationNotFound`], an operation
    /// that is not `Unknown` a `409` wrapping `InvalidTransition`.
    ///
    /// ```no_run
    /// # async fn example(checkout: &orderable_laravel::Checkout) -> laravel::Result<()> {
    /// // The provider's dashboard shows the refund went through.
    /// checkout.resolve_operation("01JF3Q8Z5V6W7X8Y9Z0A1B2C3D", true).await?;
    /// # Ok(()) }
    /// ```
    pub async fn resolve_operation(
        &self,
        operation_id: &str,
        succeeded: bool,
    ) -> laravel::Result<()> {
        let row = db::transaction(async |tx| store::find_operation(tx, operation_id).await)
            .await?
            .ok_or(CheckoutError::OperationNotFound)?;
        let outcome = if succeeded {
            OperationOutcome::Succeeded
        } else {
            OperationOutcome::Failed
        };
        let follow_up = final_follow_up(&row, outcome);
        let recorded = self
            .transact(async |tx| {
                store::lock_session(tx, &row.session_id).await?;
                let current = store::lock_operation(tx, operation_id).await?;
                let (next, _) = transition_operation(
                    &current.state()?,
                    OperationEvent::OperatorResolved { succeeded },
                )
                .map_err(refused)?;
                let answer = Settle {
                    next,
                    provider_op_ref: None,
                    redirect_url: None,
                    follow_up: follow_up.clone(),
                };
                self.settle(tx, &current, answer).await
            })
            .await?;
        if recorded > 0 {
            self.dispatch(&row.session_id).await;
        }
        Ok(())
    }

    /// One reconciliation pass, as the `Reconcile` job runs it. Errors are
    /// reported per item. Each step takes at most [`PASS_LIMIT`] rows, oldest
    /// `updated_at` first; a row that changed nothing moves to the back.
    pub(crate) async fn reconcile(&self) -> laravel::Result<()> {
        let cutoff = laravel::now().checked_sub(*self.config.sending_timeout)?;
        let stale = db::query!(
            "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
             FROM orderable_operations WHERE state = 'sending' AND updated_at < {cutoff}
             ORDER BY updated_at LIMIT {PASS_LIMIT}"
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
                OR (state = 'unknown' AND kind IN ('payment', 'authorization'))
             ORDER BY updated_at LIMIT {PASS_LIMIT}"
        )
        .select_as::<OperationRow>()
        .await?;
        for row in open {
            let recorded = match row.request {
                OperationRequest::Start { .. } => self.restart(&row).await,
                _ => self.reconcile_operation(&row, &cutoff).await,
            };
            self.after_reconcile(&row.session_id, recorded).await;
        }

        let paying = db::query!(
            "SELECT id FROM orderable_sessions WHERE stage = 'paying'
             ORDER BY updated_at LIMIT {PASS_LIMIT}"
        )
        .select_as::<String>()
        .await?;
        for session_id in paying {
            if let Err(error) = self.refresh_last(&session_id, false).await {
                report(error);
            }
            if let Err(error) = store::touch_session(&session_id).await {
                report(error);
            }
        }

        let cancelling = db::query!(
            "SELECT id FROM orderable_sessions WHERE stage = 'paying' AND EXISTS (
                SELECT 1 FROM orderable_operations
                WHERE orderable_operations.session_id = orderable_sessions.id
                  AND kind = 'void' AND state = 'failed')
             ORDER BY updated_at LIMIT {PASS_LIMIT}"
        )
        .select_as::<String>()
        .await?;
        for session_id in cancelling {
            match self.recheck_cancellation(&session_id).await {
                Ok(true) => self.dispatch(&session_id).await,
                Ok(false) => {
                    if let Err(error) = store::touch_session(&session_id).await {
                        report(error);
                    }
                }
                Err(error) => {
                    report(error.context(format!(
                        "checkout session {session_id} could not re-check its failed cancellation void"
                    )));
                    if let Err(touch) = store::touch_session(&session_id).await {
                        report(touch);
                    }
                }
            }
        }

        let unsettled = db::query!(
            "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
             FROM orderable_operations
             WHERE state = 'unknown' AND kind IN ('confirm', 'cancel_attempt') AND updated_at < {cutoff}
             ORDER BY updated_at LIMIT {PASS_LIMIT}"
        )
        .select_as::<OperationRow>()
        .await?;
        for row in unsettled {
            report(unresolved(&row, "no lookup has settled it"));
        }

        let quiet = laravel::now().checked_sub(1.minute())?;
        let waiting = db::query!(
            "SELECT session_id FROM orderable_effects
             WHERE status = 'pending' AND updated_at < {quiet}
             GROUP BY session_id ORDER BY MIN(updated_at) LIMIT {PASS_LIMIT}"
        )
        .select_as::<String>()
        .await?;
        for session_id in waiting {
            if let Err(error) = self.run_effects(&session_id).await {
                report(error);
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
            Err(ProviderError::Ambiguous | ProviderError::NotSent) => {
                store::touch_operation(&row.id).await?;
                return Ok(0);
            }
            Err(error) => match refusal(row, &error, OperationEvent::ReconcileFailed) {
                Some(recording) => recording,
                None => return Err(provider_failed(error)),
            },
        };
        self.record(None, row, OperationState::Unknown, recording)
            .await
    }

    /// Looks a capture, refund or void up and records a final answer.
    /// A pending answer changes nothing. An `Unknown` operation the provider
    /// has no record of is never sent again: once it is unchanged since
    /// `cutoff`, every pass reports it for [`Checkout::resolve_operation`].
    async fn reconcile_operation(
        &self,
        row: &OperationRow,
        cutoff: &laravel::time::ZonedDateTime,
    ) -> laravel::Result<usize> {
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
            OperationRequest::Start { .. }
            | OperationRequest::Confirm { .. }
            | OperationRequest::CancelStart { .. } => return Ok(0),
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
        let state = row.state()?;
        let Some(result) = result else {
            if state != OperationState::Unknown {
                store::touch_operation(&row.id).await?;
            } else if store::unchanged_since(&row.id, cutoff).await? {
                report(unresolved(row, "the provider has no record of it"));
            }
            return Ok(0);
        };
        let Some(event) = result.outcome.reconcile_event() else {
            store::touch_operation(&row.id).await?;
            return Ok(0);
        };
        let recording = Recording::Apply {
            event,
            follow_up: operation_follow_up(row, result.outcome, result.amount),
            provider_op_ref: result.provider_op_ref,
            redirect_url: None,
        };
        let recording = self.check_failed_void(row, recording).await;
        self.record(None, row, state, recording).await
    }

    /// A claimed void that failed: looks the payment up before its claim
    /// hears of it, since a void fails too when the provider already
    /// released the authorization (Stripe after seven days) or someone
    /// captured it. The operation keeps the provider's answer; only the
    /// follow-up changes, see `void_lookup`. A failed lookup is
    /// reported and the failure goes through.
    async fn check_failed_void(&self, row: &OperationRow, recording: Recording) -> Recording {
        let Recording::Apply {
            event,
            provider_op_ref,
            redirect_url,
            follow_up,
        } = recording
        else {
            return recording;
        };
        let follow_up = match follow_up {
            Some(SessionEvent::Attempt {
                number,
                event: AttemptEvent::ClaimedOperationFailed { operation_id },
            }) if matches!(row.request, OperationRequest::Void { .. }) => {
                let event = match self
                    .void_lookup(&row.session_id, &row.provider, number, &operation_id)
                    .await
                {
                    Ok(Some(found)) => found,
                    Ok(None) => AttemptEvent::ClaimedOperationFailed { operation_id },
                    Err(error) => {
                        report(error.context(format!(
                            "void {} failed and the payment lookup after it too",
                            row.id
                        )));
                        AttemptEvent::ClaimedOperationFailed { operation_id }
                    }
                };
                Some(SessionEvent::Attempt { number, event })
            }
            follow_up => follow_up,
        };
        Recording::Apply {
            event,
            provider_op_ref,
            redirect_url,
            follow_up,
        }
    }

    /// What a failed void under claim `claim_id` means once attempt
    /// `number`'s payment is looked up: `VoidSucceeded` when the provider
    /// reports it cancelled, `FoundCaptured` when it was captured, see
    /// `captured_outside`, `None` for a plain failure. A failed cancellation
    /// void is reported, since the session keeps its holds until a void goes
    /// through or the reconcile re-check finds the payment settled.
    async fn void_lookup(
        &self,
        session_id: &str,
        provider: &str,
        number: u32,
        claim_id: &str,
    ) -> laravel::Result<Option<AttemptEvent>> {
        let (state, found) = self.look_up(session_id, number, None).await?;
        let Ok(AttemptState::Authorized {
            expected,
            provider_tx_id,
            claim: Some(claim),
        }) = attempt(&state, number)
        else {
            return Ok(None);
        };
        if claim.operation_id != claim_id {
            return Ok(None);
        }
        let event = match found.map(|(evidence, _)| evidence) {
            Some(evidence) if evidence.outcome == ProviderOutcome::Cancelled => {
                same_payment(&evidence, expected)?;
                Some(AttemptEvent::VoidSucceeded {
                    operation_id: claim_id.to_owned(),
                })
            }
            Some(evidence) => {
                same_payment(&evidence, expected)?;
                self.captured_outside(provider, provider_tx_id, &evidence, claim_id)
                    .await?
                    .map(|captured| AttemptEvent::FoundCaptured { captured })
            }
            _ => None,
        };
        if event.is_none() && claim.kind == ClaimKind::Cancellation {
            report(laravel::Error::msg(format!(
                "the void of cancelled checkout session {session_id} failed; \
                 it stays paying with its holds until Checkout::retry_cancel voids it"
            )));
        }
        Ok(event)
    }

    /// What the provider captured of authorization `provider_tx_id` outside
    /// orderable, for a payment `lookup` found and `same_payment` accepted.
    /// The capture lookup decides, since a lookup reports the authorized
    /// amount (Stripe) or only `Authorized` (PayPal) for a capture:
    /// `Succeeded` with an amount is that exact amount, `Succeeded` without
    /// one cannot be settled and is an error, and anything else falls back
    /// to a lookup that reports the payment `Paid`.
    async fn captured_outside(
        &self,
        provider: &str,
        provider_tx_id: &str,
        evidence: &VerifiedEvidence,
        idempotency_key: &str,
    ) -> laravel::Result<Option<Money>> {
        let lookup = OperationLookup {
            kind: OperationKind::Capture,
            provider_tx_id: provider_tx_id.to_owned(),
            idempotency_key: idempotency_key.to_owned(),
            provider_op_ref: None,
            currency: evidence.amount.currency(),
        };
        let found = self
            .provider(provider)?
            .lookup_operation(&lookup)
            .await
            .map_err(provider_failed)?;
        match found {
            Some(OperationResult {
                outcome: OperationOutcome::Succeeded,
                amount: Some(captured),
                ..
            }) => Ok(Some(captured)),
            Some(OperationResult {
                outcome: OperationOutcome::Succeeded,
                ..
            }) => Err(laravel::Error::msg(format!(
                "the provider reports authorization {provider_tx_id} captured \
                 without an amount; check the amount and settle it by hand"
            ))),
            _ => Ok((evidence.outcome == ProviderOutcome::Paid).then_some(evidence.amount)),
        }
    }

    /// Looks a cancelled checkout up again when its void failed: the last
    /// attempt is `Authorized` under a `Cancellation` claim and every void of
    /// that claim is final with at least one `Failed`. The provider may have
    /// released or captured the authorization since, so `void_lookup`
    /// decides: `VoidSucceeded` or `FoundCaptured` under the claim, applied
    /// under the session lock while the claim still has no void in flight.
    /// Otherwise nothing changes and `void_lookup` reports the session. Never
    /// sends a void; [`Checkout::retry_cancel`] does.
    ///
    /// Returns `true` when the session recorded effects.
    async fn recheck_cancellation(&self, session_id: &str) -> laravel::Result<bool> {
        let failed = db::transaction(async |tx| {
            let Some(state) = store::find_session(tx, session_id).await? else {
                return Ok(None);
            };
            failed_cancellation_void(tx, &state).await
        })
        .await?;
        let Some((number, claim_id, provider)) = failed else {
            return Ok(false);
        };
        let Some(event) = self
            .void_lookup(session_id, &provider, number, &claim_id)
            .await?
        else {
            return Ok(false);
        };
        let recorded = self
            .transact(async |tx| {
                let state = store::lock_session(tx, session_id).await?.state;
                let still = failed_cancellation_void(tx, &state).await?;
                if still.is_none_or(|(n, id, _)| n != number || id != claim_id) {
                    return Ok(0);
                }
                let event = SessionEvent::Attempt {
                    number,
                    event: event.clone(),
                };
                let applied = self
                    .apply_with(tx, session_id, |_| Some(event), None)
                    .await?;
                Ok(applied.recorded)
            })
            .await?;
        Ok(recorded > 0)
    }

    async fn after_reconcile(&self, session_id: &str, recorded: laravel::Result<usize>) {
        match recorded {
            Ok(0) => {}
            Ok(_) => self.dispatch(session_id).await,
            Err(error) => report(error),
        }
    }

    /// One expiry pass, as the `ExpireSessions` job runs it. Authorizations
    /// past `ORDERABLE_AUTH_TTL` are voided first, then abandoned attempts
    /// end, then every session past its lifetime gets `Expire`. A session
    /// that refuses is reported with its id.
    pub(crate) async fn expire(&self) -> laravel::Result<()> {
        let authorized_before = laravel::now().checked_sub(*self.config.auth_ttl)?;
        let authorized = db::query!(
            "SELECT id FROM orderable_sessions
             WHERE stage = 'paying' AND authorized_at < {authorized_before}
             ORDER BY updated_at LIMIT {PASS_LIMIT}"
        )
        .select_as::<String>()
        .await?;
        for session_id in authorized {
            if let Err(error) = self.expire_authorization(&session_id).await {
                report(error.context(format!(
                    "checkout session {session_id} could not expire its authorization"
                )));
                if let Err(touch) = store::touch_session(&session_id).await {
                    report(touch);
                }
            }
        }

        let cutoff = laravel::now().checked_sub(*self.config.session_ttl)?;
        let paying = db::query!(
            "SELECT id FROM orderable_sessions
             WHERE stage = 'paying' AND created_at < {cutoff}
             ORDER BY updated_at LIMIT {PASS_LIMIT}"
        )
        .select_as::<String>()
        .await?;
        let mut still_paying = Vec::new();
        for session_id in paying {
            match self.end_abandoned(&session_id).await {
                Ok(true) => {}
                Ok(false) => still_paying.push(session_id),
                Err(error) => {
                    report(error.context(format!(
                        "checkout session {session_id} could not end its abandoned attempt"
                    )));
                    still_paying.push(session_id);
                }
            }
        }

        let quoted = db::query!(
            "SELECT id FROM orderable_sessions
             WHERE stage = 'quoted' AND created_at < {cutoff}
             ORDER BY updated_at LIMIT {PASS_LIMIT}"
        )
        .select_as::<String>()
        .await?;
        for session_id in quoted.into_iter().chain(still_paying) {
            if let Err(error) = self.apply(&session_id, SessionEvent::Expire).await {
                // Routine: a session still paying refuses `Expire`, and the
                // steps that own it (reconciliation, the authorization
                // expiry) report what needs attention. `laravel::report`
                // drops the `409` and keeps database failures.
                laravel::report(
                    error.context(format!("checkout session {session_id} did not expire")),
                );
                if let Err(touch) = store::touch_session(&session_id).await {
                    report(touch);
                }
            }
        }
        Ok(())
    }

    /// Ends an authorization nobody captured or voided in time. A lookup
    /// first: when the provider reports the payment captured (see
    /// `captured_outside`, which also catches a capture made outside
    /// orderable), an `Expiry` claim and `FoundCaptured` with the captured
    /// amount pay the session in one transaction, and the
    /// claim names no operation, since nothing is sent. Otherwise an
    /// `Expiry` claim and a claimed `void` go through the outbox like
    /// [`Checkout::void`]: `VoidSucceeded` cancels the attempt and the
    /// session is quoted again for `Expire`, and `ClaimedOperationFailed`
    /// releases the claim for the next pass. A void that fails because the
    /// provider already released the authorization still cancels it, see
    /// `check_failed_void`. An attempt under another claim
    /// waits and moves to the back of the queue.
    async fn expire_authorization(&self, session_id: &str) -> laravel::Result<()> {
        let state = self
            .session(session_id)
            .await?
            .ok_or(CheckoutError::SessionNotFound)?;
        let Some(AttemptState::Authorized {
            expected,
            provider_tx_id,
            claim: None,
        }) = state.attempts.last()
        else {
            return store::touch_session(session_id).await;
        };
        let number = attempt_number(state.attempts.len())?;
        let (_, found) = self.look_up(session_id, number, None).await?;
        let found = found
            .map(|(evidence, _)| evidence)
            .filter(|evidence| evidence.outcome != ProviderOutcome::Cancelled);
        let captured = match found {
            Some(evidence) => {
                same_payment(&evidence, expected)?;
                let provider = db::transaction(async |tx| {
                    store::payment_operation(tx, session_id, number).await
                })
                .await?
                .ok_or_else(|| laravel::Error::msg("the attempt has no provider payment"))?
                .provider;
                self.captured_outside(
                    &provider,
                    provider_tx_id,
                    &evidence,
                    &store::new_operation_id(),
                )
                .await?
            }
            None => None,
        };
        let Some(captured) = captured else {
            let claimed = self
                .transact(async |tx| {
                    let state = store::lock_session(tx, session_id).await?.state;
                    let Some(AttemptState::Authorized {
                        expected,
                        provider_tx_id,
                        claim: None,
                    }) = state.attempts.last()
                    else {
                        return Ok(false);
                    };
                    if attempt_number(state.attempts.len())? != number {
                        return Ok(false);
                    }
                    let payment = store::payment_operation(tx, session_id, number)
                        .await?
                        .ok_or_else(|| {
                            laravel::Error::msg("the attempt has no provider payment")
                        })?;
                    let id = store::new_operation_id();
                    let event = SessionEvent::Attempt {
                        number,
                        event: AttemptEvent::AcquireClaim {
                            operation_id: id.clone(),
                            kind: ClaimKind::Expiry,
                        },
                    };
                    self.apply_with(tx, session_id, |_| Some(event), None)
                        .await?;
                    store::insert_operation(
                        tx,
                        &id,
                        NewOperation {
                            session_id,
                            attempt: Some(number),
                            cancellation_id: None,
                            kind: OperationKind::Void,
                            provider: &payment.provider,
                            provider_tx_id: Some(provider_tx_id),
                            request: OperationRequest::Void {
                                provider_tx_id: provider_tx_id.clone(),
                                currency: expected.amount.currency(),
                                claim: Some(id.clone()),
                            },
                        },
                    )
                    .await?;
                    store::insert_effect(tx, session_id, None, Some(&id)).await?;
                    Ok(true)
                })
                .await?;
            if claimed {
                self.dispatch(session_id).await;
            } else {
                store::touch_session(session_id).await?;
            }
            return Ok(());
        };
        let claim = AttemptEvent::AcquireClaim {
            operation_id: store::new_operation_id(),
            kind: ClaimKind::Expiry,
        };
        let found = AttemptEvent::FoundCaptured { captured };
        let recorded = self
            .transact(async |tx| {
                let state = store::lock_session(tx, session_id).await?.state;
                let unclaimed = matches!(
                    state.attempts.last(),
                    Some(AttemptState::Authorized { claim: None, .. })
                );
                if !unclaimed || attempt_number(state.attempts.len())? != number {
                    return Ok(0);
                }
                let mut recorded = 0;
                for event in [claim.clone(), found.clone()] {
                    let event = SessionEvent::Attempt { number, event };
                    recorded += self
                        .apply_with(tx, session_id, |_| Some(event), None)
                        .await?
                        .recorded;
                }
                Ok(recorded)
            })
            .await?;
        if recorded > 0 {
            self.dispatch(session_id).await;
        } else {
            store::touch_session(session_id).await?;
        }
        Ok(())
    }

    /// Ends the last attempt of a session past its lifetime when the customer
    /// left it `Pending` or `RequiresAction` with a provider: cancels the
    /// provider payment through a `cancel_attempt` operation, persisted
    /// `Sending` before the call, then looks the payment up. Final evidence
    /// applies as usual; a cancel the provider accepted with the payment
    /// still open is `VerifiedCancel`, since the provider then guarantees no
    /// money moves, or the late payment is compensated. Attempts that are
    /// `Unknown`, `Authorized` or have a confirm in flight are left alone.
    ///
    /// Returns `true` when the session is no longer `Paying`.
    pub(crate) async fn end_abandoned(&self, session_id: &str) -> laravel::Result<bool> {
        let (number, cancel) = match self
            .transact(async |tx| self.queue_cancel(tx, session_id).await)
            .await?
        {
            CancelQueue::LeftPaying => return Ok(true),
            CancelQueue::Skip => return Ok(false),
            CancelQueue::Queued(number, cancel) => (number, cancel),
        };
        let answer = self.send(&cancel).await?;
        let accepted = matches!(answer, Answer::Cancelled(Ok(())));
        let recording = recording(&cancel, answer);
        self.record(None, &cancel, OperationState::Sending, recording)
            .await?;

        let (_, found) = self.look_up(session_id, number, None).await?;
        let applied = self
            .transact(async |tx| {
                store::lock_session(tx, session_id).await?;
                let confirming = confirming(tx, session_id, number).await?;
                let evidence = match found.clone() {
                    Some((evidence, provider_ref)) => {
                        let outcome = evidence.outcome;
                        resolve_operations(tx, session_id, number, outcome, &provider_ref).await?;
                        Some(evidence)
                    }
                    None => None,
                };
                let cancelled = accepted && !confirming;
                self.apply_with(
                    tx,
                    session_id,
                    |state| abandoned_event(state, number, evidence, cancelled, confirming),
                    None,
                )
                .await
            })
            .await?;
        if applied.recorded > 0 {
            self.dispatch(session_id).await;
        }
        Ok(applied.state.stage != SessionStage::Paying)
    }

    /// Under the session lock: the `cancel_attempt` operation to send for
    /// the session's abandoned last attempt, already `Sending`, or why the
    /// attempt must not be cancelled now. A cancel left `Queued` by an
    /// earlier pass is sent again; one in flight waits.
    async fn queue_cancel(
        &self,
        tx: &mut Transaction<'_>,
        session_id: &str,
    ) -> laravel::Result<CancelQueue> {
        let state = store::lock_session(tx, session_id).await?.state;
        if state.stage != SessionStage::Paying {
            return Ok(CancelQueue::LeftPaying);
        }
        let number = attempt_number(state.attempts.len())?;
        let (AttemptState::Pending { mode, .. } | AttemptState::RequiresAction { mode, .. }) =
            state
                .attempts
                .last()
                .ok_or_else(|| refused(TransitionError::InvalidTransition))?
        else {
            return Ok(CancelQueue::Skip);
        };
        if !matches!(mode, AttemptMode::Immediate | AttemptMode::Authorize) {
            return Ok(CancelQueue::Skip);
        }
        let Some(payment) = store::payment_operation(tx, session_id, number).await? else {
            return Ok(CancelQueue::Skip);
        };
        let Some(provider_ref) = payment.provider_op_ref else {
            return Ok(CancelQueue::Skip);
        };
        if confirming(tx, session_id, number).await? {
            return Ok(CancelQueue::Skip);
        }
        let cancels =
            store::open_operations(tx, session_id, number, OperationKind::CancelAttempt).await?;
        let id = match cancels.first() {
            Some(cancel) if cancel.state()? == OperationState::Queued => cancel.id.clone(),
            Some(_) => return Ok(CancelQueue::Skip),
            None => {
                let id = store::new_operation_id();
                let operation = NewOperation {
                    session_id,
                    attempt: Some(number),
                    cancellation_id: None,
                    kind: OperationKind::CancelAttempt,
                    provider: &payment.provider,
                    provider_tx_id: None,
                    request: OperationRequest::CancelStart { provider_ref },
                };
                store::insert_operation(tx, &id, operation).await?;
                id
            }
        };
        let row = store::lock_operation(tx, &id).await?;
        self.provider(&row.provider)?;
        let (sending, _) =
            transition_operation(&row.state()?, OperationEvent::Dispatch).map_err(refused)?;
        store::update_operation(tx, &id, sending, None, None).await?;
        Ok(CancelQueue::Queued(number, Box::new(row)))
    }
}

/// Checks that a lookup's evidence is about the authorization `expected`
/// describes: its reference, account and currency. A mismatch is a `500`,
/// so it reaches the reporters.
/// The attempt number, claim id and provider of a session whose last
/// attempt is `Authorized` under a `Cancellation` claim, when every void of
/// that claim is final and at least one `Failed`, so none is in flight.
async fn failed_cancellation_void(
    tx: &mut Transaction<'_>,
    state: &SessionState,
) -> laravel::Result<Option<(u32, String, String)>> {
    let Some(AttemptState::Authorized {
        claim: Some(claim), ..
    }) = state.attempts.last()
    else {
        return Ok(None);
    };
    if state.stage != SessionStage::Paying || claim.kind != ClaimKind::Cancellation {
        return Ok(None);
    }
    let number = attempt_number(state.attempts.len())?;
    let mut failed = None;
    for void in claim_voids(tx, &state.id, number, &claim.operation_id).await? {
        match void.state()? {
            OperationState::Failed => failed = Some(void.provider),
            OperationState::Succeeded => {}
            _ => return Ok(None),
        }
    }
    Ok(failed.map(|provider| (number, claim.operation_id.clone(), provider)))
}

fn same_payment(evidence: &VerifiedEvidence, expected: &ExpectedPayment) -> laravel::Result<()> {
    if evidence.reference != expected.reference
        || evidence.account != expected.account
        || evidence.amount.currency() != expected.amount.currency()
    {
        return Err(laravel::Error::msg(
            "the provider reports a payment that does not match the authorization",
        ));
    }
    Ok(())
}

/// Whether `queue_cancel` queued a provider cancel for an abandoned attempt.
enum CancelQueue {
    LeftPaying,
    Skip,
    Queued(u32, Box<OperationRow>),
}

/// The report for an `Unknown` operation only an operator can settle.
fn unresolved(row: &OperationRow, why: &str) -> laravel::Error {
    laravel::Error::msg(format!(
        "operation {} ({} on {}) is unknown and {why}; \
         check with the provider and settle it with Checkout::resolve_operation",
        row.id, row.kind, row.provider
    ))
}

/// What an abandoned attempt's lookup after a cancel means: final evidence
/// applies as a lookup's would, and an open payment whose cancel the
/// provider `accepted` is `VerifiedCancel`. Anything else waits.
fn abandoned_event(
    state: &orderable::session::SessionState,
    number: u32,
    evidence: Option<VerifiedEvidence>,
    accepted: bool,
    confirming: bool,
) -> Option<SessionEvent> {
    let open = evidence.as_ref().is_none_or(|evidence| {
        matches!(
            evidence.outcome,
            ProviderOutcome::Pending | ProviderOutcome::RequiresAction
        )
    });
    match evidence {
        Some(evidence) if !open => evidence_event(state, number, evidence, confirming),
        _ if accepted => {
            let index = usize::try_from(number).ok()?.checked_sub(1)?;
            matches!(
                state.attempts.get(index),
                Some(AttemptState::Pending { .. } | AttemptState::RequiresAction { .. })
            )
            .then_some(SessionEvent::Attempt {
                number,
                event: AttemptEvent::VerifiedCancel,
            })
        }
        _ => None,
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
        Answer::Cancelled(Ok(())) => {
            return Recording::Apply {
                event: OperationEvent::ProviderSucceeded,
                provider_op_ref: None,
                redirect_url: None,
                follow_up: None,
            };
        }
        Answer::Started(Err(error))
        | Answer::Confirmed(Err(error))
        | Answer::Operation(Err(error))
        | Answer::Cancelled(Err(error)) => error,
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
            report(provider_failed(error.clone()));
        }
        _ => return None,
    }
    Some(Recording::Apply {
        event,
        provider_op_ref: None,
        redirect_url: None,
        follow_up: final_follow_up(row, OperationOutcome::Failed),
    })
}

/// The follow-up of an operation that ended without the provider's own
/// answer (a refusal, an operator decision): a failed start cancels its
/// attempt, since starting never moves money; a confirm or cancel waits for
/// a lookup; captures, refunds and voids follow as a provider answer would.
fn final_follow_up(row: &OperationRow, outcome: OperationOutcome) -> Option<SessionEvent> {
    match row.request {
        OperationRequest::Start { .. } if outcome == OperationOutcome::Failed => {
            attempt_event(row, AttemptEvent::VerifiedCancel)
        }
        OperationRequest::Start { .. }
        | OperationRequest::Confirm { .. }
        | OperationRequest::CancelStart { .. } => None,
        _ => operation_follow_up(row, outcome, None),
    }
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
/// capture settles or releases its claim under its own id, a claimed void
/// under the claim it stores, a cancellation refund that succeeded settles
/// its obligation, with the provider's amount when it reports one.
/// Compensations change nothing.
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
        (
            OperationRequest::Void {
                claim: Some(claim), ..
            },
            OperationOutcome::Succeeded,
        ) => attempt_event(
            row,
            AttemptEvent::VoidSucceeded {
                operation_id: claim.clone(),
            },
        ),
        (OperationRequest::Capture { .. }, OperationOutcome::Failed) => {
            attempt_event(row, AttemptEvent::ClaimedOperationFailed { operation_id })
        }
        (
            OperationRequest::Void {
                claim: Some(claim), ..
            },
            OperationOutcome::Failed,
        ) => attempt_event(
            row,
            AttemptEvent::ClaimedOperationFailed {
                operation_id: claim.clone(),
            },
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use orderable::lifecycle::{AttemptEvent, AttemptMode, ProviderOutcome, VerifiedEvidence};
    use orderable::session::{SessionEvent, SessionState, transition_session};
    use orderable::{Currency, Line, Money, Rate, Rounding, TaxMethod, TaxPolicy, TaxRule};

    use super::abandoned_event;

    fn paying_session() -> SessionState {
        let eur = Currency::new("EUR", 2).unwrap();
        let line = Line {
            key: "tour".into(),
            quantity: 1,
            unit_gross: Money::new(5_000, eur),
            tax: TaxPolicy::Inclusive(TaxRule {
                id: "vat_20".into(),
                rate: Rate::percent("20").unwrap(),
                method: TaxMethod::Extract,
                label: "20% VAT".into(),
            }),
            discount_base_cap: None,
        };
        let quote = orderable::quote(eur, Rounding::PerUnit, &[line], &[]).unwrap();
        let (opened, _) = SessionState::open("checkout-17".into(), quote.clone()).unwrap();
        let (paying, _) = transition_session(
            &opened,
            SessionEvent::StartPayment {
                mode: AttemptMode::Immediate,
                account: "acct_1".into(),
                quote,
            },
        )
        .unwrap();
        paying
    }

    #[test]
    fn abandoned_cancel_does_not_cancel_an_unknown_attempt() {
        let paying = paying_session();
        let (unknown, _) = transition_session(
            &paying,
            SessionEvent::Attempt {
                number: 1,
                event: AttemptEvent::SendAmbiguous,
            },
        )
        .unwrap();
        let stale = VerifiedEvidence {
            amount: unknown.quote.total(),
            account: "acct_1".into(),
            reference: "checkout-17-1".into(),
            provider_tx_id: "pay_1".into(),
            outcome: ProviderOutcome::Pending,
        };

        assert_eq!(abandoned_event(&unknown, 1, Some(stale), true, false), None);
        assert_eq!(abandoned_event(&unknown, 1, None, true, false), None);
        assert!(matches!(
            abandoned_event(&paying, 1, None, true, false),
            Some(SessionEvent::Attempt {
                number: 1,
                event: AttemptEvent::VerifiedCancel,
            })
        ));
    }
}
