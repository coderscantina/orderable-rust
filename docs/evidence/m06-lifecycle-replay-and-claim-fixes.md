# Milestone 06 evidence: lifecycle replay and claim fixes

Task branch of worktree `agent-a4f9ab5c03534453f`, based on `8e5bb89`. Completed 2026-12-11. Implements [decision 0009](../decisions/0009-lifecycle-replay-and-claim-fixes.md).

## Behavior and files

Replayed confirms, settlements, refunds and obligations no longer count twice, a capture found under a `Cancellation` claim is refunded, and capture routing and wrong-amount charges are documented.

| Path | Change |
| --- | --- |
| `docs/contracts/lifecycle.md` | Idempotency keys section, capture routing and wrong-amount rules, updated states, rows, readings, invariants 5 and 7, new invariant 8, id map serialization |
| `src/lifecycle/mod.rs` | Crate-internal `Keyed` map type, `sum`, `record` and `replayed` helpers; wrong-amount note on `VerifiedEvidence` |
| `src/lifecycle/attempt.rs` | Id maps on `Pending` and `Paid` (`Paid` keeps the invoice settlements), `settled()` and `refunded()`, `ConfirmApproval` to `Pending`, `FoundCaptured`, ids on `RecordRefund`, `CancelInvoice`, `RecordManualRefund` |
| `src/lifecycle/cancellation.rs` | `settled_obligations` map on `Applied` and `Settled`, `obligations_settled()`, id on `ObligationSucceeded` |
| `tests/lifecycle_attempt.rs` | 39 tests (was 32): replays, including after full payment, corrupt maps, confirm, found capture under each claim kind, manual refund id |
| `tests/lifecycle_cancellation.rs` | 11 tests (was 8): replay, replay after settling, corrupt map |
| `tests/lifecycle_props.rs` | Keyed events drawn from three ids plus the empty id, half replaying the counted amount; invariant 8 checked on every step |
| `tests/end_to_end.rs` | Ids added to `RecordRefund` and `ObligationSucceeded` so it compiles (outside lifecycle ownership, three lines) |
| `README.md`, `CHANGELOG.md` | Lifecycle paragraph and changelog line |

## Public API changes

All breaking, free while 0.1.0 is unpublished.

- `AttemptState::Pending.settled: Money` is now `settlements: BTreeMap<String, Money>`, keyed by `RecordSettlement.reference`.
- `AttemptState::Paid.refunded: Money` is now `refunds: BTreeMap<String, Money>`, keyed by `RecordRefund.operation_id` or `CancelInvoice.refund_id`.
- `AttemptState::Paid` gains `settlements: BTreeMap<String, Money>`, carried over from `Pending` (empty for other modes).
- `CancellationState::Applied.obligations_settled: Money` is now `settled_obligations: BTreeMap<String, Money>`, and `CancellationState::Settled` gains `settled_obligations` too (empty when `Apply` settles a zero total).
- New `AttemptState::settled()` (on `Pending` and `Paid`), `AttemptState::refunded()` and `CancellationState::obligations_settled()` (on `Applied` and `Settled`), each `-> Option<Money>`, with doc tests.
- `AttemptEvent::RecordRefund` gains `operation_id: String`; `AttemptEvent::CancelInvoice` gains `refund_id: String`; `AttemptEffect::RecordManualRefund` gains `refund_id: String`; `CancellationEvent::ObligationSucceeded` gains `operation_id: String`.
- `AttemptEvent::ExpiryFoundCaptured` is renamed `FoundCaptured { captured }`.
- Wire: id maps serialize as JSON objects from id to `Money`, and their keys are required on deserialize.

## Choices the decision left open

1. The accessors return `Option<Money>`: `None` outside their state, or when a stored entry is not positive, is in another currency, or the sum does not fit `i64`.
2. Stored entries must be positive, not only non-negative, since every counted amount passed the positive-amount guard. A corrupt entry returns `InvalidTransition`; a sum past `i64` returns `OverSettlement`, like `add_within`.
3. Guard order is evidence, mode, claim, then id (empty, stored map, replay), then amount.
4. `CancelInvoice` requires a non-empty `refund_id` even when nothing is refunded. A later `RecordRefund` with that id and amount is a replay.
5. Every replay with a known id and the same amount is a no-op, including the final one, so the terminal states keep their maps (per the coordinator, following decision 0009). `Cancelled` keeps no map, so a settlement replayed after a full `CancelInvoice` returns `InvalidTransition`.
6. `FoundCaptured` with no claim, or under a `Capture` or `Void` claim, returns `ClaimConflict`, matching the other claim events. The refund it emits under a `Cancellation` claim is keyed by the authorization's `provider_tx_id`.
7. The property suite found that this refund carries `captured`, while a later `VerifiedLatePayment` for the same `provider_tx_id` carries `expected.amount`. After a partial capture the two differ, which breaks the literal invariant 7. I wrote the exception into invariant 7 (the consumer's unique index keeps the first) instead of changing behavior.

## Checks run

Toolchain: rustc 1.100.0 (0ef1bc386 2026-11-09). Isolated `CARGO_TARGET_DIR`.

| Command | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| `cargo clippy --all-targets --no-default-features -- -D warnings` | pass |
| `cargo clippy --all-targets --all-features -- -D warnings` | pass |
| `cargo test --no-default-features` | pass, 126 doc tests |
| `cargo test --all-features` | pass, 39 attempt, 11 cancellation, 3 property suites, 129 doc tests |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` | pass |
| `cargo tree -e normal --no-default-features` | only `orderable` |

A one-off coverage count (removed afterwards) over 1,000 runs per suite showed replays of every keyed event: 18 same-amount and 28 changed-amount settlement replays, 129 and 110 refund replays, 128 and 252 obligation replays, 20 partial invoice cancels that recorded a manual refund, and 87 found captures under a `Cancellation` claim.

Not verified: MSRV 1.99, no 1.99 toolchain installed.

## Follow-ups

- `FoundCaptured` refunds `captured` against the authorization's `provider_tx_id`. A provider that gives the capture its own id may need the capture id on the event instead; worth checking against the first consumer's providers.
