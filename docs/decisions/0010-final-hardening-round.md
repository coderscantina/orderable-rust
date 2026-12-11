# 0010: Final hardening round

Status: Adopted by Mike on 2026-12-11. Amends [decision 0008](0008-headless-checkout-workspace.md): `orderable-laravel` targets Laravel Rust 0.3 instead of 0.2.

## Problem

The Gemini review of 2026-12-11 left four proposals, and the milestone 12 and 13 follow-ups left three gaps: an authorized session takes two steps to cancel, an authorization nobody captures or voids keeps its session paying forever, and Laravel Rust 0.3 is out.

## Choice

1. `orderable-mpay24` refuses a refund on a payment that already has a credit, before sending. mPAY24 allows one credit per transaction, and a status lookup can't tell two credits apart.
2. `orderable_provider::Webhook` gets a hand-written `Debug` that redacts sensitive headers like `HttpRequest`, prints the body as a length and the query without values.
3. The session's `Cancel` accepts an `Authorized` attempt: it takes a `Cancellation` claim and emits the void; `VoidSucceeded` ends the session `Cancelled` and releases holds; `FoundCaptured` under that claim refunds as decision 0009 already says.
4. `Reconcile` reports `Unknown` confirm and cancel-attempt operations past `sending_timeout`, like captures, refunds and voids.
5. The webhook route answers 503 when it runs out of version retries, so providers resend.
6. `Checkout::cancel` uses the one-step cancel.
7. `ORDERABLE_AUTH_TTL` (default 3 days): past it, the expiry job takes an `Expiry` claim and voids the authorization; `FoundCaptured` applies when the provider already captured.
8. `orderable-laravel` moves to Laravel Rust 0.3 (same MSRV 1.99). 0.3 replaces sqlx with its own drivers.

Not now: partial invoice cancellation before full payment, until the first consumer needs it.

## Consequences

- Item 3 changes the session's public behavior; still free before 0.1.0.
- The MySQL suite has to run against 0.3's new MySQL driver before publish.

## Affected contracts

- [Session](../contracts/session.md), [providers](../contracts/providers.md), [Laravel](../contracts/laravel.md)
