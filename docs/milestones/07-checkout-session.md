# Milestone 07: Checkout session state machine

## Outcome

`orderable::session` gives consumers one pure aggregate for a checkout: frozen quote, quote acceptance, sequential payment attempts, hold effects, expiry, and cancellations and refunds after payment.

## Dependencies and ownership

Requires milestones 06 and 08 (workspace split). Session engineer owns `crates/orderable/src/session/**`, `crates/orderable/tests/session*.rs` and `docs/contracts/session.md`. The integrator adds `pub mod session;` to `lib.rs`.

Linked decisions: [0008](../decisions/0008-headless-checkout-workspace.md), [0009](../decisions/0009-lifecycle-replay-and-claim-fixes.md).

## Work

1. Write `docs/contracts/session.md`: states, events, effects, guards, serialization, invariants.
2. Implement `SessionState`, `SessionEvent`, `SessionEffect`, `transition_session()` composing `Quote`, `diff`, `AttemptState`, `CancellationState` and `allocate_refund`.
3. Sequential attempts with at most one active; a differing re-quote returns to `Quoted` and needs `AcceptQuote`; `Expire` refused while an attempt is `Unknown` or `Authorized`; hold effects (`AcquireHolds`, `ExtendHolds`, `ReleaseHolds`); cancellations and refunds after payment.
4. Serde behind the `serde` feature, unit tests per row, proptest invariants.

## Acceptance criteria

- Every contract row has a focused test; proptest runs 1,000 random event sequences with no invariant violations or panics.
- No two attempts are ever active; a session never reaches paid on a quote the customer did not accept.
- All checks in `AGENTS.md` pass.

## Evidence and handoff

Write `docs/evidence/m07-checkout-session.md`. Consumed by milestone 12.
