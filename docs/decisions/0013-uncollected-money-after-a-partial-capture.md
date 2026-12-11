# 0013: Never refund money a partial capture did not collect

Status: Adopted by Mike on 2026-12-11.

## Problem

An authorization can be captured for less than it holds: 100.00 authorized, `CaptureSucceeded` with `captured` 80.00. The session then reaches `Paid` with 20.00 the merchant never collected, but nothing in `SessionStage::Paid` records it. A lowering `Requote` or a `CancelLines` afterwards refunded the full difference, as [decision 0012](0012-payment-form-and-requote.md) noted: cancelling lines worth 30.00 refunded 30.00, although 20.00 of it was never collected and 10.00 was right. The only stop was the guard that keeps every `obligations_total` within `captured`, which refuses a refund once obligations pass `captured` and lets every smaller one through.

## Choice

1. `SessionStage::Paid` gains a required field `uncollected: Money`: what the merchant did not collect of the paid attempt's `expected.amount`. Nobody owes it and the session never shows it as owed; money the customer owes is `due`.
2. When the session reaches `Paid`, `uncollected = max(0, expected.amount - captured)` of the paid attempt. That is 20.00 in the example and zero after a full payment, a free order and an invoice settled in full. A pending invoice requote that pays the invoice sets it to zero: its settlements cover the new total, and the excess is refunded as before.
3. A lowering requote and a `CancelLines` take their amount off `due` first, then off `uncollected`, and refund only the rest. A raising requote adds to `due` only and leaves `uncollected` alone. `RefundSucceeded` keeps both as they are.
4. The guard that keeps every `obligations_total` within `captured` stays. With the books exact it only stops a stored state whose pools were tampered with.
5. The stored state check on `Paid` requires `uncollected` in the quote's currency and not negative.

Example: 100.00 authorized, 80.00 captured, `uncollected` 20.00. Cancelling lines worth 30.00 leaves `uncollected` at 0 and refunds 10.00. A requote 15.00 lower instead leaves `uncollected` at 5.00 and refunds nothing.

The session contract's books invariant becomes exact: `quote.total()` minus the gross of the lines cancelled against it equals `captured` minus every `obligations_total` plus `due` plus `uncollected`.

## Rejected alternatives

- **Folding the shortfall into `due`.** No new field, but `due` is what the customer owes and the consumer collects by hand. The shortfall would read as owed by the customer, and an app showing `due` would ask them for money the merchant chose not to capture.
- **Lowering the paid attempt's `expected.amount` to `captured`.** Breaks evidence replays and provider lookups, which compare against the amount the attempt expected, as decision 0012 already rejected for requotes.
- **Leaving it to `captured` as the only cap.** That is the behaviour this fixes: every refund below `captured` still went out for money never collected.

## Consequences

- A new required stored field, `Paid.uncollected`, and the required key `"uncollected"` in the `paid` stage's JSON. It changes struct-literal construction and exhaustive patterns on `Paid`. Stored sessions from before don't load; nothing is deployed.
- Ticketing never captures partly, so `uncollected` stays zero there and its behaviour doesn't change. Only its stored test sessions are affected.
- `orderable-laravel` takes refund amounts from the session, so its code doesn't change.

## Affected contracts

[Session](../contracts/session.md), [Laravel](../contracts/laravel.md).
