//! Queue jobs: the outbox runner, reconciliation and expiry.

use laravel::container::Inject;
use laravel::queue::{Queueable, job};
use laravel::time::ToSpan;

use crate::Checkout;

/// The lock a pass holds while it runs; a pass that finds it taken skips.
/// The scheduler's `without_overlapping` only guards dispatching a queued
/// job, not running it, so the jobs lock themselves. The lock lasts as long
/// as the jobs' 10 minute timeout, so a worker that dies never blocks the
/// next pass for longer.
fn pass_lock(name: &str) -> laravel::Result<laravel::cache::Lock> {
    laravel::cache::lock(name, 10.minutes())
}

/// Runs a session's pending outbox rows in order. `Checkout` dispatches it
/// after every committed transition.
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// use orderable_laravel::RunEffects;
///
/// RunEffects { session_id: "checkout-17".into() }.dispatch().await?;
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, Queueable)]
pub struct RunEffects {
    /// The session whose outbox runs.
    pub session_id: String,
}

#[job(name = "orderable.run_effects", tries = 3, backoff = 30.seconds())]
impl RunEffects {
    async fn handle(self, checkout: Inject<Checkout>) -> laravel::Result<()> {
        checkout.run_effects(&self.session_id).await
    }
}

/// Settles what is still open: operations stuck in `Sending`, captures,
/// refunds and voids in `Pending` or `Unknown`, sessions still paying, and
/// outbox rows nobody ran. `Unknown` operations the provider can't settle are
/// reported for `Checkout::resolve_operation`. The service provider schedules
/// it every minute.
///
/// A pass takes at most 100 rows per step, oldest first, and stops after 10
/// minutes. A pass that finds another one running skips, which needs a cache
/// store with locks (every built-in store has them).
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// orderable_laravel::Reconcile.dispatch().await?;
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, Copy, Queueable)]
pub struct Reconcile;

#[job(name = "orderable.reconcile", timeout = 10.minutes())]
impl Reconcile {
    async fn handle(self, checkout: Inject<Checkout>) -> laravel::Result<()> {
        pass_lock("orderable:reconcile")?
            .get(|| checkout.reconcile())
            .await
            .map(drop)
    }
}

/// Sends `Expire` to sessions older than `ORDERABLE_SESSION_TTL` that are
/// not paid or ended. An authorization older than `ORDERABLE_AUTH_TTL` is
/// voided first, or paid when the provider reports it captured, and an
/// attempt the customer left `Pending` or `RequiresAction` is cancelled with
/// its provider. A session whose attempt is still active after that
/// (`Unknown`, a younger `Authorized`, a confirm in flight) refuses, which is
/// reported. The service provider schedules it
/// every minute, with the same limits and lock as [`Reconcile`].
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// orderable_laravel::ExpireSessions.dispatch().await?;
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, Copy, Queueable)]
pub struct ExpireSessions;

#[job(name = "orderable.expire_sessions", timeout = 10.minutes())]
impl ExpireSessions {
    async fn handle(self, checkout: Inject<Checkout>) -> laravel::Result<()> {
        pass_lock("orderable:expire-sessions")?
            .get(|| checkout.expire())
            .await
            .map(drop)
    }
}
