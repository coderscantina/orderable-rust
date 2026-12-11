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
| 06 | [Lifecycle replay and claim fixes](06-lifecycle-replay-and-claim-fixes.md) | 05 | Lifecycle engineer | Complete ([evidence](../evidence/m06-lifecycle-replay-and-claim-fixes.md)) |
| 07 | [Checkout session state machine](07-checkout-session.md) | 06, 08 | Session engineer | Complete ([evidence](../evidence/m07-checkout-session.md)) |
| 08 | [Workspace split and provider trait](08-workspace-and-provider-trait.md) | 06 | Integrator | Complete ([evidence](../evidence/m08-workspace-and-provider-trait.md)) |
| 09 | [Stripe adapter](09-stripe-adapter.md) | 08 | Provider engineer | Complete ([evidence](../evidence/m09-stripe-adapter.md)) |
| 10 | [PayPal adapter](10-paypal-adapter.md) | 08 | Provider engineer | Complete ([evidence](../evidence/m10-paypal-adapter.md)) |
| 11 | [Mpay24 adapter](11-mpay24-adapter.md) | 08 | Provider engineer | Complete ([evidence](../evidence/m11-mpay24-adapter.md)) |
| 12 | [Laravel Rust adapter](12-laravel-rust-adapter.md) | 07 to 11 | Laravel engineer | Complete ([evidence](../evidence/m12-laravel-rust-adapter.md)) |
| 13 | [Joint publish gate](13-joint-publish-gate.md) | 07 to 12 | Release integrator | Gate passed, open items before publish ([evidence](../evidence/m13-joint-publish-gate.md)) |
| 14 | [Finish and release](14-finish-and-release.md) | 13, [decision 0012](../decisions/0012-payment-form-and-requote.md) | Session engineer, Laravel engineer, release integrator | Ready to pick up. Steps 1 to 5 run without Mike; step 6 (crates.io) waits for ticketing's staging rehearsal and his go |

Milestone 01 starts first. Once 01 lands, milestones 02 (pricing engine) and 04 (lifecycle state machines) run in parallel in separate worktrees. Once 02 lands, milestone 03 runs (still parallel with 04 if 04 is in progress). Milestone 05 is the integrated `0.1.0` publish gate.

## Open decisions

None. Kickoff decisions `0001` through `0006` were adopted by Mike on 2026-12-10. The kickoff review raised three more, settled by Mike the same day:

1. **Public repo.** The repo will be public. Reference material (source manifest, background audit, source checkouts) lives outside the repo in the [reference directory](../README.md#reference-directory), and committed docs name the client only as "the first consumer".
2. **Absolute vouchers.** Passed as `Fixed` discounts, an intended difference from V1 recorded in [decision 0004](../decisions/0004-discount-stacking-caps-and-rounding-scope.md).
3. **Refunds by amount.** Out of v0.1. Refunds are by line quantity only; amount refunds need a decision record when a consumer asks for them.

Raised during implementation and settled by Mike on 2026-12-11: [decision 0007](../decisions/0007-api-and-wire-details-settled-during-implementation.md) is adopted with amendments (non-exhaustive error enums, `checked_*` money ops, flat `lifecycle` paths, `Money` accessors, `RefundTaxTotal`, gross-and-tax refund steps), and first consumer parity now uses V1's exact seat fraction for split-base tax and V1's half-cent discount rounding ([decision 0004](../decisions/0004-discount-stacking-caps-and-rounding-scope.md)). All 16 parity scenarios pass; 3 are intended differences.

Settled by Mike on 2026-12-11 after the review: [decision 0008](../decisions/0008-headless-checkout-workspace.md) widens 0.1.0 to a headless checkout workspace and [decision 0009](../decisions/0009-lifecycle-replay-and-claim-fixes.md) fixes lifecycle replays and claims. The 0.1.0 publish now waits for milestone 13.

Settled by Mike on 2026-12-11 for [milestone 14](14-finish-and-release.md): the library goes public on GitHub before crates.io, the first consumer pins a git rev there, and crates.io follows its staging rehearsal; the mPAY24 live run blocks nothing; a partial capture's uncollected money is never refunded (decision 0013, written in milestone 14); CI runs the check set, MSRV and the MySQL suite on MySQL 8.4 and MariaDB 11.

## Known gaps

- A refund step's derived net can in theory be one minor unit below zero when taxes come close to the whole portion gross (extract rates near or above 100%). The pricing contract states it; no realistic rate reaches it.
