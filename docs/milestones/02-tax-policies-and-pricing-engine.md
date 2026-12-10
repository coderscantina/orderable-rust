# Milestone 02: Tax policies and pricing engine

## Outcome

Callers can pass gross-priced lines, any of the four tax policies, optional per-line deductible caps and ordered discounts into `quote()`, and get back a validated immutable `Quote` with exact per-tax-id totals that matches the first consumer's production shop cent for cent.

## Dependencies and ownership

Requires [milestone 01](01-crate-foundation-and-core-types.md). Pricing engineer owns `src/tax.rs`, `src/pricing.rs`, the core quote types in `src/quote.rs`, `tests/pricing_fixtures.rs`, `tests/parity.rs` and `tests/pricing_props.rs`. Integrator wires public re-exports in `src/lib.rs` (or pricing engineer updates `src/lib.rs` if running solo).

Linked decisions: [0002](../decisions/0002-exact-money-and-single-currency-quotes.md), [0003](../decisions/0003-closed-tax-policies-and-component-identity.md), [0004](../decisions/0004-discount-stacking-caps-and-rounding-scope.md).

## Work

1. Implement `src/tax.rs`: `TaxMethod` (`Extract`, `Percent`), `TaxRule { id, rate, method, label }`, `SplitPortion { key, share, rule }`, closed `TaxPolicy` enum (`Inclusive`, `OriginalBase`, `OrderedRemaining`, `SplitBases`), its fieldless `TaxPolicyKind`, `TaxComponent` and `TaxSummary`. Enforce all policy validation rules from [contracts/pricing.md](../contracts/pricing.md#tax-policies).
2. Implement `src/pricing.rs`: `Rounding` (`PerUnit`, `PerLine`), `Line` (with `discount_base_cap: Option<Money>`), `Discount`, `DiscountKind` (`Percent`, `Fixed`), `DiscountTarget` (`All`, `Lines`), and `quote(currency, rounding, lines, discounts) -> Result<Quote, Error>`.
3. Implement discount ordering, opt-in `stacks`, per-line `discount_base_cap` applied to both percent and fixed discounts, and scope-matched percent discount rounding (`PerUnit` per-unit vs `PerLine` on eligible total).
4. Implement pre-tax discount allocation across tax portions via `allocate()` and two-value `PerUnit` tax computation (without looping over seat count).
5. Implement `Quote`, `QuoteLine`, `Portion` and `LineDiscount` in `src/quote.rs` with private fields, read-only accessors, invariant-enforcing constructors and an infallible `Quote::tax_totals() -> Vec<TaxSummary>` grouping strictly by `TaxComponent::id`. `quote()` returns `Err(Error::ConflictingTaxRule)` when one id appears with a different rate or method.
6. Encode every row of the contract's test vector table in `tests/pricing_fixtures.rs` (the contract table is the single source of truth), and add parity tests in `tests/parity.rs` covering every rule in [first consumer parity rules](../contracts/pricing.md#first-consumer-parity-rules). Parity expected values come from running the pinned V1 code as described in the [development workflow](../development-workflow.md#testing-strategy), with intended differences marked.
7. Add `tests/pricing_props.rs` with `proptest` verifying quote invariants, minor-unit reconciliation, non-negative net/discounts, currency mismatch rejection and panic-free overflow handling across generated inputs.
8. Add compiling doc examples on every new public item.

## Acceptance criteria

- Every row of the test vector table in [contracts/pricing.md](../contracts/pricing.md#test-vectors) passes.
- Parity suite passes for split-base tours, per-seat percent discounts (including `3 x 3333` at 10% = `999` off in `PerUnit` vs `1000` off in `PerLine`), capped percent and fixed discounts, group tours and per-tax-id invoice totals.
- Two tax rules with the same rate and different `id` never merge in `Quote::tax_totals()`.
- `proptest` passes at least 1,000 cases per property with zero panics.
- All workspace checks (`fmt`, `clippy`, `test` with `--no-default-features` and `--all-features`, `doc -D warnings`) pass.

## Evidence and handoff

Write the completion report to `docs/evidence/m02-tax-policies-and-pricing-engine.md`. Consumed by [milestone 03](03-serde-quote-diff-and-refund-math.md).
