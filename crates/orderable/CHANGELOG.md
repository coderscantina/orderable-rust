# Changelog

All notable changes to this crate are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the crate follows [Semantic Versioning](https://semver.org/).

## [0.1.1] - 2026-12-13

### Added

- `Money::allocate` splits an amount by non-negative weights by largest remainder, ties to the earlier weight, so callers can split a price by shares to the minor unit.
- `RefundTaxTotal::base` returns the refunded base per tax id, stepped like the amount, so a credit note can print the net per rate.

## [0.1.0] - 2026-12-11

First release.

### Added

- `Currency` and `Money`: `i64` minor units with a validated three-letter code and an exponent of 0 to 4, checked arithmetic and same-currency enforcement.
- `Rate`: exact non-negative decimals parsed from strings, never floats, with `i128` intermediate math and half-up rounding away from zero.
- `quote()`: prices gross `Line`s under four tax policies (`Inclusive`, `OriginalBase`, `OrderedRemaining`, `SplitBases`), applies ordered percent or fixed `Discount`s with opt-in stacking, line targeting and per-unit discount base caps, and rounds per unit or per line.
- `Quote`: an immutable, validated result with lines, portions, line discounts, tax components and `tax_totals()` grouped by tax id. Every amount accessor returns `Money` in the quote currency.
- `diff()`: structured `QuoteChange`s between a stored and a recomputed quote.
- `allocate_refund()`: exact refund and partial-capture amounts by line quantity against a frozen quote, per line and per tax id (`RefundTaxTotal`). Even splits refund even gross amounts.
- `lifecycle`: pure state machines for payment attempts (`transition_attempt`), outbound provider operations (`transition_operation`) and cancellations (`transition_cancellation`), with verified evidence matching, claims on authorized attempts, late-payment compensation, a refund for an authorization found captured under a cancellation, and idempotent settlements, refunds and obligations keyed by id.
- `session`: a pure checkout session state machine (`transition_session`) that holds the accepted quote, offers a differing server re-quote for acceptance by revision, runs sequential payment attempts with at most one active and session-derived payment references, emits hold effects, expires only on the consumer's `Expire`, cancels an authorized attempt in one step (`Cancel` takes a `Cancellation` claim under the id `{session_id}-{n}-cancel` and emits `StartCancellationVoid`; the void, or a refund of a capture found after all, ends the session `Cancelled`), and owns cancellations and refunds after payment through `allocate_refund` and the lifecycle machines. `Requote` replaces the quote of a paid session or a pending invoice under an id the consumer chooses: a lower total is refunded like a cancellation, a higher one is recorded as due, and later cancellations allocate against the new quote. Money a partial capture never collected is tracked as `uncollected` and is never refunded.
- `serde` feature, off by default: float-free JSON for money, rates, quotes (`schema_version` 1, invariants re-checked on load), quote changes, and lifecycle and session states, events and effects.
