# Milestone 05 evidence: docs audit and 0.1.0 publish gate

Branch `task/m05-publish-gate`, 2026-12-10. Every check in the verification matrix passes on rustc 1.100. MSRV 1.99 is not verified because no 1.99 toolchain is installed. Nothing was published, pushed or tagged. The crate is ready for Mike's publish decision once the recommendations below are settled.

## Behavior and files

| Path | Change |
| --- | --- |
| `README.md` | New. Overview, pricing quickstart (split-base tax, capped partner discount, quote totals and per-tax-id totals), serde snapshot plus `diff()` example, `lifecycle::transition_attempt` example, feature flags, MSRV 1.99, MIT notice. Names no consumer, client or host. |
| `CHANGELOG.md` | New. `0.1.0 - Unreleased` in Keep a Changelog format. |
| `Cargo.toml` | Longer `description`, `documentation = "https://docs.rs/orderable"`, `readme = "README.md"`, an `include` list (`src/**`, `tests/**`, `README.md`, `CHANGELOG.md`, `LICENSE-MIT`, `Cargo.toml`). Keywords and `categories = ["finance"]` kept. No `repository` (no remote yet). No dependency changes. |
| `src/lib.rs` | Crate docs now cover money and rates, pricing, snapshots, `diff()`, `allocate_refund()`, the three lifecycle machines and the `serde` feature, with a second compiling pricing example. `ReadmeDoctests` runs the README code blocks under `#[cfg(all(doctest, feature = "serde"))]`. |
| `src/pricing.rs` | `Rounding` example now shows the per-unit and per-line difference instead of `assert_ne!` on the variants. |
| `src/tax.rs` | `TaxMethod` example now shows `Extract` against `Percent` on the same gross. |
| `src/lifecycle/cancellation.rs` | Module docs link `allocate_refund` instead of naming it in code font. |
| `tests/end_to_end.rs` | New. First consumer checkout flow, see below. |

### End-to-end test

`tests/end_to_end.rs` has three tests that always run and one behind `serde`:

- `split_base_tour_with_capped_partner_discount`: three adult seats at 120.00 split 20.00 untaxed, 50.00 at 20% and 50.00 at 10%, a 20% non-stacking partner discount with a 100.00 per-seat cap. Asserts 60.00 discount, 300.00 total, portion split and per-tax-id totals (checked by hand: 20.84 and 11.37).
- `frozen_quote_reverifies_against_a_requote`: the frozen quote equals and `diff`s empty against a re-quote; after a catalog price change `diff` reports `TotalChanged` and the line total, and no discount change because the cap holds.
- `tampered_snapshot_fails_to_load` (`serde`): an edited total fails deserialization.
- `paid_order_refunds_one_seat_and_settles_the_cancellation`: `Attempt` in `Immediate` mode rejects evidence with a wrong amount, currency or reference, completes on matching evidence and ignores a duplicate delivery; one seat refunds through `allocate_refund`, the refund `Operation` dispatches and succeeds, `RecordRefund` lands on the paid attempt, the `Cancellation` goes `Recorded -> Applied -> Settled`; the remaining two seats refund exactly the rest, a fourth seat is `OverRefund` and a refund past the captured amount is `OverSettlement`.

With `serde`, the flow freezes the quote through a JSON round trip (`schema_version` 1, string rates) before verifying and refunding against it.

## Public API changes

None. Doc comments and examples only. Two weak examples replaced (`Rounding`, `TaxMethod`), one intra-doc link added, four README doctests and one crate doc example added.

## API audit

Every public item has a doc comment with a compiling example; the three public lifecycle submodules carry their example in the module docs. `RUSTDOCFLAGS="-D warnings"` finds no broken intra-doc links. Output types (`Quote`, `QuoteLine`, `Portion`, `LineDiscount`, `TaxComponent`, `TaxSummary`, `RefundedLine`, `AllocationPlan`, `Money`, `Currency`, `Rate`) keep their fields private or `pub(crate)`, so no invariant leaks. The private `Transition` alias in `attempt.rs` is expanded by rustdoc and does not show up in the docs. Findings that would change API shape are listed under recommendations, not applied.

## Recommendations for Mike

Ordered by how expensive they get after 0.1.0.

1. **`Error` and `TransitionError` are not `#[non_exhaustive]`.** Adding any variant later is a breaking change. Recommend adding `#[non_exhaustive]` to both before publishing; callers match on a few variants and keep a wildcard. Keep them without `Copy` so variants can carry data later.
2. **Lifecycle enums are exhaustive** (`AttemptState`, `AttemptEvent`, `AttemptEffect`, `OperationEvent`, `OperationEffect`, `CancellationEvent`, `CancellationEffect`, `ProviderOutcome`, `OperationKind`, `ClaimKind`). Recommend keeping effects exhaustive on purpose, so a new effect fails the consumer's build instead of being silently ignored, and writing that down in decision 0006 as a semver rule: new effects or states mean a minor bump in 0.x.
3. **Amounts are `i64` on quote types and `Money` on refund types.** `Quote`, `QuoteLine`, `Portion`, `TaxComponent`, `TaxSummary`, `LineDiscount` and `QuoteChange` return minor units; `RefundedLine` and `AllocationPlan` return `Money`. Recommend picking one before 0.1.0. Returning `Money` from the refund side is the one that matters, since it feeds `RecordRefund` and `Cancellation` directly; making quote accessors return `Money` too would be the consistent choice, at the cost of a wire-irrelevant but source-breaking change.
4. **`AllocationPlan::tax_totals()` returns `&[(String, Money)]`.** A tuple cannot grow a label or rate later without breaking. Recommend a small named type (for example `RefundedTax { id, amount }` with accessors) before 0.1.0.
5. **Pub-field input structs** (`Line`, `Discount`, `TaxRule`, `SplitPortion`, `RefundLine`, `ExpectedPayment`, `VerifiedEvidence`, `AttemptClaim`): adding a field is breaking. Struct literals are the intended API, so recommend accepting this for 0.x rather than adding `#[non_exhaustive]` and constructors.
6. **`VerifiedEvidence` can be built by anyone.** The name promises verification the type cannot enforce; the doc says the consumer builds it only after authenticating. Acceptable, but worth a sentence in the lifecycle contract.
7. **`QuoteChange::LineChanged::path` is a string** (`"portion.standard.tax.vat_20"`). It is part of the serde wire format, so its grammar is a semver promise. Recommend documenting the grammar in the pricing contract (the other agent's area) rather than switching to an enum now.
8. **Two paths for every lifecycle item** (`lifecycle::AttemptState` and `lifecycle::attempt::AttemptState`). Recommend making `attempt`, `operation` and `cancellation` private and moving their module examples to the items, so docs.rs shows one canonical path. Removing a public module later is breaking, so decide before publishing.
9. **`Money::add` and `Money::sub` shadow operator trait method names** (clippy `should_implement_trait` is suppressed). `checked_add`, `checked_sub` and `checked_mul` would match std naming and sit next to `mul_i64` better. Rename only before 0.1.0.
10. **No `FromStr` for `Rate`.** `"0.2".parse::<Rate>()` would be natural. Additive, can wait.
11. **No serde for pricing inputs or refund types** (`Line`, `Discount`, `TaxPolicy`, `TaxRule`, `SplitPortion`, `DiscountKind`, `DiscountTarget`, `RefundLine`, `RefundedLine`, `AllocationPlan`). Additive, can wait until a consumer needs to store them.
12. **`repository` is missing from `Cargo.toml`** because there is no git remote yet. Add it once the public repository exists; crates.io shows no source link without it.
13. **Partial refunds can return a cent more than the seat price.** In the end-to-end test one of three 100.00 seats refunds 100.01 and the other two 199.99, because each frozen portion net and tax rounds half up independently. That is the contract (totals reconcile exactly once the line is fully refunded), but the first consumer should know before showing per-seat refund amounts to customers.

## Checks run

Toolchain: rustc 1.100.0 (0ef1bc386 2026-11-09), cargo 1.100.0 (3acc79c0c 2026-11-05). `CARGO_TARGET_DIR=/home/badmike/Development/libraries/orderable-rust-wt/targets/m05`.

| Command | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| `cargo clippy --all-targets --no-default-features -- -D warnings` | pass, no warnings |
| `cargo clippy --all-targets --all-features -- -D warnings` | pass, no warnings |
| `cargo test --no-default-features` | pass: 25 unit, 95 integration, 120 doc tests (README doctests compiled out) |
| `cargo test --all-features` | pass: 27 unit, 109 integration, 123 doc tests (including the 3 README blocks) |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` | pass |
| `cargo tree -e normal --no-default-features` | `orderable v0.1.0` only, zero runtime dependencies |
| `cargo tree -e normal --features serde` | `serde v1.0.230` (with `serde_core`, `serde_derive` and its proc-macro deps) only |
| `cargo package --list` | pass, 33 files, see below |
| `cargo publish --dry-run` | pass: packaged 33 files, 331.8 KiB (67.6 KiB compressed), verify build succeeded, upload aborted by dry run; no other warnings |

### Package file list

```text
.cargo_vcs_info.json
CHANGELOG.md
Cargo.lock
Cargo.toml
Cargo.toml.orig
LICENSE-MIT
README.md
src/error.rs
src/lib.rs
src/lifecycle/attempt.rs
src/lifecycle/cancellation.rs
src/lifecycle/mod.rs
src/lifecycle/operation.rs
src/math.rs
src/money.rs
src/pricing.rs
src/quote/diff.rs
src/quote/refund.rs
src/quote.rs
src/rate.rs
src/tax.rs
tests/end_to_end.rs
tests/lifecycle_attempt.rs
tests/lifecycle_cancellation.rs
tests/lifecycle_operation.rs
tests/lifecycle_props.proptest-regressions
tests/lifecycle_props.rs
tests/parity.rs
tests/pricing_fixtures.rs
tests/pricing_props.rs
tests/quote_diff.rs
tests/refund_allocation.rs
tests/serde_quote.rs
```

No `docs/`, `AGENTS.md` or `CLAUDE.md`. `.cargo_vcs_info.json`, `Cargo.toml.orig` and `Cargo.lock` are added by cargo itself and cannot be excluded; consumers ignore the lock file. The proptest regression file is a test input and stays.

### MSRV 1.99: not verified

Only rustc 1.100 is installed, and installing toolchains was out of scope. Indirect evidence, the newest language features and std APIs the crate uses with their stabilization versions:

| Feature | Where | Stable since |
| --- | --- | --- |
| `if let` chains (Edition 2024) | `src/lifecycle/attempt.rs` (`transition_attempt`), `tests/lifecycle_props.rs` | 1.88 |
| `u128::is_multiple_of` | `src/rate.rs` | 1.87 |
| Edition 2024 | crate | 1.85 |
| `Option::is_none_or` | `src/lifecycle/attempt.rs` | 1.82 |
| `#[expect]` lint attribute | `src/money.rs` | 1.81 |
| `Option::is_some_and` | `src/rate.rs` | 1.70 |

Nothing newer than 1.88 was found, so 1.99 should build the library. Dev-dependencies (`proptest 1.12`, `serde_json 1.0.157`) were not checked against 1.99.

## Remaining work and follow-ups

- Run the matrix once on a 1.99 toolchain before publishing.
- Settle recommendations 1 to 4, 8 and 9 before publishing; each is breaking afterwards.
- Add `repository` once the remote exists, then commit and re-run `cargo publish --dry-run`.
- Set the `CHANGELOG.md` release date when tagging.
- `docs/milestones/README.md` and `docs/STATUS.md` were outside this task's files; the integrator should mark milestone 05 there.
- Then ask Mike whether to tag `v0.1.0` and run `cargo publish`.
