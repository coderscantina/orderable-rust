# Session contract

Owns `orderable::session`, the pure checkout session state machine: the frozen quote the customer accepted, quote acceptance after a server re-quote, sequential payment attempts, hold effects, expiry, and cancellations and refunds after payment. See [decision 0008](../decisions/0008-headless-checkout-workspace.md).

The session composes the [lifecycle](lifecycle.md) machines instead of copying their rules. It owns one `AttemptState` per payment attempt and one `CancellationState` per cancellation after payment, drives them through `transition_attempt` and `transition_cancellation`, and reacts to what they report. Pricing comes from the [pricing contract](pricing.md): `diff()` compares the accepted quote with a server re-quote, and `allocate_refund()` turns cancelled line quantities into money against the frozen quote.

Like the lifecycle machines, the session performs no I/O, reads no clock and holds no locks. Every transition has the shape:

```rust
fn transition_session(state: &SessionState, event: SessionEvent) -> Result<(SessionState, Vec<SessionEffect>), TransitionError>
```

The consumer applies the new state in its own transaction and runs the effects in order outside it. Errors are the lifecycle's `TransitionError`; a refused transition changes nothing and emits no effects.

## Types

### `SessionState`

A plain struct, so the fields every stage shares are written once:

- `id: String`: the consumer's session id, non-empty.
- `quote: Quote`: the frozen quote the customer accepted. It changes only through `SessionState::open` and `AcceptQuote`.
- `revision: u32`: revision of the newest quote, starting at 1. Every re-quote offered to the customer adds 1.
- `attempts: Vec<AttemptState>`: every payment attempt in start order. Attempt `n` (1-based) is `attempts[n - 1]`.
- `stage: SessionStage`.

`SessionState::open(id, quote) -> Result<(SessionState, Vec<SessionEffect>), TransitionError>` opens a session on the quote the customer accepted: `Quoted { offered: None }`, revision 1, no attempts, effects `[AcquireHolds { session_id }]`. An empty `id` returns `InvalidTransition`.

### `SessionStage`

- `Quoted { offered: Option<Quote> }`: no attempt is active. `offered` is a server re-quote waiting for the customer to accept it.
- `Paying`: the last attempt is active (`Pending`, `RequiresAction`, `Unknown` or `Authorized`). An `Authorized` attempt under a `Cancellation` claim means the customer cancelled and the void is on its way.
- `Paid { cancellations: BTreeMap<String, OrderCancellation> }`: the last attempt is `Paid`. Cancellations after payment by cancellation id.
- `Expired`: terminal, ended by `Expire`.
- `Cancelled`: terminal, the customer cancelled the checkout before paying, or cancelled an authorization that was then voided or refunded.

`OrderCancellation { lines: BTreeMap<String, u32>, state: CancellationState }` is one cancellation after payment: the line quantities it cancelled, by line key, and its lifecycle cancellation.

### Attempt references

Attempt `n` of session `id` expects the reference `{id}-{n}`, for example `checkout-17-2`. The session sets it when it starts the attempt, so verified evidence for one attempt fails the evidence check on every other attempt with `EvidenceMismatch`. The attempt number is the decimal after the last `-`, so the reference stays unambiguous whatever the session id holds. The consumer sends this reference to the provider as the order reference.

The attempt's `ExpectedPayment.amount` is the accepted quote's `total()`, and `account` comes from `StartPayment`.

### `SessionEvent`

- `StartPayment { mode: AttemptMode, account: String, quote: Quote }`: the customer commits to pay. `quote` is the server's recomputation of the accepted quote at pay time.
- `AcceptQuote { revision: u32 }`: the customer accepted the offered re-quote with this revision.
- `Attempt { number: u32, event: AttemptEvent }`: an attempt event for attempt `number`, forwarded to `transition_attempt`.
- `Expire`: the consumer's expiry job decided the session timed out. The session reads no clock.
- `Cancel`: the customer cancelled the checkout before paying. On an `Authorized` attempt it starts the void, see [cancelling an authorization](#cancelling-an-authorization).
- `CancelLines { cancellation_id: String, lines: BTreeMap<String, u32> }`: cancel line quantities of a paid order, by line key.
- `RefundSucceeded { cancellation_id: String, operation_id: String, amount: Money }`: a refund operation for a cancellation succeeded.

### `SessionEffect`

Effects run in the order the transition returns them.

- `AcquireHolds { session_id }`: hold the inventory of the accepted quote for this session. Idempotent by session: the consumer makes the session's holds match the accepted quote's lines, so after `AcceptQuote` it also drops holds for lines the new quote no longer has.
- `ExtendHolds { session_id }`: keep the session's holds long enough to cover the payment window.
- `ReleaseHolds { session_id }`: release the session's holds.
- `ConvertHolds { session_id }`: the session is paid; the holds become the order's.
- `RequestQuoteAcceptance { revision }`: show the customer the offered re-quote (`SessionStage::Quoted.offered`) and ask them to accept it.
- `Attempt { number, effect: AttemptEffect }`: an effect of attempt `number`, as the lifecycle contract describes it. `StartProviderOperation` and `StartConfirmOperation` read the attempt's `expected`.
- `StartCancellationVoid { number, operation_id, provider_tx_id }`: void the authorization `provider_tx_id` of attempt `number` under the `Cancellation` claim `Cancel` took. The consumer queues the void and reports its result as `Attempt { number, VoidSucceeded | FoundCaptured | ClaimedOperationFailed }` with that id.
- `Cancellation { cancellation_id, effect: CancellationEffect }`: an effect of the named cancellation. `QueueObligationOperations` asks for refunds of `state.obligations_total` against the paid attempt's `provider_tx_id`, or manual refunds for invoices.

## Holds

Holds belong to the session from `open` until it leaves `Quoted` and `Paying` for good:

| When | Effect |
| --- | --- |
| `SessionState::open` | `AcquireHolds` |
| `AcceptQuote` (the accepted quote changed) | `AcquireHolds` |
| `StartPayment` starts an attempt that is not paid at once | `ExtendHolds` |
| The session reaches `Paid` | `ConvertHolds` |
| `Expire` or `Cancel` | `ReleaseHolds` |
| A void, or a refund of a capture found after all, ends a cancelled authorization | `ReleaseHolds` |

A failed or cancelled attempt keeps the holds, so the customer can retry without losing their seats. The consumer ends a session it gives up on with `Expire` or `Cancel`, which releases them. The order effects of an attempt (`CreateUnpaidOrder`, `CreateProvisionalOrder`, `UnwindProvisionalOrder`) do not touch holds; only `ConvertHolds` and `ReleaseHolds` end them.

## Transition table

| From stage | Event | Guard | To | Effects |
| --- | --- | --- | --- | --- |
| `Quoted { offered: None }` | `StartPayment { mode, account, quote }` | `diff(state.quote, quote)` is not empty | `Quoted { offered: Some(quote) }`, `revision + 1` | `[RequestQuoteAcceptance { revision: revision + 1 }]` |
| `Quoted { offered: None }` | `StartPayment { mode, account, quote }` | `diff` is empty, `AttemptState::start(mode, expected)` accepts, the attempt is not `Paid` | `Paying`, attempt `n = attempts.len() + 1` appended | `[ExtendHolds]` then each start effect as `Attempt { n, .. }` |
| `Quoted { offered: None }` | `StartPayment { mode: Free, account, quote }` | `diff` is empty, `quote.total()` is zero | `Paid { cancellations: {} }`, attempt `n` appended | `[Attempt { n, FinalizeOrder }, ConvertHolds]` |
| `Quoted { offered: Some(q) }` | `AcceptQuote { revision }` | `revision == state.revision` | `Quoted { offered: None }`, `quote = q` | `[AcquireHolds]` |
| `Paying` | `Attempt { number, event }` | `number` is the last attempt, the event passes the [forwarding rules](#forwarding-rules), the attempt ends `Paid` (including `FoundCaptured` under a `Void` or `Expiry` claim) | `Paid { cancellations: {} }` | attempt effects as `Attempt { number, .. }`, then `ConvertHolds` |
| `Paying` | `Attempt { number, event }` | as above, the attempt was under a `Cancellation` claim and ends `Cancelled` (`VoidSucceeded` or `FoundCaptured`) | `Cancelled` | attempt effects, then `Attempt { number, UnwindProvisionalOrder }`, then `ReleaseHolds` |
| `Paying` | `Attempt { number, event }` | as above, the attempt ends `Failed` or `Cancelled` with no `Cancellation` claim | `Quoted { offered: None }` | attempt effects |
| `Paying` | `Attempt { number, event }` | as above, the attempt stays active | `Paying` | attempt effects |
| any | `Attempt { number, event }` | `number` is an attempt that is not active, the event passes the forwarding rules | same stage, attempt `number` updated | attempt effects |
| `Quoted` | `Expire` | none | `Expired` | `[ReleaseHolds]` |
| `Quoted` | `Cancel` | none | `Cancelled` | `[ReleaseHolds]` |
| `Paying` | `Cancel` | the last attempt `n` is `Authorized` with no claim | `Paying`, attempt `n` under `AttemptClaim { operation_id: "{id}-{n}-cancel", kind: Cancellation }` | `[StartCancellationVoid { number: n, operation_id, provider_tx_id }]` |
| `Paid` | `CancelLines { cancellation_id, lines }` | new non-empty `cancellation_id`, non-empty `lines`, `allocate_refund` accepts, every cancellation's `obligations_total` plus the new gross is at most the paid attempt's `captured` | `Paid` with `cancellations[cancellation_id] = { lines, state }`, `state` from `Recorded { obligations_total: gross }` + `Apply` | the `Apply` effects as `Cancellation { cancellation_id, .. }` |
| `Paid` | `CancelLines { cancellation_id, lines }` | `cancellation_id` known with the same `lines` | unchanged (replay) | `[]` |
| `Paid` | `RefundSucceeded { cancellation_id, operation_id, amount }` | `cancellation_id` known, `operation_id` known to both the paid attempt's `refunds` and the cancellation's `settled_obligations` or to neither, `RecordRefund` on the attempt and `ObligationSucceeded` on the cancellation both accept | `Paid` with both updated | the cancellation's effects as `Cancellation { cancellation_id, .. }` |

Any other `(stage, event)` pair returns `InvalidTransition`. Errors from the composed machines pass through unchanged, for example `EvidenceMismatch` from an attempt or `OverSettlement` from a refund.

Readings of the table:

- `StartPayment` is refused while a re-quote waits for acceptance, while an attempt is active (`Paying`), after payment and on terminal stages. At most one attempt is ever active.
- A differing re-quote is a successful transition, not an error, because it stores the offered quote. No attempt starts and the attempt count stays the same.
- `AcceptQuote` with another revision, or with nothing offered, returns `InvalidTransition`. A stale accept from an older page can never accept a newer re-quote the customer has not seen. A replayed accept after acceptance has nothing offered and is refused.
- `AttemptState::start` enforces the mode's amount rule against `quote.total()`: `Free` needs zero, every other mode needs a positive total. A broken rule returns `InvalidTransition`. `Invoice` starts `Pending` with `CreateUnpaidOrder` and stays `Paying` until fully settled.
- A failed or cancelled attempt returns the session to `Quoted`, and the next `StartPayment` re-checks the quote and starts attempt `n + 1`.
- Attempt events go to any attempt by number, in every stage, so a verified late payment on an earlier failed attempt, or after `Expire`, still emits its compensation. Only the last attempt can be active, and only it moves the stage.
- A paid session never expires. `Expire` is refused while an attempt is active, whatever its state: money may be moving in `Pending` and `RequiresAction` as well as in `Unknown` and `Authorized`, and an invoice in `Pending` waits for settlements. The consumer first settles the attempt (verified outcome, `VerifiedCancel` after a provider lookup, a void of an authorization) and then expires the session. `Cancel` is refused the same way, except on an `Authorized` attempt with no claim.
- `CancelLines` records and applies the cancellation in one step. Its preconditions hold by construction: the paid attempt has no capture in flight and no authorization to void. A zero gross, such as a free order, settles at once with `[ApplyOrderCancellation]`.
- `allocate_refund` reads the history from every earlier cancellation's `lines`. `OverRefund` from it returns `OverSettlement`; every other pricing error returns `InvalidTransition`.
- After a partial capture (`CaptureSucceeded` below `expected.amount`), `captured` caps every cancellation, so a line refund the capture never collected returns `OverSettlement`.
- `RefundSucceeded` keeps the paid attempt's `refunds` and the cancellations' `settled_obligations` in step. A refund id counted on the attempt but not on this cancellation, for example one reused from another cancellation, returns `InvalidTransition`.

### Cancelling an authorization

`Cancel` on a `Paying` session whose last attempt `n` is `Authorized` with no claim cancels in one step. It takes a `Cancellation` claim with the operation id `{id}-{n}-cancel`, for example `checkout-17-1-cancel`, and emits `StartCancellationVoid`. The claim id keys the void's result, not the consumer's operation row: `orderable-laravel` stores voids under their own short ids and idempotency keys, so a retried void gets a fresh key, and names the claim id in every follow-up. The id is derived from the session, so the consumer can rebuild it from the state, and it never collides with another session's: the attempt number is the decimal before `-cancel` and the session id is everything before that. The session stays `Paying` until the void settles:

- `VoidSucceeded` under that claim: the attempt ends `Cancelled`, the session ends `Cancelled` with `[Attempt { n, UnwindProvisionalOrder }, ReleaseHolds]`. The lifecycle emits nothing for a void under a `Cancellation` claim, so the session unwinds the provisional order itself.
- `FoundCaptured { captured }` under that claim: the provider captured after all. The attempt ends `Cancelled` with `StartCompensationRefund { amount: captured, provider_tx_id }` ([decision 0009](../decisions/0009-lifecycle-replay-and-claim-fixes.md)), and the session ends `Cancelled` with `UnwindProvisionalOrder` and `ReleaseHolds` after it.
- `ClaimedOperationFailed` under that claim: the claim stays and the session stays `Paying`. The consumer retries the void under the same operation id. A `Cancellation` claim is never released, so a capture can't follow.

`Cancel` while any claim is held returns `ClaimConflict`, including a replayed `Cancel`. `Expire` stays refused while the void is pending.

`StartCancellationVoid` is a new session effect rather than a reused attempt effect. `StartCompensationVoid` is an unclaimed compensation keyed by `provider_tx_id` whose result the machine never hears of; the cancellation void needs its claim's operation id, so its result settles the claim.

### Forwarding rules

`Attempt { number, event }` refuses with `InvalidTransition`, before the attempt sees the event:

- a `number` of 0 or above `attempts.len()`,
- `RecordRefund`: refunds after payment go through `CancelLines` and `RefundSucceeded`, so the session's refund ledger matches the attempt's,
- `CancelInvoice` with a non-zero `new_amount_due`: a partial invoice cancellation would lower the attempt's amount below the accepted quote; cancel in full instead,
- `AcquireClaim` with `ClaimKind::Cancellation`: only `Cancel` takes that claim, under its derived operation id, so the session can end `Cancelled` and unwind the order when the void settles. Unwind an authorization without ending the session with a `Void` or `Expiry` claim. A `FoundCaptured` under either claim pays the attempt and the session ends `Paid` with `FinalizeOrder` and `ConvertHolds`, like any other payment ([decision 0011](../decisions/0011-captured-void-and-failed-void-recheck.md)); staff can refund it afterwards.

Every other attempt event is forwarded as is, and the lifecycle contract decides the result.

## Stored state checks

Every transition first checks the stored state and returns `InvalidTransition` when it breaks one of these, so a tampered or corrupt state fails instead of moving:

- `id` is non-empty and `revision` is at least 1.
- Attempt `n`'s `expected.reference` is `{id}-{n}`.
- Every attempt but the last is `Failed` or `Cancelled`.
- `Quoted`, `Expired`, `Cancelled`: the last attempt, if any, is `Failed` or `Cancelled`.
- `Paying`: the last attempt is active and its `expected.amount` equals `quote.total()`.
- `Paid`: the last attempt is `Paid` and its `expected.amount` equals `quote.total()`.

Guard order: stored state, then stage, then the event's own guards, then the composed machine's guards.

## Invariants (tested via proptest and unit tests)

1. At most one attempt is active, it is the last one, and it is active exactly while the stage is `Paying`.
2. A session reaches `Paid` only through an attempt whose `expected.amount` is the total of the accepted quote, and the accepted quote is the one the session opened with or one the customer accepted by revision.
3. On `Paid`, the paid attempt's `refunded()` never exceeds `captured`, every cancellation's `obligations_total` sums to at most `captured`, and refunds counted on the attempt equal the obligations settled on the cancellations.
4. Holds acquired at `open` are held while the stage is `Quoted` or `Paying` and end exactly once: `ConvertHolds` on reaching `Paid`, `ReleaseHolds` on `Expired` or `Cancelled`.
5. Attempt `n`'s evidence never transitions attempt `m != n`, since their references differ.
6. A refused transition changes nothing and emits no effects.
7. A `Cancellation` claim is taken only by `Cancel`, under the operation id `{id}-{n}-cancel`. Once taken, the session stays `Paying` or ends `Cancelled` with `UnwindProvisionalOrder` and `ReleaseHolds`; it never returns to `Quoted` or reaches `Paid`.

## Serialization

With `feature = "serde"`, every session type derives `Serialize` and `Deserialize` without floats.

- `SessionState` and `OrderCancellation` are plain structs with their field names: `{"id":"checkout-17","quote":{"schema_version":1,...},"revision":1,"attempts":[...],"stage":{"type":"quoted","offered":null}}`.
- `SessionStage`, `SessionEvent` and `SessionEffect` are internally tagged by a snake_case `"type"` key, including unit variants: `{"type":"paying"}`, `{"type":"expire"}`.
- Wrapped lifecycle values keep their own shapes under a named key: `{"type":"attempt","number":1,"event":{"type":"send_ambiguous"}}`, `{"type":"attempt","number":1,"effect":{"type":"start_provider_operation"}}`, `{"type":"cancellation","cancellation_id":"c1","effect":"apply_order_cancellation"}`. `StartCancellationVoid` is flat: `{"type":"start_cancellation_void","number":1,"operation_id":"checkout-17-1-cancel","provider_tx_id":"tx_1"}`.
- `Quoted.offered` serializes as `null` when empty and its key is required on deserialize. Line maps (`CancelLines.lines`, `OrderCancellation.lines`) are JSON objects from line key to quantity, sorted by key.
- Quotes load through `Quote`'s own deserializer, which re-checks every invariant and rejects unknown fields. The session types themselves, like the lifecycle types, do not reject unknown fields and do no cross-field validation on load; the stored state checks above run on the next transition.
