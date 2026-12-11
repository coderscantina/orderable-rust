//! The app's side of a checkout: its payment providers and its effect hooks.

use std::collections::BTreeMap;
use std::fmt;

use orderable::session::{SessionEffect, SessionState};
use orderable_provider::{BoxFuture, Provider};

/// The payment providers a checkout can use, by [`Provider::id`].
///
/// Register one instance in the container; the id is the `{provider}`
/// segment of the webhook and return routes.
///
/// ```no_run
/// use orderable_laravel::Providers;
/// # fn stripe() -> Box<dyn orderable_provider::Provider> { unimplemented!() }
///
/// let providers = Providers::new().with(stripe());
/// assert!(providers.get("stripe").is_some());
/// ```
#[derive(Default)]
pub struct Providers {
    by_id: BTreeMap<String, Box<dyn Provider>>,
}

impl Providers {
    /// No providers yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `provider` under its id, replacing one with the same id.
    #[must_use]
    pub fn with(mut self, provider: Box<dyn Provider>) -> Self {
        self.add(provider);
        self
    }

    /// Adds `provider` under its id, replacing one with the same id.
    pub fn add(&mut self, provider: Box<dyn Provider>) {
        self.by_id.insert(provider.id().to_owned(), provider);
    }

    /// The provider registered as `id`.
    pub fn get(&self, id: &str) -> Option<&dyn Provider> {
        self.by_id.get(id).map(Box::as_ref)
    }
}

impl fmt::Debug for Providers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.by_id.keys()).finish()
    }
}

/// One effect for the app to run: holds, orders, manual refunds and the
/// other effects that are not provider calls.
///
/// ```
/// use orderable_laravel::AppEffect;
/// use orderable::session::SessionEffect;
///
/// fn is_hold(effect: &AppEffect) -> bool {
///     matches!(effect.effect, SessionEffect::AcquireHolds { .. } | SessionEffect::ExtendHolds { .. })
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEffect {
    /// The outbox row id. Work outside the database must be idempotent by
    /// it, since a crash before the row commits runs the effect again.
    pub id: i64,
    /// The session as it is when the effect runs.
    pub session: SessionState,
    /// What to do.
    pub effect: SessionEffect,
}

/// Runs the effects that belong to the app.
///
/// The runner calls [`run`](Self::run) inside the database transaction that
/// marks the outbox row done, so database writes the hook makes on the
/// default connection commit exactly once with it. An error rolls both back
/// and the row is retried.
///
/// ```
/// use orderable::session::SessionEffect;
/// use orderable_laravel::{AppEffect, CheckoutHooks};
/// use orderable_provider::BoxFuture;
///
/// struct Hooks;
///
/// impl CheckoutHooks for Hooks {
///     fn run<'a>(&'a self, effect: &'a AppEffect) -> BoxFuture<'a, laravel::Result<()>> {
///         Box::pin(async move {
///             match &effect.effect {
///                 SessionEffect::AcquireHolds { session_id } => {
///                     // Hold the seats of the accepted quote for session_id...
///                 }
///                 _ => {}
///             }
///             Ok(())
///         })
///     }
/// }
/// ```
pub trait CheckoutHooks: Send + Sync {
    /// Runs one effect.
    fn run<'a>(&'a self, effect: &'a AppEffect) -> BoxFuture<'a, laravel::Result<()>>;
}
