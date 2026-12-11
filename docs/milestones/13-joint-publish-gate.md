# Milestone 13: Joint publish gate

## Outcome

All workspace crates are audited, documented and ready to publish together as 0.1.0.

## Dependencies and ownership

Requires milestones 07 to 12. Release integrator owns the gate.

## Work

1. Rerun the milestone 05 gate for the core, extended to every crate.
2. Security review of the adapter crates: secrets handling, webhook verification, evidence building, idempotency.
3. `cargo publish --dry-run` for each crate in dependency order.

## Acceptance criteria

- Every check passes; the security review has no open findings.
- Mike approves the publish.

## Evidence and handoff

Write `docs/evidence/m13-joint-publish-gate.md`.
