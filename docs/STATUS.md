# Status

Updated 2026-12-11. Read by agents at the start of a thread; rewrite it before handing back.

## Branches

`main` is the branch of record and holds milestones 01 to 13: the pure core with the checkout session, the provider trait, the Stripe, PayPal and mPAY24 adapters, and the Laravel Rust adapter ([decision 0008](decisions/0008-headless-checkout-workspace.md), [decision 0009](decisions/0009-lifecycle-replay-and-claim-fixes.md)). A Gemini review and hardening pass and the final hardening round of [decision 0010](decisions/0010-final-hardening-round.md) are merged too: one-step cancel of an authorized session, authorization expiry, one mPAY24 refund per payment, webhook redaction, and `orderable-laravel` on Laravel Rust 0.3. A second Gemini review of that round is merged, plus a fix that detects captures made outside orderable through the capture lookup. [Decision 0011](decisions/0011-captured-void-and-failed-void-recheck.md) is in too. All checks pass on rustc 1.100 (528 tests), and the 33-test MySQL suite passed on MariaDB 11 and MySQL 8.4 in throwaway containers on 2026-12-11. No other branches or worktrees. The remote `origin` points at https://github.com/coderscantina/orderable-rust, nothing pushed yet, and every manifest carries `repository`. The Stripe and PayPal live sandbox tests passed on 2026-12-11.

Mike lets agents merge checked work into `main` without asking. Pushing, tagging and publishing still need his go.

## Uncommitted work

None.

## Reference material

Lives outside the repo in `~/Development/references/orderable-rust/`; see [docs/README.md](README.md#reference-directory). Laravel Rust source: `~/Development/sources/laravel-rust-framework`.

## Running

None.

## Waiting on Mike

- mPAY24 test credentials (`MPAY24_MERCHANT_ID`, `MPAY24_SOAP_PASSWORD`) for its live test; they also settle what mPAY24 returns after a partial capture ([decision 0011](decisions/0011-captured-void-and-failed-void-recheck.md)).
- Go to push `main` to `origin`.
- Approval to tag `v0.1.0` and publish the six crates in dependency order.

## Next

1. Finish the live runs ([milestone 13 evidence](evidence/m13-joint-publish-gate.md#open-before-publish)): PayPal through buyer approval and capture, Stripe through capture and refund, mPAY24 once credentials arrive.
2. Follow-ups: partial invoice cancellation before full payment (waits for the first consumer), PostgreSQL has no suite.
3. Rerun the gate, publish on Mike's go.
