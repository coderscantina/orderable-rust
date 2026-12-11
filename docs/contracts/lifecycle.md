# Lifecycle contract

Owns the pure, deterministic state machines in `orderable::lifecycle`: payment `Attempt`, outbound provider `Operation`, and `Cancellation`. Code and tests follow these transition tables.

Nothing in this module performs I/O, touches a database, spawns async work, holds locks or talks to a payment provider. The consumer owns persistence, transactions, unique indexes, idempotency key storage, carts/drafts, seat holds and provider HTTP calls. Every transition has the shape:

```rust
fn transition(state: &State, event: Event) -> Result<(State, Vec<Effect>), TransitionError>
```

Consumers apply the state transition inside their own transaction (using conditional updates or row locks) and execute returned `Effect` values outside the transaction (or via their own outbox).

## Shared value types

- **`ExpectedPayment`**: `{ amount: Money, account: String, reference: String }` persisted on the attempt when started.
- **`VerifiedEvidence`**: `{ amount: Money, account: String, reference: String, provider_tx_id: String, outcome: ProviderOutcome }` built by the consumer only after authenticating and verifying a provider response or webhook.
- **`ProviderOutcome`**: `Pending`, `RequiresAction`, `Authorized`, `Paid`, `Failed`, `Cancelled`.

Evidence verification rule: whenever an event carries `VerifiedEvidence`, the transition verifies `evidence.amount == expected.amount` (which checks both minor units and currency), `evidence.account == expected.account`, and `evidence.reference == expected.reference`. Any mismatch returns `Err(TransitionError::EvidenceMismatch)` and changes nothing. The check runs first, in every state, for `VerifiedOutcome`, `VerifiedOutcomeWithoutResources` and `VerifiedLatePayment`, so mismatched evidence returns `EvidenceMismatch` even when the `(state, event)` pair is otherwise invalid.

Wrong-amount charges stay outside the machine. A provider that charged an amount other than `expected.amount` fails the evidence check, so no event can record or compensate it. The consumer needs its own manual refund path for such a charge, for example an operator task that refunds it by `provider_tx_id`.

Capture routing: a capture confirmation goes through the capture `Operation` and `CaptureSucceeded`, never through `VerifiedOutcome` on the attempt. Providers such as PayPal and Adyen give a capture its own transaction id; sent as `VerifiedOutcome`, it would differ from the authorization's `provider_tx_id`, read as a second charge and emit `StartCompensationRefund`.

## Idempotency keys

`RecordSettlement`, `RecordRefund`, `ObligationSucceeded` and `CancelInvoice` carry an id: `RecordSettlement.reference`, `RecordRefund.operation_id`, `ObligationSucceeded.operation_id` and `CancelInvoice.refund_id`. The state keeps every counted id with its amount in a `BTreeMap<String, Money>` (`settlements` on `Pending` and `Paid`, `Paid.refunds`, `settled_obligations` on `Applied` and `Settled`), and the totals are derived by summing that map (`AttemptState::settled()`, `AttemptState::refunded()`, `CancellationState::obligations_settled()`), so there is one source of truth.

- An empty id returns `InvalidTransition`.
- An id already in the map with the same amount (minor units and currency) is a replay: the state is returned unchanged with no effects.
- An id already in the map with another amount returns `InvalidTransition`.
- A new id is checked like any amount: positive, same currency, and the new sum within its limit.

Sums run in `i128`. Every stored entry must be positive and in the state's currency, otherwise the transition returns `InvalidTransition` (a sum that does not fit `i64` returns `OverSettlement`), so a corrupt stored map fails its next transition instead of producing a wrong one. The accessors return `None` for such a map.

The terminal states keep their maps, so the final replay is a no-op too: `Paid` keeps the invoice `settlements` it was paid with, and `Settled` keeps `settled_obligations`. On those states a known id with the same amount returns the state unchanged with no effects; another amount, an unknown id or an empty id returns `InvalidTransition`. `Cancelled` keeps no map, so a settlement replayed after `CancelInvoice` cancelled the invoice in full returns `InvalidTransition`.

## Errors

`TransitionError` is a fieldless enum (`Debug`, `Clone`, `PartialEq`, `Eq`, `Display`, `std::error::Error`, no serde, `#[non_exhaustive]`). A transition that returns an error changes nothing and emits no effects.

| Variant | Returned when |
| --- | --- |
| `InvalidTransition` | The `(state, event)` pair is in no row, an id is empty or replayed with another amount, a stored id map is corrupt, an amount is zero or negative, an amount's currency differs from the state's, `new_amount_due` is negative or not below `expected.amount`, a `start` amount breaks its mode's rule, or a verified outcome that needs compensation is neither `Paid` nor `Authorized`. |
| `EvidenceMismatch` | Verified evidence does not match `expected`, or `ConfirmApproval` carries a reference other than `expected.reference`. |
| `AlreadyDispatched` | `Dispatch` on an operation that is not `Queued`. |
| `ClaimConflict` | `AcquireClaim` while a claim is held, or a claim event (`CaptureSucceeded`, `VoidSucceeded`, `FoundCaptured`, `ClaimedOperationFailed`) on `Authorized` with no claim, another `operation_id` or a claim kind the row does not allow. |
| `OverSettlement` | An amount would exceed its limit: an invoice settlement above `expected.amount`, a capture above `expected.amount`, a refund above `captured`, or an obligation above `obligations_total`. |

Guard order: evidence first, then the state's mode, then the claim, then the id (empty, stored map, replay), then the amount. For example, `CaptureSucceeded` under another `operation_id` returns `ClaimConflict` whatever the amount, and `ConfirmApproval` on a `RequiresAction` state in `Invoice` mode returns `InvalidTransition` whatever the reference. Amount sums (`settled() + amount`, `refunded() + amount`, `obligations_settled() + amount`) run in `i128`, so a corrupt stored map near `i64::MAX` returns an error instead of overflowing.

## Payment attempt (`orderable::lifecycle`)

Every lifecycle item lives at one path, `orderable::lifecycle::<Item>`. The `attempt`, `operation` and `cancellation` submodules are private.

Models one payment attempt for an order or checkout.

### Modes (`AttemptMode`)

- `Immediate`: charges immediately (cards, Sofort, PayPal immediate). Order finalizes on `Paid`.
- `Authorize`: authorizes first, then settles via one final `Capture` (full or partial) or unwinds via `Void`/expiry.
- `Invoice`: offline invoice. Order is created unpaid at submission; staff record full or partial settlements.
- `Free`: zero-amount checkout (`amount == 0`). Starts directly in `Paid`.

### States (`AttemptState`)

- `Pending { mode, expected, settlements: BTreeMap<String, Money> }` (`settlements` maps each `RecordSettlement.reference` to its amount; empty for non-invoice modes; `settled()` is their sum)
- `RequiresAction { mode, expected }`
- `Unknown { mode, expected }`
- `Authorized { expected, provider_tx_id: String, claim: Option<AttemptClaim> }` (`AttemptClaim` holds `{ operation_id, kind: ClaimKind }` where `ClaimKind` is `Capture | Void | Cancellation | Expiry`)
- `Paid { mode, expected, captured: Money, settlements: BTreeMap<String, Money>, refunds: BTreeMap<String, Money>, provider_tx_id: Option<String> }` (`settlements` carries the invoice settlements over from `Pending`, empty for other modes, `settled()` is their sum; `refunds` maps each `RecordRefund.operation_id` or `CancelInvoice.refund_id` to its amount, `refunded()` is their sum; `provider_tx_id` is `None` for `Free` and `Invoice`, otherwise the transaction that paid or was captured)
- `Failed { mode, expected }`
- `Cancelled { mode, expected }`

`AttemptState::start(mode, expected) -> Result<(AttemptState, Vec<AttemptEffect>), TransitionError>`:
- `Free` requires `expected.amount.minor() == 0` -> returns `Paid` + `[FinalizeOrder]`.
- `Invoice` requires `expected.amount.minor() > 0` -> returns `Pending` + `[CreateUnpaidOrder]`.
- `Immediate` / `Authorize` require `expected.amount.minor() > 0` -> returns `Pending` + `[StartProviderOperation]`.

### Transition table

| From | Event | Guard | To | Effects |
| --- | --- | --- | --- | --- |
| `Pending(Invoice)` | `RecordSettlement { amount, reference }` | `reference` already in `settlements` with the same amount | unchanged (replay) | `[]` |
| `Pending(Invoice)` | `RecordSettlement { amount, reference }` | new `reference`, `amount > 0`, same currency, `settled() + amount < expected.amount` | `Pending(Invoice)` with `settlements[reference] = amount` | `[]` |
| `Pending(Invoice)` | `RecordSettlement { amount, reference }` | new `reference`, `amount > 0`, same currency, `settled() + amount == expected.amount` | `Paid { captured: expected.amount, settlements, refunds: {}, provider_tx_id: None }` (`settlements` including this one) | `[MarkOrderPaid]` |
| `Pending(Invoice)` | `RecordSettlement { amount, reference }` | new `reference`, `settled() + amount > expected.amount` | error `OverSettlement` | none |
| `Pending(Invoice)` | `CancelInvoice { new_amount_due, refund_id }` | `new_amount_due == 0` | `Cancelled` | if `settled() > 0`: `[RecordManualRefund { amount: settled(), refund_id }]` else `[]` |
| `Pending(Invoice)` | `CancelInvoice { new_amount_due, refund_id }` | `0 < new_amount_due < expected.amount`, `settled() >= new_amount_due` | `Paid { expected.amount: new_amount_due, captured: settled(), settlements, refunds: {refund_id: settled() - new_amount_due} (empty when equal), provider_tx_id: None }` | `[MarkOrderPaid]`, plus `[RecordManualRefund { amount: settled() - new_amount_due, refund_id }]` when `settled() > new_amount_due` |
| `Pending(Invoice)` | `CancelInvoice { new_amount_due, refund_id }` | `0 < new_amount_due < expected.amount`, `settled() < new_amount_due` | `Pending(Invoice)` with `expected.amount = new_amount_due`, `settlements` unchanged | `[]` |
| `Pending(Invoice)` | `RepriceInvoice { amount }` | `amount > 0`, same currency, `settled() < amount` | `Pending(Invoice)` with `expected.amount = amount`, `settlements` unchanged | `[]` |
| `Pending(Invoice)` | `RepriceInvoice { amount }` | `amount > 0`, same currency, `settled() >= amount` | `Paid { expected.amount: amount, captured: settled(), settlements, refunds: {}, provider_tx_id: None }` | `[MarkOrderPaid]` |
| `Paid(Invoice)` | `RecordSettlement { amount, reference }` | `reference` already in `settlements` with the same amount | unchanged (replay) | `[]` |
| `Pending`, `RequiresAction`, `Unknown` (provider modes) | `VerifiedOutcome(evidence)` | evidence matches `expected`; `Authorized` only allowed for `Authorize` mode | maps `evidence.outcome` to `Pending`, `RequiresAction`, `Authorized { provider_tx_id, claim: None }`, `Paid { captured: expected.amount, settlements: {}, refunds: {}, provider_tx_id: Some(..) }`, `Failed`, `Cancelled` | on `Paid`: `[FinalizeOrder]`; on `Authorized`: `[CreateProvisionalOrder]`; on `Failed`/`Cancelled`: `[ReleaseAttempt]` |
| `Pending`, `RequiresAction`, `Unknown` (provider modes) | `VerifiedOutcomeWithoutResources(evidence)` | evidence matches `expected`, outcome is `Paid` or `Authorized` (holds expired and could not be reacquired) | `Cancelled` | on `Paid`: `[StartCompensationRefund { amount, provider_tx_id }]`; on `Authorized`: `[StartCompensationVoid { provider_tx_id }]` |
| `RequiresAction` | `ConfirmApproval { reference }` | `reference == expected.reference` | `Pending { settlements: {} }` | `[StartConfirmOperation]` |
| `Pending`, `RequiresAction` (provider modes) | `SendAmbiguous` | none | `Unknown` | `[ScheduleReconciliation]` |
| `Pending`, `RequiresAction`, `Unknown` (provider modes) | `VerifiedCancel` | consumer verified no provider charge exists | `Cancelled` | `[ReleaseAttempt]` |
| `Authorized` | `VerifiedOutcome(evidence)` | evidence matches `expected`, outcome `Authorized`, `evidence.provider_tx_id == provider_tx_id` | unchanged (duplicate delivery) | `[]` |
| `Authorized`, `Paid` | `VerifiedOutcome(evidence)` | evidence matches `expected`, outcome `Paid` or `Authorized`, `evidence.provider_tx_id` differs from the state's `provider_tx_id` | unchanged (second charge) | on `Paid`: `[StartCompensationRefund { amount, provider_tx_id }]`; on `Authorized`: `[StartCompensationVoid { provider_tx_id }]` |
| `Paid` | `VerifiedOutcome(evidence)` | evidence matches `expected`, outcome `Paid` or `Authorized`, `Some(evidence.provider_tx_id) == provider_tx_id` | unchanged (duplicate or out-of-order delivery) | `[]` |
| `Authorized { claim: None }` | `AcquireClaim { operation_id, kind }` | none | `Authorized { claim: Some(...) }` | `[]` |
| `Authorized { claim: Some(c) }` | `CaptureSucceeded { operation_id, captured }` | `c.operation_id == operation_id`, `c.kind == Capture`, `0 < captured <= expected.amount` | `Paid { captured, settlements: {}, refunds: {}, provider_tx_id: Some(provider_tx_id) }` | `[FinalizeOrder]` |
| `Authorized { claim: Some(c) }` | `VoidSucceeded { operation_id }` | `c.operation_id == operation_id`, `c.kind` in `{Void, Cancellation, Expiry}` | `Cancelled` | `[UnwindProvisionalOrder]`, or `[]` when `c.kind == Cancellation` (the cancellation already applied the order change) |
| `Authorized { claim: Some(c) }` | `FoundCaptured { captured }` | `c.kind` in `{Void, Expiry}`, `0 < captured <= expected.amount` | `Paid { captured, settlements: {}, refunds: {}, provider_tx_id: Some(provider_tx_id) }` | `[FinalizeOrder]` |
| `Authorized { claim: Some(c) }` | `FoundCaptured { captured }` | `c.kind == Cancellation`, `0 < captured <= expected.amount` | `Cancelled { mode: Authorize }` | `[StartCompensationRefund { amount: captured, provider_tx_id }]` |
| `Authorized { claim: Some(c) }` | `ClaimedOperationFailed { operation_id }` | `c.operation_id == operation_id` | `Authorized { claim: None }` if `c.kind != Cancellation`, else keep claim (cancellation claim is never released, retry void under same claim) | `[]` |
| `Paid` | `RecordRefund { amount, operation_id }` | `operation_id` already in `refunds` with the same amount | unchanged (replay) | `[]` |
| `Paid` | `RecordRefund { amount, operation_id }` | new `operation_id`, `amount > 0`, same currency, `refunded() + amount <= captured` | `Paid` with `refunds[operation_id] = amount` | `[]` |
| `Failed`, `Cancelled` | `VerifiedLatePayment(evidence)` | evidence matches `expected`, outcome is `Paid` or `Authorized` | unchanged (`Failed` or `Cancelled`) | on `Paid`: `[StartCompensationRefund { amount, provider_tx_id }]`; on `Authorized`: `[StartCompensationVoid { provider_tx_id }]` |

Any other `(state, event)` pair returns `Err(TransitionError::InvalidTransition)`. In particular, an `Authorized` outcome in `Immediate` mode is invalid; the consumer sends `VerifiedOutcomeWithoutResources` to void it, and a replayed `ConfirmApproval` hits `Pending` and returns `InvalidTransition`, so the confirm operation starts once.

Readings of the table:

- `AttemptState::start` with an amount that breaks its mode's rule (non-zero for `Free`, zero or negative otherwise) returns `InvalidTransition`.
- Rows marked "provider modes", and `ConfirmApproval`, refuse states in `Invoice` or `Free` mode with `InvalidTransition`, so a tampered stored state such as `RequiresAction { mode: Invoice }` cannot move.
- A provider `Pending` outcome, and an approved `ConfirmApproval`, land in `Pending` with empty `settlements`, since `settlements` only tracks invoice settlements.
- `RecordSettlement.reference` is the settlement's idempotency key, see [idempotency keys](#idempotency-keys). `CancelInvoice` requires a non-empty `refund_id` even when nothing gets refunded. A later `RecordRefund` with `operation_id == refund_id` and the same amount is a replay of the manual refund.
- `RepriceInvoice` sets what a pending invoice is due for, lower or higher, when the order was repriced; the checkout session sends it for a [requote](session.md#requotes). It carries no id, since it sets an amount instead of adding one: sent again with the same amount it returns the same `Pending` state with no effects. An invoice already settled up to the new amount is paid with everything settled as `captured`. Unlike `CancelInvoice`, it records no refund: the money settled beyond the amount stays refundable through `RecordRefund`, and the consumer decides how to owe it back. A zero or negative amount, or one in another currency, returns `InvalidTransition`.
- `FoundCaptured` reports that an authorization the consumer was unwinding (a `Void`, `Expiry` or `Cancellation` claim) was captured after all. Under a `Void` or `Expiry` claim the order is kept and finalized; staff can refund it afterwards. Under a `Cancellation` claim the order change is already applied, so the captured money is refunded against the authorization's `provider_tx_id`. A `FoundCaptured` with no claim, or under a `Capture` claim, returns `ClaimConflict`.
- `Authorized` has no `mode` field; every state it leads to (`Paid` after a capture, `Cancelled` after a void) has `mode: Authorize`.
- On `Authorized`, a `VerifiedOutcome` with the state's own `provider_tx_id` and outcome `Paid` is in no row and returns `InvalidTransition`; captures go through `CaptureSucceeded`. On `Authorized` and `Paid`, any outcome other than `Paid` or `Authorized` returns `InvalidTransition`, whatever its `provider_tx_id`.
- On `Paid` with `provider_tx_id: None` (`Free`, `Invoice`), a matching `Paid` or `Authorized` provider outcome is a second charge: the state stays unchanged and the row emits compensation.
- `VerifiedOutcome` on `Failed` or `Cancelled` returns `InvalidTransition`; only `VerifiedLatePayment` compensates there. Neither moves the state, so invariant 4 holds either way, but the consumer must send the right event.
- `VerifiedLatePayment` is accepted on `Failed` or `Cancelled` in any mode, including `Invoice` and `Free`, because refunding an unexpected charge is always safe. On any other state it returns `InvalidTransition`.

Compensation is idempotent by `provider_tx_id`. `StartCompensationRefund` and `StartCompensationVoid` carry `provider_tx_id` as their idempotency key, and a duplicate webhook re-emits an identical effect. The consumer creates at most one compensation operation per `(provider_tx_id, effect kind)` (unique index) and drops repeats, so a duplicate delivery never starts a second refund, and an authorization followed by a capture of the same transaction still gets refunded.

## Outbound operation (`orderable::lifecycle`)

Models one outbound financial call to a provider or an audited offline entry.

### Kinds (`OperationKind`)

`Payment`, `Authorization`, `Confirm`, `Capture`, `Void`, `CancelAttempt`, `Refund`, `Settlement`.

### States (`OperationState`)

`Queued`, `Sending`, `Pending`, `Succeeded`, `Failed`, `Unknown`.

### Transition table

| From | Event | Guard | To | Effects |
| --- | --- | --- | --- | --- |
| `Queued` | `Dispatch` | none | `Sending` | `[PersistBeforeSend]` |
| `Sending` | `ProviderAccepted` | none | `Pending` | `[]` |
| `Sending` | `ProviderSucceeded` | none | `Succeeded` | `[]` |
| `Sending` | `ProviderFailed` | none | `Failed` | `[]` |
| `Sending` | `NotSent` | the transport proves the request never left (connect failure, DNS, local validation) | `Queued` | `[]` |
| `Sending` | `TimeoutOrAmbiguous` | none | `Unknown` | `[ScheduleReconciliation]` |
| `Pending`, `Unknown` | `ReconcileSucceeded` | consumer holds verified provider evidence | `Succeeded` | `[]` |
| `Pending`, `Unknown` | `ReconcileFailed` | consumer holds verified provider evidence (a lookup finding nothing while the call may still be in flight is not failure evidence) | `Failed` | `[]` |
| `Unknown` | `OperatorResolved { succeeded }` | audited operator action | `Succeeded` if `succeeded` else `Failed` | `[]` |

`Dispatch` on any state other than `Queued` returns `Err(TransitionError::AlreadyDispatched)`, so a timed-out charge or refund is never blindly resent. `NotSent` is the one way back to `Queued`, and only for a request that never left; anything that may have reached the provider is `TimeoutOrAmbiguous`. Any other `(state, event)` pair returns `Err(TransitionError::InvalidTransition)`.

## Cancellation (`orderable::lifecycle`)

Models the financial side of a full or partial order cancellation. The consumer computes `obligations_total` (the money to void or refund) with `allocate_refund` against the frozen `Quote`, which also enforces quantity limits.

### States (`CancellationState`)

- `Recorded { obligations_total: Money }` (plan recorded, not yet applied)
- `Applied { obligations_total: Money, settled_obligations: BTreeMap<String, Money> }` (business cancellation applied; each succeeded void or refund keyed by its `operation_id`, `obligations_settled()` is their sum)
- `Settled { obligations_total: Money, settled_obligations: BTreeMap<String, Money> }` (terminal; every financial obligation succeeded; `settled_obligations` carried over from `Applied`, empty when the total was zero)

### Transition table

| From | Event | Guard | To | Effects |
| --- | --- | --- | --- | --- |
| `Recorded` | `Apply` | `obligations_total >= 0` | `Settled { settled_obligations: {} }` if `obligations_total == 0`, else `Applied { settled_obligations: {} }` | `[ApplyOrderCancellation]`, plus `[QueueObligationOperations]` when `obligations_total > 0` |
| `Applied` | `ObligationSucceeded { amount, operation_id }` | `operation_id` already in `settled_obligations` with the same amount | unchanged (replay) | `[]` |
| `Applied` | `ObligationSucceeded { amount, operation_id }` | new `operation_id`, `amount > 0`, same currency, `obligations_settled() + amount <= obligations_total` | `Settled` with `settled_obligations[operation_id] = amount` if `obligations_settled() + amount == obligations_total`, else `Applied` with `settled_obligations[operation_id] = amount` | if `Settled`: `[MarkCancellationSettled]` else `[]` |
| `Settled` | `ObligationSucceeded { amount, operation_id }` | `operation_id` already in `settled_obligations` with the same amount | unchanged (replay) | `[]` |

Any other `(state, event)` pair returns `Err(TransitionError::InvalidTransition)`.

Precondition, checked by the consumer in the same transaction before sending `Apply`: no capture operation is `Pending` or `Unknown`, and if the attempt is `Authorized` and the cancellation is full, the consumer holds a `Cancellation` claim on it. A partial cancellation of an `Authorized` attempt captures the kept amount under a `Capture` claim and records the cancellation with `obligations_total == 0` (dropped lines are never charged, so nothing is refunded); its `Apply` emits `ApplyOrderCancellation` and settles immediately. A failed void or refund is visible on its `Operation`; retrying it is a new operation the consumer queues, and the cancellation stays `Applied` until the money settles.

## Safety invariants (tested via proptest and unit tests)

1. A callback or return with mismatched `amount`, `currency`, `account` or `reference` never transitions an `Attempt`.
2. A timeout or ambiguous send always produces `Unknown`, never `Failed`.
3. An `Operation` in `Sending`, `Pending`, `Unknown`, `Succeeded` or `Failed` never accepts `Dispatch`. Only `NotSent`, for a request that never left, returns `Sending` to `Queued`.
4. A verified late payment or authorization on `Failed` or `Cancelled` never transitions to `Paid` or `Authorized`; it emits a compensation refund or void effect.
5. `Paid.refunded()` never exceeds `Paid.captured`, and `obligations_settled()` never exceeds `obligations_total`.
6. A claim taken by `Cancellation` on `Authorized` is never released on `ClaimedOperationFailed`.
7. A duplicate verified outcome with the same `provider_tx_id` never emits a finalize effect twice, and repeated compensation effects for one `provider_tx_id` and outcome are identical. One exception: the refund `FoundCaptured` emits under a `Cancellation` claim carries `captured`, which a partial capture leaves below the `expected.amount` that a later `VerifiedLatePayment` for the same `provider_tx_id` carries. The consumer's unique index keeps the first.
8. A replayed settlement, refund or obligation id never changes a state or emits an effect: with the same amount it returns the state unchanged, with another amount it is refused. A replayed `ConfirmApproval` is refused, so the confirm operation starts once.

## Serialization

When `feature = "serde"` is enabled, lifecycle states, events, effects and value types derive `Serialize` and `Deserialize` with snake_case tags and integer minor units for all `Money` fields. `TransitionError` does not.

Tag shape:

- Fieldless enums serialize as snake_case strings: `ProviderOutcome`, `AttemptMode`, `ClaimKind`, `OperationKind`, `OperationState`, `OperationEffect`, `CancellationEffect` (for example `"requires_action"`).
- `AttemptState`, `AttemptEvent`, `AttemptEffect`, `OperationEvent`, `CancellationState` and `CancellationEvent` are internally tagged by a snake_case `"type"` key, including their unit variants: `{"type":"dispatch"}`, `{"type":"finalize_order"}`, `{"type":"paid","mode":"immediate",...}`. Events that wrap `VerifiedEvidence` put its fields next to the tag: `{"type":"verified_outcome","amount":{...},"account":"...","reference":"...","provider_tx_id":"...","outcome":"paid"}`.
- `ExpectedPayment`, `VerifiedEvidence` and `AttemptClaim` are plain structs with their field names. `Money` keeps the pricing shape `{"minor":10000,"currency":{"code":"EUR","exponent":2}}`.
- `Option` fields on states (`Authorized.claim`, `Paid.provider_tx_id`) serialize as `null` when empty, and their keys are required on deserialize, so a row that lost the key fails to load instead of reading as `None`.
- Id maps (`settlements`, `refunds`, `settled_obligations`) serialize as JSON objects from id to `Money`, sorted by id, and their keys are required too, also on `Paid` and `Settled`: `{"type":"settled","obligations_total":{"minor":2000,"currency":{"code":"EUR","exponent":2}},"settled_obligations":{"op_1":{"minor":2000,"currency":{"code":"EUR","exponent":2}}}}`.
- Unlike the quote types, lifecycle types do not reject unknown fields. Deserialization does no cross-field validation: lifecycle states are plain enums, and every transition checks the guards it relies on, so a stored state that breaks an invariant fails its next transition instead of producing a wrong one. No floats appear anywhere in serialized output.
