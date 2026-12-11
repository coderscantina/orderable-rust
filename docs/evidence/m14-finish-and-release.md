# Milestone 14 evidence: finish and release

Run 2026-12-11 by the integrator, with one subagent for step 1. Mike gave the go for step 6 on 2026-12-11 ("finish this work with a published crate"), ahead of ticketing's staging rehearsal. Status: complete.

## Step 1: partial-capture fix, decision 0013

Commit `f2041c3`. [Decision 0013](../decisions/0013-uncollected-money-after-a-partial-capture.md).

- Public API: `SessionStage::Paid` gains the required field `uncollected: Money`, `max(0, expected.amount - captured)` when the session is paid. The `paid` stage's JSON gains a required `"uncollected"` key.
- A lowering `Requote` or `CancelLines` takes its amount off `due`, then off `uncollected`, and refunds only the rest. Authorize 100.00 and capture 80.00: cancelling a 30.00 line refunds 10.00; a requote 15.00 lower refunds nothing and leaves 5.00 uncollected.
- Files: `crates/orderable/src/session/mod.rs`, `crates/orderable/tests/session.rs`, `crates/orderable/tests/session_props.rs`, `docs/contracts/session.md`, `docs/decisions/0013-uncollected-money-after-a-partial-capture.md`, the consequences of `docs/decisions/0012-payment-form-and-requote.md`, `crates/orderable-laravel/tests/common/mod.rs`, the `requote` doc comment in `crates/orderable-laravel/src/checkout.rs`, the `requote` row of `docs/contracts/laravel.md`.
- New tests: `a_partial_capture_leaves_its_shortfall_uncollected`, `a_full_payment_leaves_nothing_uncollected`, `a_higher_requote_leaves_uncollected_alone`. Rewritten: `a_partial_capture_caps_every_cancellation` as `a_cancellation_after_a_partial_capture_refunds_only_what_was_collected`, and `a_requote_never_refunds_more_than_was_captured` as `a_lower_requote_after_a_partial_capture_refunds_nothing_uncollected`. The proptest checks the books invariant exactly, with no partial-capture exception.

## Step 2: GitHub Actions CI

Commit `529f1ed`, `.github/workflows/ci.yml`: jobs `checks` (the `AGENTS.md` check set on stable, the purity check failing unless `cargo tree` prints exactly `orderable`), `msrv` (both test runs on 1.99) and `mysql` (the `orderable-laravel` MySQL suite against `mysql:8.4` and `mariadb:11` service containers). Checked locally with a YAML parse; `actionlint` is not installed.

## Step 3: MySQL and MariaDB rerun

`cargo test -p orderable-laravel --test mysql` in throwaway containers bound to 127.0.0.1:

- `mariadb:11` (`sha256:f9c8e1499321d4fef75cd16828bfa6e64a108710ab50c27a27e27812f22afc24`): 36 passed, 0 ignored.
- `mysql:8.4` (`sha256:dda33f32f0a2dce4cdbf3ffc3ea4db2a99d8f3fa4f22ad41986995f5b9fa46e5`): 36 passed, 0 ignored.

Both containers and their volumes were removed.

## Step 4: full check set

Every command in `AGENTS.md` on rustc 1.100.0 passes: 556 passed, 0 failed, with or without default features (38 and 42 ignored: the live sandbox tests and the MySQL suite). `cargo tree` lists only `orderable`. Both test runs pass on rustc 1.99.1 in CI.

## Step 5: push

`main` pushed to https://github.com/coderscantina/orderable-rust at `4658a02`. [CI run](https://github.com/coderscantina/orderable-rust/actions/runs/48797894257): `checks`, `msrv`, `mysql (mariadb:11)` and `mysql (mysql:8.4)` all succeeded. No fix pushes.

## Step 6: crates.io

Released rev `4658a02`, tag `v0.1.0`. Published in order: `orderable`, `orderable-provider`, `orderable-stripe`, `orderable-paypal`, `orderable-mpay24`, `orderable-laravel`, each dry-run right before its publish.

- `orderable-laravel` failed its first verification build: Laravel Rust 0.3's database layer doesn't compile without a driver, and the workspace's test dependencies had always turned one on. As its manifest and README say, the crate needs a driver from the app's `laravel-rust` dependency or its own `mysql` or `sqlite` feature. It was verified and published with `--features sqlite`; the package is unchanged.
- crates.io's rate limit for new crates refused the sixth upload once; it went through after the limit lifted.

## Not verified

- The mPAY24 live run, including the tokenizer path of decision 0012: no credentials.
- docs.rs builds: they run after publishing.
