//! Laravel Rust adapter for `orderable`: persists checkout sessions, runs
//! their effects through an outbox and receives provider webhooks.
//!
//! The pure core decides every transition. This crate keeps the state in
//! five tables, wraps each transition in one database transaction with a row
//! lock and a version check, and runs the resulting provider operations so
//! that a crash never sends one twice. Your application registers its
//! payment providers and a [`CheckoutHooks`] implementation for the effects
//! that belong to it, such as issuing tickets.
//!
//! ```no_run
//! use std::sync::Arc;
//! use laravel::Application;
//! use orderable_laravel::{CheckoutHooks, OrderableServiceProvider, Providers};
//! # fn hooks() -> Arc<dyn CheckoutHooks> { unimplemented!() }
//! # fn stripe() -> Box<dyn orderable_provider::Provider> { unimplemented!() }
//!
//! let app = Application::configure()
//!     .with_providers(|providers| {
//!         providers.add(OrderableServiceProvider);
//!     })
//!     .with_services(|app| {
//!         app.instance(Providers::new().with(stripe()));
//!         app.instance_as(hooks());
//!     })
//!     .create();
//! ```
//!
//! See `docs/contracts/laravel.md` in the repository for the tables, the
//! transaction steps and the effect runner.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod checkout;
mod hooks;
mod jobs;
mod routes;
mod runner;
mod store;

use laravel::config::{Config, Env, Section};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::time::ExactDuration;

pub use checkout::{Checkout, CheckoutError, Payment, PaymentRequest, PaymentStart};
pub use hooks::{AppEffect, CheckoutHooks, Providers};
pub use jobs::{ExpireSessions, Reconcile, RunEffects};
pub use routes::{customer_return, webhook};

laravel::db::migrations!(fn migrations = "database/migrations");

/// The adapter's settings, read from the environment.
///
/// | Variable | Default | Meaning |
/// | --- | --- | --- |
/// | `ORDERABLE_RETURN_REDIRECT` | required | Where the return route sends the customer; `{session}` becomes the session id |
/// | `ORDERABLE_SESSION_TTL` | 60 | Minutes before an unpaid session expires |
/// | `ORDERABLE_SENDING_TIMEOUT` | 10 | Minutes before an unanswered provider call counts as ambiguous |
/// | `ORDERABLE_AUTH_TTL` | 4320 (3 days) | Minutes an authorization may wait for a capture or void before it is voided |
///
/// ```no_run
/// use orderable_laravel::OrderableConfig;
///
/// let config = laravel::config();
/// let target = config
///     .section::<OrderableConfig>()
///     .return_redirect
///     .replace("{session}", "checkout-17");
/// ```
#[derive(Debug, Clone, Section)]
pub struct OrderableConfig {
    /// Where the customer return route redirects to, for example
    /// `/checkout/{session}`. `{session}` becomes the percent-encoded
    /// session id.
    #[env("ORDERABLE_RETURN_REDIRECT", required)]
    pub return_redirect: String,
    /// How long a quoted or paying session lives before [`ExpireSessions`]
    /// asks the core to expire it.
    #[env("ORDERABLE_SESSION_TTL", minutes, default = 60)]
    pub session_ttl: ExactDuration,
    /// How long an operation may stay in `Sending` before [`Reconcile`]
    /// treats the provider call as ambiguous.
    #[env("ORDERABLE_SENDING_TIMEOUT", minutes, default = 10)]
    pub sending_timeout: ExactDuration,
    /// How long an authorization may wait for a capture or void, counted
    /// from when the attempt became `Authorized`, before [`ExpireSessions`]
    /// voids it under an `Expiry` claim.
    #[env("ORDERABLE_AUTH_TTL", minutes, default = 4320)]
    pub auth_ttl: ExactDuration,
}

/// Registers the adapter: config, migrations, routes, the [`Checkout`]
/// service and the scheduled [`Reconcile`] and [`ExpireSessions`] jobs.
///
/// The jobs and the return route's rate limit use the default cache store,
/// which needs locks and compare and swap, as every built-in store has.
///
/// The application registers a [`Providers`] instance and an
/// `Arc<dyn CheckoutHooks>`; see the [crate docs](crate).
///
/// ```no_run
/// use laravel::Application;
/// use orderable_laravel::OrderableServiceProvider;
///
/// Application::configure().with_providers(|providers| {
///     providers.add(OrderableServiceProvider);
/// });
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct OrderableServiceProvider;

impl ServiceProvider for OrderableServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.routing().routes(routes::routes);
        app.singleton(|app: Container| async move {
            let providers = app.resolve::<Providers>().await?;
            let hooks = app.resolve::<dyn CheckoutHooks>().await?;
            let config = app.config().section::<OrderableConfig>().clone();
            Ok(Checkout::new(providers, hooks, config))
        });
        app.schedule()
            .job(Reconcile)
            .name("orderable:reconcile")
            .every_minute();
        app.schedule()
            .job(ExpireSessions)
            .name("orderable:expire-sessions")
            .every_minute();
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        app.resolve::<Checkout>().await.map(drop)
    }
}

/// Compiles the code blocks in `README.md` as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
