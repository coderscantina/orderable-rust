# Milestone 13 evidence: joint publish gate

Run 2026-12-11 by the integrator. Status: passed except the items under "Open before publish".

## Checks

Every command in `AGENTS.md`, workspace-wide, on rustc 1.100:

- `cargo fmt --all --check`, both clippy runs with `-D warnings`, and `cargo doc` with `-D warnings`: pass.
- `cargo test --workspace`: 491 passed, 0 failed, with or without default features. 17 ignored: the MySQL suite of `orderable-laravel` (needs `DATABASE_URL`) and the live sandbox tests of the three providers (need credentials).
- `cargo tree -e normal --no-default-features -p orderable`: only `orderable`.
- `cargo publish --dry-run` for `orderable`: pass. The other crates depend on unpublished workspace crates, so their dry runs can only run after `orderable` and `orderable-provider` are on crates.io, in this order: `orderable`, `orderable-provider`, the three providers, `orderable-laravel`.

## Security review

Three reviewers covered Stripe and PayPal, mPAY24 and the HTTP seam, and the Laravel adapter. None found an exploitable flaw. Fixed in `d44824d` and `f3195ad`:

- A second runner plus a send that never left could strand an operation with no outbox row (refund never paid, capture never sent).
- Unknown operations the provider has no record of had no exit; `Checkout::resolve_operation` applies the audited `OperatorResolved`.
- A stale lookup could revert a confirmed approval and send a second confirm.
- Reconcile was unbounded and overlapping, and abandoned attempts kept their holds forever; jobs now lock, page and time out, and `ExpireSessions` ends abandoned attempts through the new `Provider::cancel_start`.
- Lock order, return route throttling, response body cap (1 MiB), XML depth cap, PayPal token lifetime overflow, Stripe events without an object id, and `Debug` redaction gaps in HTTP requests and responses.
- A declined card the customer can still retry (Stripe `requires_payment_method`, mPAY24 `ERROR` by Tid) now reads as `Pending` instead of `Failed`, so a retry on the same page is not refunded as a late payment.

## Open before publish

- Live sandbox runs. Stripe and PayPal passed on 2026-12-11: Stripe starts an authorize PaymentIntent, looks it up as pending and voids it; PayPal creates an order and looks it up as waiting for the payer. Still open: a PayPal run through buyer approval, which settles whether the capture and authorize responses carry `payee.merchant_id` and `custom_id`; a Stripe run through capture and refund; and mPAY24 (no credentials yet), which settles which transaction it returns when several share a Tid, its callback IP ranges and Basic auth user format.
- The scheduled jobs in a real worker. (The MySQL suite passed on MariaDB 11 and MySQL 8.4 on 2026-12-11.)
- MSRV 1.99 (no 1.99 toolchain installed).
