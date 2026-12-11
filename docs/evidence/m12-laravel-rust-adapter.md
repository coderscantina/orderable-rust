# Milestone 12 evidence: Laravel Rust adapter

Completed 2026-12-11 by the Laravel engineer on task branch `worktree-agent-a01f49f18ba4216bd`.

## Behavior and files

`orderable-laravel` wires the session core and any `orderable_provider::Provider` into a Laravel Rust 0.2 app: a service provider, four migrations, the `Checkout` service, an effect outbox and its runner, webhook, confirm and return routes, and the reconciliation and expiry jobs. The design is in [the Laravel contract](../contracts/laravel.md).

- `docs/contracts/laravel.md`: new contract.
- `crates/orderable-laravel/Cargo.toml`: depends on `orderable` (with `serde`), `orderable-provider`, `serde`, `serde_json` and `laravel-rust` 0.2 with `default-features = false, features = ["database"]`. Features `mysql` and `sqlite` forward to the Laravel Rust drivers. Dev-dependencies: `laravel-rust` with `database-sqlite` and `database-mysql`, `tokio`.
- `crates/orderable-laravel/build.rs`: sets the `orderable_database_url` cfg when `DATABASE_URL` is set at build time, which turns on the MySQL suite.
- `crates/orderable-laravel/database/migrations/*.rs`: `orderable_sessions`, `orderable_operations`, `orderable_compensations`, `orderable_effects`.
- `crates/orderable-laravel/src/lib.rs`: crate docs, `OrderableConfig`, `OrderableServiceProvider`, the README doctests.
- `crates/orderable-laravel/src/checkout.rs`: `Checkout`, `CheckoutError`, `PaymentRequest`, `PaymentStart`, `Payment`, effect routing, provider lookups.
- `crates/orderable-laravel/src/runner.rs`: the outbox runner, provider sends, reconciliation and expiry passes.
- `crates/orderable-laravel/src/store.rs`: every SQL statement.
- `crates/orderable-laravel/src/hooks.rs`: `Providers`, `AppEffect`, `CheckoutHooks`.
- `crates/orderable-laravel/src/jobs.rs`: `RunEffects`, `Reconcile`, `ExpireSessions`.
- `crates/orderable-laravel/src/routes.rs`: `webhook`, `customer_return`.
- `crates/orderable-laravel/tests/common/mod.rs`, `tests/sqlite.rs`, `tests/mysql.rs`: five scenarios on SQLite, the same five on MySQL behind `DATABASE_URL`.
- `crates/orderable-laravel/README.md`, `LICENSE-MIT` (symlink to `../../LICENSE-MIT`).
- `Cargo.lock`: gains `laravel-rust` 0.2.0 and its tree.

No other crate changed.

## Public API

All new, each with a doc test (most `no_run`, since they need an application):

- `OrderableServiceProvider` (`ServiceProvider`): config, migrations, routes, `Checkout` singleton, `Reconcile` and `ExpireSessions` every minute. `boot` resolves `Checkout`, so a missing `Providers` or `dyn CheckoutHooks` binding fails at startup.
- `OrderableConfig { return_redirect, session_ttl, sending_timeout }` (`Section`): `ORDERABLE_RETURN_REDIRECT` (required), `ORDERABLE_SESSION_TTL` (minutes, 60), `ORDERABLE_SENDING_TIMEOUT` (minutes, 10).
- `Checkout`: `new`, `open`, `start_payment`, `accept_quote`, `cancel`, `cancel_lines`, `apply`, `refresh`, `session`, `payment`.
- `CheckoutError { SessionNotFound, VersionConflict, UnknownProvider }`, `#[non_exhaustive]`, with HTTP statuses 404, 409 and 422 through Laravel Rust's `Status` derive.
- `PaymentRequest { mode, provider, account, quote, description }`, `PaymentStart { QuoteChanged { revision }, Started(Box<Payment>) }`, `Payment { attempt, state, provider, provider_ref, redirect_url }`.
- `Providers` (`new`, `with`, `add`, `get`), `AppEffect { id, session, effect }`, `trait CheckoutHooks { fn run(&self, &AppEffect) -> BoxFuture<laravel::Result<()>> }`.
- Jobs `RunEffects { session_id }`, `Reconcile`, `ExpireSessions`.
- Route handlers `webhook` and `customer_return`, public so apps can link to them with `laravel::url::route`.

## Transactions and idempotency as built

- Every transition is one transaction: lock the session (`FOR UPDATE`; on SQLite a no-op `UPDATE` first, which takes the write lock), run `transition_session`, skip the write when nothing changed, save with `WHERE version = ?`, record the effects as outbox rows and operation rows, commit, then dispatch `RunEffects`. A lost version check reruns the transaction up to three times, then returns `409 VersionConflict`.
- `start_payment` runs the outbox inline after the commit, so the redirect comes back in the same request. A failed inline run is reported and handed to `RunEffects`.
- The operation id (a ULID) is the idempotency key. The runner persists `Sending` in its own transaction before the provider call, so a crash after the call can never send again. `NotSent`, `InvalidRequest` and `Unauthorized` return the operation to `Queued`. `Ambiguous` and timeouts become `Unknown`, and the attempt gets `SendAmbiguous`. `Mismatch` and unclassified errors stay `Sending` until reconciliation times them out.
- Compensations insert into `orderable_compensations` (primary key `(provider, provider_tx_id, kind)`) in a savepoint before their operation. A unique violation records nothing more, so a replayed late payment never refunds twice. The test proves it: with the skip removed, the second webhook refunds again.
- Hooks run in the transaction that claims their outbox row, so their database writes commit exactly once.
- Webhooks and returns never read evidence from the request. They verify, then look the payment up with the provider.

## Choices not settled by the brief

- The compensation key includes `provider`: two providers can share a transaction id format.
- `apply` is public, not internal, because staff actions such as `RecordSettlement` and invoice `RefundSucceeded` need it.
- A declined start sends `VerifiedCancel` to the attempt; a provider that refused the start never took the money.
- A return to the site sends `ConfirmApproval` when the attempt waits in `RequiresAction` and the lookup still says `RequiresAction`.
- `PaymentStart::Started` boxes `Payment`, because an `AttemptState` is large (clippy `large_enum_variant`).
- The `mysql` and `sqlite` features exist only because Laravel Rust 0.2's database layer does not compile without a driver: `cargo doc` and `cargo package` on this crate alone would fail otherwise. An app enables its driver on its own `laravel-rust` dependency. Building the crate with neither feature and no app fails inside `laravel-rust-database`, which is an upstream gap.
- No `postgres` feature: the code has the PostgreSQL path (`FOR UPDATE`), but nothing tests it.
- Errors are logged through `laravel::report`; the crate adds no `tracing` dependency.

## Core and provider trait gaps

1. An ambiguous start has no `provider_ref`, and `LookupRequest` needs one, so reconciliation can only find such a payment when a webhook names it (or, for mPAY24, through the `{session}-{n}` reference fallback in the webhook route). A lookup by attempt reference, or a `provider_ref: Option<String>` on `LookupRequest`, would close it.
2. The operation machine has no event for "the send never left" (`Sending` back to `Queued`). The runner writes `queued` directly. A `NotSent` event on `transition_operation` would keep that rule in the core.
3. No `Checkout` method starts a capture or void for an authorized attempt yet (`AcquireClaim` plus a capture or void operation). `apply` takes the claim events, so this is additive.
4. A failed refund stays failed; there is no retry path in the core or here.

## Laravel Rust 0.2 API notes

- `db::transaction` takes an `AsyncFnOnce`. Passing an `AsyncFnMut` through a retry loop made handler futures fail the `Send` check ("implementation of `Send` is not general enough"). The retry loop now clones an `AsyncFnOnce` closure per run.
- `From<E> for laravel::Error` is a blanket impl, so error statuses come from `#[derive(Status)]`, not a `From` impl.
- Doctests that link the framework fill a 15 GB tmpfs `/tmp` and the linker dies with a bus error. The checks below ran with `TMPDIR` on disk.
- Tests run inside an uncommitted transaction, and `QUEUE_CONNECTION=sync` runs dispatched jobs inline, so the scenarios see the outbox run.

Not verified: the MySQL suite (no MySQL server here) and the scheduled jobs in a running worker. The scenarios call the jobs directly with `app.job(..)`.

## Checks run

rustc 1.100.0, `CARGO_TARGET_DIR=$HOME/.cache/orderable-m12-target`, `TMPDIR=$CARGO_TARGET_DIR/tmp`:

- `cargo fmt --check`: pass
- `cargo clippy --all-targets --no-default-features -- -D warnings`: pass
- `cargo clippy --all-targets --all-features -- -D warnings`: pass
- `cargo test --no-default-features`: pass (laravel: 5 unit, 5 SQLite, 5 MySQL ignored, 28 doc)
- `cargo test --all-features`: pass
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features`: pass
- `cargo tree -e normal --no-default-features -p orderable`: lists only `orderable`
- `cargo package -p orderable-laravel --list`: src, migrations, build.rs, README, LICENSE-MIT, Cargo.toml
