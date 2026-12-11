# Orderable agent guide

`orderable` is a headless checkout workspace (MIT, crates.io): a pure core crate for exact order pricing, payment lifecycle state machines and checkout sessions, plus adapter crates for Stripe, PayPal, mPAY24 and Laravel Rust. It modernizes Mike's PHP library neon-orderable. Its first consumer is a tour ticketing platform moving to Laravel Rust.

## Start here

Read [docs/README.md](docs/README.md) and follow its reading order. The [technical briefing](docs/technical-briefing.md) owns scope and architecture, the [milestone index](docs/milestones/README.md) owns sequence and status, and the [development workflow](docs/development-workflow.md) owns how you take, change and hand back work. Read [docs/STATUS.md](docs/STATUS.md) before starting.

## Rules that apply to every task

- Work from an assigned milestone or brief. Before editing, state the files you own, the public API you add or change and the check that proves it.
- Stay inside your file ownership. Shared files (the root `Cargo.toml`, `crates/orderable/src/lib.rs`, `crates/orderable/src/error.rs`, `docs/milestones/README.md`) coordinate through the integrator.
- The workspace lives under `crates/` ([decision 0008](docs/decisions/0008-headless-checkout-workspace.md)). The `orderable` core stays pure: no I/O, no async, no database, HTTP, framework or payment provider code. Adapter crates (`orderable-provider`, `-stripe`, `-paypal`, `-mpay24`, `-laravel`) do the I/O and never build payment evidence from callback fields. Every crate has `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]`.
- Money is `i64` minor units with `i128` intermediate arithmetic. No floats anywhere, including `serde`.
- Every public item has a doc comment with a compiling example. Every new public item is a semver decision; write a decision record when a change adds public API, wire format or dependencies the contracts don't already describe.
- Scope changes, new dependencies and crates.io publishes go to Mike. Routine choices inside the contracts are yours.
- A subagent in its own worktree commits its checked task to its task branch. Everything else waits until Mike asks for a commit.
- Milestone 14's push of `main` to `origin` is pre-approved once its steps 1 to 4 are green. Tags and crates.io publishes still need Mike's go.
- Hand back with the [completion report](docs/development-workflow.md#completion-report).

## Checks

Run these before handing back. Parallel worktrees set their own `CARGO_TARGET_DIR`.

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --no-default-features -- -D warnings
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --no-default-features
cargo test --workspace --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
cargo tree -e normal --no-default-features -p orderable   # must list only orderable
```

## Writing

Plain words, sentence case headings, straight quotes, no em dashes. Gitmoji commits with a lowercase plain-language subject, for example `✨ split a discount across tax portions`.
