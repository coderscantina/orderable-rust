# 0004: Discount stacking, deductible caps and scope-matched percent rounding

Status: Adopted by Mike on 2026-12-10

## Problem

Three discount rules differed between the first consumer's V1 shop and V2:
1. The shop applies either a partner discount or a voucher (never both), while V2 takes an ordered list with opt-in stacking.
2. The shop's per-seat deductible caps the discountable base per seat, and V1 accidentally ignored that cap for fixed discounts.
3. The shop rounds percent discounts per seat (`3 x 33.33` at 10% = `9.99` off), while V2 rounded once on the eligible total (`10.00` off), changing invoice cents.

## Constraints

- The shop's invoices must match per-seat displayed partner prices cent for cent.
- The crate must stay free of app-specific eligibility rules (vouchers, partner groups, date windows).
- Fixed and percent discounts must reconcile to the minor unit across lines and tax portions.

## Choice

- `quote()` accepts an ordered `&[Discount]` where each discount carries `stacks: bool` and `target: DiscountTarget` (`All` or `Lines`). Non-stacking discounts skip lines that already received a positive discount. Consumers still decide eligibility (the first consumer passes only its single winning partner or voucher discount).
- `Line::discount_base_cap: Option<Money>` caps the eligible discount base per unit for **both** percent and fixed discounts, closing V1's bug where fixed discounts bypassed the deductible.
- Percent discount rounding follows the quote's `Rounding` scope:
  - In `Rounding::PerUnit`, percent discounts round per unit (exact first consumer parity).
  - In `Rounding::PerLine`, percent discounts round once on the eligible total across targeted lines and allocate by largest remainder with smaller-key ties (V2 rule).
- All line discounts are allocated proportionally across tax portions by largest remainder before tax is calculated.
- `SplitBases` taxes in `Rounding::PerUnit` follow V1 (rule B): each portion keeps its whole-cent `charged_gross` and `discount`, and each seat's tax comes from the exact fraction `share * discounted_seat / full_seat` of the seat price, rounded half up once per seat, in integers. This settles the two one-cent rows `capped_percent_two_ticket_types` and `first_applicable_voucher_wins`, which now equal V1. Taxing the whole-cent portion gross instead moved one cent of tax on those rows. Added by Mike on 2026-12-11.
- A percent discount is the amount minus the discounted price rounded half up (`b - round_half_up(b * (1 - rate))`), in both rounding scopes and on capped bases. At an exact half minor unit the discount rounds down, as V1's discounted seat price rounds up (`144.05` at 10% off is `129.65`). Other amounts are unchanged. Added by Mike on 2026-12-11.
- Absolute vouchers are passed as `Fixed` discounts, not converted to a percent as V1 did (`discount / gross * 100` is usually not a finite decimal). Results can differ from V1 by a minor unit per line; this is an intended difference excluded from parity. Added by Mike on 2026-12-10.

## Rejected alternatives

- **Always round percent discounts on the total (V2 rule)**: rejected because it breaks cent-for-cent parity with the shop's per-seat partner pricing on invoices.
- **No `stacks` flag (always stack all passed discounts)**: rejected because opt-in stacking lets crates.io consumers apply a line-specific promo and a cart-wide non-stacking promo without manually pre-computing excluded line lists.
- **Single discount per quote**: rejected as overly restrictive for general crates.io users.
- **Tax the whole-cent split-base portion gross per seat**: rejected because it differs from V1 by a cent of tax whenever the discounted portion is not a whole number of cents per seat, while the exact fraction matches V1 in integers.
- **Split the line discount per seat, then over portions (rule A)**: rejected because it changes portion gross and discount amounts and matched no more V1 parity rows than taxing the whole-cent portion gross.
- **Cap only percent discounts (matching V1)**: rejected because ignoring `deductible` on fixed discounts was an unintentional V1 bug that would discount third-party entrance fees.

## Consequences

- `Rounding::PerUnit` gives the first consumer exact cent-for-cent parity on both per-seat percent discounts and per-seat split-base VAT extraction, including discounted split bases.
- A split-base portion's tax is no longer a function of its `charged_gross` alone; its tax component reports `charged_gross` as the base.
- Fixed discounts and percent discounts obey the exact same deductible cap invariant.
- Both V1 and V2 rounding behaviors are first-class, documented and tested.

## Affected contracts

- [Technical briefing](../technical-briefing.md)
- [Pricing contract](../contracts/pricing.md)
