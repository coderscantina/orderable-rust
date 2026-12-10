# Status

Updated 2026-12-10. Read by agents at the start of a thread; rewrite it before handing back.

## Branches

`main` is the branch of record and holds the kickoff doc set as its first commit. No other branches or worktrees exist. No remote yet; the repo will be public.

## Uncommitted work

None.

## Reference material

Lives outside the repo in `~/Development/references/orderable-rust/` (manifest, research audit, source checkouts); see [docs/README.md](README.md#reference-directory). `sources/` and `docs/research/` stay gitignored as a guard.

## Running

None.

## Waiting on Mike

- No open decisions. The kickoff review (council of Claude Opus 5.5 and Gemini 4 Neon) and the public-repo, voucher and refund questions were settled on 2026-12-10 (see [docs/milestones/README.md](milestones/README.md#open-decisions)).
- Development moves to the `k2` machine. The project there sits at `~/Development/libraries/orderable-rust` with the reference directory next to it.

## Next

1. Start [milestone 01](milestones/01-crate-foundation-and-core-types.md): scaffold `Cargo.toml` and core types (`Currency`, `Money`, `Rate`, `Error`, exact math).
2. Once milestone 01 lands, run [milestone 02](milestones/02-tax-policies-and-pricing-engine.md) and [milestone 04](milestones/04-pure-lifecycle-state-machines.md) in parallel.
