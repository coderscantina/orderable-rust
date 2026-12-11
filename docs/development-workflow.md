# Development workflow

Owns how work is taken, changed, verified and handed back for the `orderable` workspace.

## Begin an assignment

1. Read [docs/STATUS.md](STATUS.md), the assigned milestone under [docs/milestones/](milestones/README.md), its prerequisite milestones, the relevant contract under [docs/contracts/](contracts/) and linked decision records.
2. Before editing any file, state:
   - the files you own,
   - the public API you add or change,
   - the test and check commands that prove it.
3. Keep each task to one usable behavior small enough to review in one pass. Write subagent briefs as if the subagent knows nothing of earlier conversations.

## Roles and module ownership

Roles describe responsibilities, not people. One agent may play several roles sequentially; parallel agents must stay inside their assigned ownership.

| Role | Owned paths | Interface and test surface |
| --- | --- | --- |
| Release integrator | the root `Cargo.toml`, `Cargo.lock`, `.github/workflows/`, every `CHANGELOG.md`, `README.md`, `LICENSE-MIT`, `docs/STATUS.md` | Workspace manifest, CI and releases, docs.rs and crates.io publish checks. |
| Core engineer | `crates/orderable/**` | Money, pricing, quotes, lifecycle and session machines, their fixtures and `proptest` suites. A milestone may split it further, for example pricing (`src/tax.rs`, `src/pricing.rs`, `src/quote*`) against lifecycle (`src/lifecycle/**`, `src/session/**`). |
| Provider engineer | `crates/orderable-provider/**` and one of `crates/orderable-stripe/**`, `crates/orderable-paypal/**`, `crates/orderable-mpay24/**` | The provider trait and one adapter, its recorded fixtures and live or sandbox tests. |
| Laravel engineer | `crates/orderable-laravel/**` | `Checkout`, migrations, routes, jobs and the SQLite and MySQL suites. |

## Shared changes

The root `Cargo.toml`, `crates/orderable/src/lib.rs`, `crates/orderable/src/error.rs` and `docs/milestones/README.md` are shared files.

- When two parallel workstreams need changes to a shared file, each subagent edits only its owned module and notes the needed re-export or feature wiring in its completion report, or the integrator merges both task branches and wires it on the integration branch.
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

Tests are focused, deterministic and fast: no network and no wall-clock sleeps. Only `orderable-laravel` touches a database (SQLite always, MySQL when `DATABASE_URL` is set), and provider tests replay recorded fixtures; live and sandbox tests are `#[ignore]` and need credentials. Five test layers prove the core crate:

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

Run these before closing a task, as in [AGENTS.md](../AGENTS.md#checks). CI runs them on every push and pull request, plus MSRV 1.99, the MySQL suite on MySQL 8.4 and MariaDB 11, and `cargo-semver-checks` against the last crates.io release.

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --no-default-features -- -D warnings
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --no-default-features
cargo test --workspace --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
cargo tree -e normal --no-default-features -p orderable   # must list only orderable
```

## Release process for crates.io

Releases publish from GitHub Actions through crates.io trusted publishing ([`.github/workflows/release.yml`](../.github/workflows/release.yml)); no crates.io token is stored.

1. Mike approves the release. Bump the version of each crate that changes and date its `CHANGELOG.md` entry. An adapter needs its own release to use a new breaking version of `orderable` or `orderable-provider`.
2. Check that `cargo publish -p <crate> --dry-run` passes (`--features sqlite` for `orderable-laravel`), commit, push `main` and wait for CI.
3. Tag the released commit, which must be on `main`: `<crate>-v<version>` (`orderable-laravel-v0.1.1`) for one crate, or `v<version>` when all six release at the same version. Push the tag. Several crate tags go out one at a time in dependency order: `orderable`, `orderable-provider`, then the adapters.
4. The workflow reruns CI, checks the tag against the manifests and waits in the `release` environment for Mike's approval, then publishes.

## Completion report

Every milestone or task hands back with:

1. **Behavior and files**: what changed and every path touched.
2. **Public API changes**: every new or changed public item and doc test.
3. **Checks run**: exact commands, toolchain versions and pass/fail results, plus anything not verified and why.
4. **Evidence**: when closing a milestone, save this report as `docs/evidence/mNN-<slug>.md`. It is the evidence; there is no separate evidence file.
5. **Remaining work or follow-ups**: open issues or gaps added to [docs/milestones/README.md](milestones/README.md).
