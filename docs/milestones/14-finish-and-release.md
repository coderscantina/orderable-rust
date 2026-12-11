# Milestone 14: Finish and release

## Outcome

orderable 0.1.0 is finished: a partial capture no longer refunds money that was never collected, CI checks every push, `main` is public on https://github.com/coderscantina/orderable-rust, and ticketing knows the rev to move to. The crates.io release is written out as a runbook and waits for Mike.

Ticketing, the first consumer, already builds against orderable through a git dependency pinned at a local `file://` rev (`a08781d`). It needs the public remote to keep doing that from its own CI and staging.

## Dependencies and ownership

Requires milestone 13. Settled by Mike on 2026-12-11; nothing in this brief waits on a decision.

Linked decisions: [0012](../decisions/0012-payment-form-and-requote.md), and 0013, which step 1 writes.

| Role | Owns |
| --- | --- |
| Session engineer (step 1) | `crates/orderable/src/session/mod.rs`, `crates/orderable/tests/session.rs`, `crates/orderable/tests/session_props.rs`, `docs/contracts/session.md`, `docs/decisions/0013-uncollected-money-after-a-partial-capture.md`, the "Consequences" list of `docs/decisions/0012-payment-form-and-requote.md` |
| Laravel engineer (step 1, only what the new field touches) | `crates/orderable-laravel/tests/common/mod.rs`, the `requote` doc comment in `crates/orderable-laravel/src/checkout.rs`, the `requote` row of `docs/contracts/laravel.md` |
| Release integrator (steps 2 to 6) | `.github/workflows/ci.yml`, `docs/evidence/m14-finish-and-release.md`, and the shared files below |

Shared files go through the integrator, per `AGENTS.md`: the root `Cargo.toml`, `crates/orderable/src/lib.rs`, `crates/orderable/src/error.rs`, `docs/milestones/README.md`. The integrator also owns `AGENTS.md`, `docs/README.md` (the decision list gains 0013), `docs/STATUS.md`, every `CHANGELOG.md` and the `include` lists of the crate manifests. Step 1 and step 2 share no files and can run in parallel worktrees.

Before the run starts, the integrator adds one line to `AGENTS.md`: milestone 14's push of `main` to `origin` is pre-approved once steps 1 to 4 pass; tags and crates.io publishes still need Mike.

## Public API

One change, a semver decision recorded in 0013:

- `orderable::session::SessionStage::Paid` gains a required field `uncollected: Money`. It changes struct-literal construction and exhaustive patterns on `Paid`, and adds the required key `"uncollected"` to the `paid` stage's JSON. Stored sessions from before don't load; nothing is deployed.

No other public item changes. `orderable-laravel` code reads `Paid` with `..` and needs no change beyond its docs and one test destructure.

## Work

Do the steps in this order. Each ends on its "Done when".

### 1. Partial-capture fix, decision 0013

Today, after a partial capture (authorize 100.00, `CaptureSucceeded` with `captured` 80.00), a lowering `Requote` or a `CancelLines` refunds the full difference although 20.00 was never collected. `within_captured` only stops a refund once obligations pass `captured`, as `a_partial_capture_caps_every_cancellation` in `crates/orderable/tests/session.rs` shows.

The fix:

- `SessionStage::Paid` gains `uncollected: Money`: money the merchant didn't collect. It is never owed by the customer and never shown as owed; that is `due`.
- When the session reaches `Paid`, `uncollected = max(0, expected.amount - captured)` of the paid attempt. That is 20.00 in the example and zero after a full payment, a free order, or an invoice settled in full. An invoice requote whose settlements exceed the new total refunds the excess as today and sets `uncollected` to zero. Every place that builds a `Paid` stage sets it: `paid_stage` (start of a free order, a forwarded attempt event that pays) and `requote_invoice`. `paid_stage` needs the paid attempt to compute it.
- A lowering requote or a `CancelLines` takes its amount off `due` first, then off `uncollected`, and refunds only the rest. Extend `offset_due` in `session/mod.rs` to the two pools and return both new amounts. A raising requote adds to `due` only and leaves `uncollected` alone. `RefundSucceeded` keeps it as it is. `within_captured` stays as the guard.
- Example to pin in a unit test: 100.00 authorized, 80.00 captured, `uncollected` 20.00. Cancelling lines worth 30.00 leaves `uncollected` 0 and refunds 10.00. A requote 15.00 lower instead leaves `uncollected` 5.00 and refunds nothing.

Update, all in the same change:

- `docs/contracts/session.md`:
  - The `Paid` bullet under `SessionStage` names `uncollected` beside `due`.
  - Every transition table row that builds `Paid` (free start, the `Paying` rows that pay, the paid invoice requote) sets `uncollected`. The `CancelLines` row and both paid `Requote` rows offset `due`, then `uncollected`.
  - The table readings on `due` and partial capture, and the `### Requotes` section, including the sentence that a refund past `captured` "needs a partial capture". Add the example above.
  - Stored state checks: on `Paid`, `uncollected` is in the quote's currency and not negative.
  - Invariant 8 becomes exact: `quote.total()` minus the gross of the lines cancelled against it equals `captured` minus every `obligations_total` plus `due` plus `uncollected`. Drop the "plus what a partial capture left uncollected" clause.
  - Invariant 9 covers both pools: neither `due` nor `uncollected` is ever negative, and a cancellation or requote that owes a new refund leaves both at zero.
  - Serialization: `Paid` carries `uncollected` as required `Money`; extend the `paid` JSON example.
- `crates/orderable/src/session/mod.rs`: the field with a doc comment, the stored-state check in `check`, and the doc example that builds or matches `Paid` if any. Every public item keeps a compiling example.
- `crates/orderable/tests/session_props.rs`: the books check in `check` (around the `model.balance` block) asserts the exact invariant 8 with `uncollected` and no first-payment special case; the invariant 9 assertion also requires `uncollected` to be zero when a new refund is owed.
- `crates/orderable/tests/session.rs`: rewrite `a_partial_capture_caps_every_cancellation` to the new behaviour, and add one focused test per rule: `uncollected` set on a partial capture, zero on a full payment, cancellation offsets it, lowering requote offsets it, raising requote leaves it.
- `orderable-laravel`: refund amounts come from the session, so its code doesn't change. Fix the `SessionStage::Paid { cancellations, due }` destructure in `tests/common/mod.rs`, and say "off `due`, then off `uncollected`" in the `Checkout::requote` doc comment and the `requote` row of `docs/contracts/laravel.md`. Add a laravel scenario only if a laravel code path turns out to change; then add it to both `tests/sqlite.rs` and `tests/mysql.rs`.
- `docs/decisions/0012-payment-form-and-requote.md`: replace the "Consequences" bullet "After a partial capture, a lowering requote or `CancelLines` still refunds the full difference..." with one that says decision 0013 fixed it.
- `docs/decisions/0013-uncollected-money-after-a-partial-capture.md`: same sections as 0012 (Problem, Choice, Rejected alternatives, Consequences, Affected contracts). Status: "Adopted by Mike on 2026-12-11." Rejected alternatives at least: folding the shortfall into `due` (it would read as owed by the customer), and lowering the attempt's `expected.amount` (breaks evidence replays, as 0012 already rejected). Consequences: the new required stored field, and that ticketing never captures partly, so its behaviour doesn't change.
- `crates/orderable/CHANGELOG.md`: the `session` bullet says a partial capture's shortfall is never refunded.
- `docs/README.md`: add 0013 to the decision list.

Done when the full `AGENTS.md` check set passes, the proptest runs with the exact invariant 8, and `grep -rn "partial capture left uncollected\|still refunds the full difference" docs crates` finds nothing.

### 2. GitHub Actions CI

One workflow, `.github/workflows/ci.yml`, on pushes to `main` and on pull requests. No secrets: the live sandbox tests stay ignored and run by hand. Cache cargo with one cache action keyed by job; check the current major versions of the actions you use before pinning them.

Jobs:

- **checks**, stable toolchain with `rustfmt` and `clippy`: every command of the `AGENTS.md` check set, unchanged, including `RUSTDOCFLAGS="-D warnings"` for `cargo doc` and the purity check. `cargo tree` exits 0 either way, so the step compares its output and fails unless it is exactly one line naming `orderable`.
- **msrv**, toolchain 1.99: `cargo test --workspace --all-features` and `cargo test --workspace --no-default-features`.
- **mysql**, a matrix over the service images `mysql:8.4` and `mariadb:11`, each with a root password, a database `orderable_test`, port 3306 and a health check, so the job waits until the server answers. Set `DATABASE_URL=mysql://root:<password>@127.0.0.1:3306/orderable_test` in the job's `env`, so it is set when `build.rs` runs: the suite only compiles in with the `orderable_database_url` cfg. Run `cargo test -p orderable-laravel --test mysql`. The root user creates the per-test databases, which the suite needs (see the header of `crates/orderable-laravel/tests/mysql.rs`).

Done when the workflow file passes a local syntax check (`actionlint` if installed, otherwise a YAML parse) and a local run of the mysql job's command, against the step 3 containers, shows 0 ignored. The green run on GitHub is checked in step 5.

### 3. MySQL and MariaDB rerun locally

The suite last passed before decision 0012. Run it on both images, which are cached locally. For each of `mariadb:11` and `mysql:8.4`:

```bash
pw=$(openssl rand -hex 16)
docker run -d --name orderable-m14-mariadb -p 127.0.0.1::3306 \
  -e MARIADB_ROOT_PASSWORD=$pw -e MARIADB_DATABASE=orderable_test mariadb:11
port=$(docker port orderable-m14-mariadb 3306/tcp | head -1 | cut -d: -f2)
# wait until the server accepts connections, then:
DATABASE_URL="mysql://root:$pw@127.0.0.1:$port/orderable_test" \
  cargo test -p orderable-laravel --test mysql
docker rm -f -v orderable-m14-mariadb
```

`mysql:8.4` takes `MYSQL_ROOT_PASSWORD` and `MYSQL_DATABASE`. Bind to `127.0.0.1` only, with a random host port. Remove every container and its volumes, also after a failure, and record the container names so you remove only yours. A `DATABASE_URL` change rebuilds the crate through `build.rs`.

Done when both runs report every `tests/mysql.rs` test passed and 0 ignored (36 today, plus any scenario step 1 adds), `docker ps -a` shows no `orderable-m14-*` container, and the counts are in the evidence.

### 4. Full check set

Run every command under "Checks" in `AGENTS.md` on the integration branch after steps 1 and 2 are merged, on stable, plus both `cargo test` runs on 1.99.

Done when every command passes. Record the toolchain versions and the test counts (passed, ignored).

### 5. Push and tell ticketing

Merge the integration branch into `main`. Mike pre-approved this push for this milestone only, once steps 1 to 4 are green:

```bash
git push -u origin main
```

Push `main` only. No tag, no publish, no other branch.

Then watch the CI run for the pushed rev (`gh run list --branch main`, `gh run watch <id>`). If a job fails, fix it on `main` with the full check set green again and push again; the pre-approval covers these fix pushes. A failure you can't explain from the logs goes to Mike instead of a workaround.

Once CI is green, send ticketing's T3 thread `a0c76445-ee18-4f55-8863-86c2c64a68db` one short message through the `t3_thread_send` tool (load it with `ToolSearch` first). It says:

- the repo: https://github.com/coderscantina/orderable-rust,
- the pushed rev (full hash),
- what changed since `a08781d`, the rev it pins: Stripe's `confirm` only reads the PaymentIntent now (ticketing doesn't use Stripe), and `SessionStage::Paid` has a new required stored field `uncollected` (decision 0013; ticketing never captures partly, so only stored test sessions are affected),
- that ticketing decides when to bump.

Done when `origin/main` equals local `main`, the CI run for that rev is green on every job, and the message is sent.

### 6. crates.io release runbook (gated)

Run this step only after ticketing's staging rehearsal has run the library AND Mike says go. This milestone's run stops before it and reports.

1. Rerun the full check set on `main` and confirm CI is green for the rev you release.
2. CHANGELOG entries for 0.1.0: date the `## [0.1.0] - Unreleased` heading in `crates/orderable/CHANGELOG.md`. The other five crates have no `CHANGELOG.md`; add one each with a short 0.1.0 entry and add `"/CHANGELOG.md"` to each manifest's `include`. Commit, and push `main` with Mike's go.
3. `cargo publish --dry-run -p orderable` and `cargo package -p <crate> --list` for every crate. The other crates' dry runs resolve only once their workspace dependencies are on crates.io (milestone 13 evidence), so dry-run each one right before its publish.
4. Publish in this order: `orderable`, `orderable-provider`, `orderable-stripe`, `orderable-paypal`, `orderable-mpay24`, `orderable-laravel`. Stop at the first failure and report it.
5. `git tag -a v0.1.0 -m "orderable 0.1.0"` on the released rev, then `git push origin v0.1.0`.

Done when all six crates show 0.1.0 on crates.io, the tag is on `origin`, and the evidence records the published rev.

## Out of scope

- The mPAY24 live sandbox run and its tokenizer path. It waits on credentials, blocks nothing and stays in `docs/STATUS.md`.
- Any change in the ticketing repo.
- PostgreSQL: no suite and no CI job.

## Acceptance criteria

- Steps 1 to 5 are done by their "Done when".
- Every contract change of step 1 has a focused test, and the session proptest checks invariant 8 exactly.
- Step 6 has not run, and the hand-back asks Mike for its go.

## Evidence and handoff

Write `docs/evidence/m14-finish-and-release.md` in the [completion report](../development-workflow.md#completion-report) shape. It records:

- Step 1: every file touched, the public API change, the new and rewritten tests by name.
- Step 3: per image, the image tag and digest, the passed and ignored counts, and that the containers and volumes are gone. No passwords or ports.
- Step 4: every command, toolchain versions (stable and 1.99.x), test counts.
- Step 5: the pushed rev, the CI run URL and its result per job, any fix pushes, and that the ticketing message was sent.
- Step 6: "not run, waits for ticketing's staging rehearsal and Mike's go".

Close out with the integrator: add row 14 to `docs/milestones/README.md` with status "Pushed, release waits for Mike"; while there, drop the two known gaps the repo has closed (MSRV is verified on 1.99.1, every manifest has `repository`). Rewrite `docs/STATUS.md`: `main` pushed and its rev, CI green, waiting on Mike for step 6 and on mPAY24 credentials.

Hand back to Mike with: the go needed for step 6, the pushed rev and CI run, the MySQL and MariaDB counts, and what wasn't verified.
