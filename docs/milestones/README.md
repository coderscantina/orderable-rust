# Implementation milestones

Mark a milestone complete only after its acceptance criteria pass and an evidence report is recorded under `docs/evidence/`.

## Sequence and gates

| ID | Milestone | Dependencies | Owner | Status |
| --- | --- | --- | --- | --- |
| 01 | [Crate foundation and core types](01-crate-foundation-and-core-types.md) | None | Foundation and release integrator | Complete ([evidence](../evidence/m01-crate-foundation.md)) |
| 02 | [Tax policies and pricing engine](02-tax-policies-and-pricing-engine.md) | 01 | Pricing engineer | Complete ([evidence](../evidence/m02-tax-policies-and-pricing-engine.md)) |
| 03 | [Serde snapshots, quote diff and refund allocation](03-serde-quote-diff-and-refund-math.md) | 02 | Pricing engineer | Complete ([evidence](../evidence/m03-serde-diff-refund-math.md)) |
| 04 | [Pure lifecycle state machines](04-pure-lifecycle-state-machines.md) | 01 | Lifecycle engineer | Complete ([evidence](../evidence/m04-pure-lifecycle-state-machines.md)) |
| 05 | [Docs audit and 0.1.0 publish gate](05-docs-audit-and-publish-gate.md) | 03, 04 | Foundation and release integrator | Gate passed, awaiting publish approval ([evidence](../evidence/m05-publish-gate.md)) |

Milestone 01 starts first. Once 01 lands, milestones 02 (pricing engine) and 04 (lifecycle state machines) run in parallel in separate worktrees. Once 02 lands, milestone 03 runs (still parallel with 04 if 04 is in progress). Milestone 05 is the integrated `0.1.0` publish gate.

## Open decisions

None. Kickoff decisions `0001` through `0006` were adopted by Mike on 2026-12-10. The kickoff review raised three more, settled by Mike the same day:

1. **Public repo.** The repo will be public. Reference material (source manifest, background audit, source checkouts) lives outside the repo in the [reference directory](../README.md#reference-directory), and committed docs name the client only as "the first consumer".
2. **Absolute vouchers.** Passed as `Fixed` discounts, an intended difference from V1 recorded in [decision 0004](../decisions/0004-discount-stacking-caps-and-rounding-scope.md).
3. **Refunds by amount.** Out of v0.1. Refunds are by line quantity only; amount refunds need a decision record when a consumer asks for them.

Raised during implementation, open since 2026-12-10, recorded in [decision 0007](../decisions/0007-api-and-wire-details-settled-during-implementation.md) (Proposed):

4. **Adopt 0007.** The API, wire and error details the implementation settled where the contracts were silent. Recommendation: adopt.
5. **`#[non_exhaustive]` on `Error` and `TransitionError`.** Recommendation: yes for both before 0.1.0, keep state, event and effect enums exhaustive.
6. **Two one-cent parity rows** (`capped_percent_two_ticket_types`, `first_applicable_voucher_wins`). Recommendation: keep the contract and record them as intended differences, since V1 taxes from fractional-cent bases.
7. **Pre-0.1.0 API shape** from the [m05 audit](../evidence/m05-publish-gate.md): quote types return `i64` while refund types return `Money`; `AllocationPlan::tax_totals()` returns tuples; lifecycle items have two public paths; `Money::add`/`sub` versus std's `checked_*` names. Recommendation: settle all four before publishing, since each is breaking afterwards: `Money` on refund stays, named `TaxTotal` type, private lifecycle submodules, rename to `checked_add`/`checked_sub`/`checked_mul`.
8. **Per-seat refund rounding.** Refunding one of three 100.00 seats can return 100.01 because net and tax round separately. Recommendation: round gross and tax per step and derive net as their difference, so even splits refund even amounts; this changes the refund rule in the pricing contract.

## Known gaps

- MSRV 1.99 is unverified: only rustc 1.100 is installed. The newest feature used is let chains (1.88).
- `Cargo.toml` has no `repository` until the git remote exists.
