# 0006: Pure lifecycle state machines for attempts, operations and cancellations

Status: Adopted by Mike on 2026-12-10

## Problem

Legacy PHP payment flows trusted unverified callback parameters and had no refund or ambiguous-send handling. V2 fixed those rules in `docs/contracts/lifecycle.md`, but coupled them to 13 MySQL migrations, a 10-table lock order, holds, gift-card reservations and provider interfaces. We want V2's verified payment, auth/capture/void and cancellation safety rules in `orderable` without pulling persistence or I/O into the crate.

## Constraints

- Keep `orderable` 100% pure: no I/O, no async, no database, no locks, no provider SDKs.
- Consumer apps own carts/drafts, seat holds and capacity locking in their own database.
- Including auth/capture/void and cancellation grows the v0.1 API surface before a consumer exercises deferred capture, so the types must stay small, decoupled from pricing internals, and backed by exhaustive tests.

## Choice

- Include `orderable::lifecycle` (always compiled, zero extra dependencies) containing three pure transition functions and value types:
  1. `attempt`: `AttemptMode` (`Immediate`, `Authorize`, `Invoice`, `Free`), `AttemptState`, `AttemptEvent`, `AttemptEffect`, enforcing verified evidence matching (`amount`, `currency`, `account`, `reference`), single claim on `Authorized`, `Unknown` never treated as `Failed`, and late-payment compensation.
  2. `operation`: `OperationKind`, `OperationState`, `OperationEvent`, `OperationEffect`, enforcing never resending `Sending`/`Unknown`. Idempotency key storage and request-hash checks stay with the consumer.
  3. `cancellation`: `CancellationState` (`Recorded`, `Applied`, `Settled`), `CancellationEvent`, `CancellationEffect`. Failed obligations are tracked on their `Operation`, not in the cancellation.
- Pair `cancellation` and partial capture with pure `allocate_refund` math by line quantity against a frozen `Quote`, guaranteeing repeated partial refunds never over-return gross, net or per-tax-id amounts.
- Exclude `Draft`, `Hold` and `GiftCardReservation` machines from v0.1.

## Rejected alternatives

- **Immediate-only payment attempt machine**: rejected because Mike wants V2's full auth/capture/void and cancellation rules available as pure Rust state machines in v0.1.
- **Including `Draft`, `Hold` and `GiftCardReservation`**: rejected because holds and drafts are tightly bound to each consumer's inventory and cart schema, and no named consumer has gift cards today.
- **Feature-gating `lifecycle`**: rejected because it adds zero dependencies and tiny compile cost; keeping it always compiled avoids feature-matrix complexity while keeping it cleanly scoped under `orderable::lifecycle`.

## Consequences

- Consumers get battle-tested payment safety invariants (verified evidence, unknown handling, late-payment compensation, cancellation claim rules, duplicate-delivery handling) without adopting any database schema or provider SDK.
- `orderable::lifecycle` depends only on `Money` and `Currency`, keeping pricing and lifecycle cleanly separated.
- Deferred capture and cancellation paths must be proven thoroughly via unit and property tests in Milestone 04 since the first consumer will only exercise immediate, invoice and refund paths initially.

## Affected contracts

- [Technical briefing](../technical-briefing.md)
- [Lifecycle contract](../contracts/lifecycle.md)
- [Pricing contract](../contracts/pricing.md)
