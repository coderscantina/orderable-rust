# Milestone 01 evidence: crate foundation and core types

Branch `task/m01-foundation`, based on `96aa611`. Completed 2026-12-10.

## Behavior and files

The `orderable` crate now builds on Edition 2024 with MSRV 1.99, zero required runtime dependencies, `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]`. It provides exact `Currency`, `Money`, `Rate` and `Error` types plus crate-internal `i128` rounding and allocation math for the pricing engine.

| Path | Change |
| --- | --- |
| `Cargo.toml`, `Cargo.lock` | `orderable` 0.1.0, optional `serde` 1 with `derive` behind the `serde` feature, dev-dependencies `proptest` 1.12 and `serde_json` 1.0.157, docs.rs `all-features` |
| `LICENSE-MIT` | MIT license, copyright 2026 Michael Wallner |
| `src/lib.rs` | Crate docs, lints, private modules and root re-exports of `Error`, `Currency`, `Money`, `Rate` |
| `src/error.rs` | `Error` with hand-written `Display` and `std::error::Error` |
| `src/money.rs` | `Currency`, `Money`, optional serde, unit and property tests |
| `src/rate.rs` | `Rate` parser, normalization, ordering, `Display`, optional string serde, unit and property tests |
| `src/math.rs` | `round_half_up`, `to_i64`, `apply_percent`, `extract_tax`, `allocate`, unit and property tests |
| `AGENTS.md` | Checks section lists the live commands |

No `tax`, `pricing`, `quote` or `lifecycle` modules are declared; the integrator wires them.

## Public API changes

All public items are new and each has a compiling doc example.

- `Error` (`Debug`, `Clone`, `PartialEq`, `Eq`, `Display`, `std::error::Error`, not `#[non_exhaustive]`), unit variants: `CurrencyMismatch`, `InvalidCurrency`, `InvalidRate`, `Overflow`, `InvalidAllocation`, `InvalidTaxPolicy`, `ConflictingTaxRule`, `InvalidLine`, `DuplicateLineKey`, `InvalidQuantity`, `NegativeAmount`, `InvalidDiscount`, `DuplicateDiscountKey`, `QuoteInvariant`, `InvalidRefund`, `OverRefund`.
- `Currency` (`Copy`, `Eq`, `Hash`, `Debug` showing the code as text, `Display` as the code): `new(code: &str, exponent: u8) -> Result<Currency, Error>`, `code(&self) -> &str`, `exponent(&self) -> u8`.
- `Money` (`Copy`, `Eq`, `Hash`, no `PartialOrd`): `const new(minor: i64, currency: Currency) -> Money`, `const minor(&self) -> i64`, `const currency(&self) -> Currency`, `add(self, Money) -> Result<Money, Error>`, `sub(self, Money) -> Result<Money, Error>`, `mul_i64(self, i64) -> Result<Money, Error>`, `try_cmp(self, Money) -> Result<Ordering, Error>`, `require_currency(self, Currency) -> Result<Money, Error>`, `const is_zero(&self) -> bool`, `const is_negative(&self) -> bool`.
- `Rate` (`Copy`, `Eq`, `Hash`, `Ord` by value, `Display` as normalized decimal): `parse(&str) -> Result<Rate, Error>`, `percent(&str) -> Result<Rate, Error>`, `is_zero(&self) -> bool`. `mantissa()` and `scale()` are `pub(crate)`.
- With `feature = "serde"`: `Currency` as `{"code":"EUR","exponent":2}` validated through `Currency::new`, `Money` as `{"minor":1250,"currency":{...}}`, `Rate` as a normalized decimal string parsed through `Rate::parse`. Unknown fields are rejected on `Currency` and `Money`.

Additions beyond the contract text: `Money::try_cmp` (the contract's "cmp helpers"), `Money::require_currency` (the brief's "same-currency assertions"), `Rate::is_zero`, `Ord for Rate`, `Display for Currency`, `Hash` derives, the variants `InvalidLine`, `InvalidDiscount` and `DuplicateDiscountKey`, and the standalone `Money` field names `minor` and `currency`.

## Checks run

Toolchain: rustc 1.100.0 (0ef1bc386 2026-11-09), cargo 1.100.0. Run with an isolated `CARGO_TARGET_DIR`.

| Command | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| `cargo clippy --all-targets --no-default-features -- -D warnings` | pass |
| `cargo clippy --all-targets --all-features -- -D warnings` | pass |
| `cargo test --no-default-features` | pass, 20 unit and property tests, 21 doc tests |
| `cargo test --all-features` | pass, 22 unit and property tests, 21 doc tests |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` | pass |
| `cargo tree -e normal --no-default-features` | only `orderable` |

Acceptance criteria covered by tests:

- `Rate`: `"0.200"` to `"0.2"`, percent `"9.25"` to `"0.0925"`, rejects `"1e3"`, `"-5"`, `"0,2"`, `""`, whitespace and scale above 18 (`rate.rs` unit tests and doc tests).
- `Currency::new("eur", 2)` and `Currency::new("EURO", 2)` return `Err(Error::InvalidCurrency)`.
- `i64::MAX + 1` returns `Err(Error::Overflow)` and EUR + USD returns `Err(Error::CurrencyMismatch)`.
- `proptest` with 1,000 cases per property: `allocate` sums to `total`, shares are non-negative, results are identical under input permutation and ties go to the smaller key. Further properties cover `round_half_up` error bounds and symmetry, `Money` addition against `i128`, `Currency` validation and `Rate` round-trips and normalization.
- Contract vectors for tax math: 20% extract on 10000 is 1667, 9.25% on 10000 is 925, 10% extract then 25% on the rest is 909 and 2273, 10% extract on 6000 is 545, 20% extract on 3 and 9 is 1 and 2.

Not verified: the checks ran on rustc 1.100 only. No 1.99 toolchain is installed, so MSRV is not proven. The code uses no API newer than 1.87 (`is_multiple_of`) that I know of; milestone 05 runs the MSRV check.

## Remaining work and follow-ups

- `src/math.rs` carries `#![allow(dead_code)]` until the pricing engine calls the helpers. Remove it on integration once milestone 02 lands.
- The additions listed under public API changes are not yet in the pricing contract. A short decision record or contract update should cover them, in particular the standalone `Money` serde field names.
- `Error` is not `#[non_exhaustive]` because the briefing does not ask for it, so adding a variant after 0.1 is a breaking change. Worth deciding before the publish gate.
- `Cargo.toml` has no `repository`, `documentation` or `readme` yet; milestone 05 owns release metadata.
