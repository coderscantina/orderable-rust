# Status

Updated 2026-12-13 (wallet sessions). Read by agents at the start of a thread; rewrite it before handing back.

## Branches

`orderable-provider` 0.1.1, `orderable-mpay24` 0.1.1 and `orderable-laravel` 0.1.2 (`Provider::wallet_session`, mPAY24's Apple Pay and Google Pay tokens, `Checkout::wallet_session`, [decision 0017](decisions/0017-provider-wallet-sessions.md)) are published on crates.io from `c2decee` on 2026-12-13, tagged `orderable-provider-v0.1.1`, `orderable-mpay24-v0.1.1` and `orderable-laravel-v0.1.2`. The mPAY24 wallet calls follow mPAY24's documentation and were tested against fixtures only, never against mPAY24. Ticketing pins all three (ticketing decision 0049).

`orderable-stripe` 0.1.1 (`Stripe::excluding`, `Stripe::enabled_payment_method_types`, [decision 0016](decisions/0016-stripe-method-exclusions.md)) is published on crates.io from `f9a224f`, tagged `orderable-stripe-v0.1.1`, on 2026-12-13. Stripe dropped `payment_method_types` in API version `2026-09-30`; exclusions replace it. Its live tests ran for the first time against Mike's Stripe sandbox and pass (3 of 3). Ticketing pins it at `=0.1.1` for its Stripe checkout (ticketing decision 0048).

`orderable` 0.1.1 (`Money::allocate`, `RefundTaxTotal::base`, [decision 0015](decisions/0015-public-allocation-and-refund-tax-bases.md)) is published on crates.io from `8e44593`, tagged `orderable-v0.1.1`, on 2026-12-13. Ticketing pins it at `=0.1.1`.

`main` is the branch of record, pushed to https://github.com/coderscantina/orderable-rust. Milestones 01 to 14 are complete and decisions 0001 to 0014 adopted. All six crates (`orderable`, `orderable-provider`, `orderable-stripe`, `orderable-paypal`, `orderable-mpay24`, `orderable-laravel`) are published on crates.io as 0.1.0 from `4658a02`, tagged `v0.1.0` ([milestone 14 evidence](evidence/m14-finish-and-release.md)). `orderable-laravel` 0.1.1 (webhook confirm and `cancel_attempt`, [decision 0014](decisions/0014-webhook-confirm-and-cancel-attempt.md)) is published from `9d040b7`, tagged `orderable-laravel-v0.1.1`. GitHub Actions runs the check set, `cargo-semver-checks`, MSRV 1.99 and the MySQL suite on MySQL 8.4 and MariaDB 11 on every push. Release tags publish through `.github/workflows/release.yml` with crates.io trusted publishing, after Mike approves the run in the `release` environment; all six crates trust that workflow and environment on crates.io ([release process](development-workflow.md#release-process-for-cratesio)). No other branches or worktrees.

Mike lets agents merge checked work into `main` without asking. Pushing, tagging and publishing still need his go.

## Uncommitted work

None.

## Reference material

Lives outside the repo in `~/Development/references/orderable-rust/`; see [docs/README.md](README.md#reference-directory). Laravel Rust source: `~/Development/sources/laravel-rust-framework` (0.2.0; the workspace resolves 0.3.0 from the registry).

## Running

None.

## Waiting on Mike

- mPAY24 test credentials (`MPAY24_MERCHANT_ID`, `MPAY24_SOAP_PASSWORD`) for its live test, the tokenizer path of decision 0012 and the wallet tokens of decision 0017.

## Next

1. Ticketing pins `orderable-laravel = "=0.1.1"` (its thread was told). Further fixes it finds become the next patch release.
2. Run mPAY24 live once credentials arrive.
3. After the first release through CI, Mike revokes the old crates.io publish tokens.
4. Follow-ups: a PayPal sandbox run of the webhook confirm needs a public URL and was skipped for now; PostgreSQL has no suite; the session proptest rarely reaches a cancellation after a partial capture that leaves money uncollected.
