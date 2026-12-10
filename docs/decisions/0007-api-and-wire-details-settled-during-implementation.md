# 0007: API and wire details settled during implementation

Status: Adopted by Mike on 2026-12-11, amended by the decisions he settled that day (see [Amendments](#amendments-settled-2026-12-11)).

## Problem

Milestones 01 to 04 implemented the pricing and lifecycle contracts. Where the contracts were silent, the implementation agents picked a behavior and listed it in their evidence reports. Each of those picks is public API, wire format or error behavior, so it becomes part of the 0.1.0 semver surface the moment the crate is published. They need to be written down as one set and either adopted or changed before the publish gate.

## Constraints

- The code is the source of truth for this record; the contracts now describe it exactly.
- No new dependencies, no I/O, no floats, and no behavior beyond the contracts' intent.
- Every pick should keep the safety invariants strongest without adding machinery.

## Choice

Adopt the following as implemented. The [pricing contract](../contracts/pricing.md) and [lifecycle contract](../contracts/lifecycle.md) carry the details.

Money, currency and errors:

- Extra public API: `Money::try_cmp` (the contract's "cmp helpers"), `Money::require_currency`, `Rate::is_zero`, `Ord for Rate` by numeric value, `Display for Currency`, and `Hash` on `Currency`, `Money` and `Rate`. `Money` has no `PartialOrd`.
- Serde shapes: `Currency` as `{"code":"EUR","exponent":2}` validated through `Currency::new`, `Money` as `{"minor":1250,"currency":{...}}`, both rejecting unknown fields.
- `Error` has sixteen fieldless variants, including `InvalidLine` (empty line key), `InvalidDiscount` (empty key, percent above 100%, unknown target line) and `DuplicateDiscountKey`.

Pricing:

- Duplicate tax ids within one policy's rule list return `InvalidTaxPolicy`.
- `SplitBases` portions with a zero share still appear with zero amounts. The `"untaxed"` portion comes last and only when `untaxed > 0`.
- `DiscountTarget::Lines(vec![])` is valid and targets nothing. `LineDiscount` entries exist only for positive amounts.
- Output accessors return `Money`; the wire format stores plain `i64` minor units with the currency once on `Quote`. `Quote` checks per-portion tax id uniqueness, tax base and amount ranges, and unique discount and portion keys per line, which keeps `tax_totals()` infallible.

Serde, diff and refunds:

- `QuoteChange` is internally tagged by `"kind"` with snake_case variant names and the fields `previous`, `current`, `line_key`, `total` and `path`.
- Diff order: currency, rounding, total, then lines by key; within a line `discount.*`, `portion.*` (charged gross, discount, taxes), `quantity`, `total`. A portion on one side only reports each of its values with `None` on the missing side.
- Refund plans use `Money` for every amount, and `tax_totals()` returns `RefundTaxTotal { id, amount }` entries. Unknown keys in `already_refunded` are rejected, repeated history entries are summed, an empty request gives a zero plan, plan lines follow quote line order, and `tax_totals` includes zero-amount tax ids of refunded lines.
- Only `Quote` re-validates invariants on deserialize. Every quote type rejects unknown fields.

Lifecycle:

- `TransitionError` gains `ClaimConflict` next to `InvalidTransition`, `EvidenceMismatch`, `AlreadyDispatched` and `OverSettlement`.
- Evidence is checked first in every state. `ConfirmApproval` with a wrong reference returns `EvidenceMismatch`. Guards then run in the order mode, claim, amount. `OverSettlement` covers every "would exceed its limit" guard; non-positive amounts, wrong currencies and out-of-range amounts return `InvalidTransition`.
- Readings of the attempt table: a same-id `Paid` outcome on `Authorized` is invalid; a `Paid` state without a `provider_tx_id` (free, invoice) compensates a matching provider charge; `VerifiedOutcome` on `Failed` or `Cancelled` is invalid while `VerifiedLatePayment` compensates in any mode; provider-mode rows refuse `Invoice` and `Free` states; a provider `Pending` outcome resets `settled` to zero; amount sums run in `i128`.
- Serde: fieldless enums as snake_case strings, data enums internally tagged by `"type"` (unit variants included). Lifecycle types accept unknown fields.

## Amendments settled 2026-12-11

Mike settled the open questions and the API findings of the [publish gate audit](../evidence/m05-publish-gate.md) before 0.1.0:

1. `Error` and `TransitionError` are `#[non_exhaustive]`. State, event and effect enums stay exhaustive, so a new state breaks a consumer's build instead of being ignored.
2. `Money`'s checked operations are `checked_add`, `checked_sub` and `checked_mul`, matching std naming.
3. Lifecycle items live only at `orderable::lifecycle::<Item>`; the submodules are private.
4. Quote accessors return `Money`. The `Quote` JSON is unchanged: integer minor units, the currency once at the top, `schema_version` 1. `QuoteChange` values stay `i64` in Rust and JSON. The inner quote types (`QuoteLine`, `Portion`, `LineDiscount`, `TaxComponent`, `TaxSummary`) carry the quote currency, so they serialize as before but deserialize only inside a `Quote`.
5. `AllocationPlan::tax_totals()` returns a named `RefundTaxTotal`, which can gain fields without breaking.
6. Refund steps round each portion's paid gross and each tax amount, and derive net as gross minus tax, so even splits refund even amounts.
7. First consumer parity: split-base tax uses the exact seat fraction like V1, and percent discounts round the discounted price half-up like V1. Details in the [pricing contract](../contracts/pricing.md) and [decision 0004](0004-discount-stacking-caps-and-rounding-scope.md).

## Rejected alternatives

- **Leave the picks in the evidence reports only**: rejected because consumers read the contracts and rustdoc, not milestone evidence, and a silent wire format can't be held stable.
- **A `PartialOrd` on `Money`**: rejected because `partial_cmp` would have to return `None` on a currency mismatch, which reads as "not comparable" instead of an error. `try_cmp` makes the mismatch explicit.
- **Diff paths in plain string order (`lines.<key>.total`)**: rejected because discount, portion and tax keys may contain dots, and a flat string key would let two different values collide. Structured keys with a separate `line_key` cannot.
- **Externally tagged serde enums (serde's default)**: rejected because `{"kind":"line_changed",...}` and `{"type":"paid",...}` keep one flat object per value, which is easier to store, index and read from PHP or SQL.
- **A separate `Overflow` variant on `TransitionError`**: rejected because amounts only overflow when a stored state is corrupt, and `OverSettlement` or `InvalidTransition` already refuses it.
- **Rejecting unknown fields on lifecycle types**: not done. Lifecycle states carry no cross-field invariants, and every transition re-checks its guards. Changing this later is a breaking wire change, so it belongs in the publish review if wanted.

## Consequences

- Everything listed above is part of the 0.1.0 semver surface: method names and signatures, error variants and which guard returns which, JSON field names, tags and ordering of diff output. Changing any of it after publish needs a breaking release (0.2.0 while on 0.x), and a `schema_version` bump where it touches the `Quote` wire format.
- Adding a variant to `Error` or `TransitionError` is a compatible change.

## Affected contracts

- [Pricing contract](../contracts/pricing.md)
- [Lifecycle contract](../contracts/lifecycle.md)
