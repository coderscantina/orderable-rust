# 0011: Settle a captured staff void and re-check failed cancellation voids

Status: Adopted by Mike on 2026-12-11.

## Problem

The second Gemini review found two gaps left after [decision 0010](0010-final-hardening-round.md):

- A staff void (`Void` claim) that fails because the provider already captured releases the claim, and every later lookup returns `InvalidTransition` until the authorization expiry settles it three days later. `laravel.md` wrongly says the next lookup pays the session.
- A paying session whose cancellation void keeps failing is only looked up again when staff call `retry_cancel`, so a provider that releases or captures the authorization on its own goes unnoticed.

## Choice

1. `FoundCaptured { captured }` is allowed under a `Void` claim: the attempt moves to `Paid` + `[FinalizeOrder]`, like an `Expiry` claim, and the session moves to `Paid` with `ConvertHolds`. Staff can refund afterwards.
2. Each `Reconcile` pass re-checks sessions holding a `Cancellation` claim with no open void, paged and oldest first, with the same lookup that follows a failed claimed void: cancelled at the provider gives `VoidSucceeded`, captured gives `FoundCaptured`, otherwise nothing changes and the session stays reported. It never sends a new void.
3. mPAY24 captures made outside orderable stay reported until a live sandbox run shows what `TransactionStatus` returns after a partial clear.

## Consequences

- One new lifecycle row; free before 0.1.0.

## Affected contracts

- [Lifecycle](../contracts/lifecycle.md), [session](../contracts/session.md), [Laravel](../contracts/laravel.md)
