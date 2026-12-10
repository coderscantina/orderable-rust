# 0005: Immutable quote snapshots and diff-based verification

Status: Adopted by Mike on 2026-12-10

## Problem

The first consumer's V1 shop stored the gross value and raw tax arrays per order line, then rebuilt V1's `Price::fromGross` when rendering invoices and order prices. That meant invoices and confirmation emails recomputed prices instead of trusting the frozen sale, risking silent cent drift. At checkout, the consumer also needs a clean way to detect when a server-recomputed quote differs from what the buyer saw.

## Constraints

- Zero extra dependencies for quote verification (no crypto or hashing crates).
- No floats in JSON snapshots.
- Tampered or corrupted stored snapshots must fail fast at deserialization rather than producing inconsistent totals.

## Choice

- `Quote` is an immutable value with private fields and a `schema_version = 1` wire field under `feature = "serde"`.
- Deserializing a `Quote` validates `schema_version` and re-checks every mathematical invariant (totals, portions, discounts, non-negative net, single currency).
- Quote verification works by recomputing a fresh `Quote` on the server from catalog data and comparing it against the buyer's accepted quote via `diff(&previous, &current) -> Vec<QuoteChange>` (plus `PartialEq`/`Eq`).
- Invoices, exports and refunds read the stored `Quote` directly and never recompute taxes.

## Rejected alternatives

- **Built-in canonical hash/digest on `Quote`**: rejected because it pulls in a hash dependency or custom hash algorithm without solving anything that server-side storage plus `diff()` does not already solve more cleanly.
- **Unchecked `#[derive(Deserialize)]` directly onto `Quote`**: rejected because malformed JSON could violate `total == sum(lines)` or smuggle negative net amounts into downstream invoice or refund code.

## Consequences

- Consumers get structured conflict diffs to show buyers exactly what changed before charging. A line change names the line by `line_key` and the value by a `path` inside that line (`total`, `quantity`, `discount.<key>`, `portion.<key>.tax.<id>`, etc.), so keys containing dots never collide.
- Stored quotes stay valid across invoice rendering and partial refunds with zero drift.
- Future breaking JSON changes bump `schema_version` cleanly.

## Affected contracts

- [Technical briefing](../technical-briefing.md)
- [Pricing contract](../contracts/pricing.md)
