# Status

Updated 2026-12-11. Read by agents at the start of a thread; rewrite it before handing back.

## Branches

`main` is the branch of record and holds milestones 01 to 13: the pure core with the checkout session, the provider trait, the Stripe, PayPal and mPAY24 adapters, and the Laravel Rust adapter ([decision 0008](decisions/0008-headless-checkout-workspace.md), [decision 0009](decisions/0009-lifecycle-replay-and-claim-fixes.md)). A Gemini review and hardening pass and the final hardening round of [decision 0010](decisions/0010-final-hardening-round.md) are merged too: one-step cancel of an authorized session, authorization expiry, one mPAY24 refund per payment, webhook redaction, and `orderable-laravel` on Laravel Rust 0.3. All checks pass on rustc 1.100 (518 tests). No other branches or worktrees. No remote yet; the repo will be public.

Mike lets agents merge checked work into `main` without asking. Pushing, tagging and publishing still need his go.

## Uncommitted work

None.

## Reference material

Lives outside the repo in `~/Development/references/orderable-rust/`; see [docs/README.md](README.md#reference-directory). Laravel Rust source: `~/Development/sources/laravel-rust-framework`.

## Running

None.

## Waiting on Mike


- The MySQL suite now matters more: Laravel Rust 0.3 swapped sqlx for its own MySQL driver, and nothing has run it.
- Sandbox credentials for Stripe (`STRIPE_SECRET_KEY`), PayPal (`PAYPAL_CLIENT_ID`, `PAYPAL_CLIENT_SECRET`, `PAYPAL_MERCHANT_ID`) and mPAY24 (`MPAY24_MERCHANT_ID`, `MPAY24_SOAP_PASSWORD`), and a MySQL `DATABASE_URL`, to run the ignored suites.
- A git remote, so `repository` can go into every manifest.
- Approval to tag `v0.1.0` and publish the six crates in dependency order.

## Next

1. Run the ignored live and MySQL suites and fix what they show ([milestone 13 evidence](evidence/m13-joint-publish-gate.md#open-before-publish)).
2. Follow-ups: partial invoice cancellation before full payment (waits for the first consumer), a paying authorization whose cancellation void keeps failing is only looked up again on `retry_cancel`, PostgreSQL has no suite.
3. Add `repository`, rerun the gate, publish on Mike's go.
