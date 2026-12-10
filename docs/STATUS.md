# Status

Updated 2026-12-10. Read by agents at the start of a thread; rewrite it before handing back.

## Branches

- `main`: branch of record, still at the kickoff doc set. No remote yet; the repo will be public.
- `milestone/01-05`: milestones 01 to 05 implemented and merged, plus first consumer parity tests, the contract sync with [decision 0007](decisions/0007-api-and-wire-details-settled-during-implementation.md) (Proposed) and a refund history fix. All six checks pass on rustc 1.100 (259 tests with all features), `cargo publish --dry-run` is clean. Waiting on Mike to merge into `main`.

No worktrees, no task branches.

## Uncommitted work

None.

## Reference material

Lives outside the repo in `~/Development/references/orderable-rust/` (manifest, research audit, source checkouts, and the V1 parity harness in `parity/`); see [docs/README.md](README.md#reference-directory). The manifest's V1 host is unreachable; the same pinned revision clones from the mirror the consumer's `composer.lock` names.

## Running

None.

## Waiting on Mike

- Merge `milestone/01-05` into `main`. Recommendation: merge, then settle the decisions below on `main`.
- Five open decisions in the [milestone index](milestones/README.md#open-decisions) (items 4 to 8): adopt 0007, `#[non_exhaustive]` on the error enums, two one-cent parity rows, four pre-0.1.0 API shape changes, per-seat refund rounding. Each is breaking after publishing, so settle them before 0.1.0.
- Publish approval for `orderable` 0.1.0 and the `v0.1.0` tag, after the decisions above and once a git remote exists for `repository`.

## Next

1. Apply whichever of the open decisions Mike adopts, as one task per decision (contracts first, then code), and rerun the [publish gate](milestones/05-docs-audit-and-publish-gate.md) checks.
2. Verify MSRV 1.99 once a 1.99 toolchain is available.
3. Tag and publish on Mike's go ([release process](development-workflow.md#release-process-for-cratesio)).
