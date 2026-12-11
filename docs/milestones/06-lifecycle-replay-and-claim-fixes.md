# Milestone 06: Lifecycle replay and claim fixes

## Outcome

Replayed confirms, refunds, obligations and invoice settlements are idempotent, a captured authorization under a cancellation claim gets refunded, and capture routing and wrong-amount charges are documented.

## Dependencies and ownership

Requires milestones 01 to 05. Lifecycle engineer owns `src/lifecycle/**`, `tests/lifecycle_*.rs`, `docs/contracts/lifecycle.md` and the lifecycle part of `README.md` and `CHANGELOG.md`.

Linked decisions: [0006](../decisions/0006-pure-lifecycle-state-machines.md), [0009](../decisions/0009-lifecycle-replay-and-claim-fixes.md).

## Work

1. Update the lifecycle contract (tables, states, serialization, invariants) to decision 0009, then the code to match.
2. `ConfirmApproval` moves `RequiresAction` to `Pending`.
3. Rename `ExpiryFoundCaptured` to `FoundCaptured` and add the `Cancellation` claim row.
4. Replace running totals with id maps and add the ids to `RecordRefund`, `ObligationSucceeded` and `CancelInvoice`.
5. Document capture routing and wrong-amount charges in the contract and rustdoc.

## Acceptance criteria

- Every new or changed row has a focused test; replay with same amount is a no-op, with a different amount is `InvalidTransition`.
- The proptest suites cover replays of every keyed event and keep all invariants.
- All checks in `AGENTS.md` pass.

## Evidence and handoff

Write `docs/evidence/m06-lifecycle-replay-and-claim-fixes.md`. Consumed by milestone 07.
