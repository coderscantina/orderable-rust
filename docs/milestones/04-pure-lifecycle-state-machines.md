# Milestone 04: Pure lifecycle state machines

## Outcome

Consumers can drive payment attempts (immediate, authorize/capture/void, offline invoice and free), outbound provider operations (including `unknown` reconciliation) and order cancellations through pure, deterministic Rust transition functions with zero I/O or database coupling.

## Dependencies and ownership

Requires [milestone 01](01-crate-foundation-and-core-types.md). Runs in parallel with milestones 02 and 03. Lifecycle engineer owns `src/lifecycle/**`, `tests/lifecycle_attempt.rs`, `tests/lifecycle_operation.rs`, `tests/lifecycle_cancellation.rs` and `tests/lifecycle_props.rs`. Integrator exposes `pub mod lifecycle;` in `src/lib.rs`.

Linked decisions: [0001](../decisions/0001-pure-pricing-and-lifecycle-core.md), [0006](../decisions/0006-pure-lifecycle-state-machines.md).

## Work

1. Implement `src/lifecycle/mod.rs`: `TransitionError`, `ExpectedPayment`, `VerifiedEvidence`, and `ProviderOutcome`.
2. Implement `src/lifecycle/attempt.rs`: `AttemptMode`, `AttemptClaim`, `ClaimKind`, `AttemptState`, `AttemptEvent`, `AttemptEffect`, `AttemptState::start()` and `transition_attempt()`, implementing every row and guard of the attempt transition table in [contracts/lifecycle.md](../contracts/lifecycle.md#payment-attempt-orderablelifecycleattempt).
3. Implement `src/lifecycle/operation.rs`: `OperationKind`, `OperationState`, `OperationEvent`, `OperationEffect` and `transition_operation()`, enforcing that `Sending` and `Unknown` operations never accept `Dispatch`.
4. Implement `src/lifecycle/cancellation.rs`: `CancellationState`, `CancellationEvent`, `CancellationEffect` and `transition_cancellation()` (`Recorded -> Applied -> Settled`).
5. Derive optional `serde::Serialize` and `serde::Deserialize` behind `feature = "serde"` on lifecycle states, events, effects and value types (not `TransitionError`) with snake_case tags and integer minor units, as specified in [contracts/lifecycle.md](../contracts/lifecycle.md#serialization).
6. Write exhaustive transition table tests (every legal transition and representative illegal transitions) plus `proptest` safety suites verifying all seven invariants in [contracts/lifecycle.md](../contracts/lifecycle.md#safety-invariants-tested-via-proptest-and-unit-tests).
7. Add compiling doc examples on every public lifecycle item.

## Acceptance criteria

- Every row of the `Attempt`, `Operation` and `Cancellation` transition tables in [contracts/lifecycle.md](../contracts/lifecycle.md) has a focused test asserting next state and emitted effects.
- Mismatched evidence (`amount`, `currency`, `account` or `reference`) always returns `Err(TransitionError::EvidenceMismatch)`.
- `Operation` refuses `Dispatch` from every state except `Queued`.
- Late verified payment or authorization on `Failed`/`Cancelled` never transitions to `Paid`/`Authorized` and always emits a compensation refund or void effect.
- A duplicate `VerifiedOutcome` with the same `provider_tx_id` on `Authorized` (outcome `Authorized`) or `Paid` (outcome `Paid` or `Authorized`) returns the unchanged state and no effects; a different `provider_tx_id` emits compensation.
- Cancellation claim on `Authorized` stays held on `ClaimedOperationFailed`; non-cancellation claims release.
- `proptest` executes randomized event sequences over at least 1,000 runs per machine with zero invariant violations and zero panics.
- All workspace checks (`--no-default-features`, `--all-features`, `fmt`, `clippy`, `doc`) pass.

## Evidence and handoff

Write the completion report to `docs/evidence/m04-pure-lifecycle-state-machines.md`. Consumed by [milestone 05](05-docs-audit-and-publish-gate.md).
