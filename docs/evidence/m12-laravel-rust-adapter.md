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
- `crates/orderable-laravel/tests/common/mod.rs`, `tests/sqlite.rs`, `tests/mysql.rs`: nine scenarios on SQLite, the same nine on MySQL behind `DATABASE_URL`.
- `crates/orderable-laravel/README.md`, `LICENSE-MIT` (symlink to `../../LICENSE-MIT`).
- `Cargo.lock`: gains `laravel-rust` 0.2.0 and its tree.

Closing the four gaps of the first pass also touched, with the coordinator's go:

- `crates/orderable/src/lifecycle/operation.rs`, `tests/lifecycle_operation.rs`, `tests/lifecycle_props.rs`, `docs/contracts/lifecycle.md`: `OperationEvent::NotSent`.
- `docs/contracts/providers.md`, and the docs of `orderable-stripe`, `orderable-paypal` and `orderable-mpay24` (READMEs, mPAY24 module doc): the start rule. No adapter code changed; their existing tests already pin it (Stripe `Idempotency-Key` on an unconfirmed create, PayPal `PayPal-Request-Id` on the order create, mPAY24 `provider_ref` equal to the `Tid`).

## Public API

All new, each with a doc test (most `no_run`, since they need an application):

- `OrderableServiceProvider` (`ServiceProvider`): config, migrations, routes, `Checkout` singleton, `Reconcile` and `ExpireSessions` every minute. `boot` resolves `Checkout`, so a missing `Providers` or `dyn CheckoutHooks` binding fails at startup.
- `OrderableConfig { return_redirect, session_ttl, sending_timeout }` (`Section`): `ORDERABLE_RETURN_REDIRECT` (required), `ORDERABLE_SESSION_TTL` (minutes, 60), `ORDERABLE_SENDING_TIMEOUT` (minutes, 10).
- `Checkout`: `new`, `open`, `start_payment`, `accept_quote`, `cancel`, `cancel_lines`, `capture`, `void`, `retry_refund`, `apply`, `refresh`, `session`, `payment`.
- Core: `OperationEvent::NotSent` (`Sending` to `Queued`, no effects). `OperationEvent` is not `#[non_exhaustive]`, so this is a breaking addition for any released `orderable`; 0.1.0 is unreleased.
- `CheckoutError { SessionNotFound, VersionConflict, UnknownProvider }`, `#[non_exhaustive]`, with HTTP statuses 404, 409 and 422 through Laravel Rust's `Status` derive.
- `PaymentRequest { mode, provider, account, quote, description }`, `PaymentStart { QuoteChanged { revision }, Started(Box<Payment>) }`, `Payment { attempt, state, provider, provider_ref, redirect_url }`.
- `Providers` (`new`, `with`, `add`, `get`), `AppEffect { id, session, effect }`, `trait CheckoutHooks { fn run(&self, &AppEffect) -> BoxFuture<laravel::Result<()>> }`.
- Jobs `RunEffects { session_id }`, `Reconcile`, `ExpireSessions`.
- Route handlers `webhook` and `customer_return`, public so apps can link to them with `laravel::url::route`.

## Transactions and idempotency as built

- Every transition is one transaction: lock the session (`FOR UPDATE`; on SQLite a no-op `UPDATE` first, which takes the write lock), run `transition_session`, skip the write when nothing changed, save with `WHERE version = ?`, record the effects as outbox rows and operation rows, commit, then dispatch `RunEffects`. A lost version check reruns the transaction up to three times, then returns `409 VersionConflict`.
- `start_payment` runs the outbox inline after the commit, so the redirect comes back in the same request. A failed inline run is reported and handed to `RunEffects`.
- The operation id (a ULID) is the idempotency key. The runner persists `Sending` in its own transaction before the provider call, so a crash after the call can never send again. `NotSent` returns the operation to `Queued` through the core's `OperationEvent::NotSent`, and the outbox row stays pending. `Declined`, `InvalidRequest` and `Unauthorized` fail the operation (the last two are reported). `Ambiguous` and timeouts become `Unknown`; a confirm's attempt gets `SendAmbiguous`. `Mismatch` and unclassified errors stay `Sending` until reconciliation times them out.
- An ambiguous start leaves the attempt `Pending` and the start operation `Unknown`. `Reconcile` calls `start` again with the same request and idempotency key until it answers, then records `ReconcileSucceeded` with the provider payment (or `ReconcileFailed` and `VerifiedCancel` for a refusal). Starting never moves money, so this is safe; the provider contract now says so.
- `capture` and `void` take the attempt claim and create the operation in one transaction (the outbox row has no session effect). The answer feeds `CaptureSucceeded`, `VoidSucceeded` or `ClaimedOperationFailed`. A second claim refuses with `ClaimConflict`.
- `retry_refund` locks the session, checks that the cancellation is `Applied`, that every earlier refund of it is final and one `Failed`, and queues a refund for `obligations_total - obligations_settled()`.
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

The four gaps of the first pass are closed: ambiguous starts are sent again, `NotSent` is a core event, capture and void have `Checkout` methods, and failed refunds have `retry_refund`.

Still open, and outside this crate:

1. The session refuses a `Cancellation` claim through `SessionEvent::Attempt` and refuses `Cancel` while paying, so a full cancellation of an authorized session is `void` and then `cancel` once the session is quoted again. A session event that takes the `Cancellation` claim and cancels in one step would need a core change.
2. No `Expiry` claim path: an authorization nobody captures or voids stays `Paying`, and `ExpireSessions` reports it.
3. `ProviderError::send_event` still maps `NotSent` to `None`; the runner applies `OperationEvent::NotSent` itself. Mapping it in `orderable-provider` would be the cleaner home.

## Laravel Rust 0.2 API notes

- `db::transaction` takes an `AsyncFnOnce`. Passing an `AsyncFnMut` through a retry loop made handler futures fail the `Send` check ("implementation of `Send` is not general enough"). The retry loop now clones an `AsyncFnOnce` closure per run.
- `From<E> for laravel::Error` is a blanket impl, so error statuses come from `#[derive(Status)]`, not a `From` impl.
- Doctests that link the framework fill a 15 GB tmpfs `/tmp` and the linker dies with a bus error. The checks below ran with `TMPDIR` on disk.
- Tests run inside an uncommitted transaction, and `QUEUE_CONNECTION=sync` runs dispatched jobs inline, so the scenarios see the outbox run.

Not verified: the MySQL suite (now nine scenarios) (no MySQL server here) and the scheduled jobs in a running worker. The scenarios call the jobs directly with `app.job(..)`.

## Checks run

rustc 1.100.0, `CARGO_TARGET_DIR=$HOME/.cache/orderable-m12-target`, `TMPDIR=$CARGO_TARGET_DIR/tmp`:

- `cargo fmt --check`: pass
- `cargo clippy --all-targets --no-default-features -- -D warnings`: pass
- `cargo clippy --all-targets --all-features -- -D warnings`: pass
- `cargo test --no-default-features`: pass (laravel: 5 unit, 9 SQLite, 9 MySQL ignored, 31 doc; core operation tests 9)
- `cargo test --all-features`: pass
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features`: pass
- `cargo tree -e normal --no-default-features -p orderable`: lists only `orderable`
- `cargo package -p orderable-laravel --list`: src, migrations, build.rs, README, LICENSE-MIT, Cargo.toml

## Security review fixes

Fixes for the six findings of the 2026-12-11 security review. Every reproduced finding has a SQLite scenario (also in the MySQL suite, ignored without `DATABASE_URL`). The three race and guard scenarios were checked to fail with their fix reverted.

1. **Requeue lost the outbox row.** A run that finds the operation `Sending` (`AlreadyDispatched` on `Sending`) now leaves the outbox row `pending` and stops its loop, so the effects after it keep their order; the sending run continues. `AlreadyDispatched` on later states still marks the row `done`. The `NotSent` requeue sets the operation's outbox rows back to `pending` in the same transaction, so a `Queued` operation always has a row. Scenario `a_requeued_start_keeps_its_outbox_row`: a second runner starts inside the provider's start call, the start answers `NotSent`, and the payment still starts on the retry.
2. **Unknown operations with no provider record never resolved.** New `Checkout::resolve_operation(operation_id, succeeded)` applies `OperatorResolved` under the session and operation locks, with the follow-up a provider answer sends, and dispatches the outbox. New `CheckoutError::OperationNotFound` (404). Reconciliation reports an `Unknown` capture, refund or void the provider has no record of on every pass once it has been `Unknown` for `sending_timeout`. Nothing resends them. Scenario `an_unknown_operation_is_resolved_by_an_operator`.
3. **A stale lookup reverted a confirm and allowed a second one.** Under the session lock, `Pending` and `RequiresAction` evidence is ignored while the attempt has an open `confirm` (`queued`, `sending`, `pending`, `unknown`), and recording `StartConfirmOperation` refuses with `InvalidTransition` while one exists, which covers `apply` too. Scenario `a_stale_lookup_never_confirms_twice`: three returns after an ambiguous confirm send one confirm.
4. **Unbounded, overlapping passes and no exit for abandoned attempts.** In Laravel Rust 0.2 a scheduled job task's `without_overlapping` lock is released once the job is dispatched, so it can't stop two runs of a queued job. Both jobs now hold a cache lock (`orderable:reconcile`, `orderable:expire-sessions`) for their run and skip when it is taken, and have a 10 minute `timeout`; the lock lasts as long. Each step of a pass takes 100 rows, oldest `updated_at` first, and a row looked at without a change gets a new `updated_at`, so stuck rows don't starve the rest. `Unknown` operations with no provider record keep their `updated_at`, which dates the report. `ExpireSessions` first ends abandoned attempts (`Pending` or `RequiresAction`, provider mode, a provider payment, no confirm open): a `cancel_attempt` operation, `Sending` before the call, `cancel_start`, then a lookup; final evidence applies, and an accepted cancel with the payment still open is `VerifiedCancel`. A confirm that started meanwhile blocks the cancel. `Expire` then releases the holds. The webhook path already sent `VerifiedLatePayment` for `Cancelled` attempts. Lookups now also settle an `Unknown` `cancel_attempt`. Scenario `an_abandoned_attempt_expires`: a Stripe-like attempt is cancelled, the session expires with one `ReleaseHolds`, and a late payment is refunded once. `expiry_waits_for_an_active_attempt` now uses an authorized session, since a pending one is no longer left waiting.
5. **Lock order.** Every transaction that locks both rows locks the session first: recording a provider answer (`record`) now locks the session before the operation, and the lookup path locks the session before it reads or settles operations. Fixed by reading; SQLite can't show the deadlock.
6. **Public return route costs provider lookups.** The route uses Laravel Rust's `Throttle`: 30 requests a minute per client address, bucket `orderable-return`, counted in the default cache store. Scenario `the_return_route_is_rate_limited`. The 404 for an unknown session against the redirect for a known one stays and is documented in the contract and on `customer_return`: session ids are the app's to make unguessable.

The contract's `attempt` column note now says the adapter always sets it.

### Choices

- The limits are constants (100 rows a step, 10 minute timeout and lock, 30 returns a minute), not configuration. They can become `OrderableConfig` fields if an app needs to tune them.
- The jobs need a cache store with atomic locks and the throttle needs compare and swap. Every built-in store has both. The memory store only coordinates within one process.
- A `cancel_attempt` refused with `InvalidRequest` (Stripe's answer once money moved) is reported like any refusal, then the lookup applies the payment.
- Resolving an `Unknown` start as succeeded leaves the attempt without a provider payment to look up. Reconciliation sends starts again on its own, so an operator should not need that.

### Checks run

rustc 1.100.0, default target dir, `TMPDIR=$HOME/.cache/orderable-tmp`, workspace-wide:

- `cargo fmt --check`: pass
- `cargo clippy --all-targets --no-default-features -- -D warnings`: pass
- `cargo clippy --all-targets --all-features -- -D warnings`: pass
- `cargo test --no-default-features`: pass (laravel: 5 unit, 14 SQLite, 14 MySQL ignored, 32 doc)
- `cargo test --all-features`: pass
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features`: pass
- `cargo tree -e normal --no-default-features -p orderable`: lists only `orderable`

Not verified: the MySQL suite (no server here), the job locks and timeouts in a running worker (the scenarios call the jobs directly), and the deadlock fix, which no SQLite test can show.

## Final hardening round

Items 4 to 8 of [decision 0010](../decisions/0010-final-hardening-round.md).

### Laravel Rust 0.3 (item 8)

- `laravel-rust` 0.3 in `[dependencies]` and `[dev-dependencies]`; the `Cargo.lock` tree drops sqlx and gains rusqlite, mysql_async and tokio-postgres.
- `AnyTransaction` is `Transaction` in `store.rs`, `checkout.rs`, `runner.rs` and the four migrations. `Json` comes from `laravel::db` instead of `laravel::db::sqlx::types`.
- Nothing else changed: `#[db(json)]` decoding, `db::is_unique_violation`, `Driver::Sqlite` and the `FOR UPDATE` branch, `query!` parameter binding, `migrations!`, the cache lock, `Throttle` and the test helpers compiled and passed unchanged.
- 0.3 still doesn't compile its database layer without a driver, so the `mysql` and `sqlite` features stay.
- README, the Cargo comment and the contract say 0.3.

### Unsettled confirms and cancels are reported (item 4)

- `Reconcile` gets a step after the paying-session refresh: `confirm` and `cancel_attempt` operations still `Unknown` after `sending_timeout` are reported on every pass with id, kind and provider, with the same message shape as an unsettled capture, refund or void. The refresh before it settles any the lookup can, so only the stuck ones are reported. `updated_at` dates the `Unknown` state, since lookups that change nothing don't touch these rows.
- Docs on `Reconcile`, `resolve_operation` and the contract's reconcile steps say so.
- Scenario `unsettled_confirms_and_cancels_are_reported`: an ambiguous confirm and an ambiguous expiry cancel are not reported right away, are reported once each after 11 minutes, and neither is sent again. The test app records reports through `Errors::report_all`; the fake provider takes queued `cancel_start` errors.

### Webhooks retry after version conflicts (item 5)

- `webhook` answers 503 instead of 409 when `refresh_payment` ends in `CheckoutError::VersionConflict` after its three tries, so the provider resends. It is not reported: a conflict is a client-status error, which `laravel::report` skips anyway.
- Scenario `a_webhook_that_keeps_losing_the_version_check_asks_for_a_retry`, SQLite only: a `BEFORE UPDATE` trigger with `RAISE(IGNORE)` drops every versioned session write, the webhook gets 503 and the session stays paying; without the trigger the resent webhook pays it. MySQL has no trigger that silently skips a row, so the MySQL suite doesn't run it.

### Authorizations expire (item 7)

- `OrderableConfig::auth_ttl`, `ORDERABLE_AUTH_TTL` in minutes, default 4320 (three days). Laravel Rust's `Section` only reads seconds or minutes, so the variable is minutes like the other two.
- "Older" counts from when the attempt became `Authorized`, stored in a new nullable `orderable_sessions.authorized_at`. `apply_with` sets it to now when the last attempt becomes `Authorized` and clears it when it leaves, in the transition's transaction, so it can't drift from the state. The alternatives were worse: `created_at` measures the session, not the authorization, and the outbox row of `CreateProvisionalOrder` would need JSON matching. The column goes into the existing sessions migration, since nothing is published yet; an app that ran the old migration has to migrate fresh.
- `ExpireSessions` gets a first step: paying sessions with `authorized_at` older than the TTL, 100 a pass, oldest `updated_at` first, under the job's existing lock. For an `Authorized` last attempt without a claim it looks the payment up. A `Paid` answer whose reference, account and currency match takes an `Expiry` claim and sends `FoundCaptured` with the reported amount in one transaction, so the session is paid with `FinalizeOrder` and `ConvertHolds`; the claim's operation id names no row, since nothing is sent. Otherwise it reuses `Checkout::claim` with `ClaimKind::Expiry` and a claimed void, so the void runs through the outbox and its answer feeds `VoidSucceeded` or `ClaimedOperationFailed` like a staff void. A session whose attempt holds another claim is touched and waits. The step runs before the `Expire` step, which ends a voided session in the same pass when the queue runs the void inline, or the next pass otherwise.
- A lookup that finds the payment `Paid` with another reference, account or currency is reported (as a 500, so it reaches the reporters) and nothing changes.
- Scenarios `an_old_authorization_is_voided` (no void at two hours, one void past three days, the session ends `Expired` with one `UnwindProvisionalOrder` and one `ReleaseHolds`) and `an_old_authorization_already_captured_is_paid` (the provider reports a capture: no void, the attempt is `Paid` for the full amount, one `FinalizeOrder`, one `ConvertHolds`).

### One-step cancel (item 6)

- `record_effects` routes `StartCancellationVoid { number, operation_id, provider_tx_id }` to a `void` operation on the attempt's provider instead of the hooks. `Checkout::cancel` on an authorized session now ends it `Cancelled` once the void answers; its docs and `Checkout::void`'s no longer describe void-then-cancel.
- The row id is a ULID, not the claim's `{id}-{n}-cancel`. The id columns are `string(26)` and the id is the provider idempotency key, while the claim id grows with the app's session id; and a retried void needs a fresh key anyway, since a provider replays a failed answer for a reused one. So the `void` request's `claimed: bool` became `claim: Option<String>`, the claim's operation id, and the follow-up names it. Staff and expiry voids store their own row id there. The JSON shape changes, which is free before 0.1.0.
- Scenario `an_authorized_session_is_cancelled_in_one_step`: one void, the session and attempt `Cancelled`, one `UnwindProvisionalOrder`, one `ReleaseHolds`.
- A failed cancellation void keeps the claim. `Checkout::retry_cancel` queues a new void row with a fresh id and the same `claim`, refused unless the attempt holds a `Cancellation` claim and every void of that claim is `Failed`. Retrying is a staff call rather than a job step: the refusals that fail a void (`InvalidRequest`, `Unauthorized`, a decline) mostly need a fix first, and a call per retry keeps it bounded without a counter column.
- Scenario `a_failed_cancellation_void_is_retried`: `retry_cancel` is refused before any cancel; the first void fails and the session stays `Paying` under the claim; the retry voids it and the session ends `Cancelled` with one `ReleaseHolds`; two voids, three operation rows; a second retry is refused.
- A claimed void that fails (on the send or in reconciliation) first looks the payment up while the attempt still holds that claim. `Cancelled` evidence sends `VoidSucceeded` under the claim, `Paid` evidence `FoundCaptured` under a `Cancellation` or `Expiry` claim; both check reference, account and currency through `same_payment`, which the expiry path's capture check now shares. Anything else stays `ClaimedOperationFailed`, and a failed cancellation void is reported. The operation row keeps `Failed`. `resolve_operation` doesn't look up, since the operator already did.
- Scenarios `a_cancellation_void_that_finds_a_capture_refunds_it` (void fails, the provider reports the payment captured: one compensation refund, the session `Cancelled` with one `UnwindProvisionalOrder` and one `ReleaseHolds`) and `an_old_authorization_the_provider_released_expires` (the expiry void fails on an authorization the provider reports cancelled: the session ends `Expired` and the second pass sends no second void).

### Reports reach the reporters

- `laravel::report` skips every status below 500, so the refusals this crate reported (a refused follow-up, refused webhook or return evidence, refused steps of the jobs) never reached a reporter. A crate `report` helper now reports a `4xx` as a `500` with the same message and keeps lost version checks silent, since a pass or resend retries them. Every report site uses it except the expiry job's `Expire` step, whose refusals are routine. The contract's new [reporting](../contracts/laravel.md#reporting) section lists which is which.
- `customer_return_confirms_a_pending_attempt_and_rejects_mismatched_evidence` now asserts the mismatch is reported once; it failed before the helper.

### Checks run

rustc 1.100.0 (no 1.99 toolchain here for the MSRV), `CARGO_TARGET_DIR=$HOME/.cache/orderable-r2-target`, `TMPDIR=$HOME/.cache/orderable-r2-tmp`, workspace-wide: `cargo fmt --check`, both clippy runs with `-D warnings`, `cargo test` with no default and all features (505 passed; laravel: 6 unit, 22 SQLite, 21 MySQL ignored, 32 doc), `cargo doc` with `-D warnings`, and `cargo tree` listing only `orderable`: all pass.

After item 6, the void lookup and the reporting fix, the same checks on rustc 1.100.0 with the default target dir: fmt, both clippy runs, `cargo test` with no default and all features (518 passed each; laravel: 26 SQLite, 25 MySQL ignored), `cargo doc` with `-D warnings`, and `cargo tree`: all pass.

Not verified: the MySQL suite against 0.3's new `mysql_async` driver (no `DATABASE_URL` here; decision 0010 makes it a publish gate), PostgreSQL (no suite), and the new conflict scenario on MySQL, which has no way to drop a write silently.
