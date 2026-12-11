# 0014: Webhooks confirm approvals, and an open attempt can be cancelled

Status: Adopted by Mike on 2026-12-11.

## Problem

The ticketing platform, the first consumer, hit two gaps.

1. A PayPal payer can approve the order and close the tab without coming back. Only the return route sent `ConfirmApproval`, so the approved order sat in `RequiresAction` until `ExpireSessions` cancelled it, and the customer did not pay although they approved.
2. A customer who starts a payment and changes their mind (another provider, a card form instead of a redirect) has no way out: `start_payment` only runs on a `quoted` session, and `cancel` ends the whole session and releases the holds. The cart had to wait for `ExpireSessions`.

## Choice

1. The webhook refreshes the last attempt with the same confirm rule as the return route: an attempt in `RequiresAction` whose lookup still says `RequiresAction`, with no confirm in flight, gets `ConfirmApproval`. The check runs under the session lock, so a webhook and a return that race confirm once.
2. `Checkout::cancel_attempt(id)` ends the open last attempt through the machinery `ExpireSessions` already uses for abandoned attempts: a `cancel_attempt` operation, `cancel_start`, then a lookup, and `VerifiedCancel` only when the provider accepted the cancel and no confirm started. On success the session is `quoted` again with its holds kept, ready for another `start_payment`. A session already `quoted` is returned as it is, so a retry is harmless.
3. It refuses only when money may move: an attempt that is `Unknown`, `Authorized` or has a confirm in flight, a lookup that finds it paid, or a cancel the provider did not accept. That refusal is a new `CheckoutError::AttemptNotCancellable` (`409`). An expired or cancelled session refuses with `InvalidTransition`. `Authorized` attempts keep using `cancel`, which voids under a claim.

## Rejected alternatives

- Leave the webhook read-only and rely on the return route: approved payments are lost whenever the tab closes, which is common on mobile.
- Let `start_payment` supersede an open attempt implicitly: a start would then send provider calls and could race a late approval without the caller asking for it.
- Refuse `cancel_attempt` for any attempt with a provider payment: the redirect providers always have one, so the feature would never apply.

## Consequences

- `orderable-laravel` 0.1.1 adds `cancel_attempt` and the error variant. `CheckoutError` is `#[non_exhaustive]`, so this is a compatible change. No other crate changes.
- A late approval for a cancelled attempt is never confirmed. If the provider still reports it paid, the webhook sends `VerifiedLatePayment` and the compensation refunds it, as for any expired attempt.

## Affected contracts

- [Laravel](../contracts/laravel.md): the webhook table and customer return section, and the `cancel_attempt` row in `Checkout`.
