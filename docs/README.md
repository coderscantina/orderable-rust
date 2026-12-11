# Orderable development handoff

A Rust workspace (MIT on crates.io). The pure `orderable` core turns line items, tax policies and discounts into an exact, verifiable quote and provides payment-attempt, operation, cancellation and checkout session state machines. Adapter crates connect it to Stripe, PayPal, mPAY24 and Laravel Rust ([decision 0008](decisions/0008-headless-checkout-workspace.md)). Consumers own carts, catalog, their checkout endpoints and their order model.

## Read in this order

1. [Technical briefing](technical-briefing.md): scope, architecture, modules, public API, MSRV, dependencies and release process.
2. [Pricing contract](contracts/pricing.md): exact integer math, four tax policies, discounts, quote invariants, refund allocation, `diff()` and `serde` wire format.
3. [Lifecycle contract](contracts/lifecycle.md): pure state transition tables and safety invariants for `Attempt`, `Operation` and `Cancellation`.
   - [Session contract](contracts/session.md): the checkout session that composes them.
   - [Provider contract](contracts/providers.md): the `Provider` trait, evidence rules and each adapter's rules.
   - [Laravel contract](contracts/laravel.md): tables, transactions, outbox, routes and jobs of `orderable-laravel`.
4. [Milestone index](milestones/README.md): dependency order, parallel work, status and milestone briefs.
5. [Development workflow](development-workflow.md): roles, ownership, parallel worktrees, testing strategy and completion report.
6. Decisions: [0001](decisions/0001-pure-pricing-and-lifecycle-core.md), [0002](decisions/0002-exact-money-and-single-currency-quotes.md), [0003](decisions/0003-closed-tax-policies-and-component-identity.md), [0004](decisions/0004-discount-stacking-caps-and-rounding-scope.md), [0005](decisions/0005-quote-snapshot-and-diff-verification.md), [0006](decisions/0006-pure-lifecycle-state-machines.md), [0007](decisions/0007-api-and-wire-details-settled-during-implementation.md), [0008](decisions/0008-headless-checkout-workspace.md), [0009](decisions/0009-lifecycle-replay-and-claim-fixes.md), [0010](decisions/0010-final-hardening-round.md), [0011](decisions/0011-captured-void-and-failed-void-recheck.md), [0012](decisions/0012-payment-form-and-requote.md), [0013](decisions/0013-uncollected-money-after-a-partial-capture.md), [0014](decisions/0014-webhook-confirm-and-cancel-attempt.md). Read the ones your milestone links.

## Requirements that drive the design

| Constraint | Consequence |
| --- | --- |
| MIT on crates.io as `orderable`, Edition 2024, MSRV 1.99 | Zero required runtime dependencies, optional `serde`, `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, compiling doc examples. |
| Pure core, I/O in adapters | The core has no I/O, async, database, locks, HTTP or provider code; adapter crates hold it and never build payment evidence from callback fields. |
| First consumer parity | Per-seat gross pricing, split-base VAT extraction, per-line deductible caps on percent and fixed discounts, scope-matched percent rounding, per-tax-id totals. |
| Exact money and snapshots | `i64` minor units, `i128` intermediate math, string-parsed rates, half-up rounding, largest-remainder allocation, float-free `schema_version = 1` JSON and `diff()`. |
| Safe payment transitions | Pure `Attempt`, `Operation` and `Cancellation` state machines enforce verified evidence, `unknown` handling, late-payment compensation and refund limits. |

## References

The legacy PHP library `neon-orderable` V1 (`v0.9.16`, `5971c180`), its rewrite V2 (`milestone/02-03`, `46791e10`) and the first consumer's shop at a pinned revision are proprietary references used only for parity verification.

## Reference directory

Proprietary reference material lives outside the repo, on each development machine, at `~/Development/references/orderable-rust/`. Every checkout and worktree can read it by that absolute path; nothing in it is ever committed or quoted into public files.

| Path | Contents |
| --- | --- |
| `manifest.json` | Repository locations and pinned revisions of the three references |
| `research/neon-orderable-next.md` | Background audit of V1, V2 and the first consumer's usage |
| `checkouts/` | Source checkouts at the pinned revisions, created on demand for parity runs |

If the directory is missing on a machine, ask Mike rather than reconstructing it.

## Evidence and status

Milestone completion reports go under `docs/evidence/` as `mNN-<slug>.md`. Each report states the revision, commands run, toolchain versions, results and anything not verified. Real customer data, secrets and pinned source checkouts stay outside Git.
