# Milestone 07 evidence: checkout session state machine

Task branch of worktree `agent-a6cfaf6ab99c834ff`, based on `3c9ab00`. Completed 2026-12-11. Implements the session bullet of [decision 0008](../decisions/0008-headless-checkout-workspace.md) with the session decisions Mike settled on 2026-12-11. The [session contract](../contracts/session.md) is the spec.

## Behavior and files

`orderable::session` holds the frozen quote the customer accepted, offers a differing server re-quote for acceptance, runs sequential payment attempts with at most one active, emits hold effects, expires only on the consumer's `Expire`, and owns cancellations and refunds after payment. It composes `AttemptState`, `CancellationState`, `diff()` and `allocate_refund()` and copies none of their rules.

| Path | Change |
| --- | --- |
| `docs/contracts/session.md` | New: types, references, holds, transition table, forwarding rules, stored state checks, invariants, serialization |
| `crates/orderable/src/session/mod.rs` | New module: `SessionState`, `SessionStage`, `OrderCancellation`, `SessionEvent`, `SessionEffect`, `SessionState::open`, `transition_session` |
| `crates/orderable/src/lib.rs` | `pub mod session;`, a crate doc paragraph, session types named in the `serde` feature paragraph (integrator approved) |
| `crates/orderable/tests/session.rs` | 24 tests (20 without `serde`): one per table row and reading, forwarding rules, stored state checks, serde shapes |
| `crates/orderable/tests/session_props.rs` | Property suite, 1,000 random event sequences of up to 59 events |
| `crates/orderable/README.md`, `CHANGELOG.md` | Checkout session section with a doctested example, feature table, changelog line |

No other module changed and nothing outside my ownership needed a compile fix.

## Public API changes

All new, all under `orderable::session`, each with a doc test:

- `SessionState { id: String, quote: Quote, revision: u32, attempts: Vec<AttemptState>, stage: SessionStage }` and `SessionState::open(id, quote) -> Result<(SessionState, Vec<SessionEffect>), TransitionError>`.
- `SessionStage`: `Quoted { offered: Option<Quote> }`, `Paying`, `Paid { cancellations: BTreeMap<String, OrderCancellation> }`, `Expired`, `Cancelled`.
- `OrderCancellation { lines: BTreeMap<String, u32>, state: CancellationState }`.
- `SessionEvent`: `StartPayment { mode, account, quote }`, `AcceptQuote { revision }`, `Attempt { number, event: AttemptEvent }`, `Expire`, `Cancel`, `CancelLines { cancellation_id, lines }`, `RefundSucceeded { cancellation_id, operation_id, amount }`.
- `SessionEffect`: `AcquireHolds`, `ExtendHolds`, `ReleaseHolds`, `ConvertHolds` (each `{ session_id }`), `RequestQuoteAcceptance { revision }`, `Attempt { number, effect: AttemptEffect }`, `Cancellation { cancellation_id, effect: CancellationEffect }`.
- `transition_session(&SessionState, SessionEvent) -> Result<(SessionState, Vec<SessionEffect>), TransitionError>`.
- Wire: with `serde`, the shapes in the contract's serialization section. Errors reuse `lifecycle::TransitionError`; no new error type and no new dependency.

## Choices the decisions left open

1. **State shape.** `SessionState` is a struct with the shared fields (`id`, `quote`, `revision`, `attempts`) and a `stage` enum, instead of an enum repeating them in every variant. The stage serializes under `"stage"` with the usual `"type"` tag.
2. **Attempt history.** The session keeps every attempt, not only the active one. A late payment on an earlier failed attempt, or after `Expire`, still reaches that attempt and emits its compensation. Only the last attempt can be active, and only it moves the stage.
3. **Attempt reference.** Attempt `n` of session `id` expects `{id}-{n}` (for example `checkout-17-2`), set by the session when it starts the attempt. Evidence for one attempt fails `EvidenceMismatch` on every other. Amount is the accepted quote's total, account comes from `StartPayment`.
4. **Acceptance by revision.** `AcceptQuote` carries the revision of the offered re-quote, and the session counts revisions. Without it, a stale accept from an older page could accept a newer re-quote the customer never saw, which breaks "never paid on a quote the customer did not accept". A replayed accept finds nothing offered and is refused, like a replayed `ConfirmApproval`.
5. **A differing re-quote is a success, not an error.** It stores the offered quote and emits `RequestQuoteAcceptance`, so it cannot be an `Err` (errors change nothing). `StartPayment` is refused while a re-quote waits.
6. **Holds.** Acquired at `open` (the customer accepted the quote) and re-acquired on `AcceptQuote`, since the lines may differ. Extended when an attempt starts that is not paid at once. Kept after a failed or cancelled attempt, so a retry keeps the seats. Released on `Expire` and `Cancel`; converted with a fourth effect, `ConvertHolds`, when the session reaches `Paid`. I added `ConvertHolds` because otherwise the conversion would hide in `FinalizeOrder` or `MarkOrderPaid`, and the property suite could not check that holds end exactly once.
7. **Expiry.** `Expire` (and `Cancel`) only from `Quoted`: refused while any attempt is active (`Pending`, `RequiresAction`, `Unknown`, `Authorized`, including an unpaid invoice) and after payment. A `Pending` or `RequiresAction` attempt may still collect money, so the consumer settles the attempt first, for example `VerifiedCancel` after a provider lookup.
8. **Customer cancel before payment** is its own event and terminal stage (`Cancel`, `Cancelled`), next to `Expire`, so consumers can tell a timeout from a cancel.
9. **Forwarding rules.** The session refuses three attempt events: `RecordRefund` (refunds go through `RefundSucceeded` so the attempt's refunds and the cancellations' obligations stay one ledger), `CancelInvoice` with a non-zero `new_amount_due` (it would lower the amount below the accepted quote), and `AcquireClaim` of kind `Cancellation` (the session models no cancellation before payment, so a void under it would skip `UnwindProvisionalOrder`).
10. **Cancellations after payment.** `CancelLines` takes line quantities as `BTreeMap<String, u32>` (serializable, no duplicate keys) instead of `RefundLine`, which does not serialize. It records and applies the `CancellationState` in one step and keys it by `cancellation_id`; the same id with the same lines is a replay. History for `allocate_refund` comes from earlier cancellations' lines. `OverRefund` maps to `OverSettlement`, other pricing errors to `InvalidTransition`. All obligations together are capped by the paid attempt's `captured`, which also covers a partial capture.
11. **One refund, two ledgers.** `RefundSucceeded` sends `RecordRefund` to the paid attempt and `ObligationSucceeded` to the cancellation in the same transition. An operation id known to one ledger and not the other (for example reused across cancellations) is refused.
12. **Stored state checks.** Every transition first checks: non-empty id, revision at least 1, references `{id}-{n}`, every earlier attempt ended, and the stage matches the last attempt (active on `Paying`, paid on `Paid`, ended otherwise) with its amount equal to the accepted total on `Paying` and `Paid`. A broken state returns `InvalidTransition`.

## Checks run

Toolchain: rustc 1.100.0 (0ef1bc386 2026-11-09). `CARGO_TARGET_DIR=$HOME/.cache/orderable-m07-target`, removed afterwards.

| Command | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| `cargo clippy --all-targets --no-default-features -- -D warnings` | pass |
| `cargo clippy --all-targets --all-features -- -D warnings` | pass |
| `cargo test --no-default-features` | pass, 20 session tests, session property suite, 134 core doc tests |
| `cargo test --all-features` | pass, 24 session tests, session property suite (1,000 cases), 138 core doc tests |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` | pass |
| `cargo tree -e normal --no-default-features -p orderable` | only `orderable` |

The workspace-wide `cargo tree` also lists `orderable-provider` depending on `orderable`, as since milestone 08. The workspace manifest's unused dependency warnings predate this milestone.

A one-off coverage count over the 1,000 property cases (removed afterwards) showed 576 started attempts, 276 offered re-quotes, 123 acceptances, 216 attempts ending back in `Quoted`, 182 attempts paying the session plus 11 free orders, 204 steps with more than one attempt, 148 cancellations after payment, 53 refunds with 16 cancellations settled, 291 compensation effects, 65 expiries and 83 cancels. Every step checks: at most one active attempt and only the last, the accepted quote is the opening one or one accepted by revision, a paid session's attempt amount equals the accepted total, refunds and obligations stay within `captured` and agree, references are `{id}-{n}`, and holds end exactly once and are held exactly while `Quoted` or `Paying`.

Not verified: MSRV 1.99, no 1.99 toolchain installed.

## Follow-ups

- Partial invoice cancellation before full payment is refused through the session. The first consumer's partner invoices may need it; it would need the session to record which lines were dropped (likely a `CancelLines` before payment that lowers the attempt's amount).
- Cancellations before payment are not modeled: an authorized attempt is unwound with a `Void` or `Expiry` claim, then the session is cancelled. A full or partial cancellation of an authorized order under a `Cancellation` claim would need its own rows.
- `docs/milestones/README.md` still marks 07 as planned; it is a shared file for the integrator.
