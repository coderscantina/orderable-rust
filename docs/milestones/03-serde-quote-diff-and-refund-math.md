# Milestone 03: Serde snapshots, quote diff and refund allocation

## Outcome

Consumers can freeze a `Quote` as schema-versioned float-free JSON (with invariant validation on deserialize), compare two quotes with structured path diffs for checkout conflict handling, and allocate full or partial refunds and partial captures against a frozen quote without over-returning tax or paid totals.

## Dependencies and ownership

Requires [milestone 02](02-tax-policies-and-pricing-engine.md). Pricing engineer owns the `serde` wire format, `diff()` and `allocate_refund()` in `src/quote.rs`, plus `tests/serde_quote.rs`, `tests/quote_diff.rs` and `tests/refund_allocation.rs`.

Linked decisions: [0005](../decisions/0005-quote-snapshot-and-diff-verification.md), [0006](../decisions/0006-pure-lifecycle-state-machines.md).

## Work

1. Implement `feature = "serde"` serialization and deserialization for `Quote`, `QuoteLine`, `Portion`, `LineDiscount`, `TaxComponent`, `TaxSummary`, `TaxPolicyKind`, `Rounding`, `TaxMethod` and `QuoteChange` following [contracts/pricing.md](../contracts/pricing.md#serde-wire-format) (`schema_version = 1`, integer minor units, normalized string rates, no floats).
2. Implement custom `Deserialize` validation on `Quote` so unknown `schema_version`, mismatched line/portion/quote sums, negative net, conflicting tax ids or mixed currencies fail deserialization with a clear error.
3. Implement `diff(previous: &Quote, current: &Quote) -> Vec<QuoteChange>` with deterministic path ordering covering currency, rounding, total, added/removed lines, line quantity/total, discounts, portion charged gross/discount and tax component amounts.
4. Implement `RefundLine`, `RefundedLine`, `AllocationPlan` and `allocate_refund` as specified in [contracts/pricing.md](../contracts/pricing.md#refund-and-partial-capture-allocation).
5. Add unit tests, golden JSON snapshot tests (starting from the contract's example), tampered-JSON rejection tests and `proptest` suites covering `serde` round-trips, `diff` properties, and arbitrary multi-step partial refund sequences.
6. Add compiling doc examples on every new public item.

## Acceptance criteria

- `Quote` JSON contains `schema_version: 1`, integer minor units, string rates and zero JSON floats; round-trip `serde_json` preserves `Quote` equality.
- Tampered JSON (altered `total`, mismatched portion sum, negative `net`, unknown `schema_version`) fails to deserialize.
- `diff(&a, &a)` is empty; for two valid quotes, every reported change is a path whose values differ, a differing currency, rounding or total is reported as `CurrencyChanged`, `RoundingChanged` or `TotalChanged`, every differing listed path on a line present in both quotes is reported as `LineChanged`, and lines present on one side only are reported as `LineAdded` or `LineRemoved`.
- `proptest` proves that any sequence of valid partial refunds exhausting a quote sums to exact `quote.total`, `quote.net` and per-tax-id `amount` with zero cent drift, that no step refunds a negative amount, and that any attempt to exceed remaining quantity is rejected.
- All workspace checks (`--no-default-features`, `--all-features`, `fmt`, `clippy`, `doc`) pass.

## Evidence and handoff

Write the completion report to `docs/evidence/m03-serde-diff-refund-math.md`. Consumed by [milestone 05](05-docs-audit-and-publish-gate.md).
