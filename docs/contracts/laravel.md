# Laravel Rust contract

Owns `orderable-laravel`, the Laravel Rust 0.3 integration: tables, the `Checkout` service apps call from their own endpoints, the effect outbox and its runner, the provider webhook and return routes, and the reconciliation and expiry jobs. See [decision 0008](../decisions/0008-headless-checkout-workspace.md). The pure machines it drives are in the [session](session.md) and [lifecycle](lifecycle.md) contracts; the providers follow the [provider contract](providers.md).

The crate depends on `laravel-rust` 0.3 with `default-features = false` and only the `database` feature, so the app picks its database driver. Laravel Rust 0.3 doesn't compile its database layer without a driver, so the crate has `mysql` and `sqlite` features that forward to `laravel-rust/database-mysql` and `database-sqlite` for building it alone (docs, `cargo package`). An app never needs them. It ships no JSON checkout API: the app writes its own endpoints and calls `Checkout`.

## Wiring

```rust
Application::configure()
    .with_providers(|providers| {
        providers.add(OrderableServiceProvider);
    })
    .with_services(|app| {
        app.instance(Providers::new().with(stripe).with(paypal));
        app.instance_as(Arc::new(MyHooks) as Arc<dyn CheckoutHooks>);
    })
```

`OrderableServiceProvider` registers the config section, the migrations, the routes, the two scheduled jobs and a `Checkout` singleton built from the app's `Providers` and `dyn CheckoutHooks`. Its `boot` resolves `Checkout`, so an app that forgets either binding fails at startup.

The jobs' locks and the return route's rate limit live in the app's default cache store, which needs atomic locks and compare and swap. Every built-in store (memory, database, Redis) has both; the memory store only coordinates within one process.

- `Providers` holds any `Box<dyn orderable_provider::Provider>` by its `id()`. The id is the `{provider}` segment of every route.
- `CheckoutHooks` is the app's side of the effects (holds, orders, manual refunds), see [hooks](#hooks).

### Configuration

`OrderableConfig`, a `#[derive(Section)]` read from the environment:

| Variable | Field | Default |
| --- | --- | --- |
| `ORDERABLE_RETURN_REDIRECT` | `return_redirect`: where the return route sends the customer, with `{session}` replaced by the URL-encoded session id | required |
| `ORDERABLE_SESSION_TTL` | `session_ttl`: minutes after `open` before the expiry job sends `Expire` | 60 |
| `ORDERABLE_SENDING_TIMEOUT` | `sending_timeout`: minutes an operation may stay `Sending` before reconciliation treats it as ambiguous | 10 |
| `ORDERABLE_AUTH_TTL` | `auth_ttl`: minutes after the last attempt became `Authorized` before the expiry job voids it | 4320 (3 days) |

## Tables

Five package migrations, one table each, because MySQL commits every DDL statement. Names are fixed.

### `orderable_sessions`

| Column | Type | Notes |
| --- | --- | --- |
| `id` | string, primary key | the app's session id |
| `state` | JSON | `SessionState` with the core's serde shape |
| `stage` | string(16), indexed | `quoted`, `paying`, `paid`, `expired` or `cancelled`, written with every state so the jobs can select without parsing JSON |
| `version` | big integer | starts at 1, +1 on every write |
| `authorized_at` | timestamp, nullable | when the last attempt became `Authorized`, null while it isn't; the authorization expiry counts from it |
| `created_at`, `updated_at` | timestamps | `created_at` is the expiry clock; `updated_at` is the last write or reconciliation lookup, which orders the job passes |

### `orderable_operations`

One row per outbound provider call.

| Column | Type | Notes |
| --- | --- | --- |
| `id` | string(26), primary key | a ULID, also the idempotency key sent to the provider |
| `session_id` | string, indexed | |
| `attempt` | integer, nullable | the attempt the operation belongs to; for a cancellation refund, the paid attempt it refunds. Always set: every operation the adapter writes belongs to an attempt |
| `cancellation_id` | string, nullable | set on a refund for `QueueObligationOperations`: the cancellation id, or the requote id for a requote's refund |
| `kind` | string(16) | `OperationKind` in snake case: `payment`, `authorization`, `confirm`, `capture`, `refund`, `void`, `cancel_attempt` |
| `provider` | string(64) | the provider id |
| `provider_tx_id` | string, nullable | the transaction a refund or void acts on |
| `provider_op_ref` | string, nullable | for `payment` and `authorization`, the provider payment (`Started.provider_ref`); for refunds and voids, `OperationResult.provider_op_ref` |
| `state` | string(16), indexed | `OperationState` in snake case |
| `request` | JSON | what the runner sends, see [operation requests](#operation-requests) |
| `redirect_url` | text, nullable | `NextAction::Redirect.url` from a start |
| `created_at`, `updated_at` | timestamps | `updated_at` dates a `Sending` or `Unknown` row; reconciliation also sets it when a lookup changed nothing, which orders its passes |

Index on `(provider, provider_op_ref)` for webhook lookups.

### `orderable_compensations`

| Column | Type | Notes |
| --- | --- | --- |
| `provider` | string(64) | |
| `provider_tx_id` | string | the charge or authorization to compensate |
| `kind` | string(16) | `refund` or `void` |
| `operation_id` | string(26) | the operation that compensates |
| `session_id` | string | |
| `created_at` | timestamp | |

Primary key `(provider, provider_tx_id, kind)`. This is the lifecycle contract's unique index: one compensation per transaction and effect kind, so a duplicate webhook never starts a second refund or void. The provider is part of the key because transaction ids are only unique per provider.

### `orderable_effects`

The outbox.

| Column | Type | Notes |
| --- | --- | --- |
| `id` | big integer, auto increment | run order, and the idempotency key hooks get |
| `session_id` | string | indexed with `status` |
| `effect` | JSON, nullable | the `SessionEffect`; null for an operation no effect started (capture, void, refund retry) |
| `operation_id` | string(26), nullable | set when the effect is a provider call |
| `status` | string(16) | `pending` or `done` |
| `attempts` | integer | runs that started, successful or not |
| `last_error` | text, nullable | message of the last failed run |
| `created_at`, `updated_at` | timestamps | |

### `orderable_payment_forms`

The token of the last [payment form](#payment-forms) of each session.

| Column | Type | Notes |
| --- | --- | --- |
| `session_id` | string, primary key | one form per session: a new form replaces the old one |
| `attempt` | integer | the attempt number the form was made for, the session's next attempt at the time |
| `provider` | string(64) | the provider that made it |
| `token` | text | `PaymentForm.token`, never shown to the browser |
| `created_at` | timestamp | |

### Choices against the original sketch

- `state` on operations is a plain string, not JSON, so reconciliation can select by it.
- Operations have no separate idempotency key column: the key is always the operation id.
- Operation rows are created in the transition's transaction, not by the runner, so the provider an attempt uses is stored atomically with the attempt.

## Transitions

Every `Checkout` call runs one database transaction:

1. Lock the session row. A transaction that also locks an operation always locks the session first, so a webhook and a runner never deadlock. MySQL, MariaDB and PostgreSQL use `SELECT ... FOR UPDATE`. SQLite has no row locks, so the transaction opens with `UPDATE orderable_sessions SET version = version WHERE id = ?`, which takes SQLite's write lock before the read and serializes writers without the read-then-upgrade deadlock.
2. `transition_session(state, event)`. A refusal returns the `TransitionError` as a `409` `laravel::Error` and rolls back. Nothing changes.
3. A transition that returns the same state and no effects (a replay) writes nothing.
4. Otherwise write `state`, `stage` and `version + 1` with `WHERE id = ? AND version = ?`, and set `authorized_at` to now when the last attempt became `Authorized` or to null when it left `Authorized`. No row means another writer won: `VersionConflict`. The whole transaction reruns up to three times, then the `409` `VersionConflict` reaches the caller.
5. Record the effects in order, see [effect routing](#effect-routing).
6. Commit, then dispatch `RunEffects { session_id }`. A failed dispatch is reported, not returned: the outbox still holds the work and reconciliation picks it up.

`start_payment` is the exception to step 6: it runs the outbox inline after the commit, because the customer waits for the provider's redirect. If that run fails, it reports the error and dispatches `RunEffects` for the retry.

### Effect routing

| Effect | Recorded as |
| --- | --- |
| `Attempt { n, StartProviderOperation }` | operation `payment` (`Immediate`) or `authorization` (`Authorize`) on the provider `start_payment` named, plus an outbox row pointing at it |
| `Attempt { n, StartConfirmOperation }` | operation `confirm` on attempt `n`'s provider and payment; refused with `InvalidTransition`, rolling the transition back, while attempt `n` has a `confirm` in `queued`, `sending`, `pending` or `unknown` |
| `Attempt { n, StartCompensationRefund { amount, provider_tx_id } }` | insert into `orderable_compensations` in a savepoint; a unique violation means the compensation exists and nothing more is recorded; otherwise operation `refund` plus outbox row |
| `Attempt { n, StartCompensationVoid { provider_tx_id } }` | the same, as operation `void` |
| `StartCancellationVoid { number, operation_id, provider_tx_id }` | operation `void` on attempt `number`'s provider with `claim: operation_id`, plus an outbox row pointing at it. The row gets a fresh ULID like every operation, see [cancellation voids](#cancellation-voids) |
| `Attempt { n, ScheduleReconciliation }` | nothing: the reconciliation job finds the `Unknown` attempt and operation |
| `Cancellation { id, QueueObligationOperations }` | operation `refund` of the cancellation's `obligations_total` against the paid attempt's `provider_tx_id`, when the paid attempt has a provider; otherwise (invoice, free) an outbox row for the hooks, which refund by hand and send `RefundSucceeded` through `apply`. The refund of a requote takes the same route: the session stores it as a cancellation under the requote id, so `id` and the operation's `cancellation_id` are the requote id |
| everything else | an outbox row for the hooks |

Attempt `n`'s provider is the provider of its `payment` or `authorization` operation. Invoice and free attempts have none.

### Operation requests

`request` JSON, tagged by `"type"`:

- `start`: `mode`, `expected`, `return_url`, `cancel_url`, `description`, and `payment_token` when the attempt took a [payment form](#payment-forms) (left out otherwise). Both URLs are the return route, `{APP_URL}/orderable/return/{provider}?session={id}`; the route looks the payment up either way.
- `confirm`: `expected`, `provider_ref`.
- `capture`: `provider_tx_id`, `amount`.
- `refund`: `provider_tx_id`, `amount`.
- `void`: `provider_tx_id`, `currency` (for `OperationLookup.currency`), `claim`: the operation id of the attempt claim the void runs under, which its follow-up names, or `null` for a compensation. A staff or expiry void's claim is its own row id; a cancellation void's is the session's `{id}-{n}-cancel`.
- `cancel_start`: `provider_ref`, the attempt's provider payment.

## Effect runner

`RunEffects { session_id }` (job name `orderable.run_effects`, 3 tries, 30 second backoff) runs the session's `pending` outbox rows in id order and stops at the first failure, so effects never run out of order. A failed row stays `pending` with `attempts + 1` and `last_error`. A run that finds another run sending a row's operation stops too, without failing: the sending run continues with the rows after it.

### Hooks

```rust
pub trait CheckoutHooks: Send + Sync {
    fn run<'a>(&'a self, effect: &'a AppEffect) -> BoxFuture<'a, laravel::Result<()>>;
}
```

`AppEffect { id, session, effect }` carries the outbox row id, the session state at run time and the `SessionEffect`. The hooks get `AcquireHolds`, `ExtendHolds`, `ReleaseHolds`, `ConvertHolds`, `RequestQuoteAcceptance`, `ApplyRequote`, every attempt effect except the provider calls above (`FinalizeOrder`, `CreateUnpaidOrder`, `CreateProvisionalOrder`, `MarkOrderPaid`, `RecordManualRefund`, `ReleaseAttempt`, `UnwindProvisionalOrder`), and every cancellation effect except a provider refund (`ApplyOrderCancellation`, `MarkCancellationSettled`, and `QueueObligationOperations` for sessions without a provider).

The runner claims the row with `UPDATE ... SET status = 'done' WHERE id = ? AND status = 'pending'` and runs the hook in the same transaction. Database writes a hook makes on the default connection join that transaction, so they commit exactly once with the claim, and a failing hook rolls both back. Work outside the database (mail, HTTP) must be idempotent by `effect.id`, since a crash after it and before the commit runs the hook again.

### Provider calls

For an outbox row with an operation:

1. Transaction: lock the operation, `transition_operation(Dispatch)`. `Queued` becomes `Sending` and commits before the call. `AlreadyDispatched` on a `Sending` operation means another run is sending it: the row stays `pending` and this run stops. `AlreadyDispatched` on any later state means the call finished or reconciliation owns it: the row is marked `done` and nothing is sent. Operations in `Sending`, `Pending` and `Unknown` are never resent.
2. Call the provider with the operation id as idempotency key.
3. Transaction: lock the session, then the operation, apply the operation event, store `provider_op_ref` and `redirect_url`, mark the row `done`, and feed the follow-up event to the session in a savepoint. A refused follow-up is reported and rolled back alone; the operation's result stays.

| Kind | Answer | Operation | Follow-up session event |
| --- | --- | --- | --- |
| `payment`, `authorization` | `Ok(Started)` | `Succeeded` | `VerifiedOutcome(evidence)` when `Started.evidence` is set, else none |
| `payment`, `authorization` | `Declined`, `InvalidRequest`, `Unauthorized` | `Failed` | `VerifiedCancel`: a refused start moves no money, so no charge exists |
| `payment`, `authorization` | `Ambiguous` | `Unknown` | none: the attempt stays `Pending` and reconciliation sends the start again |
| `confirm` | `Ok(evidence)` | `Succeeded` | `VerifiedOutcome(evidence)` |
| `confirm` | `Declined`, `InvalidRequest`, `Unauthorized` | `Failed` | none; reconciliation looks the attempt up |
| `confirm` | `Ambiguous` | `Unknown` | `SendAmbiguous` |
| `capture`, `refund`, `void` | `Ok(result)` | `OperationOutcome::send_event` | see below |
| `capture`, `refund`, `void` | `Declined`, `InvalidRequest`, `Unauthorized` | `Failed` | as a `Failed` result, see below |
| `capture`, `refund`, `void` | `Ambiguous` | `Unknown` | none |
| any | `NotSent` | `NotSent` back to `Queued`, and the operation's outbox rows back to `pending` in the same transaction, so a queued operation always has a row that sends it | none; the row fails and retries |
| any | `Mismatch` or another error | stays `Sending` | none; reported, and reconciliation takes over after `sending_timeout` |

`InvalidRequest` and `Unauthorized` are also reported: the provider refused the request without acting, which is a bug or a configuration problem. Only `NotSent` returns an operation to `Queued`, through the core's `OperationEvent::NotSent`.

Follow-ups of a final capture, refund or void answer:

| Operation | `Succeeded` | `Failed` |
| --- | --- | --- |
| `capture` (always claimed) | `CaptureSucceeded { operation_id, captured }`, with the provider's amount when it reports one | `ClaimedOperationFailed { operation_id }` |
| `void` with a `claim` | `VoidSucceeded { operation_id: claim }` | after a payment lookup, see below |
| cancellation `refund` | `RefundSucceeded { cancellation_id, operation_id, amount }`, with the provider's amount when it reports one | none; `retry_refund` queues a new one |
| compensation `refund` or `void` | none | none |

A void also fails when the provider already released the authorization (Stripe cancels an uncaptured one after seven days) or someone captured it. So before a failed claimed void, from a send or from reconciliation, reaches the session, the runner looks the attempt's payment up, while the attempt still holds that claim:

| Lookup | Follow-up |
| --- | --- |
| `Cancelled`, with the attempt's reference, account and currency | `VoidSucceeded { operation_id: claim }` |
| Captured, matching | `FoundCaptured { captured }`: a cancellation refunds it through a compensation and ends `Cancelled`, a staff void or an expiry pays the session ([decision 0011](../decisions/0011-captured-void-and-failed-void-recheck.md)) |
| anything else | `ClaimedOperationFailed { operation_id: claim }` |

Captured means `lookup_operation` with `OperationKind::Capture` on the authorization reports `Succeeded` with an amount, and that exact amount is `captured`: a lookup alone can't tell, since PayPal reports a captured authorization as `Authorized` and Stripe reports the authorized amount, not the captured one. When the capture lookup finds nothing or is still `Pending`, a lookup reporting `Paid` counts, with its amount. A `Succeeded` capture without an amount can't be settled and is reported, like a failed capture lookup, so the failure goes through.

The operation keeps the provider's answer, `Failed`; only the follow-up changes. A lookup that fails, or finds `Cancelled` or `Paid` evidence for another payment, is reported and the failure goes through. `resolve_operation` skips the lookup: the operator already checked by hand.

### Cancellation voids

`Cancel` on a session whose last attempt `n` is `Authorized` takes a `Cancellation` claim with the operation id `{id}-{n}-cancel` and emits `StartCancellationVoid` ([session contract](session.md#cancelling-an-authorization)). The adapter doesn't use that id as the row id: `orderable_operations.id` is 26 characters and the provider idempotency key, and an app's session id makes `{id}-{n}-cancel` arbitrarily long. The void row gets a ULID and stores the claim's id in `request.claim`, and its follow-up names the claim. `VoidSucceeded` ends the session `Cancelled` with `UnwindProvisionalOrder` and `ReleaseHolds`.

A void that failed, after the [lookup](#provider-calls) found neither a cancelled nor a captured payment, sends `ClaimedOperationFailed`, and the runner reports it: the session keeps the claim and stays `Paying` with its holds. `Checkout::retry_cancel(id)` queues a new void with a fresh ULID (a provider replays a failed answer for a reused idempotency key) and the same `claim`. It is refused with `InvalidTransition` unless the last attempt holds a `Cancellation` claim and every void stored for that claim is `Failed`, so at most one is ever open. Nothing sends a void on its own, since most refusals (`InvalidRequest`, `Unauthorized`) need someone to fix the cause first; staff call it.

The provider may still release or capture the authorization on its own, so each `Reconcile` pass re-checks these sessions (step 5 below) with the same lookup that follows a failed void: `Cancelled` sends `VoidSucceeded` under the claim and ends the session `Cancelled`, a capture sends `FoundCaptured` and refunds it, and anything else changes nothing and reports the session again. The re-check never sends a void.

## Routes

Registered with `routes`, outside the `web` and `api` groups: no session, no CSRF check, no prefix.

| Route | Handler |
| --- | --- |
| `POST /orderable/webhooks/{provider}` | `webhook` |
| `GET`, `POST /orderable/confirm/{provider}` | `webhook` (mPAY24 confirms with a `GET`) |
| `GET /orderable/return/{provider}?session={id}` | `customer_return`, behind Laravel Rust's `Throttle`: 30 requests a minute per client address, bucket `orderable-return` |

### Webhooks

The handler builds an `orderable_provider::Webhook` from the raw body (`Request::content`), every header whose value is text, the raw query string and `Request::ip()` (the trusted-proxy-aware client address, `None` when the server doesn't know it), then calls `verify_webhook`:

| Result | Response |
| --- | --- |
| unknown `{provider}` | 404 |
| `Err(InvalidWebhook)` | 400, nothing changes |
| other `Err` | 503, so the provider retries |
| `Ok(None)` | 200, ignored |
| `Ok(Some(WebhookRef { provider_ref }))` | look the payment up, apply, confirm an approval as the [return route](#customer-return) does, 200 |

`provider_ref` finds the attempt through `orderable_operations (provider, provider_op_ref)`. When no operation matches, the handler parses `provider_ref` as an attempt reference `{session_id}-{n}` and accepts it if attempt `n` of that session uses the same provider; mPAY24's `TID` is the attempt reference, so this recovers an mPAY24 start that ended ambiguous. Anything else is answered 200 and ignored.

Evidence only ever comes from `provider.lookup`. `Ok(None)` changes nothing. The evidence becomes, by the attempt's current state:

| Attempt | Event |
| --- | --- |
| `Pending`, `RequiresAction`, `Unknown`, `Authorized`, `Paid` | `VerifiedOutcome(evidence)` |
| `Failed`, `Cancelled` | `VerifiedLatePayment(evidence)` when the outcome is `Paid` or `Authorized`, else nothing |

While the attempt has a `confirm` in `queued`, `sending`, `pending` or `unknown`, `Pending` and `RequiresAction` evidence is ignored: it predates the confirm, and applying it would move the attempt back to `RequiresAction` and let the next return confirm a second time. The check runs under the session lock.

Lookup errors answer 503. So does a `VersionConflict` after the transaction's three tries: other writers kept changing the session, and the provider's resend applies the lookup to the settled state. A refused transition (`EvidenceMismatch`, say) is reported and answered 200, because a retry cannot fix it.

The same lookup also resolves the attempt's own operations: a `payment` or `authorization` in `Unknown` becomes `Succeeded` with the found `provider_op_ref`, a `confirm` in `Unknown` becomes `Succeeded` on a `Paid` or `Authorized` outcome and `Failed` on `Failed` or `Cancelled`, and a `cancel_attempt` in `Unknown` becomes `Succeeded` on `Cancelled` and `Failed` on `Paid` or `Authorized`.

### Customer return

`GET /orderable/return/{provider}?session={id}` refreshes the session's last attempt as above, with one addition: an attempt in `RequiresAction` whose lookup still says `RequiresAction` gets `ConfirmApproval { reference: evidence.reference }`, because the customer came back from the provider's approval page. A webhook for the attempt does the same, since a payer can approve and close the tab without returning ([decision 0014](../decisions/0014-webhook-confirm-and-cancel-attempt.md)). The confirm check runs under the session lock, so whichever of the two arrives first confirms, once. That starts the `confirm` operation (PayPal captures or authorizes the approved order). A provider that still needs the customer answers the confirm with `RequiresAction` evidence, and the attempt goes back to `RequiresAction`.

Then it redirects to `return_redirect` with `{session}` filled in. Lookup errors are reported and still redirect; the app's page shows the stored state. An unknown session is a 404.

The route is public and every request costs a provider lookup, hence the rate limit; a client over it gets a `429`. The 404 for an unknown id against the redirect for a known one tells a caller whether a session id exists. That is accepted: the app chooses session ids and should make them hard to guess, and the redirect target shows nothing without the app's own checks.

## Jobs

Both are scheduled every minute by the service provider and have a 10 minute job timeout. Each run takes a cache lock (`orderable:reconcile`, `orderable:expire-sessions`) for that long and skips when another run holds it. The scheduler's `without_overlapping` only guards dispatching a queued job, not running it, so the jobs lock themselves. Each step of a pass takes at most 100 rows, oldest `updated_at` first; a row a step looked at without a change gets a new `updated_at`, so the next pass takes the others first.

### `Reconcile` (`orderable.reconcile`)

1. Operations `Sending` for longer than `sending_timeout` (a crash between the call and its record): `TimeoutOrAmbiguous`, then `SendAmbiguous` to the attempt for `confirm`.
2. `capture`, `refund` and `void` operations in `Pending` or `Unknown`: `lookup_operation`. A `Succeeded` or `Failed` answer applies `ReconcileSucceeded` or `ReconcileFailed` with the same follow-up as a send. `Ok(None)` and `Pending` change nothing. An `Unknown` operation the provider has no record of is never sent again: once it has been `Unknown` for `sending_timeout`, every pass reports it with its id, kind and provider, and an operator settles it with `Checkout::resolve_operation`.
3. `payment` and `authorization` operations in `Unknown`: call `start` again with the same request and the operation id as idempotency key, without a new `Dispatch`. Starting without a payment token never moves money and providers replay a create with the same key, and a start with a token never pays twice (see the [provider contract](providers.md#adapter-rules)), so the answer settles the operation: `ReconcileSucceeded` with the `provider_ref`, redirect and any evidence, or `ReconcileFailed` and `VerifiedCancel` for a refusal. `Ambiguous` and `NotSent` leave it `Unknown` for the next pass. The attempt stays `Pending` throughout, so it never waits in `Unknown` without a provider payment.
4. Sessions in `paying`: refresh the last attempt through `lookup`, as a webhook does.
5. Sessions in `paying` with a `failed` void: when the last attempt is `Authorized` under a `Cancellation` claim and every void of that claim is final with at least one `Failed`, the [lookup after a failed void](#provider-calls) runs. `VoidSucceeded` or `FoundCaptured` is applied under the session lock, after checking again that the claim has no void in flight. Otherwise nothing changes and the session is reported. No void is sent.
6. `confirm` and `cancel_attempt` operations `Unknown` for longer than `sending_timeout`: a lookup settles them only on a final outcome, so one still `Unknown` (the payment still open, or the provider has no record) is reported with its id, kind and provider on every pass, like an unsettled capture, refund or void, for `Checkout::resolve_operation`. Neither is sent again.
7. Sessions with `pending` outbox rows untouched for a minute: run them.
Errors are reported per item and do not stop the job.

### `ExpireSessions` (`orderable.expire_sessions`)

1. Sessions in `paying` whose `authorized_at` is older than `auth_ttl` and whose last attempt is `Authorized` without a claim: a `lookup` of the payment first, then a capture lookup (`lookup_operation` with `OperationKind::Capture`, see the table above). When it shows someone captured the authorization outside the adapter, with the attempt's reference, account and currency, one transaction takes an `Expiry` claim and sends `FoundCaptured { captured }` with the amount the capture lookup reports: the attempt is `Paid` with `FinalizeOrder` and the session `Paid` with `ConvertHolds`. The claim's operation id names no operation, since nothing is sent. Otherwise `AcquireClaim { kind: Expiry }` and a claimed `void` operation, recorded like `Checkout::void`: `VoidSucceeded` cancels the attempt with `UnwindProvisionalOrder` and returns the session to `quoted`, so step 3 of this or a later pass expires it, and `ClaimedOperationFailed` releases the claim for the next pass. A void that fails on an authorization the provider already released still ends the attempt through the lookup above, so the pass doesn't void it again every minute. A capture lookup that fails or can't be settled is reported and sends no void, so the pass doesn't queue one every minute. An attempt under another claim waits and its session moves to the back of the queue.
2. Sessions in `paying` whose `created_at` is older than `session_ttl` and whose last attempt the customer abandoned: `Pending` or `RequiresAction` in `Immediate` or `Authorize` mode, with a provider payment (`provider_op_ref`) and no `confirm` in `queued`, `sending`, `pending` or `unknown`. Under the session lock, a `cancel_attempt` operation is inserted and dispatched to `Sending` in one transaction (an earlier one left `Queued` by `NotSent` is dispatched instead; one in flight makes the session wait). Then `cancel_start` with the operation id as idempotency key, recorded like any send (`Ok` is `Succeeded`, a refusal `Failed`, `Ambiguous` `Unknown`, `NotSent` back to `Queued`). Then a `lookup` of the payment, applied under the session lock: `Paid`, `Authorized`, `Failed` or `Cancelled` evidence becomes the usual evidence event (a cancelled payment cancels the attempt), and when `cancel_start` answered `Ok` and the lookup finds the payment still open or nothing, `VerifiedCancel`, since the provider then guarantees no money moves without the adapter's own confirm, or a late payment is possible and compensated. A confirm that started meanwhile blocks the `VerifiedCancel`. Otherwise the attempt waits for the next pass.
3. Sends `Expire` to every session in `quoted` or `paying` whose `created_at` is older than `session_ttl`, which releases the holds of a session step 1 or 2 returned to `quoted`. A session still paying refuses, which is reported with the session id: an `Unknown` attempt, an `Authorized` one within `auth_ttl`, or one with a confirm in flight, needs attention.

A payment that arrives after its attempt was cancelled reaches the webhook, whose lookup finds `Paid` or `Authorized` on a `Cancelled` attempt and sends `VerifiedLatePayment`; the compensation refunds or voids it once.

## Reporting

`laravel::report` passes only `5xx` errors to the app's reporters. Background work and routes that answer a provider have no caller to return an error to, so whatever an operator must see goes through one crate helper that reports a `4xx` as a `500` with the same message.

Reported:

- provider errors from sends, lookups, webhook verification and confirms (`502`), and refusals the provider gave without acting (`InvalidRequest`, `Unauthorized`),
- a session that refused an operation's follow-up, and an operation answered after it left `Sending`,
- refused evidence from a webhook, the return route or the reconcile refresh (`EvidenceMismatch`, say),
- `Unknown` operations only `resolve_operation` can settle, every pass,
- a failed cancellation void, which keeps the session paying with its holds, again on every reconcile pass until the provider settles it or a retried void goes through,
- a lookup that reports a capture or cancellation of another payment,
- failures of the outbox runner, the reconcile and expiry steps, and job dispatch.

Silent:

- refusals `Checkout` returns to the app's own call (`409`, `404`, `422`): the app decides,
- `VersionConflict` after three tries in a job or route: the next pass or the provider's resend retries it, and a webhook answers `503`,
- `Expire` refused by a session still paying in the expiry job's last step: the steps that own that session report what needs attention, and the job only touches it,
- `InvalidWebhook` (answered `400`) and webhooks for payments no attempt knows (answered `200`).

## `Checkout`

All methods return `laravel::Result`. Transition refusals are `409` errors wrapping `TransitionError`, an unknown session is a `404` wrapping `CheckoutError::SessionNotFound`.

| Method | Event |
| --- | --- |
| `open(id, quote)` | `SessionState::open`; an existing id is `InvalidTransition` |
| `start_payment(id, PaymentRequest { mode, provider, account, quote, description })` | `StartPayment`; returns `PaymentStart::QuoteChanged { revision }` or `PaymentStart::Started(Box<Payment>)` |
| `accept_quote(id, revision)` | `AcceptQuote` |
| `cancel(id)` | `Cancel`. On an `Authorized` last attempt the session takes the `Cancellation` claim and stays `Paying` until the [cancellation void](#cancellation-voids) settles, then ends `Cancelled` |
| `cancel_lines(id, cancellation_id, lines)` | `CancelLines` |
| `requote(id, requote_id, quote, refund_by_hand)` | `Requote`, on a paid session or a pending invoice, see [requotes](session.md#requotes). A lower total on a paid session comes off `SessionStage::Paid.due`, then off `uncollected`, and the rest queues a `refund` under `requote_id` like a cancellation's, or with `refund_by_hand` an outbox row for the hooks, which refund by hand and send `RefundSucceeded` through `apply`; a higher one is recorded in `SessionStage::Paid.due` and collected by hand. The hooks get `ApplyRequote { requote_id }` and make the order follow the session's quote |
| `capture(id, amount)` | `AcquireClaim { kind: Capture }` on the authorized last attempt plus a `capture` operation, in one transaction; the provider's answer sends `CaptureSucceeded` or `ClaimedOperationFailed` |
| `void(id)` | `AcquireClaim { kind: Void }` plus a claimed `void` operation; `VoidSucceeded` cancels the attempt and the session is quoted again. A void that fails on an authorization someone captured pays the session with `FoundCaptured`; staff refund it with `cancel_lines` |
| `cancel_attempt(id)` | ends the open last attempt so the cart can pay another way, through the `cancel_attempt` operation and lookup of [`ExpireSessions` step 2](#expiresessions-orderableexpire_sessions), and returns the `quoted` session with its holds kept. A session already `quoted` is returned as it is. An attempt that may still move money (`Unknown`, `Authorized`, a confirm in flight, a lookup that finds it paid, a cancel the provider didn't accept) is a `409` wrapping `CheckoutError::AttemptNotCancellable`; an expired or cancelled session refuses with `InvalidTransition`. Use `cancel` for an `Authorized` attempt ([decision 0014](../decisions/0014-webhook-confirm-and-cancel-attempt.md)) |
| `retry_cancel(id)` | no event: a new `void` under the session's `Cancellation` claim, when every earlier void of that claim `Failed`, see [cancellation voids](#cancellation-voids) |
| `retry_refund(id, cancellation_id)` | no event: a new `refund` operation for `obligations_total - obligations_settled()` of an `Applied` cancellation, when every earlier refund of it is final and at least one `Failed`. A requote's refund is retried with its requote id; one refunded by hand is refused |
| `resolve_operation(operation_id, succeeded)` | an audited operator decision on an `Unknown` operation: under the session and operation locks, `OperatorResolved { succeeded }`, then the follow-up a provider answer would send (capture and claimed void settle or release their claim, a cancellation refund settles its obligation, a failed start sends `VerifiedCancel`; confirm and cancel_attempt wait for a lookup). An unknown id is a `404` wrapping `CheckoutError::OperationNotFound`, any other state a `409` |
| `apply(id, event)` | any `SessionEvent`, for staff actions such as `RecordSettlement`; evidence events must come from provider lookups |
| `refresh(id)` | looks the last attempt up, as the return route does without the confirm |
| `payment_form(id, provider, language)` | no event: creates the provider's card form for the next attempt and stores its token, see [payment forms](#payment-forms) |
| `session(id)`, `payment(id)` | read the state and the last attempt's payment |

`start_payment` needs `provider` for `Immediate` and `Authorize`, a registered id, or it returns `CheckoutError::UnknownProvider` (`422`) before touching the session.

### Payment forms

`payment_form(id, provider, language) -> Option<String>` answers the URL of `provider`'s card form for the session's next attempt, which the app shows in an iframe, or `None` when the provider has none (the app then starts the payment and redirects as usual).

1. An unknown `provider` is `UnknownProvider` (`422`), an unknown session `SessionNotFound` (`404`). A session that isn't `quoted` refuses with `InvalidTransition` (`409`): only a quoted session starts another attempt. All of these send nothing.
2. Without a lock, it reads the session and calls `provider.payment_form` with the next attempt's reference `{id}-{n}`, `n` = attempts + 1.
3. One transaction locks the session, checks that `n` is still its next attempt (`InvalidTransition` otherwise: an attempt started meanwhile), and replaces the session's row in `orderable_payment_forms` with `n`, the provider and the token.

`start_payment` takes the session's form row in the transaction that records the start: it deletes the row and puts its token into the start request when the row's attempt and provider match the new attempt's, so a token pays at most one attempt and the browser never sends it. A form for another provider or an earlier attempt is dropped. Every call creates a new form, so a reloaded page shows a fresh one and the last form shown is the one that pays. orderable doesn't age tokens: the provider decides whether a token is still valid (mPAY24's lives an hour), refuses an expired one with `Declined`, and the attempt fails like any refused start, so the page asks for a new form. A start without a stored token behaves as without forms (mPAY24 falls back to its payment page).

## Testing

Integration tests run on in-memory SQLite through `#[laravel::test]` and `refresh_database`, with a fake provider and recording hooks. The same scenarios run on MySQL or MariaDB when `DATABASE_URL` is set at build time; otherwise they are ignored.

## Out of scope

- Partial cancellation of an authorized attempt. Capture the kept amount with `capture` instead.
- Resending an `Unknown` capture, refund, void, confirm or cancel_attempt. Only starts are sent again, since starting never moves money; the others end through a lookup or `resolve_operation`.
