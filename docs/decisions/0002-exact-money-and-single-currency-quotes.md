# 0002: Exact integer money, single-currency quotes and gross-only input

Status: Adopted by Mike on 2026-12-10

## Problem

`neon-orderable` V1 used PHP floats everywhere and hardcoded `round(..., 2)` even after adding currency decimals. It also carried `Price::fromNet` even though none of its consumer shops ever called it. We need a money model that eliminates float drift and keeps v0.1 focused on real consumer needs.

## Constraints

- No floats anywhere in arithmetic or serialization.
- The known consumers are B2C shops whose catalog prices are gross.
- A public crates.io crate must work for currencies with 0 to 4 minor-unit decimals (for example JPY, EUR, BHD) without bundling currency conversion or an ISO lookup table.

## Choice

- Store monetary values as `Money { minor: i64, currency: Currency }`, where `Currency` holds a validated three-letter uppercase code (`[u8; 3]`) and `exponent: u8` in `0..=4`, so both are `Copy`.
- All intermediate tax, discount and allocation calculations run in checked `i128` integers with half-up rounding away from zero. Overflow returns `Err(Error::Overflow)`.
- Enforce one settlement currency per `Quote`. Mixing currencies in any binary operation, line, tax split or discount returns `Err(Error::CurrencyMismatch)`. No FX conversion.
- Accept gross unit prices only (`unit_gross`) in v0.1.

## Rejected alternatives

- **Currency-less `i64` minor units**: rejected because carrying `Currency` on `Money` makes currency mismatches a checked error at every boundary and matches what public crate consumers expect.
- **Multi-currency quotes with FX rates**: rejected as speculative complexity; consumers convert to one settlement currency before calling `quote()`.
- **Net-based (`from_net`) B2B pricing in v0.1**: rejected because no current consumer needs it; net-based input can be added in a later minor release when a B2B consumer appears.

## Consequences

- Zero float rounding surprises and zero silent cross-currency arithmetic.
- Consumers pass `Currency::new("EUR", 2)` explicitly; no ISO table goes stale inside the crate.
- B2B net-first pricing is explicitly out of v0.1.

## Affected contracts

- [Technical briefing](../technical-briefing.md)
- [Pricing contract](../contracts/pricing.md)
