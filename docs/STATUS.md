# Status

Updated 2026-12-11. Read by agents at the start of a thread; rewrite it before handing back.

## Branches

`main` is the branch of record and holds milestones 01 to 13: the pure core with the checkout session, the provider trait, the Stripe, PayPal and mPAY24 adapters, and the Laravel Rust adapter ([decision 0008](decisions/0008-headless-checkout-workspace.md), [decision 0009](decisions/0009-lifecycle-replay-and-claim-fixes.md)). A Gemini review and hardening pass (ten fixes) is merged too. All checks pass on rustc 1.100 (501 tests, 21 ignored). No other branches or worktrees. No remote yet; the repo will be public.

Mike lets agents merge checked work into `main` without asking. Pushing, tagging and publishing still need his go.

## Uncommitted work

None.

## Reference material

Lives outside the repo in `~/Development/references/orderable-rust/`; see [docs/README.md](README.md#reference-directory). Laravel Rust source: `~/Development/sources/laravel-rust-framework`.

## Running

None.

## Waiting on Mike

- Four proposals from the Gemini review: refuse a second mPAY24 refund on one transaction (a lookup can't tell two credits apart), redact `Webhook` in `Debug`, report stuck `Unknown` confirm and cancel-attempt operations in `Reconcile`, and answer 503 instead of 409 when a webhook runs out of version retries.

- Sandbox credentials for Stripe (`STRIPE_SECRET_KEY`), PayPal (`PAYPAL_CLIENT_ID`, `PAYPAL_CLIENT_SECRET`, `PAYPAL_MERCHANT_ID`) and mPAY24 (`MPAY24_MERCHANT_ID`, `MPAY24_SOAP_PASSWORD`), and a MySQL `DATABASE_URL`, to run the ignored suites.
- A git remote, so `repository` can go into every manifest.
- Approval to tag `v0.1.0` and publish the six crates in dependency order.

## Next

1. Run the ignored live and MySQL suites and fix what they show ([milestone 13 evidence](evidence/m13-joint-publish-gate.md#open-before-publish)).
2. Follow-ups: one-step cancellation of an authorized session (needs a core session event), an expiry path for authorizations nobody captures, partial invoice cancellation before full payment through the session, Laravel Rust 0.3 exists while the adapter targets 0.2.
3. Add `repository`, rerun the gate, publish on Mike's go.
