# Milestone 02 evidence: tax policies and pricing engine

Branch `task/m02-pricing`, based on the integration branch with milestone 01 merged (`21b131c`). Completed 2026-12-10.

Parity is pending: `tests/parity.rs` and the first consumer parity fixtures are a separate task that runs the pinned V1 code against this API. The parity acceptance criterion is not met by this branch alone.

## Behavior and files

`quote(currency, rounding, lines, discounts)` prices gross lines under four tax policies, applies ordered discounts with opt-in stacking and per-unit deductible caps, splits each line discount across its tax portions by largest remainder and returns a validated immutable `Quote`.

| Path | Change |
| --- | --- |
| `src/tax.rs` | `TaxMethod`, `TaxRule`, `SplitPortion`, `TaxPolicy`, `TaxPolicyKind`, `TaxComponent`, `TaxSummary`; crate-internal policy validation, gross splitting and two-value per-unit tax computation |
| `src/pricing.rs` | `Rounding`, `Line`, `Discount`, `DiscountKind`, `DiscountTarget`, `quote()`; input validation and discount engine; unit tests for every validation error, conflicting tax ids, taxes above the charged gross and overflow |
| `src/quote.rs` | `Quote`, `QuoteLine`, `Portion`, `LineDiscount`, `Quote::tax_totals()`, crate-internal `Quote::from_parts` invariant check |
| `src/lib.rs` | Declares `tax`, `pricing`, `quote`; root re-exports per the briefing sketch (pricing core only, no diff or refund items yet) |
| `src/math.rs` | Removed the temporary `#![allow(dead_code)]` |
| `tests/pricing_fixtures.rs` | One test per row of the contract test vector table |
| `tests/pricing_props.rs` | Property tests, 1,000 cases each |

### Implementation notes

- `Rounding::PerLine` is the per-unit path with one unit: tax is computed by `TaxPolicy::components(rules, charged, units)`, which spreads `charged` over `units` and runs at most two tax computations (`low` and `low + 1`), never a loop over quantity. The per-unit percent discount uses the same two-value spread.
- Output types store amounts as `i64` minor units of the quote currency, and accessors return `i64`. Currency lives once on `Quote`, which matches the contract's wire format so milestone 03 can derive serde on the inner types.
- `Quote` fields are module-private. `QuoteLine`, `Portion`, `LineDiscount`, `TaxComponent` and `TaxSummary` use `pub(crate)` fields so the engine and milestone 03 can build them; only `Quote::from_parts` turns them into a `Quote`.
- `quote()` builds its result through `Quote::from_parts`, so the engine's own output passes the same invariant check deserialization will use. `Error::QuoteInvariant` for taxes above a portion's charged gross comes from that check (`net >= 0`).

## Public API changes

All items are new and each has a compiling doc example.

- `enum TaxMethod { Extract, Percent }` (`Copy`, `Eq`, `Hash`).
- `struct TaxRule { pub id: String, pub rate: Rate, pub method: TaxMethod, pub label: String }`.
- `struct SplitPortion { pub key: String, pub share: Money, pub rule: TaxRule }`.
- `enum TaxPolicy { Inclusive(TaxRule), OriginalBase(Vec<TaxRule>), OrderedRemaining(Vec<TaxRule>), SplitBases { untaxed: Money, portions: Vec<SplitPortion> } }` with `fn kind(&self) -> TaxPolicyKind`.
- `enum TaxPolicyKind { Inclusive, OriginalBase, OrderedRemaining, SplitBases }` (`Copy`, `Eq`, `Hash`).
- `struct TaxComponent`: `id() -> &str`, `policy() -> TaxPolicyKind`, `rate() -> Rate`, `base() -> i64`, `method() -> TaxMethod`, `sequence() -> u32`, `amount() -> i64`, `label() -> &str`.
- `struct TaxSummary`: `id()`, `rate()`, `method()`, `base()`, `amount()`, `label()`.
- `enum Rounding { PerUnit, PerLine }` (`Copy`, `Eq`, `Hash`).
- `struct Line { pub key: String, pub quantity: u32, pub unit_gross: Money, pub tax: TaxPolicy, pub discount_base_cap: Option<Money> }`.
- `struct Discount { pub key: String, pub kind: DiscountKind, pub target: DiscountTarget, pub stacks: bool }`.
- `enum DiscountKind { Percent(Rate), Fixed(Money) }`, `enum DiscountTarget { All, Lines(Vec<String>) }`.
- `fn quote(currency: Currency, rounding: Rounding, lines: &[Line], discounts: &[Discount]) -> Result<Quote, Error>`.
- `struct Quote`: `currency()`, `rounding()`, `total()`, `net()`, `tax_total()`, `discount_total()`, `lines() -> &[QuoteLine]`, `tax_totals() -> Vec<TaxSummary>`.
- `struct QuoteLine`: `key()`, `quantity() -> u32`, `total()`, `net()`, `tax_total()`, `discount_total()`, `discounts() -> &[LineDiscount]`, `portions() -> &[Portion]`.
- `struct Portion`: `key()`, `charged_gross()`, `discount()`, `net()`, `tax_total()`, `taxes() -> &[TaxComponent]`.
- `struct LineDiscount`: `key()`, `amount()`.

Output types derive `Debug, Clone, PartialEq, Eq`; input types derive the same. No serde derives (milestone 03 owns the wire format).

Choices the contract does not spell out:

- Duplicate tax ids inside one policy's rule list return `Error::InvalidTaxPolicy`. Without this, `OriginalBase([vat, vat])` would double a base in `tax_totals()` and could overflow it.
- Validation errors: empty line key `InvalidLine`, empty discount key or percent above 1 or unknown target line `InvalidDiscount`, negative amount `NegativeAmount`. `Quote::from_parts` reports `ConflictingTaxRule` or `QuoteInvariant` only.
- `SplitBases` portions with a zero share still appear on the line with zero amounts and zero-amount tax components. The `"untaxed"` portion appears last, only when `untaxed > 0`.
- `DiscountTarget::Lines(vec![])` is valid and targets nothing. `LineDiscount` entries are recorded only for positive shares.
- `from_parts` also checks per-portion uniqueness of tax ids, `0 <= base <= charged_gross` and `amount >= 0` on components, unique discount and portion keys per line. These keep `tax_totals()` infallible.

### Crate-internal constructor for milestone 03

```rust
pub(crate) fn Quote::from_parts(
    currency: Currency,
    rounding: Rounding,
    total: i64,
    net: i64,
    tax_total: i64,
    discount_total: i64,
    lines: Vec<QuoteLine>,
) -> Result<Quote, Error>
```

It checks every quote invariant of the pricing contract except `schema_version`, which the deserializer owns.

## Checks run

Toolchain: rustc 1.100.0 (0ef1bc386 2026-11-09), cargo 1.100.0, `CARGO_TARGET_DIR` isolated per worktree.

| Command | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| `cargo clippy --all-targets --no-default-features -- -D warnings` | pass |
| `cargo clippy --all-targets --all-features -- -D warnings` | pass |
| `cargo test --no-default-features` | pass: 25 unit, 15 fixture, 3 property tests, 77 doc tests |
| `cargo test --all-features` | pass: 27 unit, 15 fixture, 3 property tests, 77 doc tests |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` | pass |
| `cargo tree -e normal --no-default-features` | only `orderable` |

Acceptance criteria covered:

- Every row of the contract test vector table passes (`tests/pricing_fixtures.rs`). No row conflicted with the contract's rules.
- `3 x 3333` at 10% is `999` off in `PerUnit` and `1000` off in `PerLine` (fixture and the `quote()` doc test).
- Two rules with the same rate and different ids stay separate in `tax_totals()` (fixture `same_rate_distinct_ids`).
- `proptest`, 1,000 cases per property, about 0.3 s: generated quotes over all four policies, both rounding scopes, caps and stacked or targeted discounts reconcile to the minor unit with no negative net, discount or portion; a foreign currency anywhere in a line or discount returns `CurrencyMismatch`; amounts up to `i64::MAX` and quantities up to `u32::MAX` return `Ok` with all invariants or `Err(Overflow)`, never a panic.

Not verified: first consumer parity (separate task), MSRV 1.99 (no 1.99 toolchain installed; milestone 05 runs it).

## Remaining work and follow-ups

- `tests/parity.rs` with V1 fixtures, as a separate task.
- `lib.rs` re-exports only the pricing core; milestone 03 adds `diff`, `allocate_refund` and their types.
- The contract choices listed above (duplicate tax id rejection, zero-share portions, empty target list) are worth a line in the pricing contract.
