# Implementation milestones

Mark a milestone complete only after its acceptance criteria pass and an evidence report is recorded under `docs/evidence/`.

## Sequence and gates

| ID | Milestone | Dependencies | Owner | Status |
| --- | --- | --- | --- | --- |
| 01 | [Crate foundation and core types](01-crate-foundation-and-core-types.md) | None | Foundation and release integrator | Pending |
| 02 | [Tax policies and pricing engine](02-tax-policies-and-pricing-engine.md) | 01 | Pricing engineer | Pending |
| 03 | [Serde snapshots, quote diff and refund allocation](03-serde-quote-diff-and-refund-math.md) | 02 | Pricing engineer | Pending |
| 04 | [Pure lifecycle state machines](04-pure-lifecycle-state-machines.md) | 01 | Lifecycle engineer | Pending |
| 05 | [Docs audit and 0.1.0 publish gate](05-docs-audit-and-publish-gate.md) | 03, 04 | Foundation and release integrator | Pending |

Milestone 01 starts first. Once 01 lands, milestones 02 (pricing engine) and 04 (lifecycle state machines) run in parallel in separate worktrees. Once 02 lands, milestone 03 runs (still parallel with 04 if 04 is in progress). Milestone 05 is the integrated `0.1.0` publish gate.

## Open decisions

None. Kickoff decisions `0001` through `0006` were adopted by Mike on 2026-12-10. The kickoff review raised three more, settled by Mike the same day:

1. **Public repo.** The repo will be public. Reference material (source manifest, background audit, source checkouts) lives outside the repo in the [reference directory](../README.md#reference-directory), and committed docs name the client only as "the first consumer".
2. **Absolute vouchers.** Passed as `Fixed` discounts, an intended difference from V1 recorded in [decision 0004](../decisions/0004-discount-stacking-caps-and-rounding-scope.md).
3. **Refunds by amount.** Out of v0.1. Refunds are by line quantity only; amount refunds need a decision record when a consumer asks for them.

## Known gaps

None yet.
