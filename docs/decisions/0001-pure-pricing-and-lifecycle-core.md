# 0001: Pure pricing and lifecycle core on Rust Edition 2024

Status: Adopted by Mike on 2026-12-10

## Problem

`neon-orderable-next` V2 grew into a headless Laravel 13 checkout and payments monorepo with 70 contract interfaces, 13 MySQL migrations, lock orders and HTTP routes before a single payment provider ran. Moving to Rust gives us a chance to build a crate that works for the first consumer's Laravel Rust platform and any other Rust application on crates.io without repeating that coupling.

## Constraints

- Published MIT on crates.io under the name `orderable` (confirmed available on 2026-12-10).
- The first consumer, a tour ticketing platform, runs on Laravel Rust v0.2.0, which requires Rust 1.99.
- The crate must stay pure: no I/O, no async, no database, no HTTP, no framework and no payment provider SDKs.
- Keep the public API small and dependency count minimal for semver safety.

## Choice

- Publish a single library crate named `orderable` (MIT), targeting Rust Edition 2024 with MSRV `1.99`.
- Zero required runtime dependencies (`std` only, `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`).
- Optional `serde` Cargo feature, disabled by default.
- Include two decoupled pure domains: pricing/quotes (re-exported at crate root) and pure lifecycle state machines (`orderable::lifecycle`).
- Keep carts, seat holds, capacity locking, gift cards, persistence, HTTP, provider SDKs and webhook verification in consumer applications.

## Rejected alternatives

- **Pricing-only crate with no lifecycle module**: rejected because Mike wants V2's verified payment transition rules (`Attempt`, `Operation`, `Cancellation`) reusable as pure Rust logic across consumers rather than re-invented per app.
- **MSRV 1.85**: rejected in favor of `1.99` to match Laravel Rust v0.2.0 directly and avoid maintaining a wider compatibility floor than our active consumers need.
- **`serde` enabled by default**: rejected so default builds have zero runtime dependencies; consumers that serialize quotes opt in with `features = ["serde"]`.
- **Using `rust_decimal` or `thiserror`**: rejected because `i128` exact math covers every pricing formula without a decimal crate, and two small hand-written `Display + std::error::Error` enums need no proc-macro dependency.

## Consequences

- Every crate feature compiles fast and runs deterministically in memory without mocks, databases or async runtimes.
- Consumers using Rust older than 1.99 cannot build `orderable` v0.1.
- Adding any runtime dependency in the future requires Mike's approval.

## Affected contracts

- [Technical briefing](../technical-briefing.md)
- [Pricing contract](../contracts/pricing.md)
- [Lifecycle contract](../contracts/lifecycle.md)
