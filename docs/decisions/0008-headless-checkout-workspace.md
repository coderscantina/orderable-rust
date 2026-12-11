# 0008: Headless checkout workspace with adapter crates

Status: Adopted by Mike on 2026-12-11. [Decision 0010](0010-final-hardening-round.md) moves `orderable-laravel` from Laravel Rust 0.2 to 0.3. Supersedes the scope parts of [decision 0001](0001-pure-pricing-and-lifecycle-core.md) listed below; 0001's purity rule still holds for the `orderable` core crate.

## Problem

The 2026-12-11 review asked for a headless checkout that suits several scenarios. Decision 0001 keeps the crate a pure pricing and lifecycle core and leaves sessions, holds, persistence, providers and webhook verification to each consumer. Every consumer would then rebuild the same session flow, storage and provider glue, which is where V2's payment bugs lived.

## Constraints

- The core stays pure: no I/O, async, database, HTTP or provider code in `orderable`, zero required runtime dependencies.
- The first consumer moves its booking app to Laravel Rust 0.2 (Axum, Tokio, sqlx 0.9). It runs MySQL today and pays with Mpay24 cards, PayPal and partner invoices.
- Provider adapters must never trust callback fields as payment evidence.

## Choice

- One Cargo workspace repo under `crates/`:
  - `orderable`: pure core. Adds the checkout session state machine (`orderable::session`).
  - `orderable-provider`: a small, framework-agnostic `Provider` trait and shared types, built on the core's lifecycle types.
  - `orderable-stripe` (PaymentIntents), `orderable-paypal` (Orders v2 REST), `orderable-mpay24` (cards only, SOAP): framework-agnostic async adapters.
  - `orderable-laravel`: Laravel Rust 0.2 integration on its database layer. Service provider, migrations, state storage, provider webhook and return routes, reconciliation and expiry jobs. No JSON checkout API; the app writes its own endpoints. Tested on MySQL/MariaDB and SQLite.
- Checkout session: holds the frozen `Quote`, allows sequential attempts with at most one active, goes back to `Quoted` when a server re-quote differs and needs the customer to accept, expires only through a consumer `Expire` event (refused while an attempt is `Unknown` or `Authorized`), emits hold effects, and owns cancellations and refunds after payment.
- Provider evidence: check the webhook signature where the provider offers one, then always fetch the transaction from the provider API and build `VerifiedEvidence` from that response.
- Adapter dependencies approved: `tokio`-compatible async with `reqwest` (rustls), `serde`, `serde_json`, `hmac`, `sha2`, `quick-xml`, and the `laravel-rust` crates for `orderable-laravel`. Async trait methods return boxed futures, so no `async-trait` dependency.
- All crates release together as 0.1.0.

## Rejected alternatives

- **Keep 0.1.0 to the pure core**: rejected; Mike wants the checkout usable end to end.
- **Plain sqlx persistence crate**: rejected; persistence lives on Laravel Rust's database layer inside `orderable-laravel`.
- **Adapters tied to Laravel Rust**: rejected so any Rust app can use them.
- **Full JSON checkout API in `orderable-laravel`**: rejected for 0.1.0; it needs an auth and resume-token design.
- **PayPal NVP Express**: rejected; PayPal treats it as legacy and maps it to Orders v2.
- **Mpay24 Sofort**: rejected; Klarna discontinued Sofort.
- **Split tender**: out of scope; one active attempt per session.

## Consequences

- The core publish waits for every adapter. Mpay24 (SOAP, unclear future under Unzer) is the release risk.
- Adapter crates hold provider secrets and do network I/O. Their security review is part of the publish gate.
- The core's `cargo tree -e normal --no-default-features -p orderable` check must still list only `orderable`.

## Affected contracts

- [Technical briefing](../technical-briefing.md)
- [Lifecycle contract](../contracts/lifecycle.md)
- New: `contracts/session.md`, `contracts/providers.md`, `contracts/laravel.md`
