# Milestone 04 evidence: pure lifecycle state machines

Branch `task/m04-lifecycle`, based on `21b131c` (milestone 01). Completed 2026-12-10.

## Behavior and files

`orderable::lifecycle` drives payment attempts (immediate, authorize/capture/void, invoice, free), outbound provider operations and order cancellations through three pure `match`-based transition functions. Nothing performs I/O, allocates beyond the returned state and effects, or panics. Every row of the three transition tables in [contracts/lifecycle.md](../contracts/lifecycle.md) is implemented.

| Path | Change |
| --- | --- |
| `src/lib.rs` | `pub mod lifecycle;` (one line) |
| `src/lifecycle/mod.rs` | Module docs, re-exports, `TransitionError`, `ExpectedPayment`, `VerifiedEvidence`, `ProviderOutcome`, crate-internal `add_within` amount guard |
| `src/lifecycle/attempt.rs` | `AttemptMode`, `ClaimKind`, `AttemptClaim`, `AttemptState`, `AttemptEvent`, `AttemptEffect`, `AttemptState::start`, `transition_attempt` |
| `src/lifecycle/operation.rs` | `OperationKind`, `OperationState`, `OperationEvent`, `OperationEffect`, `transition_operation` |
| `src/lifecycle/cancellation.rs` | `CancellationState`, `CancellationEvent`, `CancellationEffect`, `transition_cancellation` |
| `tests/lifecycle_attempt.rs` | 31 table tests, plus one serde test |
| `tests/lifecycle_operation.rs` | 7 table tests, plus one serde test |
| `tests/lifecycle_cancellation.rs` | 7 table tests, plus one serde test |
| `tests/lifecycle_props.rs` | 3 proptest suites, 1,000 cases each |

## Public API changes

All items are new and live under `orderable::lifecycle`, with the submodules `attempt`, `operation` and `cancellation` public and their items re-exported from `lifecycle`. Every public item has a compiling doc example (25 new doc tests).

- `TransitionError` (`Debug`, `Clone`, `PartialEq`, `Eq`, `Display`, `std::error::Error`, no serde, not `#[non_exhaustive]`): `InvalidTransition`, `EvidenceMismatch`, `AlreadyDispatched`, `ClaimConflict`, `OverSettlement`.
- `ExpectedPayment { amount, account, reference }` and `VerifiedEvidence { amount, account, reference, provider_tx_id, outcome }` with public fields.
- `ProviderOutcome`, `AttemptMode`, `ClaimKind`, `OperationKind`, `OperationState`, `OperationEffect`, `CancellationEffect`: fieldless, `Copy`, `Hash`.
- `AttemptClaim { operation_id: String, kind }`.
- `AttemptState`, `AttemptEvent`, `AttemptEffect`, `OperationEvent`, `CancellationState`, `CancellationEvent` with exactly the variants and fields the contract names. `operation_id` and `provider_tx_id` are `String`; amounts are `Money`.
- `AttemptState::start(mode, expected) -> Result<(AttemptState, Vec<AttemptEffect>), TransitionError>`.
- `transition_attempt`, `transition_operation`, `transition_cancellation` with the signatures from the technical briefing.
- With `feature = "serde"`: fieldless enums serialize as snake_case strings (`"requires_action"`); enums with data are internally tagged with a snake_case `"type"` key (`{"type":"paid","mode":"immediate",...}`, `{"type":"verified_outcome","amount":{...},...,"outcome":"paid"}`). `Money` fields keep the milestone 01 shape with integer `minor`. Deserialization does no cross-field validation, as the contract says.

## Contract readings

Places where the contract left a choice. Each picks the reading that keeps the safety invariants strongest without adding behavior.

1. **Evidence is checked first, in every state.** An event carrying `VerifiedEvidence` that does not match the state's `expected` returns `EvidenceMismatch` even when the pair is otherwise invalid. This makes "mismatched evidence always returns `EvidenceMismatch`" hold unconditionally.
2. **`ConfirmApproval` with a wrong reference returns `EvidenceMismatch`**, not `InvalidTransition`, since it is a mismatched reference on a return (invariant 1).
3. **Error variants for guard failures.** The contract names only `InvalidTransition`, `EvidenceMismatch`, `AlreadyDispatched` and `OverSettlement`; the briefing adds "claim conflicts". I used `ClaimConflict` for `AcquireClaim` while a claim is held and for claim events with no claim, another `operation_id` or a disallowed kind. `OverSettlement` covers every "would exceed its limit" guard: invoice settlement, capture above `expected.amount`, refund above `captured` and obligations above `obligations_total`. Non-positive amounts, wrong currencies and out-of-range `new_amount_due` or start amounts return `InvalidTransition`.
4. **Same `provider_tx_id`, outcome `Paid`, on `Authorized`** is in no row, so it returns `InvalidTransition`. Captures go through `CaptureSucceeded`.
5. **`Paid` with `provider_tx_id: None` (free, invoice)** receiving a matching `Paid` or `Authorized` provider outcome is treated as a second charge (row 63 has no mode restriction) and emits compensation.
6. **`VerifiedOutcome` on `Failed` or `Cancelled`** returns `InvalidTransition`; only `VerifiedLatePayment` compensates there, as the table says. Neither transitions, so invariant 4 holds, but the consumer must send the right event.
7. **`VerifiedLatePayment` is accepted on `Failed` or `Cancelled` in any mode**, including invoice, because refunding an unexpected charge is always safe.
8. **Provider-mode guard everywhere.** Rows marked "provider modes" plus `ConfirmApproval` refuse `Invoice` and `Free` states, so a tampered stored state such as `RequiresAction { mode: Invoice }` cannot move.
9. **A provider `Pending` outcome lands in `Pending` with `settled` zero**, since `settled` only tracks invoice settlements.
10. **Amount sums run in `i128`** through one helper, so corrupt stored totals near `i64::MAX` return an error instead of overflowing. No new `Overflow` variant was needed.

## Checks run

Toolchain: rustc 1.100.0 (0ef1bc386 2026-11-09), cargo 1.100.0 (3acc79c0c 2026-11-05). Isolated `CARGO_TARGET_DIR`.

| Command | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| `cargo clippy --all-targets --no-default-features -- -D warnings` | pass |
| `cargo clippy --all-targets --all-features -- -D warnings` | pass |
| `cargo test --no-default-features` | pass, 20 unit, 31 + 7 + 7 table, 3 property tests, 46 doc tests |
| `cargo test --all-features` | pass, 22 unit, 32 + 8 + 8 table, 3 property tests, 46 doc tests |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` | pass |

Acceptance criteria covered by tests:

- Every row of the attempt, operation and cancellation tables has a focused test asserting the next state and effects, including every `ProviderOutcome` from `Pending`, `RequiresAction` and `Unknown` in both provider modes. Representative illegal pairs are asserted per machine.
- Mismatched `amount`, `currency`, `account` and `reference` return `EvidenceMismatch` for all three evidence events across pending, authorized, paid and cancelled states.
- `Dispatch` is refused with `AlreadyDispatched` from all five non-`Queued` states.
- Late `Paid` and `Authorized` evidence on `Failed` and `Cancelled` leaves the state unchanged and emits one compensation effect.
- Duplicate `VerifiedOutcome` with the same `provider_tx_id` is a no-op on `Authorized` (outcome `Authorized`) and `Paid` (outcomes `Paid`, `Authorized`); a different id emits compensation.
- A `Cancellation` claim survives `ClaimedOperationFailed`; `Capture`, `Void` and `Expiry` claims release.
- `tests/lifecycle_props.rs` runs 1,000 random event sequences per machine (up to 40 attempt events, 30 operation and cancellation events) and checks all seven invariants at every step, with zero failures and zero panics. Attempt runs start from every mode and from `Authorized` with no claim or each claim kind, and half of the events are drawn from what the current state accepts. A one-off coverage count (removed afterwards) showed every attempt table row reached, for example 51 claimed captures, 58 expiry captures and 65 kept cancellation claims per 1,000 runs.

Not verified: MSRV 1.99, because no 1.99 toolchain is installed (same as milestone 01). The code uses let chains (stable since 1.88) and `Option::is_none_or` (1.82).

## Remaining work and follow-ups

- The contract readings above should be folded into [contracts/lifecycle.md](../contracts/lifecycle.md), in particular the `ClaimConflict` variant, the error chosen for each guard failure and the serde tag shape (`"type"` key for data-carrying enums, plain strings for fieldless ones). Not done here because the contract is outside this milestone's files.
- `TransitionError` is not `#[non_exhaustive]`, matching `Error`. The publish gate should decide both together.
- Deserialization does no cross-field validation, by contract. A consumer storing states from untrusted input relies on the transition guards alone.
