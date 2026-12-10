# Development workflow

Owns how work is taken, changed, verified and handed back for `orderable`.

## Begin an assignment

1. Read [docs/STATUS.md](STATUS.md), the assigned milestone under [docs/milestones/](milestones/README.md), its prerequisite milestones, the relevant contract ([pricing](contracts/pricing.md) or [lifecycle](contracts/lifecycle.md)) and linked decision records.
2. Before editing any file, state:
   - the files you own,
   - the public API you add or change,
   - the test and check commands that prove it.
3. Keep each task to one usable behavior small enough to review in one pass. Write subagent briefs as if the subagent knows nothing of earlier conversations.

## Roles and module ownership

Roles describe responsibilities, not people. One agent may play several roles sequentially; parallel agents must stay inside their assigned ownership.

| Role | Owned paths | Interface and test surface |
| --- | --- | --- |
| Foundation and release integrator | `Cargo.toml`, `src/lib.rs`, `src/error.rs`, `src/money.rs`, `src/rate.rs`, `src/math.rs`, `README.md`, `CHANGELOG.md`, `LICENSE-MIT` | Crate manifest, root re-exports, `Error`, `Currency`, `Money`, `Rate`, exact arithmetic, docs.rs and crates.io publish checks. |
| Pricing engineer | `src/tax.rs`, `src/pricing.rs`, `src/quote.rs`, `tests/pricing*.rs`, `tests/parity.rs`, `tests/serde_quote.rs`, `tests/refund_allocation.rs` | `TaxPolicy`, `quote()`, `Quote`, `diff()`, `allocate_refund()`, optional `serde` wire format, V1/V2 fixtures, first consumer parity tests, pricing `proptest` suites. |
| Lifecycle engineer | `src/lifecycle/**`, `tests/lifecycle*.rs` | `Attempt`, `Operation`, `Cancellation`, `TransitionError`, effects, `VerifiedEvidence`, transition and safety `proptest` suites. |

## Shared changes

`Cargo.toml`, `src/lib.rs`, `src/error.rs` and `docs/milestones/README.md` are shared files.

- When two parallel workstreams need changes to `src/lib.rs` or `Cargo.toml`, each subagent edits only its owned module and notes the needed re-export or feature wiring in its completion report, or the integrator merges both task branches and wires `src/lib.rs` on the integration branch.
- Never add a runtime dependency or relax `#![forbid(unsafe_code)]` / `#![deny(missing_docs)]` without Mike's approval.

## Parallel work

- Each implementing subagent editing code in parallel gets its own git worktree, task branch and isolated `CARGO_TARGET_DIR` (never share one `target/` across concurrent branches). Check free disk before starting parallel builds and clean up subagent target directories at closeout.
- A subagent in its own worktree commits its checked task to its task branch. Everything on `main` or an integration branch waits until Mike asks to commit or merge.
- Close out every parallel run by merging task branches into one integration branch, removing worktrees and merged task branches, and running the full check suite before asking Mike to merge.

## Decisions

- Write a decision record in [docs/decisions/](decisions/0001-pure-pricing-and-lifecycle-core.md) when a change adds public API, wire format or dependencies the contracts don't already describe.
- Routine internal implementation choices inside the contracts are yours.
- Scope changes, new dependencies and crates.io publishes always go to Mike.

## Testing strategy

Tests are focused, deterministic and fast (no I/O, no network, no wall-clock sleeps). Five test layers prove the crate:

1. **Unit tests**: edge cases on `Currency`, `Money`, `Rate`, `round_half_up`, `allocate`, each `TaxPolicy`, discount caps, quote invariants, `diff()`, `allocate_refund()` and every row of the lifecycle transition tables.
2. **V1/V2 fixture table**: data-driven tests covering every row in [contracts/pricing.md](contracts/pricing.md#test-vectors) (including Brazil, Georgia seeded, Georgia V1 legacy, split bases, stacking, deterministic ties and uneven per-unit splits).
3. **First consumer parity fixtures**: tour pricing scenarios covering every rule in [first consumer parity rules](contracts/pricing.md#first-consumer-parity-rules). Expected values come from running the pinned V1 code (`v0.9.16` plus the consumer's shop at its pinned revision, both pinned in the [reference directory](README.md#reference-directory)) under PHP on the fixture inputs, outside the repo. Only inputs and outputs are committed, never source code or customer data. Rows where the contract deliberately differs from V1 are marked as intended differences.
4. **Property tests (`proptest`)**:
   - Allocation sum equals total, shares are non-negative, key tie-breaking is permutation-invariant.
   - `Quote` invariants hold across arbitrary lines, quantities, tax policies and discounts (reconciles to the exact minor unit, no panics, no negative net).
   - `serde` JSON round-trip preserves `Quote` equality and rejects tampered totals/portions.
   - Repeated partial refunds summing to full quantity never over-refund gross, net or any `tax_id`.
   - Lifecycle safety properties: invalid evidence never transitions `Attempt`, `Unknown` never becomes `Failed` without `VerifiedOutcome` or `VerifiedCancel`, duplicate deliveries of one `provider_tx_id` never finalize twice, `Sending`/`Unknown` `Operation` never re-dispatches, late payment on `Failed`/`Cancelled` always emits compensation.
5. **Doc tests**: every public item has a doc comment with a compiling example verified by `cargo test --doc --all-features`.

## Checks

Once milestone 01 scaffolds `Cargo.toml`, run these checks on the workspace before closing a task:

```bash
cargo fmt --check
cargo clippy --all-targets --no-default-features -- -D warnings
cargo clippy --all-targets --all-features -- -D warnings
cargo test --no-default-features
cargo test --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
```

## Release process for crates.io

Handled by [milestone 05](milestones/05-docs-audit-and-publish-gate.md) and future release tasks:

1. Verify every check above passes on MSRV (`rustc 1.99`) and current stable.
2. Confirm `Cargo.toml` metadata (`name = "orderable"`, `version`, `edition = "2024"`, `rust-version = "1.99"`, `license = "MIT"`, `description`, `repository`, `documentation`, `keywords`, `categories`, `[package.metadata.docs.rs] all-features = true`).
3. Confirm `README.md`, `CHANGELOG.md` and `LICENSE-MIT` are up to date and included in the package.
4. Run `cargo publish --dry-run` and inspect the packaged file list (`cargo package --list`) so internal docs or fixtures do not bloat the tarball unnecessarily.
5. Stop and hand back to Mike for approval before running `cargo publish` or pushing git tags.

## Completion report

Every milestone or task hands back with:

1. **Behavior and files**: what changed and every path touched.
2. **Public API changes**: every new or changed public item and doc test.
3. **Checks run**: exact commands, toolchain versions and pass/fail results, plus anything not verified and why.
4. **Evidence**: when closing a milestone, save this report as `docs/evidence/mNN-<slug>.md`. It is the evidence; there is no separate evidence file.
5. **Remaining work or follow-ups**: open issues or gaps added to [docs/milestones/README.md](milestones/README.md).
