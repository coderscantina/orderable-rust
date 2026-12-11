//! Queue jobs: the outbox runner, reconciliation and expiry.

use laravel::container::Inject;
use laravel::queue::{Queueable, job};

use crate::Checkout;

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

/// Settles what is still open: operations stuck in `Sending`, refunds and
/// voids in `Pending` or `Unknown`, sessions still paying, and outbox rows
/// nobody ran. The service provider schedules it every minute.
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// orderable_laravel::Reconcile.dispatch().await?;
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, Copy, Queueable)]
pub struct Reconcile;

#[job(name = "orderable.reconcile")]
impl Reconcile {
    async fn handle(self, checkout: Inject<Checkout>) -> laravel::Result<()> {
        checkout.reconcile().await
    }
}

/// Sends `Expire` to sessions older than `ORDERABLE_SESSION_TTL` that are
/// not paid or ended. A session with an active attempt refuses, which is
/// reported. The service provider schedules it every minute.
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// orderable_laravel::ExpireSessions.dispatch().await?;
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, Copy, Queueable)]
pub struct ExpireSessions;

#[job(name = "orderable.expire_sessions")]
impl ExpireSessions {
    async fn handle(self, checkout: Inject<Checkout>) -> laravel::Result<()> {
        checkout.expire().await
    }
}
