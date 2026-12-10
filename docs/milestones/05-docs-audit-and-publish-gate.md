# Milestone 05: Docs audit and 0.1.0 publish gate

## Outcome

`orderable` v0.1.0 passes every quality, documentation, MSRV, packaging and first consumer integration check and is ready for Mike's approval to run `cargo publish` on crates.io.

## Dependencies and ownership

Requires [milestone 03](03-serde-quote-diff-and-refund-math.md) and [milestone 04](04-pure-lifecycle-state-machines.md). Foundation and release integrator owns `README.md`, `CHANGELOG.md`, `Cargo.toml` publish metadata, `src/lib.rs` crate-level docs, API surface audit and `docs/evidence/m05-publish-gate.md`.

Linked decisions: [0001](../decisions/0001-pure-pricing-and-lifecycle-core.md) through [0006](../decisions/0006-pure-lifecycle-state-machines.md).

## Work

1. Audit the entire public API surface (`cargo doc --no-deps --all-features`): confirm every public type, method and variant is minimal, well named, has a clear doc comment with a compiling example, and leaks no internal details or accidental `pub` fields.
2. Write root `README.md` with a concise overview, quickstart pricing example (split-base tax + capped discount + quote totals), `serde` snapshot + `diff()` example, `lifecycle::transition_attempt` example, MSRV and MIT license notice.
3. Write `CHANGELOG.md` for `0.1.0`.
4. Verify `Cargo.toml` metadata for crates.io (`name = "orderable"`, `version = "0.1.0"`, `edition = "2024"`, `rust-version = "1.99"`, `license = "MIT"`, `description`, `repository`, `documentation`, `keywords`, `categories`, `exclude` for internal planning docs and `sources/`).
5. Run the full verification matrix:
   - `cargo fmt --check`
   - `cargo clippy --all-targets --no-default-features -- -D warnings`
   - `cargo clippy --all-targets --all-features -- -D warnings`
   - `cargo test --no-default-features`
   - `cargo test --all-features`
   - `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features`
   - MSRV check with Rust `1.99` (if installed via rustup; note in evidence if unavailable)
   - `cargo package --list` and `cargo publish --dry-run`
6. Run an end-to-end integration test simulating the first consumer's checkout flow (split-base tour quote, per-seat partner discount with deductible cap, JSON snapshot round-trip, `diff` check, `Attempt` verified completion, partial refund allocation and `Cancellation` settlement).
7. Do NOT run `cargo publish` or push tags; hand back to Mike for final release approval.

## Acceptance criteria

- Zero warnings across `clippy` and `rustdoc` in both `--no-default-features` and `--all-features` modes.
- Zero runtime dependencies in `cargo tree -e normal --no-default-features`; only `serde` when `--features serde` is enabled.
- `cargo package --list` contains only crate source, tests, `README.md`, `CHANGELOG.md`, `LICENSE-MIT` and `Cargo.toml` (no internal kickoff docs or `sources/`).
- `cargo publish --dry-run` succeeds cleanly.
- End-to-end first consumer workflow test passes.

## Evidence and handoff

Write the completion report to `docs/evidence/m05-publish-gate.md`, including exact command outputs, toolchain versions, package file list and any unverified checks (such as MSRV if `1.99` is not installed locally). Mark the milestone complete and ask Mike whether to tag `v0.1.0` and publish to crates.io.
