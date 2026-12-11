//! Rows and SQL for the five `orderable_*` tables.

use std::fmt;

use laravel::db::{self, Driver, Json, Transaction};
use laravel::time::ZonedDateTime;
use orderable::lifecycle::{AttemptMode, ExpectedPayment, OperationKind, OperationState};
use orderable::session::{SessionEffect, SessionStage, SessionState};
use orderable::{Currency, Money};
use serde::{Deserialize, Serialize};

use crate::CheckoutError;

/// A session row as a transition reads it.
#[derive(db::FromRow)]
pub(crate) struct SessionRow {
    #[db(json)]
    pub state: SessionState,
    pub version: i64,
}

/// An operation row.
#[derive(Debug, db::FromRow)]
pub(crate) struct OperationRow {
    pub id: String,
    pub session_id: String,
    pub attempt: Option<i64>,
    pub cancellation_id: Option<String>,
    pub kind: String,
    pub provider: String,
    pub provider_op_ref: Option<String>,
    pub state: String,
    #[db(json)]
    pub request: OperationRequest,
    pub redirect_url: Option<String>,
}

impl OperationRow {
    pub fn kind(&self) -> laravel::Result<OperationKind> {
        parse_kind(&self.kind)
    }

    pub fn state(&self) -> laravel::Result<OperationState> {
        parse_state(&self.state)
    }

    /// The attempt number, for operations that belong to an attempt.
    pub fn attempt(&self) -> Option<u32> {
        self.attempt.and_then(|number| u32::try_from(number).ok())
    }
}

/// What the runner sends for an operation, stored as the `request` JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum OperationRequest {
    Start {
        mode: AttemptMode,
        expected: ExpectedPayment,
        return_url: String,
        cancel_url: String,
        description: Option<String>,
        /// The token of the payment form taken for this attempt. Absent in
        /// rows written before payment forms existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payment_token: Option<String>,
    },
    Confirm {
        expected: ExpectedPayment,
        provider_ref: String,
    },
    Capture {
        provider_tx_id: String,
        amount: Money,
    },
    Refund {
        provider_tx_id: String,
        amount: Money,
    },
    /// `claim` is the operation id of the attempt claim the void runs under,
    /// which its follow-up names; `None` for a compensation. A capture,
    /// staff or expiry void's claim is its own row id; a cancellation void's
    /// is the session's `{id}-{n}-cancel`, shared by every retry.
    Void {
        provider_tx_id: String,
        currency: Currency,
        claim: Option<String>,
    },
    /// Ends an abandoned attempt's provider payment.
    CancelStart { provider_ref: String },
}

/// A new operation row, always `Queued`.
pub(crate) struct NewOperation<'a> {
    pub session_id: &'a str,
    pub attempt: Option<u32>,
    pub cancellation_id: Option<&'a str>,
    pub kind: OperationKind,
    pub provider: &'a str,
    pub provider_tx_id: Option<&'a str>,
    pub request: OperationRequest,
}

/// The snake case stage name stored next to the state.
pub(crate) fn stage_name(stage: &SessionStage) -> &'static str {
    match stage {
        SessionStage::Quoted { .. } => "quoted",
        SessionStage::Paying => "paying",
        SessionStage::Paid { .. } => "paid",
        SessionStage::Expired => "expired",
        SessionStage::Cancelled => "cancelled",
    }
}

pub(crate) fn kind_name(kind: OperationKind) -> &'static str {
    match kind {
        OperationKind::Payment => "payment",
        OperationKind::Authorization => "authorization",
        OperationKind::Confirm => "confirm",
        OperationKind::Capture => "capture",
        OperationKind::Void => "void",
        OperationKind::CancelAttempt => "cancel_attempt",
        OperationKind::Refund => "refund",
        OperationKind::Settlement => "settlement",
    }
}

fn parse_kind(name: &str) -> laravel::Result<OperationKind> {
    Ok(match name {
        "payment" => OperationKind::Payment,
        "authorization" => OperationKind::Authorization,
        "confirm" => OperationKind::Confirm,
        "capture" => OperationKind::Capture,
        "void" => OperationKind::Void,
        "cancel_attempt" => OperationKind::CancelAttempt,
        "refund" => OperationKind::Refund,
        "settlement" => OperationKind::Settlement,
        _ => return Err(corrupt("operation kind", name)),
    })
}

pub(crate) fn state_name(state: OperationState) -> &'static str {
    match state {
        OperationState::Queued => "queued",
        OperationState::Sending => "sending",
        OperationState::Pending => "pending",
        OperationState::Succeeded => "succeeded",
        OperationState::Failed => "failed",
        OperationState::Unknown => "unknown",
    }
}

fn parse_state(name: &str) -> laravel::Result<OperationState> {
    Ok(match name {
        "queued" => OperationState::Queued,
        "sending" => OperationState::Sending,
        "pending" => OperationState::Pending,
        "succeeded" => OperationState::Succeeded,
        "failed" => OperationState::Failed,
        "unknown" => OperationState::Unknown,
        _ => return Err(corrupt("operation state", name)),
    })
}

fn corrupt(what: &str, value: &str) -> laravel::Error {
    laravel::Error::msg(format!("unknown {what} `{value}` in orderable_operations"))
}

/// Inserts a new session row at version 1. An existing id is a unique
/// violation, which the caller maps.
pub(crate) async fn insert_session(
    tx: &mut Transaction<'_>,
    state: &SessionState,
) -> laravel::Result<()> {
    let id = &state.id;
    let json = Json(state);
    let stage = stage_name(&state.stage);
    let now = laravel::now();
    db::query!(
        tx,
        "INSERT INTO orderable_sessions (id, state, stage, version, created_at, updated_at)
         VALUES ({id}, {json}, {stage}, 1, {now}, {now})"
    )
    .insert()
    .await?;
    Ok(())
}

/// Locks the session row for the rest of the transaction and reads it.
///
/// SQLite has no row locks, so a no-op update takes its write lock before
/// the read; writers then queue instead of deadlocking on a lock upgrade.
pub(crate) async fn lock_session(
    tx: &mut Transaction<'_>,
    id: &str,
) -> laravel::Result<SessionRow> {
    let row = if tx.driver() == Driver::Sqlite {
        db::query!(
            tx,
            "UPDATE orderable_sessions SET version = version WHERE id = {id}"
        )
        .update()
        .await?;
        db::query!(
            tx,
            "SELECT state, version FROM orderable_sessions WHERE id = {id}"
        )
        .select_one_as::<SessionRow>()
        .await?
    } else {
        db::query!(
            tx,
            "SELECT state, version FROM orderable_sessions WHERE id = {id} FOR UPDATE"
        )
        .select_one_as::<SessionRow>()
        .await?
    };
    row.ok_or_else(|| CheckoutError::SessionNotFound.into())
}

/// Reads a session without locking it.
pub(crate) async fn find_session(
    tx: &mut Transaction<'_>,
    id: &str,
) -> laravel::Result<Option<SessionState>> {
    let row = db::query!(
        tx,
        "SELECT state, version FROM orderable_sessions WHERE id = {id}"
    )
    .select_one_as::<SessionRow>()
    .await?;
    Ok(row.map(|row| row.state))
}

/// Writes the next state if the row still has `version`.
pub(crate) async fn save_session(
    tx: &mut Transaction<'_>,
    version: i64,
    state: &SessionState,
) -> laravel::Result<()> {
    let id = &state.id;
    let json = Json(state);
    let stage = stage_name(&state.stage);
    let now = laravel::now();
    let updated = db::query!(
        tx,
        "UPDATE orderable_sessions
         SET state = {json}, stage = {stage}, version = version + 1, updated_at = {now}
         WHERE id = {id} AND version = {version}"
    )
    .update()
    .await?;
    if updated == 0 {
        return Err(CheckoutError::VersionConflict.into());
    }
    Ok(())
}

/// Dates when the session's last attempt became `Authorized`, which the
/// authorization expiry counts from; `None` clears it once the attempt left
/// `Authorized`.
pub(crate) async fn set_authorized_at(
    tx: &mut Transaction<'_>,
    id: &str,
    at: Option<ZonedDateTime>,
) -> laravel::Result<()> {
    db::query!(
        tx,
        "UPDATE orderable_sessions SET authorized_at = {at} WHERE id = {id}"
    )
    .update()
    .await?;
    Ok(())
}

/// A new operation id, a ULID. It is also the provider idempotency key.
pub(crate) fn new_operation_id() -> String {
    laravel::str::ulid().to_string()
}

/// Inserts a `Queued` operation.
pub(crate) async fn insert_operation(
    tx: &mut Transaction<'_>,
    id: &str,
    operation: NewOperation<'_>,
) -> laravel::Result<()> {
    let NewOperation {
        session_id,
        attempt,
        cancellation_id,
        kind,
        provider,
        provider_tx_id,
        request,
    } = operation;
    let attempt = attempt.map(i64::from);
    let kind = kind_name(kind);
    let state = state_name(OperationState::Queued);
    let request = Json(request);
    let now = laravel::now();
    db::query!(
        tx,
        "INSERT INTO orderable_operations
         (id, session_id, attempt, cancellation_id, kind, provider, provider_tx_id, state, request, created_at, updated_at)
         VALUES ({id}, {session_id}, {attempt}, {cancellation_id}, {kind}, {provider}, {provider_tx_id}, {state}, {request}, {now}, {now})"
    )
    .insert()
    .await?;
    Ok(())
}

/// Locks an operation row for the rest of the transaction and reads it.
pub(crate) async fn lock_operation(
    tx: &mut Transaction<'_>,
    id: &str,
) -> laravel::Result<OperationRow> {
    let row = if tx.driver() == Driver::Sqlite {
        db::query!(
            tx,
            "UPDATE orderable_operations SET state = state WHERE id = {id}"
        )
        .update()
        .await?;
        db::query!(
            tx,
            "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
             FROM orderable_operations WHERE id = {id}"
        )
        .select_one_as::<OperationRow>()
        .await?
    } else {
        db::query!(
            tx,
            "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
             FROM orderable_operations WHERE id = {id} FOR UPDATE"
        )
        .select_one_as::<OperationRow>()
        .await?
    };
    row.ok_or_else(|| laravel::Error::msg(format!("operation {id} is missing")))
}

/// Writes an operation's state and what the provider answered.
pub(crate) async fn update_operation(
    tx: &mut Transaction<'_>,
    id: &str,
    state: OperationState,
    provider_op_ref: Option<&str>,
    redirect_url: Option<&str>,
) -> laravel::Result<()> {
    let state = state_name(state);
    let now = laravel::now();
    db::query!(
        tx,
        "UPDATE orderable_operations
         SET state = {state},
             provider_op_ref = COALESCE({provider_op_ref}, provider_op_ref),
             redirect_url = COALESCE({redirect_url}, redirect_url),
             updated_at = {now}
         WHERE id = {id}"
    )
    .update()
    .await?;
    Ok(())
}

/// The payment or authorization operation of attempt `number`, which names
/// the attempt's provider.
pub(crate) async fn payment_operation(
    tx: &mut Transaction<'_>,
    session_id: &str,
    number: u32,
) -> laravel::Result<Option<OperationRow>> {
    let attempt = i64::from(number);
    db::query!(
        tx,
        "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
         FROM orderable_operations
         WHERE session_id = {session_id} AND attempt = {attempt} AND kind IN ('payment', 'authorization')"
    )
    .select_one_as::<OperationRow>()
    .await
}

/// The payment operation whose provider payment is `provider_ref`.
pub(crate) async fn operation_by_ref(
    tx: &mut Transaction<'_>,
    provider: &str,
    provider_ref: &str,
) -> laravel::Result<Option<OperationRow>> {
    db::query!(
        tx,
        "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
         FROM orderable_operations
         WHERE provider = {provider} AND provider_op_ref = {provider_ref} AND kind IN ('payment', 'authorization')"
    )
    .select_one_as::<OperationRow>()
    .await
}

/// The refund operations of a cancellation, oldest first.
pub(crate) async fn cancellation_operations(
    tx: &mut Transaction<'_>,
    session_id: &str,
    cancellation_id: &str,
) -> laravel::Result<Vec<OperationRow>> {
    db::query!(
        tx,
        "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
         FROM orderable_operations
         WHERE session_id = {session_id} AND cancellation_id = {cancellation_id}
         ORDER BY id"
    )
    .select_as::<OperationRow>()
    .await
}

/// Operations of `kind` on attempt `number` that are not final (`queued`,
/// `sending`, `pending` or `unknown`), oldest first.
pub(crate) async fn open_operations(
    tx: &mut Transaction<'_>,
    session_id: &str,
    number: u32,
    kind: OperationKind,
) -> laravel::Result<Vec<OperationRow>> {
    let attempt = i64::from(number);
    let kind = kind_name(kind);
    db::query!(
        tx,
        "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
         FROM orderable_operations
         WHERE session_id = {session_id} AND attempt = {attempt} AND kind = {kind}
           AND state IN ('queued', 'sending', 'pending', 'unknown')
         ORDER BY id"
    )
    .select_as::<OperationRow>()
    .await
}

/// Every operation of `kind` on attempt `number`, oldest first.
pub(crate) async fn attempt_operations_of_kind(
    tx: &mut Transaction<'_>,
    session_id: &str,
    number: u32,
    kind: OperationKind,
) -> laravel::Result<Vec<OperationRow>> {
    let attempt = i64::from(number);
    let kind = kind_name(kind);
    db::query!(
        tx,
        "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
         FROM orderable_operations
         WHERE session_id = {session_id} AND attempt = {attempt} AND kind = {kind}
         ORDER BY id"
    )
    .select_as::<OperationRow>()
    .await
}

/// Reads an operation without locking it.
pub(crate) async fn find_operation(
    tx: &mut Transaction<'_>,
    id: &str,
) -> laravel::Result<Option<OperationRow>> {
    db::query!(
        tx,
        "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
         FROM orderable_operations WHERE id = {id}"
    )
    .select_one_as::<OperationRow>()
    .await
}

/// Whether the operation is unchanged since `cutoff`.
pub(crate) async fn unchanged_since(id: &str, cutoff: &ZonedDateTime) -> laravel::Result<bool> {
    let rows =
        db::query!("SELECT id FROM orderable_operations WHERE id = {id} AND updated_at < {cutoff}")
            .select_as::<String>()
            .await?;
    Ok(!rows.is_empty())
}

/// Moves an operation to the back of the reconciliation queue, which reads
/// the oldest `updated_at` first.
pub(crate) async fn touch_operation(id: &str) -> laravel::Result<()> {
    let now = laravel::now();
    db::query!("UPDATE orderable_operations SET updated_at = {now} WHERE id = {id}")
        .update()
        .await?;
    Ok(())
}

/// Moves a session to the back of the reconciliation and expiry queues,
/// which read the oldest `updated_at` first. The version stays, since the
/// state does not change.
pub(crate) async fn touch_session(id: &str) -> laravel::Result<()> {
    let now = laravel::now();
    db::query!("UPDATE orderable_sessions SET updated_at = {now} WHERE id = {id}")
        .update()
        .await?;
    Ok(())
}

/// Operations of attempt `number` in `state`, oldest first.
pub(crate) async fn attempt_operations(
    tx: &mut Transaction<'_>,
    session_id: &str,
    number: u32,
    state: OperationState,
) -> laravel::Result<Vec<OperationRow>> {
    let attempt = i64::from(number);
    let state = state_name(state);
    db::query!(
        tx,
        "SELECT id, session_id, attempt, cancellation_id, kind, provider, provider_op_ref, state, request, redirect_url
         FROM orderable_operations
         WHERE session_id = {session_id} AND attempt = {attempt} AND state = {state}
         ORDER BY id"
    )
    .select_as::<OperationRow>()
    .await
}

/// Records a compensation. Returns `false` when one already exists for the
/// transaction and kind, which the unique primary key reports.
pub(crate) async fn insert_compensation(
    tx: &mut Transaction<'_>,
    provider: &str,
    provider_tx_id: &str,
    kind: OperationKind,
    operation_id: &str,
    session_id: &str,
) -> laravel::Result<bool> {
    let kind = kind_name(kind);
    let now = laravel::now();
    let mut savepoint = tx.begin().await?;
    let inserted = db::query!(
        savepoint,
        "INSERT INTO orderable_compensations (provider, provider_tx_id, kind, operation_id, session_id, created_at)
         VALUES ({provider}, {provider_tx_id}, {kind}, {operation_id}, {session_id}, {now})"
    )
    .insert()
    .await;
    match inserted {
        Ok(_) => {
            savepoint.commit().await?;
            Ok(true)
        }
        Err(error) if db::is_unique_violation(&error) => {
            savepoint.rollback().await?;
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Stores the payment form token for attempt `number`, replacing the
/// session's earlier form. Call it with the session locked.
pub(crate) async fn put_payment_form(
    tx: &mut Transaction<'_>,
    session_id: &str,
    number: u32,
    provider: &str,
    token: &str,
) -> laravel::Result<()> {
    let attempt = i64::from(number);
    let now = laravel::now();
    db::query!(
        tx,
        "DELETE FROM orderable_payment_forms WHERE session_id = {session_id}"
    )
    .delete()
    .await?;
    db::query!(
        tx,
        "INSERT INTO orderable_payment_forms (session_id, attempt, provider, token, created_at)
         VALUES ({session_id}, {attempt}, {provider}, {token}, {now})"
    )
    .insert()
    .await?;
    Ok(())
}

/// A stored payment form token.
#[derive(db::FromRow)]
struct PaymentFormRow {
    attempt: i64,
    provider: String,
    token: String,
}

/// Removes the session's payment form and returns its token when it was
/// made for attempt `number` on `provider`. Call it with the session locked.
pub(crate) async fn take_payment_form(
    tx: &mut Transaction<'_>,
    session_id: &str,
    number: u32,
    provider: &str,
) -> laravel::Result<Option<String>> {
    let form = db::query!(
        tx,
        "SELECT attempt, provider, token FROM orderable_payment_forms WHERE session_id = {session_id}"
    )
    .select_one_as::<PaymentFormRow>()
    .await?;
    let Some(form) = form else {
        return Ok(None);
    };
    db::query!(
        tx,
        "DELETE FROM orderable_payment_forms WHERE session_id = {session_id}"
    )
    .delete()
    .await?;
    Ok((form.attempt == i64::from(number) && form.provider == provider).then_some(form.token))
}

/// Inserts a pending outbox row. Operations that no session effect started
/// (captures, voids, refund retries) have no `effect`.
pub(crate) async fn insert_effect(
    tx: &mut Transaction<'_>,
    session_id: &str,
    effect: Option<&SessionEffect>,
    operation_id: Option<&str>,
) -> laravel::Result<()> {
    let json = effect.map(Json);
    let now = laravel::now();
    db::query!(
        tx,
        "INSERT INTO orderable_effects (session_id, effect, operation_id, status, attempts, created_at, updated_at)
         VALUES ({session_id}, {json}, {operation_id}, 'pending', 0, {now}, {now})"
    )
    .insert()
    .await?;
    Ok(())
}

/// The next outbox row of a session to run.
#[derive(db::FromRow)]
pub(crate) struct PendingEffect {
    pub id: i64,
    pub operation_id: Option<String>,
}

pub(crate) async fn next_effect(session_id: &str) -> laravel::Result<Option<PendingEffect>> {
    db::query!(
        "SELECT id, operation_id FROM orderable_effects
         WHERE session_id = {session_id} AND status = 'pending'
         ORDER BY id LIMIT 1"
    )
    .use_write_connection()
    .select_one_as::<PendingEffect>()
    .await
}

/// Claims a pending outbox row inside `tx`. Returns `false` when another
/// run already finished it.
pub(crate) async fn claim_effect(tx: &mut Transaction<'_>, id: i64) -> laravel::Result<bool> {
    let now = laravel::now();
    let claimed = db::query!(
        tx,
        "UPDATE orderable_effects SET status = 'done', attempts = attempts + 1, updated_at = {now}
         WHERE id = {id} AND status = 'pending'"
    )
    .update()
    .await?;
    Ok(claimed == 1)
}

/// Sets the outbox rows of an operation back to pending, so an operation
/// that returns to `Queued` always has a row that sends it.
pub(crate) async fn requeue_effects(
    tx: &mut Transaction<'_>,
    operation_id: &str,
) -> laravel::Result<()> {
    let now = laravel::now();
    db::query!(
        tx,
        "UPDATE orderable_effects SET status = 'pending', updated_at = {now}
         WHERE operation_id = {operation_id}"
    )
    .update()
    .await?;
    Ok(())
}

/// An outbox row's effect.
#[derive(db::FromRow)]
pub(crate) struct EffectRow {
    #[db(json)]
    pub effect: SessionEffect,
}

pub(crate) async fn effect(tx: &mut Transaction<'_>, id: i64) -> laravel::Result<SessionEffect> {
    let row = db::query!(tx, "SELECT effect FROM orderable_effects WHERE id = {id}")
        .select_one_as::<EffectRow>()
        .await?
        .ok_or_else(|| laravel::Error::msg(format!("outbox row {id} is missing")))?;
    Ok(row.effect)
}

/// Records a failed run of an outbox row, which stays pending.
pub(crate) async fn fail_effect(id: i64, error: &impl fmt::Display) -> laravel::Result<()> {
    let message = error.to_string();
    let now = laravel::now();
    db::query!(
        "UPDATE orderable_effects SET attempts = attempts + 1, last_error = {message}, updated_at = {now}
         WHERE id = {id}"
    )
    .update()
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use laravel::Application;
    use orderable::{Currency, Line, Money, Rate, Rounding, TaxMethod, TaxPolicy, TaxRule};

    use super::*;

    fn sqlite() -> Application {
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_env("DATABASE_URL", "sqlite::memory:")
            .with_migrations(crate::migrations())
            .refresh_database()
            .create()
    }

    fn session() -> SessionState {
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
        SessionState::open("checkout-17".into(), quote).unwrap().0
    }

    #[laravel::test(app = sqlite)]
    async fn a_stale_version_does_not_save() {
        let state = session();
        let error = db::transaction(async |tx| {
            insert_session(tx, &state).await?;
            save_session(tx, 1, &state).await?;
            save_session(tx, 1, &state).await
        })
        .await
        .expect_err("the second save holds a stale version");
        assert_eq!(
            error.downcast_ref::<CheckoutError>(),
            Some(&CheckoutError::VersionConflict)
        );
    }
}
