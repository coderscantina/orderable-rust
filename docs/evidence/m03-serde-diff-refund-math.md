# Milestone 03 evidence: serde snapshots, quote diff and refund allocation

Branch `task/m03-serde-diff-refund`, based on the integration branch with milestones 01, 02 and 04 merged (`6f2d457`). Completed 2026-12-10.

## Behavior and files

A `Quote` serializes to the contract's float-free JSON with `schema_version: 1` and fails to deserialize on any other version or any broken invariant. `diff()` reports structured, deterministically ordered changes between two quotes. `allocate_refund()` computes exact gross, net and per-tax-id amounts for full or partial refunds and partial captures by line quantity.

| Path | Change |
| --- | --- |
| `src/quote.rs` | Serde derives on `QuoteLine`, `Portion`, `LineDiscount`; hand-written `Serialize` and validating `Deserialize` for `Quote` (private `Repr`, `schema_version` check, then `Quote::from_parts`); declares the two submodules and a serde doc example on `Quote` |
| `src/quote/diff.rs` | `QuoteChange`, `diff()` |
| `src/quote/refund.rs` | `RefundLine`, `RefundedLine`, `AllocationPlan`, `allocate_refund()` |
| `src/tax.rs` | Serde attributes only: `TaxMethod`, `TaxPolicyKind` (snake_case), `TaxComponent`, `TaxSummary` (`deny_unknown_fields`) |
| `src/pricing.rs` | Serde attributes only: `Rounding` (snake_case) |
| `src/lib.rs` | Re-exports of the new items |
| `tests/serde_quote.rs` | Golden snapshot from the contract example, float scan, tampered JSON rejection, `QuoteChange` wire shape, round-trip property |
| `tests/quote_diff.rs` | Path and ordering cases, diff property against an oracle built from public accessors |
| `tests/refund_allocation.rs` | Contract "tour per seat" refunds, step rounding, validation errors, multi-step exhaustion property |

### Implementation notes

- Every serialized struct uses `deny_unknown_fields`, so an injected field (for example a `"hash"`) fails to load.
- `diff()` collects each line's compared values into a `BTreeMap` keyed by a structured path enum, then merges both sides. A structured key keeps discount, portion and tax keys that contain dots from colliding, and the derived order is the documented output order.
- `allocate_refund()` computes `cum(a, n) = round_half_up(a * n, q)` in `i128` with the crate's existing `round_half_up`, per portion net and per tax component, and derives gross as net plus tax.

## Public API changes

All items are new, re-exported at the root and have compiling doc examples (serde examples gated with `#[cfg(feature = "serde")]` inside the doc test).

- `enum QuoteChange { CurrencyChanged { previous, current: Currency }, RoundingChanged { previous, current: Rounding }, TotalChanged { previous, current: i64 }, LineAdded { line_key, total }, LineRemoved { line_key, total }, LineChanged { line_key, path: String, previous: Option<i64>, current: Option<i64> } }`.
- `fn diff(previous: &Quote, current: &Quote) -> Vec<QuoteChange>`.
- `struct RefundLine { pub line_key: String, pub quantity: u32 }`.
- `struct RefundedLine`: `line_key()`, `quantity() -> u32`, `gross()`, `net()`, `tax_total()` (all `Money`).
- `struct AllocationPlan`: `lines() -> &[RefundedLine]`, `gross()`, `net()`, `tax_total()` (`Money`), `tax_totals() -> &[(String, Money)]`.
- `fn allocate_refund(quote: &Quote, already_refunded: &[RefundLine], request: &[RefundLine]) -> Result<AllocationPlan, Error>`.
- With `feature = "serde"`: `Serialize`/`Deserialize` for `Quote`, `QuoteLine`, `Portion`, `LineDiscount`, `TaxComponent`, `TaxSummary`, `TaxPolicyKind`, `TaxMethod`, `Rounding`, `QuoteChange`.

Choices the contract does not spell out:

- `QuoteChange` wire format: internally tagged by `"kind"` with snake_case variant names, for example `{"kind":"line_changed","line_key":"tour-1","path":"portion.standard.tax.vat_20","previous":900,"current":null}`. This is new wire format, so it needs a line in the pricing contract (or a decision record) before publish.
- Diff order: currency, rounding, total, then lines by key ascending; within a line `discount.<key>`, `portion.<key>.charged_gross`, `portion.<key>.discount`, `portion.<key>.tax.<id>`, `quantity`, `total`, keys and ids ascending. This equals plain string order of the paths for ordinary keys; it can differ from string order only for keys containing bytes below `.` (such as `-`) and stays deterministic either way.
- A portion present on one side only reports its `charged_gross`, `discount` and each tax with `None` on the missing side.
- Refund amounts are `Money` everywhere in the plan, since the contract types `tax_totals` as `(String, Money)` and a plan has no currency field of its own.
- Unknown keys in `already_refunded` also return `InvalidRefund`; duplicate entries there are summed as history. An empty `request` returns an empty zero plan. `RefundedLine`s follow quote line order, not request order. `tax_totals` lists every tax id on a refunded line, including zero-amount steps.
- Only `Quote` re-checks invariants on deserialize. `QuoteLine`, `Portion` and the other inner types deserialize with type and field checks only; a standalone one cannot become part of a `Quote` without going through `Quote` deserialization or `quote()`.
- Mixed currencies cannot appear on the wire: the currency is stored once on `Quote`.

## Checks run

Toolchain: rustc 1.100.0 (0ef1bc386 2026-11-09), cargo 1.100.0, `CARGO_TARGET_DIR` isolated per worktree.

| Command | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| `cargo clippy --all-targets --no-default-features -- -D warnings` | pass |
| `cargo clippy --all-targets --all-features -- -D warnings` | pass |
| `cargo test --no-default-features` | pass: 25 unit, 77 integration (serde suite compiled out), 119 doc tests |
| `cargo test --all-features` | pass: 27 unit, 90 integration, 119 doc tests |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` | pass |

Acceptance criteria covered:

- Golden snapshot: the contract's "Split base, 10% off" vector serializes byte for byte to the contract example (pretty-printed) and deserializes back to an equal `Quote`. No JSON number is a float.
- Tampered JSON fails: altered `total`, a self-consistent portion whose charged gross breaks the line sum, a negative portion `net` with every sum reconciled, `schema_version` 2 or missing, a conflicting tax id, float amounts, numeric rates, unknown enum values, lowercase currency, unknown fields.
- `proptest`, 1,000 cases per property, under 0.4 s each:
  - serde round trip preserves equality over all generated quotes with no floats;
  - `diff(a, a)` is empty and `diff(a, b)` equals an independent oracle over generated quote pairs that keep, replace, add or drop lines and change rounding or discounts;
  - shuffled multi-step partial refunds (lines interleaved, up to 5,000 units per line) never refund a negative amount, gross always equals net plus tax, any request above a line's remaining quantity returns `OverRefund` at every step, and once exhausted the steps sum exactly to `quote.total`, `quote.net`, `quote.tax_total` and every per-tax-id amount.

Not verified: MSRV 1.99 (no 1.99 toolchain installed; milestone 05 runs it). First consumer parity runs in a separate task.

## Remaining work and follow-ups

- Add the `QuoteChange` wire format, the diff ordering and the refund choices above to `docs/contracts/pricing.md` (or a decision record) before publish.
- Decision 0005 still names diff paths as `lines.<key>.total`; the contract and code use `line_key` plus `path` such as `total`. Worth aligning the decision text.
- The crate doc in `src/lib.rs` mentions serde for money and rates only; milestone 05 can mention quote snapshots there.
