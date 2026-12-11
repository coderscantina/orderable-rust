# Technical briefing

Revision 2, 2026-12-11. Revision 1 (2026-12-10) described the pure core only; [decision 0008](decisions/0008-headless-checkout-workspace.md) widened 0.1.0 to a headless checkout workspace and [decision 0009](decisions/0009-lifecycle-replay-and-claim-fixes.md) made lifecycle replays idempotent. Where this document and those decisions differ, the decisions win.

## Product contract

### Workspace (revision 2)

| Crate | Role | I/O |
| --- | --- | --- |
| `orderable` | Pure core: pricing, quotes, refunds, lifecycle machines and the checkout session (`orderable::session`). Zero runtime dependencies. | None |
| `orderable-provider` | `Provider` trait, shared types and the `HttpClient` seam that separates `NotSent` from `Ambiguous`. | Optional `reqwest` |
| `orderable-stripe`, `orderable-paypal`, `orderable-mpay24` | Provider adapters: PaymentIntents, Orders v2, mPAY24 cards over SOAP. Evidence only from provider API responses. | HTTPS |
| `orderable-laravel` | Laravel Rust 0.3 integration: migrations, `Checkout` service, outbox runner, webhook and return routes, reconciliation and expiry jobs. | Database, queue |

The rest of this document describes the core crate. The adapters' contracts are [providers.md](contracts/providers.md), [session.md](contracts/session.md) and [laravel.md](contracts/laravel.md).


`orderable` is a small, framework-agnostic Rust crate published under the MIT license on crates.io. It solves two problems cleanly in pure, deterministic Rust: exact order pricing (money in integer minor units, tax policies, discounts, immutable quotes, quote diffing and refund allocation) and pure payment lifecycle state transitions (payment attempts, provider operations and cancellations).

Its first consumer is a tour ticketing platform built on Laravel Rust. It is also designed for any Rust web or commerce application that wants exact pricing and safe payment state transitions without adopting a framework or database schema.

### In scope for v0.1.0

- Exact integer money (`i64` minor units) with explicit currency code and exponent `0..=4`, checked arithmetic, and same-currency enforcement per quote.
- Exact decimal rates parsed from strings (never floats), `i128` intermediate math, half-up rounding away from zero, and deterministic largest-remainder allocation with smaller-key tie breaking.
- Gross-only pricing input (`Line` with quantity, gross unit price, tax policy, and optional per-line discount base cap).
- Closed `TaxPolicy` enum covering four real-world tax models: `Inclusive`, `OriginalBase`, `OrderedRemaining` and `SplitBases`. Tax components carry an explicit `id` and are never merged by rate.
- Ordered discounts (percent or fixed) with opt-in `stacks: bool`, optional line targeting, per-line discount base caps (`deductible`) that apply to both percent and fixed discounts, and percent discount rounding that follows `Rounding` (`PerUnit` or `PerLine`).
- Immutable, validated-on-construction `Quote` with per-tax-id totals for invoices and accounting exports.
- Quote verification by server recomputation and `diff(&old, &new) -> Vec<QuoteChange>`.
- Pure refund and partial-capture allocation by line quantity against a frozen `Quote`, so repeated partial operations never over-return tax or paid totals.
- Optional `serde` feature (off by default): schema-versioned (`schema_version = 1`), integer minor units, decimal string rates, no floats in JSON, invariant validation on deserialize.
- Pure lifecycle state machines in `orderable::lifecycle`: `Attempt` (immediate, authorize/capture/void, offline invoice, free, verified evidence matching, `unknown` handling, late-payment compensation), `Operation` (queued, sending, pending, succeeded, failed, unknown), and `Cancellation` (recorded, applied, settled).

### Explicitly out of scope for the core crate in v0.1.0

Revision 2 moves checkout sessions into the core and provider SDK work, webhook verification, persistence and HTTP routes into the adapter crates. The core itself still excludes everything below.


- I/O, async, database access, migrations, transactions, locking or query builders.
- HTTP routes, controllers, middleware, OpenAPI generation, checkout step engines or form engines.
- Payment provider SDKs, HTTP clients, webhook signature verification or provider-specific config schemas.
- Carts, seat holds, capacity counters, oversell sweeps, gift-card balances or draft storage.
- Multi-currency quotes and FX conversion.
- Net-based (B2B) pricing input.
- Currency formatting, locale strings or issue message translations.
- Voucher, coupon or partner eligibility rules (the consumer decides which discounts apply and passes them in order).
- Built-in cryptographic hashing or signing of quotes.

## Architecture

### Toolchain, MSRV and dependency budget

- Single library crate named `orderable` (confirmed available on crates.io on 2026-12-10).
- Rust Edition 2024, MSRV `1.99` (matches Laravel Rust v0.2.0). See [decision 0001](decisions/0001-pure-pricing-and-lifecycle-core.md).
- **Required runtime dependencies**: none (`0`). Pure `std` Rust with `i128` integer arithmetic. No decimal crate, no `thiserror`, no hashing crate.
- **Optional runtime dependencies**: `serde` (with `derive`) behind the `serde` Cargo feature, disabled by default.
- **Dev dependencies**: `serde_json` (JSON wire format and round-trip tests) and `proptest` (property tests for arithmetic, rounding, allocation, refund safety and state machine invariants).

### Module layout

```text
crates/orderable/src/
  lib.rs             crate docs, public re-exports for pricing core
  error.rs           Error enum (std::error::Error + Display)
  money.rs           Currency, Money (checked ops, same-currency checks)
  rate.rs            Rate (string-parsed exact decimal mantissa + scale)
  math.rs            internal i128 half-up rounding and largest-remainder allocation
  tax.rs             TaxMethod, TaxRule, SplitPortion, TaxPolicy, TaxPolicyKind, TaxComponent, TaxSummary
  pricing.rs         Rounding, Line, Discount, DiscountKind, DiscountTarget, quote()
  quote.rs           Quote, QuoteLine, Portion, LineDiscount, QuoteChange, diff(), refund allocation
  lifecycle/
    mod.rs           TransitionError, VerifiedEvidence, ProviderOutcome, ExpectedPayment
    attempt.rs       AttemptMode, AttemptState, AttemptEvent, transition()
    operation.rs     OperationKind, OperationState, OperationEvent, transition()
    cancellation.rs  CancellationState, CancellationEvent, transition()
  session/
    mod.rs           SessionState, SessionStage, SessionEvent, SessionEffect, transition_session()
```

### Core types and invariants

All monetary types and output structs keep their fields private and expose read-only accessors. Constructors and `serde::Deserialize` enforce every invariant once at the boundary, so a `Quote` in memory is always valid. Lifecycle states are plain enums; every transition checks the guards it relies on, so a stored state that breaks an invariant fails its next transition instead of producing a wrong one.

| Type | Key invariants |
| --- | --- |
| `Currency` | Exactly three ASCII uppercase letters stored as `[u8; 3]` (no canonicalization), `exponent <= 4`. `Copy`. |
| `Money` | `minor: i64` paired with `Currency`. `Copy`. Checked `checked_add`, `checked_sub`, `checked_mul`; mismatched currencies return `Err(Error::CurrencyMismatch)`. |
| `Rate` | Non-negative exact decimal (`mantissa: u64` below `10^18`, `scale: u8` at most `18`), parsed from ASCII digits with optional single `.`, normalized without trailing fractional zeros. Rejects negatives, exponents (`1e3`), commas (`0,2`), whitespace, empty strings and out-of-range precision. |
| `TaxPolicy` | Closed enum: `Inclusive(TaxRule)`, `OriginalBase(Vec<TaxRule>)`, `OrderedRemaining(Vec<TaxRule>)`, `SplitBases { untaxed: Money, portions: Vec<SplitPortion> }`. Non-empty rule lists where required, unique portion keys, reserved `"untaxed"` rejected as explicit portion key, non-negative shares in one currency. |
| `Line` | Non-empty unique `key`, `quantity > 0`, `unit_gross >= 0`, optional `discount_base_cap` (`>= 0`, same currency), valid `TaxPolicy` in same currency. |
| `Quote` | `total == sum(lines.total)`, every line's `portions` sum to `line.total`, portion discounts sum to `line.discount_total`, no negative net or discount, `tax_totals()` groups by `TaxComponent::id` without merging distinct IDs. |
| `AttemptState` | Verified evidence must match expected `amount`, `currency`, `account` and `reference`. `Unknown` leaves only through `VerifiedOutcome` or `VerifiedCancel`, never by timeout. `Authorized` holds at most one active claim. Duplicate deliveries of the same `provider_tx_id` are no-ops. Late payment on `Failed`/`Cancelled` never transitions to `Paid` and emits a compensation effect keyed by `provider_tx_id`. |
| `OperationState` | `Sending` and `Unknown` operations are never resent. A provider lookup finding no record while the call may still be in flight is not proof of failure. |
| `CancellationState` | `Recorded -> Applied -> Settled`. `obligations_settled` never exceeds `obligations_total`. Quantity limits against the frozen `Quote` are enforced by `allocate_refund`. |

### Public API sketch

```rust
// Root re-exports (pricing core)
pub use error::Error;
pub use money::{Currency, Money};
pub use pricing::{quote, Discount, DiscountKind, DiscountTarget, Line, Rounding};
pub use quote::{
    allocate_refund, diff, AllocationPlan, LineDiscount, Portion, Quote, QuoteChange, QuoteLine,
    RefundLine, RefundedLine,
};
pub use rate::Rate;
pub use tax::{
    SplitPortion, TaxComponent, TaxMethod, TaxPolicy, TaxPolicyKind, TaxRule, TaxSummary,
};

// Primary pricing entry point
pub fn quote(
    currency: Currency,
    rounding: Rounding,
    lines: &[Line],
    discounts: &[Discount],
) -> Result<Quote, Error>;

// Quote comparison for server-side verification
pub fn diff(previous: &Quote, current: &Quote) -> Vec<QuoteChange>;

// Refund / partial-capture allocation against a frozen quote
pub fn allocate_refund(
    quote: &Quote,
    already_refunded: &[RefundLine],
    request: &[RefundLine],
) -> Result<AllocationPlan, Error>;

// Pure lifecycle module (always compiled, zero extra deps)
pub mod lifecycle {
    pub fn transition_attempt(
        state: &AttemptState,
        event: AttemptEvent,
    ) -> Result<(AttemptState, Vec<AttemptEffect>), TransitionError>;

    pub fn transition_operation(
        state: &OperationState,
        event: OperationEvent,
    ) -> Result<(OperationState, Vec<OperationEffect>), TransitionError>;

    pub fn transition_cancellation(
        state: &CancellationState,
        event: CancellationEvent,
    ) -> Result<(CancellationState, Vec<CancellationEffect>), TransitionError>;
}
```

Exact field names, method signatures, wire shapes and transition tables are owned by [contracts/pricing.md](contracts/pricing.md) and [contracts/lifecycle.md](contracts/lifecycle.md).

### Error model

- `orderable::Error` covers pricing, money, rate, tax, quote validation and refund allocation failures (`CurrencyMismatch`, `InvalidCurrency`, `InvalidRate`, `InvalidQuantity`, `NegativeAmount`, `DuplicateLineKey`, `InvalidTaxPolicy`, `Overflow`, `QuoteInvariant`, `ConflictingTaxRule`, `InvalidRefund`, `OverRefund`, etc.).
- `orderable::lifecycle::TransitionError` covers illegal state transitions, evidence mismatches (amount, currency, account, reference), claim conflicts and over-settlement.
- Both enums implement `Debug`, `Clone`, `PartialEq`, `Eq`, `Display` and `std::error::Error` with zero external crates. Neither panics on invalid input or integer overflow.

### Serde format

Behind `feature = "serde"` (off by default). Full specification lives in [contracts/pricing.md](contracts/pricing.md#serde-wire-format) and [contracts/lifecycle.md](contracts/lifecycle.md#serialization). Key rules:

- `Quote` includes `schema_version: 1`. Deserialization rejects unknown schema versions and re-checks every mathematical invariant.
- Every monetary value serializes as an integer minor-unit `i64` (never a float, never a formatted string).
- `Rate` serializes as a normalized decimal string (for example `"0.2"`, `"0.0925"`).
- Stored quotes are immutable snapshots. Invoices, accounting exports and refunds read the stored `Quote` directly and never recompute taxes from catalog rates.

### Reference mapping from neon-orderable V1 and V2

| Source pattern | How `orderable` applies it |
| --- | --- |
| V2 `Money`, `Currency`, `Rate`, `Exact` | Ported directly using `i64` minor units and `i128` exact math instead of `BcMath\Number`. |
| V2 four `TaxPolicy` classes | Simplified into one closed `TaxPolicy` enum; `Portion` only carries split detail without leaking `ResourceQuantity` holds. |
| V2 `Pricer::perUnit` two-value trick | Kept for exact per-unit tax rounding without looping over seat count. |
| V1 first-consumer per-seat percent discount | Preserved when `Rounding::PerUnit` is active; V2 total-level rounding applies in `Rounding::PerLine`. |
| V2 `QuoteCodec` + tree diff | Replaced by optional `#[derive(Serialize, Deserialize)]` with invariant checks plus a typed `diff(&Quote, &Quote)`. |
| V2 `lifecycle.md` transition tables | Ported for `Attempt`, `Operation` and `Cancellation` as pure `transition(state, event) -> Result<(State, Vec<Effect>)>` functions. |
| V2 DB locks, 13 migrations, HTTP, providers, holds, gift cards | Dropped. Owned by consumer applications. |
| V1 DTO tree, adapters, checkout steps, `PaymentGateway` | Dropped. Replaced by plain Rust structs in the consumer. |

## Data and compatibility

`orderable` stores nothing on its own. Compatibility matters in two places:

1. **First consumer parity**: every rule in [first consumer parity rules](contracts/pricing.md#first-consumer-parity-rules) must match cent for cent in `Rounding::PerUnit` mode. Two deliberate differences from V1: `discount_base_cap` caps fixed discounts as well as percent discounts (V1 ignored the cap on fixed discounts), and absolute vouchers are passed as `Fixed` discounts instead of a converted percent. Parity expected values come from running the pinned V1 code, not from hand math (see the [development workflow](development-workflow.md#testing-strategy)).
2. **Semver and wire compatibility**: pre-1.0 releases follow Cargo semver (`0.1.x` patch releases keep API and `schema_version = 1` JSON backward compatible). Every new public item is a semver commitment.

## Security and privacy

- The crate performs no I/O, reads no environment variables, makes no network calls and holds no secrets.
- No PII fields exist on core types. Opaque keys (line keys, discount keys, account/reference strings) are caller-supplied.
- Deserializing a `Quote` from untrusted or tampered JSON re-validates all totals, portions and non-negative invariants.
- `lifecycle::transition_attempt` refuses to mark an attempt paid or authorized unless verified provider evidence matches the persisted expected `amount`, `currency`, `account` and `reference`. Unverified callback data can never mark a payment paid.
- All arithmetic uses checked `i64`/`i128` operations; crafted large quantities or prices return `Err(Error::Overflow)` instead of panicking or wrapping.

## Targets

- **Correctness**: 100% pass on V1/V2 fixture table, first consumer parity fixtures and `proptest` suites (at least 1,000 generated cases per property in CI).
- **Performance**: pure in-memory integer arithmetic with no heap churn beyond output vectors; a 20-line quote computes in microseconds on Apple Silicon or standard x86_64 servers. No benchmark harness is required for v0.1.0.
- **Documentation**: `#![deny(missing_docs)]` enabled on the crate; every public item has a doc comment and a compiling doc test (`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features`).
- **Safety**: `#![forbid(unsafe_code)]` enabled on the crate.

## Release

- **License**: MIT (`LICENSE-MIT` in repo root, `license = "MIT"` in `Cargo.toml`).
- **Distribution**: published to crates.io as `orderable`, docs hosted on docs.rs (`--all-features` configured in `[package.metadata.docs.rs]`).
- **Versioning**: Semantic Versioning starting at `0.1.0`. Git tags `v0.1.0`, `v0.1.1`, etc.
- **Publish gate**: defined in [milestone 05](milestones/05-docs-audit-and-publish-gate.md). `cargo publish` is run only after Mike approves the release.
