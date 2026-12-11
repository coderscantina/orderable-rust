# 0009: Lifecycle replay and claim fixes

Status: Adopted by Mike on 2026-12-11.

## Problem

The 2026-12-11 review found four places where the lifecycle contract itself lets money go wrong:

1. A replayed `ConfirmApproval` emits `StartConfirmOperation` every time.
2. Providers that give a capture its own transaction id (PayPal, Adyen) look like a second charge and get refunded.
3. An authorization captured during a full cancellation is stuck: every event is refused and no refund is emitted.
4. `RecordRefund`, `ObligationSucceeded` and `RecordSettlement` carry no idempotency key, so a replayed success counts twice.

A charge for the wrong amount also fails the evidence check and can never be compensated through the machine.

## Choice

1. `RequiresAction` + `ConfirmApproval` moves to `Pending` and emits `StartConfirmOperation`. A replay hits `Pending` and returns `InvalidTransition`.
2. Contract rule: capture confirmations go through the capture `Operation` and `CaptureSucceeded`, never through `VerifiedOutcome` on the attempt.
3. `ExpiryFoundCaptured` is renamed `FoundCaptured { captured }`. Under an `Expiry` claim it moves to `Paid` + `[FinalizeOrder]` as before. Under a `Cancellation` claim it moves to `Cancelled` + `[StartCompensationRefund { amount: captured, provider_tx_id }]`.
4. `RecordRefund` and `ObligationSucceeded` carry `operation_id`; `RecordSettlement` uses its existing `reference`. The maps of counted ids replace the running totals: `Pending.settled` becomes `settlements`, `Paid.refunded` becomes `refunds` and `Applied.obligations_settled` becomes `settled_obligations`, each a `BTreeMap<String, Money>`. Totals are derived by summing the map (methods `settled()`, `refunded()`, `obligations_settled()`), so there is one source of truth. The same id with the same amount returns the state unchanged and no effects; the same id with a different amount returns `InvalidTransition`. `CancelInvoice` gains a `refund_id`, which keys the manual refund it records in `Paid.refunds` and is carried on `RecordManualRefund`.
5. Wrong-amount charges stay outside the machine. The contract and rustdoc tell the consumer it needs a manual refund path.

## Rejected alternatives

- **Consumer-side dedupe only**: rejected for confirms and refunds; the machine is where replays should die.
- **Ids without amounts**: rejected; a replay with a different amount is a consumer bug worth surfacing.
- **Separate `CancellationFoundCaptured` event**: rejected; one event with the claim deciding the outcome is simpler.

## Consequences

- Breaking API and wire changes, free while 0.1.0 is unpublished.
- States grow by one map entry per settlement, refund or obligation. No cap.

## Affected contracts

- [Lifecycle contract](../contracts/lifecycle.md)
