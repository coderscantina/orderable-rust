# Milestone 01: Crate foundation and core types

## Outcome

The `orderable` crate builds cleanly on Rust Edition 2024 (MSRV 1.99) with zero required runtime dependencies, `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, exact `Currency`, `Money`, `Rate`, `Error` and `i128` rounding/allocation math, which unlocks parallel work on pricing and lifecycle.

## Dependencies and ownership

Requires none. Foundation and release integrator owns `Cargo.toml`, `LICENSE-MIT`, `src/lib.rs`, `src/error.rs`, `src/money.rs`, `src/rate.rs`, `src/math.rs`, and updates the `Checks` section of `AGENTS.md` once `Cargo.toml` exists.

Linked decisions: [0001](../decisions/0001-pure-pricing-and-lifecycle-core.md), [0002](../decisions/0002-exact-money-and-single-currency-quotes.md).

## Work

1. Create `Cargo.toml` for `orderable` v0.1.0: `edition = "2024"`, `rust-version = "1.99"`, `license = "MIT"`, optional `serde = { version = "1", features = ["derive"], optional = true }`, dev-dependencies `serde_json` and `proptest`, `[package.metadata.docs.rs] all-features = true`. Add `LICENSE-MIT`.
2. Set crate lints in `src/lib.rs`: `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]`.
3. Implement `src/error.rs`: `Error` enum covering currency, rate, arithmetic overflow, allocation, tax policy, line, discount, quote invariant and over-refund errors, with hand-written `Display` and `std::error::Error`.
4. Implement `src/money.rs`: `Currency { code: [u8; 3], exponent }` (exactly three ASCII uppercase letters, no canonicalization, `exponent <= 4`) and `Money { minor: i64, currency }`, both `Copy`, with checked `add`, `sub`, `mul_i64`, `is_zero`, `is_negative`, same-currency assertions, and optional `serde` support.
5. Implement `src/rate.rs`: `Rate` parsed from decimal strings (`Rate::parse`, `Rate::percent`) normalized without trailing zeros (`mantissa: u64` below `10^18`, `scale: u8` at most `18`), rejecting negatives, exponents, commas, whitespace, empty strings and out-of-range precision, with `Display` and optional `serde` string serialization.
6. Implement `src/math.rs`: internal `i128` checked `round_half_up(numerator, denominator)`, `apply_percent(base, rate)`, `extract_tax(base, rate)` and `allocate(total, weights)` with largest-remainder distribution and lexicographical smaller-key tie breaking.
7. Add unit tests and `proptest` suites for `Money`, `Currency`, `Rate`, `round_half_up` and `allocate`, plus compiling doc examples on every public item.
8. Update the `Checks` section in `AGENTS.md` with the live `cargo` commands from [development-workflow.md](../development-workflow.md#checks).

## Acceptance criteria

- `cargo fmt --check`, `cargo clippy --all-targets --no-default-features -- -D warnings`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --no-default-features`, `cargo test --all-features` and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` all pass.
- Default build (`--no-default-features`) has zero runtime crate dependencies in `cargo tree -e normal`.
- `Rate` accepts `"0.200"` -> `"0.2"`, `"9.25"` percent -> `"0.0925"`, and rejects `"1e3"`, `"-5"`, `"0,2"`, `""`, whitespace and a scale above `18`. `Currency::new("eur", 2)` and `Currency::new("EURO", 2)` return `Err(Error::InvalidCurrency)`.
- `proptest` verifies `allocate` sums to `total`, produces non-negative shares, and breaks ties by smaller key regardless of input order across at least 1,000 generated cases.
- Checked arithmetic returns `Err(Error::Overflow)` on `i64::MAX + 1` and `Err(Error::CurrencyMismatch)` on EUR + USD without panicking.

## Evidence and handoff

Write the completion report to `docs/evidence/m01-crate-foundation.md`. Unlocks [milestone 02](02-tax-policies-and-pricing-engine.md) and [milestone 04](04-pure-lifecycle-state-machines.md) in parallel.
