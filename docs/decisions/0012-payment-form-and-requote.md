# 0012: An embedded payment form before start, and one requote event

Status: Adopted by Mike on 2026-12-11 through ticketing's decision 0019 (choices 4 and 5), built here as step 1 of its plan. The settled details below are this workspace's.

## Problem

Ticketing, orderable's first consumer, moves its checkout and payments onto `orderable-laravel`'s `Checkout`. Two things it does today had no place in orderable:

- Its card step embeds mPAY24's tokenizer iframe on the checkout page. `orderable-mpay24` could only redirect to the hosted payment page, and the `Provider` trait had no step before `start`.
- Office changes lines of paid orders (date, option, persons) and partly cancels unpaid invoice orders. A session's accepted quote was frozen after payment, so later cancellations would allocate against a stale quote, and the session refused `CancelInvoice` with a non-zero amount due.

## Choice

### Payment form

1. `Provider` gains `payment_form(&PaymentFormRequest) -> Option<PaymentForm>`, defaulting to `Ok(None)`, so Stripe and PayPal don't change and the trait stays object safe. `PaymentFormRequest { reference, language }` names the next attempt's reference; `PaymentForm { url, token }` carries the iframe URL and a `PaymentToken` whose `Debug` is redacted. `StartRequest` gains `payment_token: Option<PaymentToken>`.
2. `Checkout::payment_form(session_id, provider, language) -> Option<String>` works only on a `Quoted` session. It creates the form for the next attempt, stores the token in `orderable_payment_forms` (one row per session, replaced on every call) and answers the URL. The browser never sees the token.
3. `start_payment` takes and deletes that row in the transaction that records the start, and uses the token only when the row's attempt number and provider match. orderable doesn't age tokens: mPAY24 refuses an expired or used one, the start is `Declined`, the attempt fails without moving money and the page asks for a new form.
4. `orderable-mpay24` creates the form with `CreatePaymentToken` (`pType` CC) and pays a token start with `AcceptPayment` (`pType` TOKEN, `tid` the attempt reference, explicit `manualClearing`: false for `Immediate`, true for `Authorize`). `REDIRECT` is the 3-D Secure step; evidence comes only from `TransactionStatus`. A token start moves money, so the adapter looks the `Tid` up first and never pays a `Tid` mPAY24 already knows; an ambiguous status answer is `NotSent`. Reconciliation can still resend an ambiguous start.
5. A `RESERVED` transaction is cleared only by the `capture` operation (`ManualClear`). Lookup and confirm stay reads: a clear there would move money no operation tracks. Without a token, `start` keeps using `SelectPayment`.

### Requote

6. One event, `SessionEvent::Requote { requote_id, quote, refund_by_hand }`, accepted on `Paid` and on a `Paying` session whose attempt is an `Invoice`. `quote` prices the whole order as it stands, without lines cancelled earlier. Every other stage refuses it: `Quoted` accepts re-quotes by revision, a provider attempt may be moving money for the expected amount, and terminal stages are done. Unsettled refunds don't block a requote, so office isn't stuck behind a failed refund.
7. Requotes are recorded in `SessionState.requotes` by id with the revision and total they set, and `refund_by_hand`. `revision` grows by 1 per requote. The same id with the same quote is a no-op, with another quote it is refused. A superseded requote is compared by total.
8. Paid: the change is the new total minus what is left of the old quote (its total minus the gross of lines cancelled against it). A raise adds to `Paid.due`, which is recorded and never collected. A decrease comes off `due` first and only the rest is refunded, as an obligation stored like a cancellation without lines under the requote id. `RefundSucceeded`, `retry_refund` and the obligation routing work unchanged. `CancelLines` takes its money off `due` the same way, so no refund goes out for money the customer never paid. All obligations together stay within `captured`.
9. With `refund_by_hand` (ticketing's decision 0016 opt-out, the "refund the difference" checkbox left unchecked), `orderable-laravel` sends the requote's `QueueObligationOperations` to the hooks like an invoice refund, and `retry_refund` refuses it. The app reports the hand refund with `RefundSucceeded`.
10. Each cancellation records the revision it was made against; only the current revision's cancellations count as refund history, since the new quote already reflects the earlier ones. The paid attempt keeps its `expected` and `captured`, so replayed evidence still matches. The `Paid` stored-state check compares `quote.total()` with the current revision's requote total, or with `expected.amount` when there is none.
11. Pending invoice: the new lifecycle event `RepriceInvoice { amount }` sets the amount due up or down and keeps settlements; the session sends it, and forwarding it through `SessionEvent::Attempt` is refused. At or below what is settled, the attempt is `Paid` with `captured` the settled sum and the excess is owed back under the requote id. A zero total is refused; cancel the invoice in full instead. `CancelInvoice` with a non-zero amount stays refused at the session level.
12. Effects: a paid requote emits `[ApplyRequote, Cancellation { requote_id, QueueObligationOperations }?]`. A pending invoice emits `[AcquireHolds, ApplyRequote]`, plus `[Attempt { MarkOrderPaid }, ConvertHolds, QueueObligationOperations?]` when it becomes paid. `ApplyRequote` tells the app the new quote is in force so its order follows it.
13. `Checkout::requote(session_id, requote_id, quote, refund_by_hand)` applies the event.

## Rejected alternatives

- **mPAY24's hosted payment page only.** No library work, but changes the customer's card step from the embedded form to a redirect (ticketing 0019).
- **Clearing a reserved payment in lookup, as ticketing does today.** Moves money outside any tracked operation.
- **A refund-only event for line changes.** Leaves the session on the old quote, so partial cancellations after a change stay refused.
- **Rewriting the paid attempt's `expected.amount`.** Breaks evidence replays and provider lookups.
- **A separate obligation map for requotes.** Duplicates the refund, retry and routing paths.
- **Reusing `CancelInvoice`'s partial path.** It can't raise the amount, and counts a manual refund as done when it is only requested.
- **An event recording money collected by hand.** `due` already keeps uncollected money from being refunded; the app keeps its hand ledger against it.

## Consequences

- A fifth `orderable-laravel` migration, `orderable_payment_forms`. One extra mPAY24 status call per token start.
- New required fields: `StartRequest.payment_token`, `SessionState.requotes`, `Paid.due`, `OrderCancellation.revision`. Stored sessions from before don't load; nothing is deployed yet.
- The provider contract now says a start moves no money unless it carries a token, and a token start never pays twice.
- Hooks handle `ApplyRequote`, and `Cancellation` effects whose id is a requote id.
- After a partial capture, a lowering requote or `CancelLines` refunded the full difference, as `CancelLines` did before. [Decision 0013](0013-uncollected-money-after-a-partial-capture.md) fixed it: `Paid.uncollected` takes the capture's shortfall, and neither refunds it.
- The tokenizer path has not run against mPAY24's test system: the `CreatePaymentToken` answer shape, `manualClearing` inside the token payment and the expired-token answer rest on ticketing's code and the SOAP reference.

## Affected contracts

[Providers](../contracts/providers.md), [session](../contracts/session.md), [lifecycle](../contracts/lifecycle.md), [Laravel](../contracts/laravel.md).
