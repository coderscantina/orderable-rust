# 0007: API and wire details settled during implementation

Status: Proposed

## Problem

Milestones 01 to 04 implemented the pricing and lifecycle contracts. Where the contracts were silent, the implementation agents picked a behavior and listed it in their evidence reports. Each of those picks is public API, wire format or error behavior, so it becomes part of the 0.1.0 semver surface the moment the crate is published. They need to be written down as one set and either adopted or changed before the publish gate.

## Constraints

- The code is the source of truth for this record; the contracts now describe it exactly.
- No new dependencies, no I/O, no floats, and no behavior beyond the contracts' intent.
- Every pick should keep the safety invariants strongest without adding machinery.

## Choice

Adopt the following as implemented. The [pricing contract](../contracts/pricing.md) and [lifecycle contract](../contracts/lifecycle.md) carry the details.

Money, currency and errors:

- Extra public API: `Money::try_cmp` (the contract's "cmp helpers"), `Money::require_currency`, `Money::mul_i64`, `Rate::is_zero`, `Ord for Rate` by numeric value, `Display for Currency`, and `Hash` on `Currency`, `Money` and `Rate`. `Money` has no `PartialOrd`.
- Serde shapes: `Currency` as `{"code":"EUR","exponent":2}` validated through `Currency::new`, `Money` as `{"minor":1250,"currency":{...}}`, both rejecting unknown fields.
- `Error` has sixteen fieldless variants, including `InvalidLine` (empty line key), `InvalidDiscount` (empty key, percent above 100%, unknown target line) and `DuplicateDiscountKey`.

Pricing:

- Duplicate tax ids within one policy's rule list return `InvalidTaxPolicy`.
- `SplitBases` portions with a zero share still appear with zero amounts. The `"untaxed"` portion comes last and only when `untaxed > 0`.
- `DiscountTarget::Lines(vec![])` is valid and targets nothing. `LineDiscount` entries exist only for positive amounts.
- Output amounts are plain `i64` minor units; the currency lives once on `Quote`. `Quote` checks per-portion tax id uniqueness, tax base and amount ranges, and unique discount and portion keys per line, which keeps `tax_totals()` infallible.

Serde, diff and refunds:

- `QuoteChange` is internally tagged by `"kind"` with snake_case variant names and the fields `previous`, `current`, `line_key`, `total` and `path`.
- Diff order: currency, rounding, total, then lines by key; within a line `discount.*`, `portion.*` (charged gross, discount, taxes), `quantity`, `total`. A portion on one side only reports each of its values with `None` on the missing side.
- Refund plans use `Money` for every amount. Unknown keys in `already_refunded` are rejected, repeated history entries are summed, an empty request gives a zero plan, plan lines follow quote line order, and `tax_totals` includes zero-amount tax ids of refunded lines.
- Only `Quote` re-validates invariants on deserialize. Every quote type rejects unknown fields.

Lifecycle:

- `TransitionError` gains `ClaimConflict` next to `InvalidTransition`, `EvidenceMismatch`, `AlreadyDispatched` and `OverSettlement`.
- Evidence is checked first in every state. `ConfirmApproval` with a wrong reference returns `EvidenceMismatch`. Guards then run in the order mode, claim, amount. `OverSettlement` covers every "would exceed its limit" guard; non-positive amounts, wrong currencies and out-of-range amounts return `InvalidTransition`.
- Readings of the attempt table: a same-id `Paid` outcome on `Authorized` is invalid; a `Paid` state without a `provider_tx_id` (free, invoice) compensates a matching provider charge; `VerifiedOutcome` on `Failed` or `Cancelled` is invalid while `VerifiedLatePayment` compensates in any mode; provider-mode rows refuse `Invoice` and `Free` states; a provider `Pending` outcome resets `settled` to zero; amount sums run in `i128`.
- Serde: fieldless enums as snake_case strings, data enums internally tagged by `"type"` (unit variants included). Lifecycle types accept unknown fields.

## Rejected alternatives

- **Leave the picks in the evidence reports only**: rejected because consumers read the contracts and rustdoc, not milestone evidence, and a silent wire format can't be held stable.
- **A `PartialOrd` on `Money`**: rejected because `partial_cmp` would have to return `None` on a currency mismatch, which reads as "not comparable" instead of an error. `try_cmp` makes the mismatch explicit.
- **Diff paths in plain string order (`lines.<key>.total`)**: rejected because discount, portion and tax keys may contain dots, and a flat string key would let two different values collide. Structured keys with a separate `line_key` cannot.
- **Externally tagged serde enums (serde's default)**: rejected because `{"kind":"line_changed",...}` and `{"type":"paid",...}` keep one flat object per value, which is easier to store, index and read from PHP or SQL.
- **A separate `Overflow` variant on `TransitionError`**: rejected because amounts only overflow when a stored state is corrupt, and `OverSettlement` or `InvalidTransition` already refuses it.
- **Rejecting unknown fields on lifecycle types**: not done. Lifecycle states carry no cross-field invariants, and every transition re-checks its guards. Changing this later is a breaking wire change, so it belongs in the publish review if wanted.

## Consequences

- Everything listed above is part of the 0.1.0 semver surface: method names and signatures, error variants and which guard returns which, JSON field names, tags and ordering of diff output. Changing any of it after publish needs a breaking release (0.2.0 while on 0.x), and a `schema_version` bump where it touches the `Quote` wire format.
- Adding a variant to `Error` or `TransitionError` is a breaking change while neither is `#[non_exhaustive]` (see open questions).
- The two one-cent parity rows stay asserted at the contract value until Mike decides (see open questions).

## Open questions

### Should `Error` and `TransitionError` be `#[non_exhaustive]` before 0.1.0?

Recommendation: yes, both, and nothing else. Error enums are the type most likely to grow (a fifth tax policy, a net-pricing input or a lifecycle overflow case would each add a variant), and `#[non_exhaustive]` makes that a compatible change inside 0.1.x instead of a forced 0.2.0. The cost to consumers is one wildcard arm when they match exhaustively, and most consumers map errors to a message or HTTP status anyway. State, event and effect enums should stay exhaustive, because exhaustive matching on them is how a consumer is forced to handle a new state.

### How to resolve the two one-cent first consumer parity rows?

`capped_percent_two_ticket_types` and `first_applicable_voucher_wins` (see [m02 parity](../evidence/m02-tax-policies-and-pricing-engine.md#parity)) match V1 on totals and discounts but differ by one cent of tax, and so net, on one portion. V1 scales each tax source by `discounted / full` in floats and rounds tax per seat from a fractional base; the contract splits the line discount over portions in whole cents first.

- Option A: change the contract to split the discount per seat, like V1.
- Option B: keep the contract and add both rows to the intended differences in decision 0004 and the pricing contract.

Recommendation: B. V1's bases in both rows are fractional (for example `5332.8` per line), so even a whole-cent per-seat split can only approximate them, and matching V1 exactly would need fractional bases, which the no-float rule forbids. Whether option A matches these two rows at all is unverified. The contract's rule keeps every portion in whole cents with `discount`, `charged_gross`, tax and net reconciling exactly, and the customer-facing totals and discounts already match V1. The difference is one cent of tax split, which is the same class of difference already accepted for absolute vouchers.

## Affected contracts

- [Pricing contract](../contracts/pricing.md)
- [Lifecycle contract](../contracts/lifecycle.md)
