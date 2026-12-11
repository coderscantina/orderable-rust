# Status

Updated 2026-12-11. Read by agents at the start of a thread; rewrite it before handing back.

## Branches

`main` is the branch of record and holds milestones 01 to 05 plus the decisions Mike settled on 2026-12-11 ([decision 0007](decisions/0007-api-and-wire-details-settled-during-implementation.md), adopted with amendments). All checks pass on rustc 1.100 (267 tests with all features), and the 0.1.0 package lists 33 files. No other branches or worktrees. No remote yet; the repo will be public.

Mike lets agents merge checked work into `main` without asking. Pushing, tagging and publishing still need his go.

## Uncommitted work

Review fixes from 2026-12-11 on `main`, all checks green, waiting for Mike's go to commit: line errors (gross overflow, all-zero `SplitBases`) now report before discount errors, discount target lookups use key sets instead of nested scans, `add_within` refuses a negative stored running total, and `Authorized.claim` / `Paid.provider_tx_id` keys are required on deserialize.

## Reference material

Lives outside the repo in `~/Development/references/orderable-rust/` (manifest, research audit, source checkouts, and the V1 parity harness in `parity/` with 16 scenarios); see [docs/README.md](README.md#reference-directory). The manifest's V1 host is unreachable; the same pinned revision clones from the mirror the consumer's `composer.lock` names.

## Running

None.

## Waiting on Mike

- Four lifecycle contract hazards from the 2026-12-11 review need a decision (replayed `ConfirmApproval`, separate capture transaction ids, captured auth stuck under a `Cancellation` claim, no idempotency on `RecordRefund` / `ObligationSucceeded`).

- A git remote, so `repository` can go into `Cargo.toml`.
- Approval to tag `v0.1.0` and run `cargo publish`. Recommendation: publish once the remote exists; every gate check passes except MSRV 1.99, which can't run without a 1.99 toolchain.

## Next

1. Add `repository` to `Cargo.toml`, set the CHANGELOG date, rerun the [publish gate](milestones/05-docs-audit-and-publish-gate.md) checks and `cargo publish --dry-run`.
2. Verify MSRV 1.99 once a 1.99 toolchain is installed.
3. Tag and publish on Mike's go ([release process](development-workflow.md#release-process-for-cratesio)).
