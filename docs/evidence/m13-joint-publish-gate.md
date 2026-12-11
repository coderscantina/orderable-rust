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

- Live sandbox runs. Stripe passed on 2026-12-11 through confirm (test card), partial capture, refund and the capture, void and refund lookups. PayPal passed the guided run through buyer approval: an immediate order paid and partly refunded, an authorized order partly captured (with the capture and void lookups) and refunded through its authorization id, and an authorized order voided. Its capture and authorize responses carry `payee.merchant_id` and `custom_id`, since `confirm` checks both. Still open: mPAY24 (no credentials yet), which settles which transaction it returns when several share a Tid, its callback IP ranges, Basic auth user format, and the tokenizer path of [decision 0012](../decisions/0012-payment-form-and-requote.md).
- Stripe's server-side confirm: `confirm` posts `/confirm` on a `requires_confirmation` intent without a `return_url`, which Stripe refuses when automatic payment methods are on. Waits on Mike's choice of fix. The usual flow, where the page confirms through Stripe.js, works.

Settled on 2026-12-11: the scheduled jobs ran in a real Laravel Rust 0.3 worker (`schedule:work` dispatching every minute, `queue:work` running them, cache locks keeping passes apart, the 10 minute timeout holding), and the workspace tests pass on rustc 1.99.1, the MSRV. The MySQL suite passed on MariaDB 11 and MySQL 8.4 before decision 0012 and has not run since.
