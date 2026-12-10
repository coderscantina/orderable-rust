# 0003: Closed tax policy enum and explicit tax component identity

Status: Adopted by Mike on 2026-12-10

## Problem

In V1, the first consumer had to subclass `Tax` and redefine `MODE_INITIAL` to mean gross-portion extraction. V1 also fell back to using the percentage as `Tax::getId()`, silently merging two distinct taxes that shared a rate. V2 solved both with four tax policies and explicit component IDs, but modeled `TaxPolicy` as a PHP interface where three of four implementations paid for a dummy `split()` method.

## Constraints

- The first consumer needs split-base VAT extraction (up to three tax shares plus an untaxed remainder inside one gross price) and accurate per-tax-id totals for invoices and accounting exports.
- Quotes must serialize cleanly without dynamic trait objects.
- Public crate users outside Austria/EU should be able to model non-VAT stacked or sequential taxes.

## Choice

- Model `TaxPolicy` as a closed Rust enum with all four proven V2 policies: `Inclusive(TaxRule)`, `OriginalBase(Vec<TaxRule>)`, `OrderedRemaining(Vec<TaxRule>)`, and `SplitBases { untaxed, portions }`.
- Require an explicit non-empty `id: String` on every `TaxRule` and `TaxComponent`. `quote()` and `Quote` deserialization return `Err(Error::ConflictingTaxRule)` if the same `id` appears with a different rate or method, so `Quote::tax_totals()` is infallible and groups strictly by `id` (never by rate).
- Keep `label` purely descriptive; labels never participate in arithmetic or grouping.

## Rejected alternatives

- **Only `Inclusive` and `SplitBases` in v0.1**: rejected because `OriginalBase` (Brazil) and `OrderedRemaining` (Georgia) add roughly 30 lines of code, already have exact test vectors from V2, and make the crates.io crate cover real non-EU tax models from day one.
- **Open `TaxPolicy` trait**: rejected because trait objects complicate serialization, leak internal portion invariants, and encourage consumer overrides that break quote reproducibility (as the first consumer's V1 tax subclass did).

## Consequences

- Exhaustive `match` works cleanly across all four policies, and quotes serialize without dynamic dispatch.
- Adding a fifth country-specific tax model later is a deliberate minor/major enum addition when a named consumer needs it.
- V1's merge-by-percent bug is impossible by construction.

## Affected contracts

- [Technical briefing](../technical-briefing.md)
- [Pricing contract](../contracts/pricing.md)
