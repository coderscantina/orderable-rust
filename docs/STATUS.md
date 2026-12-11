# Status

Updated 2026-12-11. Read by agents at the start of a thread; rewrite it before handing back.

## Branches

`main` is the branch of record and holds milestones 01 to 13: the pure core with the checkout session, the provider trait, the Stripe, PayPal and mPAY24 adapters, and the Laravel Rust adapter ([decision 0008](decisions/0008-headless-checkout-workspace.md), [decision 0009](decisions/0009-lifecycle-replay-and-claim-fixes.md)). Hardening rounds and two Gemini reviews are merged ([decision 0010](decisions/0010-final-hardening-round.md), [decision 0011](decisions/0011-captured-void-and-failed-void-recheck.md)). [Decision 0012](decisions/0012-payment-form-and-requote.md) is merged at `d5b6aff` for ticketing's decision 0019: `Provider::payment_form` with mPAY24's tokenizer and `Checkout::payment_form`, and the `Requote` session event with `Checkout::requote`. All checks pass on rustc 1.100 (554 tests) and the tests pass on 1.99.1. No other branches or worktrees. The remote `origin` points at https://github.com/coderscantina/orderable-rust, nothing pushed yet, and every manifest carries `repository`.

Mike lets agents merge checked work into `main` without asking. Pushing, tagging and publishing still need his go.

## Uncommitted work

None.

## Reference material

Lives outside the repo in `~/Development/references/orderable-rust/`; see [docs/README.md](README.md#reference-directory). Laravel Rust source: `~/Development/sources/laravel-rust-framework` (0.2.0; the workspace resolves 0.3.0 from the registry).

## Running

None.

## Waiting on Mike

- Approving three PayPal sandbox orders as a sandbox buyer for the guided run (`PAYPAL_PAYER_APPROVES=1`, see `crates/orderable-paypal/tests/sandbox.rs`). The first attempt timed out unapproved.
- The fix for Stripe's server-side confirm without `return_url` ([milestone 13 evidence](evidence/m13-joint-publish-gate.md#open-before-publish)); recommended: drop it and treat `requires_confirmation` as `Pending`.
- mPAY24 test credentials (`MPAY24_MERCHANT_ID`, `MPAY24_SOAP_PASSWORD`) for its live test and the tokenizer path.
- Go to push `main` to `origin`, then approval to tag `v0.1.0` and publish the six crates in dependency order.

## Next

1. Finish the live runs: PayPal through approval, mPAY24 once credentials arrive.
2. Rerun the MySQL suite on MariaDB 11 and MySQL 8.4 after decision 0012.
3. Follow-ups: after a partial capture, a lowering requote or `CancelLines` still refunds the full difference; partial invoice cancellation before full payment now goes through `Requote`; PostgreSQL has no suite.
4. Rerun the gate, publish on Mike's go.
