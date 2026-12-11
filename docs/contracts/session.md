# Session contract

Owns `orderable::session`, the pure checkout session state machine: the frozen quote the customer accepted, quote acceptance after a server re-quote, sequential payment attempts, hold effects, expiry, and cancellations, requotes and refunds after payment. See [decision 0008](../decisions/0008-headless-checkout-workspace.md).

The session composes the [lifecycle](lifecycle.md) machines instead of copying their rules. It owns one `AttemptState` per payment attempt and one `CancellationState` per cancellation after payment, drives them through `transition_attempt` and `transition_cancellation`, and reacts to what they report. Pricing comes from the [pricing contract](pricing.md): `diff()` compares the accepted quote with a server re-quote, and `allocate_refund()` turns cancelled line quantities into money against the quote in force.

Like the lifecycle machines, the session performs no I/O, reads no clock and holds no locks. Every transition has the shape:

```rust
fn transition_session(state: &SessionState, event: SessionEvent) -> Result<(SessionState, Vec<SessionEffect>), TransitionError>
```

The consumer applies the new state in its own transaction and runs the effects in order outside it. Errors are the lifecycle's `TransitionError`; a refused transition changes nothing and emits no effects.

## Types

### `SessionState`

A plain struct, so the fields every stage shares are written once:

- `id: String`: the consumer's session id, non-empty.
- `quote: Quote`: the quote in force. It is frozen: it changes only through `SessionState::open`, `AcceptQuote` and `Requote`.
- `revision: u32`: revision of the newest quote, starting at 1. Every re-quote offered to the customer and every requote adds 1.
- `attempts: Vec<AttemptState>`: every payment attempt in start order. Attempt `n` (1-based) is `attempts[n - 1]`.
- `requotes: BTreeMap<String, RequoteRecord>`: every applied requote by requote id.
- `stage: SessionStage`.

`RequoteRecord { revision: u32, total: Money, refund_by_hand: bool }` is one applied requote: the session revision of the quote it put in force, that quote's total, and whether its refund goes out by hand.

`SessionState::open(id, quote) -> Result<(SessionState, Vec<SessionEffect>), TransitionError>` opens a session on the quote the customer accepted: `Quoted { offered: None }`, revision 1, no attempts, no requotes, effects `[AcquireHolds { session_id }]`. An empty `id` returns `InvalidTransition`.

### `SessionStage`

- `Quoted { offered: Option<Quote> }`: no attempt is active. `offered` is a server re-quote waiting for the customer to accept it.
- `Paying`: the last attempt is active (`Pending`, `RequiresAction`, `Unknown` or `Authorized`). An `Authorized` attempt under a `Cancellation` claim means the customer cancelled and the void is on its way.
- `Paid { cancellations: BTreeMap<String, OrderCancellation>, due: Money, uncollected: Money }`: the last attempt is `Paid`. `cancellations` holds the cancellations after payment by cancellation id, and the refund of every requote that owes one by requote id. `due` is what the customer owes on top of what was captured after requotes raised the total; the session never collects it, see [requotes](#requotes). `uncollected` is what the merchant did not collect of the paid attempt's `expected.amount`: the shortfall of a partial capture, set when the session gets paid. Nobody owes it and it is never shown as owed; that is `due`. See [decision 0013](../decisions/0013-uncollected-money-after-a-partial-capture.md).
- `Expired`: terminal, ended by `Expire`.
- `Cancelled`: terminal, the customer cancelled the checkout before paying, or cancelled an authorization that was then voided or refunded.

`OrderCancellation { lines: BTreeMap<String, u32>, revision: u32, state: CancellationState }` is one cancellation after payment: the line quantities it cancelled, by line key, the revision of the quote they were cancelled against, and its lifecycle cancellation. The refund of a requote is stored the same way under the requote id: no lines, the revision the requote put in force, and the lifecycle cancellation that tracks the refund.

### Attempt references

Attempt `n` of session `id` expects the reference `{id}-{n}`, for example `checkout-17-2`. The session sets it when it starts the attempt, so verified evidence for one attempt fails the evidence check on every other attempt with `EvidenceMismatch`. The attempt number is the decimal after the last `-`, so the reference stays unambiguous whatever the session id holds. The consumer sends this reference to the provider as the order reference.

The attempt's `ExpectedPayment.amount` is the accepted quote's `total()` when the attempt starts, and `account` comes from `StartPayment`. A requote of a pending invoice sets the amount to the new total. A requote after payment leaves it as it was paid, so evidence replayed for the payment still matches.

### `SessionEvent`

- `StartPayment { mode: AttemptMode, account: String, quote: Quote }`: the customer commits to pay. `quote` is the server's recomputation of the accepted quote at pay time.
- `AcceptQuote { revision: u32 }`: the customer accepted the offered re-quote with this revision.
- `Attempt { number: u32, event: AttemptEvent }`: an attempt event for attempt `number`, forwarded to `transition_attempt`.
- `Expire`: the consumer's expiry job decided the session timed out. The session reads no clock.
- `Cancel`: the customer cancelled the checkout before paying. On an `Authorized` attempt it starts the void, see [cancelling an authorization](#cancelling-an-authorization).
- `CancelLines { cancellation_id: String, lines: BTreeMap<String, u32> }`: cancel line quantities of a paid order, by line key.
- `Requote { requote_id: String, quote: Quote, refund_by_hand: bool }`: replace the quote in force with `quote`, the price of the whole order as it stands now, see [requotes](#requotes). `requote_id` is the consumer's idempotency key. `refund_by_hand` asks the consumer to refund a lower total by hand instead of through the payment's provider; the session owes the refund the same way either way and only records the choice. See [decision 0012](../decisions/0012-payment-form-and-requote.md).
- `RefundSucceeded { cancellation_id: String, operation_id: String, amount: Money }`: a refund operation for a cancellation succeeded. A requote's refund settles the same way, with the requote id as `cancellation_id`.

### `SessionEffect`

Effects run in the order the transition returns them.

- `AcquireHolds { session_id }`: hold the inventory of the accepted quote for this session. Idempotent by session: the consumer makes the session's holds match the accepted quote's lines, so after `AcceptQuote` it also drops holds for lines the new quote no longer has.
- `ExtendHolds { session_id }`: keep the session's holds long enough to cover the payment window.
- `ReleaseHolds { session_id }`: release the session's holds.
- `ConvertHolds { session_id }`: the session is paid; the holds become the order's.
- `RequestQuoteAcceptance { revision }`: show the customer the offered re-quote (`SessionStage::Quoted.offered`) and ask them to accept it.
- `Attempt { number, effect: AttemptEffect }`: an effect of attempt `number`, as the lifecycle contract describes it. `StartProviderOperation` and `StartConfirmOperation` read the attempt's `expected`.
- `StartCancellationVoid { number, operation_id, provider_tx_id }`: void the authorization `provider_tx_id` of attempt `number` under the `Cancellation` claim `Cancel` took. The consumer queues the void and reports its result as `Attempt { number, VoidSucceeded | FoundCaptured | ClaimedOperationFailed }` with that id.
- `ApplyRequote { requote_id }`: the quote of requote `requote_id` is in force. The consumer makes its order follow the session's `quote`.
- `Cancellation { cancellation_id, effect: CancellationEffect }`: an effect of the named cancellation, or of a requote's refund under the requote id. `QueueObligationOperations` asks for refunds of `state.obligations_total` against the paid attempt's `provider_tx_id`, or manual refunds for invoices. A requote never emits `ApplyOrderCancellation`; `ApplyRequote` takes its place.

## Holds

Holds belong to the session from `open` until it leaves `Quoted` and `Paying` for good:

| When | Effect |
| --- | --- |
| `SessionState::open` | `AcquireHolds` |
| `AcceptQuote` (the accepted quote changed) | `AcquireHolds` |
| `Requote` of a pending invoice (the lines may have changed) | `AcquireHolds` |
| `StartPayment` starts an attempt that is not paid at once | `ExtendHolds` |
| The session reaches `Paid` | `ConvertHolds` |
| `Expire` or `Cancel` | `ReleaseHolds` |
| A void, or a refund of a capture found after all, ends a cancelled authorization | `ReleaseHolds` |

A requote of a paid session emits no hold effect: its holds were converted and the inventory is the order's, so the consumer moves it with the line change itself.

A failed or cancelled attempt keeps the holds, so the customer can retry without losing their seats. The consumer ends a session it gives up on with `Expire` or `Cancel`, which releases them. The order effects of an attempt (`CreateUnpaidOrder`, `CreateProvisionalOrder`, `UnwindProvisionalOrder`) do not touch holds; only `ConvertHolds` and `ReleaseHolds` end them.

## Transition table

| From stage | Event | Guard | To | Effects |
| --- | --- | --- | --- | --- |
| `Quoted { offered: None }` | `StartPayment { mode, account, quote }` | `diff(state.quote, quote)` is not empty | `Quoted { offered: Some(quote) }`, `revision + 1` | `[RequestQuoteAcceptance { revision: revision + 1 }]` |
| `Quoted { offered: None }` | `StartPayment { mode, account, quote }` | `diff` is empty, `AttemptState::start(mode, expected)` accepts, the attempt is not `Paid` | `Paying`, attempt `n = attempts.len() + 1` appended | `[ExtendHolds]` then each start effect as `Attempt { n, .. }` |
| `Quoted { offered: None }` | `StartPayment { mode: Free, account, quote }` | `diff` is empty, `quote.total()` is zero | `Paid { cancellations: {}, due: 0, uncollected: 0 }`, attempt `n` appended | `[Attempt { n, FinalizeOrder }, ConvertHolds]` |
| `Quoted { offered: Some(q) }` | `AcceptQuote { revision }` | `revision == state.revision` | `Quoted { offered: None }`, `quote = q` | `[AcquireHolds]` |
| `Paying` | `Attempt { number, event }` | `number` is the last attempt, the event passes the [forwarding rules](#forwarding-rules), the attempt ends `Paid` (including `FoundCaptured` under a `Void` or `Expiry` claim) | `Paid { cancellations: {}, due: 0, uncollected: max(0, expected.amount - captured) }` | attempt effects as `Attempt { number, .. }`, then `ConvertHolds` |
| `Paying` | `Attempt { number, event }` | as above, the attempt was under a `Cancellation` claim and ends `Cancelled` (`VoidSucceeded` or `FoundCaptured`) | `Cancelled` | attempt effects, then `Attempt { number, UnwindProvisionalOrder }`, then `ReleaseHolds` |
| `Paying` | `Attempt { number, event }` | as above, the attempt ends `Failed` or `Cancelled` with no `Cancellation` claim | `Quoted { offered: None }` | attempt effects |
| `Paying` | `Attempt { number, event }` | as above, the attempt stays active | `Paying` | attempt effects |
| any | `Attempt { number, event }` | `number` is an attempt that is not active, the event passes the forwarding rules | same stage, attempt `number` updated | attempt effects |
| `Quoted` | `Expire` | none | `Expired` | `[ReleaseHolds]` |
| `Quoted` | `Cancel` | none | `Cancelled` | `[ReleaseHolds]` |
| `Paying` | `Cancel` | the last attempt `n` is `Authorized` with no claim | `Paying`, attempt `n` under `AttemptClaim { operation_id: "{id}-{n}-cancel", kind: Cancellation }` | `[StartCancellationVoid { number: n, operation_id, provider_tx_id }]` |
| `Paid` | `CancelLines { cancellation_id, lines }` | non-empty `cancellation_id` new to `cancellations` and `requotes`, non-empty `lines`, `allocate_refund` accepts, `gross` comes off `due`, then off `uncollected` ([offsetting](#offsetting)), `refund` is the rest, every `obligations_total` plus `refund` is at most the paid attempt's `captured` | `Paid` with `cancellations[cancellation_id] = { lines, revision, state }`, `state` from `Recorded { obligations_total: refund }` + `Apply`, and the offset `due` and `uncollected` | the `Apply` effects as `Cancellation { cancellation_id, .. }` |
| `Paid` | `CancelLines { cancellation_id, lines }` | `cancellation_id` known with the same `lines` | unchanged (replay) | `[]` |
| `Paid` | `RefundSucceeded { cancellation_id, operation_id, amount }` | `cancellation_id` known, `operation_id` known to both the paid attempt's `refunds` and the cancellation's `settled_obligations` or to neither, `RecordRefund` on the attempt and `ObligationSucceeded` on the cancellation both accept | `Paid` with both updated | the cancellation's effects as `Cancellation { cancellation_id, .. }` |
| `Paid` | `Requote { requote_id, quote }` | non-empty `requote_id` new to `requotes` and `cancellations`, `quote` in the session's currency, `change = quote.total() - kept >= 0` ([requotes](#requotes)) | `Paid` with `quote`, `revision + 1`, `requotes[requote_id] = { revision + 1, quote.total() }`, `due + change`, `uncollected` unchanged | `[ApplyRequote { requote_id }]` |
| `Paid` | `Requote { requote_id, quote }` | as above with `change < 0`, `-change` comes off `due`, then off `uncollected` ([offsetting](#offsetting)), `refund` is the rest, every `obligations_total` plus `refund` is at most the paid attempt's `captured` | as above with the offset `due` and `uncollected` and, when `refund > 0`, `cancellations[requote_id] = { lines: {}, revision + 1, state }`, `state` from `Recorded { obligations_total: refund }` + `Apply` | `[ApplyRequote { requote_id }]`, then `Cancellation { requote_id, QueueObligationOperations }` when `refund > 0` |
| `Paying` | `Requote { requote_id, quote }` | the last attempt `n` is `Pending(Invoice)`, non-empty `requote_id` new to `requotes`, `quote` in the session's currency, `RepriceInvoice { amount: quote.total() }` accepts, the attempt stays `Pending` | `Paying` with `quote`, `revision + 1`, `requotes[requote_id]`, attempt `n` expecting `quote.total()` | `[AcquireHolds, ApplyRequote { requote_id }]` |
| `Paying` | `Requote { requote_id, quote }` | as above, the settlements already cover `quote.total()` and the attempt ends `Paid` | `Paid { due: 0, uncollected: 0 }` with `quote`, `revision + 1`, `requotes[requote_id]` and, when `excess = settled() - quote.total() > 0`, `cancellations[requote_id] = { lines: {}, revision + 1, state }` owing `excess` | `[AcquireHolds, ApplyRequote { requote_id }, Attempt { n, MarkOrderPaid }, ConvertHolds]`, then `Cancellation { requote_id, QueueObligationOperations }` when `excess > 0` |
| `Paying`, `Paid` | `Requote { requote_id, quote, refund_by_hand }` | `requote_id` known to `requotes` with the same quote and `refund_by_hand` | unchanged (replay) | `[]` |

Any other `(stage, event)` pair returns `InvalidTransition`. Errors from the composed machines pass through unchanged, for example `EvidenceMismatch` from an attempt or `OverSettlement` from a refund.

Readings of the table:

- `StartPayment` is refused while a re-quote waits for acceptance, while an attempt is active (`Paying`), after payment and on terminal stages. At most one attempt is ever active.
- A differing re-quote is a successful transition, not an error, because it stores the offered quote. No attempt starts and the attempt count stays the same.
- `AcceptQuote` with another revision, or with nothing offered, returns `InvalidTransition`. A stale accept from an older page can never accept a newer re-quote the customer has not seen. A replayed accept after acceptance has nothing offered and is refused.
- `AttemptState::start` enforces the mode's amount rule against `quote.total()`: `Free` needs zero, every other mode needs a positive total. A broken rule returns `InvalidTransition`. `Invoice` starts `Pending` with `CreateUnpaidOrder` and stays `Paying` until fully settled.
- A failed or cancelled attempt returns the session to `Quoted`, and the next `StartPayment` re-checks the quote and starts attempt `n + 1`.
- Attempt events go to any attempt by number, in every stage, so a verified late payment on an earlier failed attempt, or after `Expire`, still emits its compensation. Only the last attempt can be active, and only it moves the stage.
- A paid session never expires. `Expire` is refused while an attempt is active, whatever its state: money may be moving in `Pending` and `RequiresAction` as well as in `Unknown` and `Authorized`, and an invoice in `Pending` waits for settlements. The consumer first settles the attempt (verified outcome, `VerifiedCancel` after a provider lookup, a void of an authorization) and then expires the session. `Cancel` is refused the same way, except on an `Authorized` attempt with no claim.
- `CancelLines` records and applies the cancellation in one step. Its preconditions hold by construction: the paid attempt has no capture in flight and no authorization to void. A zero refund, such as a free order or a gross that `due` and `uncollected` cover, settles at once with `[ApplyOrderCancellation]`.
- `allocate_refund` reads the history from the `lines` of every cancellation made against the quote in force, those whose `revision` is the session's. Cancellations made before a requote are part of the new quote already and are no history against it. `OverRefund` from it returns `OverSettlement`; every other pricing error returns `InvalidTransition`.
- A cancellation takes its gross off `due` first, then off `uncollected`, and refunds only the rest, see [offsetting](#offsetting). With nothing due and nothing uncollected, the case after a full payment and before the first requote that raised the total, the refund is the gross.
- A partial capture (`CaptureSucceeded` below `expected.amount`) leaves the shortfall in `uncollected`, so no cancellation or requote refunds money the capture never collected. `captured` still caps every cancellation and requote refund: one that would pass it returns `OverSettlement`.
- `RefundSucceeded` keeps the paid attempt's `refunds` and the cancellations' `settled_obligations` in step. A refund id counted on the attempt but not on this cancellation, for example one reused from another cancellation, returns `InvalidTransition`.

### Requotes

`Requote` replaces the quote in force after the customer has committed: on a paid session, for example after office changed an order line, and on a pending invoice, where it also covers a partial cancellation of the unpaid order. `quote` prices the whole order as it stands now. Lines cancelled earlier with `CancelLines` are not part of it: their money is settled already, and they stop counting as history.

On a paid session the requote compares the new total with what is left of the old quote:

```text
kept   = state.quote.total() - gross of the lines cancelled against state.quote
change = quote.total() - kept
```

The gross of the cancelled lines is one `allocate_refund` plan over the summed quantities of the current revision's cancellations, which equals the sum of their plans.

- `change > 0`: the customer owes more. `due` grows by `change`. The session records it and collects nothing; the consumer collects it by hand.
- `change < 0`: the customer gets `-change` back. It comes off `due`, then off `uncollected`, since neither was ever collected, and only the rest becomes a refund ([offsetting](#offsetting)). The refund is a cancellation without lines under the requote id, so `RefundSucceeded` settles it and the consumer routes and retries it like any cancellation refund.
- `change == 0`: only the quote changes.

A raise adds to `due` only and leaves `uncollected` as it is.

#### Offsetting

A cancellation's gross and a lower requote's `-change` come off two pools before anything is refunded: `due` first, then `uncollected`. Each pool gives what it holds up to what is left, and the rest is the refund. A step that owes a new refund therefore leaves both pools at zero.

Example with `due`: 100.00 paid, a requote to 150.00 leaves 50.00 due. A requote back to 100.00 clears the due amount and refunds nothing. Cancelling lines worth 30.00 instead leaves 20.00 due and refunds nothing; cancelling lines worth 70.00 clears the due amount and refunds 20.00.

Example with `uncollected`: 100.00 authorized, 80.00 captured, so `uncollected` is 20.00. Cancelling lines worth 30.00 leaves `uncollected` at 0 and refunds 10.00. A requote 15.00 lower instead leaves `uncollected` at 5.00 and refunds nothing. A requote 15.00 higher leaves 15.00 due and `uncollected` at 20.00; a requote 25.00 lower after it clears the due amount, leaves `uncollected` at 10.00 and refunds nothing.

`due` is all the session knows about money collected by hand: how much more the order costs than what the session captured and still keeps. The session does not record whether the consumer collected it. A consumer that did compares what it collected with `due` and collects or returns the difference by hand; a provider refund never covers it.

The paid attempt keeps `expected` and `captured` as they were paid. Refunds already made stay counted, and every `obligations_total` together stays within `captured`, so a requote whose refund would pass it returns `OverSettlement`. With `uncollected` taking a partial capture's shortfall, the books of invariant 8 keep every refund within `captured`, so this guard only stops a stored state whose pools were tampered with.

A requote is accepted while refunds of earlier cancellations or requotes are unsettled. Their obligations stay as they are, and the new requote adds to them or to `due`.

On a pending invoice the new total is what the invoice is due for. The session sends the attempt `RepriceInvoice { amount: quote.total() }`, which keeps the settlements counted. An invoice whose settlements already cover the new total is paid at once: the attempt ends `Paid` with everything settled as `captured`, and the money settled beyond the total is owed back as a refund under the requote id, like any refund of a paid invoice session. A zero total returns `InvalidTransition`, since an invoice needs an amount; cancel the invoice in full instead (`CancelInvoice` with a zero `new_amount_due`).

Replays and ids:

- `requote_id` is non-empty and shares one namespace with cancellation ids. A requote under an id a cancellation has, or a `CancelLines` under an id a requote has, returns `InvalidTransition`.
- A known `requote_id` with the same quote and `refund_by_hand` changes nothing and emits nothing. With another quote or route it returns `InvalidTransition`. The newest requote is compared with the whole quote. An earlier one is compared by its recorded total only, since the session keeps one quote.
- A replay is answered before the event's other guards, in `Paying` and `Paid`.

Every other stage returns `InvalidTransition`:

- `Quoted`: before payment the quote changes through a re-quote the customer accepts by revision.
- `Paying` with a provider attempt: money may be moving for the attempt's amount, and its evidence is checked against it. Settle the attempt first.
- `Expired` and `Cancelled`: there is no order to reprice.

A quote in another currency also returns `InvalidTransition`.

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
- `CancelInvoice` with a non-zero `new_amount_due`: a partial invoice cancellation would lower the attempt's amount below the accepted quote; send a `Requote` with the kept order's quote, or cancel in full,
- `RepriceInvoice`: only `Requote` sends it, together with the quote the new amount comes from,
- `AcquireClaim` with `ClaimKind::Cancellation`: only `Cancel` takes that claim, under its derived operation id, so the session can end `Cancelled` and unwind the order when the void settles. Unwind an authorization without ending the session with a `Void` or `Expiry` claim. A `FoundCaptured` under either claim pays the attempt and the session ends `Paid` with `FinalizeOrder` and `ConvertHolds`, like any other payment ([decision 0011](../decisions/0011-captured-void-and-failed-void-recheck.md)); staff can refund it afterwards.

Every other attempt event is forwarded as is, and the lifecycle contract decides the result.

## Stored state checks

Every transition first checks the stored state and returns `InvalidTransition` when it breaks one of these, so a tampered or corrupt state fails instead of moving:

- `id` is non-empty and `revision` is at least 1.
- Attempt `n`'s `expected.reference` is `{id}-{n}`.
- Every attempt but the last is `Failed` or `Cancelled`.
- `Quoted`, `Expired`, `Cancelled`: the last attempt, if any, is `Failed` or `Cancelled`.
- `Paying`: the last attempt is active and its `expected.amount` equals `quote.total()`.
- `Paid`: the last attempt is `Paid`. When a requote put the session's current revision in force, `quote.total()` equals that requote's recorded `total`; otherwise it equals the attempt's `expected.amount`. `due` and `uncollected` are in the quote's currency and not negative.

Guard order: stored state, then stage, then the event's own guards, then the composed machine's guards.

## Invariants (tested via proptest and unit tests)

1. At most one attempt is active, it is the last one, and it is active exactly while the stage is `Paying`.
2. A session reaches `Paid` only through an attempt whose `expected.amount` is the total of the quote in force, and that quote is the one the session opened with, one the customer accepted by revision, or one a requote put in force. While `Paying`, the active attempt's `expected.amount` is the quote's total.
3. On `Paid`, the paid attempt's `refunded()` never exceeds `captured`, the `obligations_total` of every cancellation and requote refund sum to at most `captured`, and refunds counted on the attempt equal the obligations settled on them.
4. Holds acquired at `open` are held while the stage is `Quoted` or `Paying` and end exactly once: `ConvertHolds` on reaching `Paid`, `ReleaseHolds` on `Expired` or `Cancelled`.
5. Attempt `n`'s evidence never transitions attempt `m != n`, since their references differ.
6. A refused transition changes nothing and emits no effects.
7. A `Cancellation` claim is taken only by `Cancel`, under the operation id `{id}-{n}-cancel`. Once taken, the session stays `Paying` or ends `Cancelled` with `UnwindProvisionalOrder` and `ReleaseHolds`; it never returns to `Quoted` or reaches `Paid`.
8. The books of a paid session balance exactly: `quote.total()` minus the gross of the lines cancelled against it equals `captured` minus every `obligations_total` plus `due` plus `uncollected`.
9. Money that was never collected is never refunded: neither `due` nor `uncollected` is ever negative, and a cancellation or requote that owes a new refund leaves both at zero.
10. A replayed `Requote` changes nothing and emits no effects.

## Serialization

With `feature = "serde"`, every session type derives `Serialize` and `Deserialize` without floats.

- `SessionState`, `RequoteRecord` and `OrderCancellation` are plain structs with their field names: `{"id":"checkout-17","quote":{"schema_version":1,...},"revision":1,"attempts":[...],"requotes":{},"stage":{"type":"quoted","offered":null}}`. Every key is required, including `requotes` and `OrderCancellation.revision`.
- `requotes` is a JSON object from requote id to record, sorted by id: `{"change-1":{"revision":2,"total":{"minor":10500,"currency":{"code":"EUR","exponent":2}},"refund_by_hand":false}}`.
- `Paid` carries `due` and `uncollected` as `Money`, both required: `{"type":"paid","cancellations":{"change-1":{"lines":{},"revision":2,"state":{"type":"applied",...}}},"due":{"minor":0,"currency":{"code":"EUR","exponent":2}},"uncollected":{"minor":0,"currency":{"code":"EUR","exponent":2}}}`.
- `SessionStage`, `SessionEvent` and `SessionEffect` are internally tagged by a snake_case `"type"` key, including unit variants: `{"type":"paying"}`, `{"type":"expire"}`.
- Wrapped lifecycle values keep their own shapes under a named key: `{"type":"attempt","number":1,"event":{"type":"send_ambiguous"}}`, `{"type":"attempt","number":1,"effect":{"type":"start_provider_operation"}}`, `{"type":"cancellation","cancellation_id":"c1","effect":"apply_order_cancellation"}`. `StartCancellationVoid` is flat: `{"type":"start_cancellation_void","number":1,"operation_id":"checkout-17-1-cancel","provider_tx_id":"tx_1"}`. So are the requote event and effect: `{"type":"requote","requote_id":"change-1","quote":{"schema_version":1,...},"refund_by_hand":false}` and `{"type":"apply_requote","requote_id":"change-1"}`.
- `Quoted.offered` serializes as `null` when empty and its key is required on deserialize. Line maps (`CancelLines.lines`, `OrderCancellation.lines`) are JSON objects from line key to quantity, sorted by key.
- Quotes load through `Quote`'s own deserializer, which re-checks every invariant and rejects unknown fields. The session types themselves, like the lifecycle types, do not reject unknown fields and do no cross-field validation on load; the stored state checks above run on the next transition.
