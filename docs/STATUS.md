# Status

Updated 2026-12-11. Read by agents at the start of a thread; rewrite it before handing back.

## Branches

`main` is the branch of record, pushed to https://github.com/coderscantina/orderable-rust. Milestones 01 to 14 are complete and decisions 0001 to 0013 adopted. All six crates (`orderable`, `orderable-provider`, `orderable-stripe`, `orderable-paypal`, `orderable-mpay24`, `orderable-laravel`) are published on crates.io as 0.1.0 from `4658a02`, tagged `v0.1.0` ([milestone 14 evidence](evidence/m14-finish-and-release.md)). GitHub Actions runs the check set, MSRV 1.99 and the MySQL suite on MySQL 8.4 and MariaDB 11 on every push. No other branches or worktrees.

Mike lets agents merge checked work into `main` without asking. Pushing, tagging and publishing still need his go.

## Uncommitted work

None.

## Reference material

Lives outside the repo in `~/Development/references/orderable-rust/`; see [docs/README.md](README.md#reference-directory). Laravel Rust source: `~/Development/sources/laravel-rust-framework` (0.2.0; the workspace resolves 0.3.0 from the registry).

## Running

None.

## Waiting on Mike

- mPAY24 test credentials (`MPAY24_MERCHANT_ID`, `MPAY24_SOAP_PASSWORD`) for its live test and the tokenizer path of decision 0012.

## Next

1. Ticketing switches from its file:// pin to crates.io 0.1.0 (its thread was told). Fixes it finds become 0.1.1.
2. Run mPAY24 live once credentials arrive.
3. Follow-ups: `docs/development-workflow.md` still shows pre-workspace check commands and `src/` paths; PostgreSQL has no suite; the session proptest rarely reaches a cancellation after a partial capture that leaves money uncollected.
