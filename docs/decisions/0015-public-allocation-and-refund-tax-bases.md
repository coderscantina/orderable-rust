# 0015: Public allocation by weights, and the refunded base per tax id

Status: Adopted by Mike on 2026-12-13 (release approved in the ticketing thread). Follows Mike's choice in the ticketing thread of tax splits by share per product and credit notes for corrected invoices.

## Problem

The ticketing platform, the first consumer, sells cross-border tours whose price splits into VAT portions by a share per product (for example 64.71 % German VAT and 35.29 % Austrian VAT, the distance rule for passenger transport). Two gaps came up.

1. When office sets a price, the platform must split it into portions that add up to the cent. The crate has the right rule, largest remainder in `math::allocate`, but only inside the crate. Writing a second allocation in the platform would break its rule that no money arithmetic lives outside `orderable`.
2. A credit note that reverses an invoice after a partial cancellation prints net, VAT and gross per rate. `allocate_refund` reports the refunded tax per id but not the base it came from, so the net per rate could not be printed without arithmetic in the platform.

## Choice

1. `Money::allocate(self, weights: &[i64]) -> Result<Vec<Money>, Error>` splits an amount by non-negative weights through the existing `math::allocate`, one share per weight, ties to the earlier weight. It refuses with `Error::InvalidAllocation` as the internal function does.
2. `RefundTaxTotal::base() -> Money` returns the refunded base per tax id, stepped from the frozen component base with the same cumulative rounding as the amount, so a line refunded in several steps returns exactly its frozen base.

## Rejected alternatives

- Store percentages and let `TaxPolicy::SplitBases` weigh them at quote time: the platform keeps a row's portions as amounts office can read on the availability row and that Bokun prices weigh by, and migrated rows keep their legacy amounts.
- Compute the base as `amount / rate` in the platform: rounding would differ from the frozen base, and it is arithmetic outside the crate.

## Consequences

- `orderable` 0.1.1 adds two methods. `RefundTaxTotal` has private fields and no serde derives, so the new field is a compatible change. No other crate changes.

## Affected contracts

- [Pricing contract](../contracts/pricing.md)
