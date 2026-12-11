# Milestone 08: Workspace split and provider trait

## Outcome

The repo is a Cargo workspace under `crates/`, and `orderable-provider` defines the trait every provider adapter implements.

## Dependencies and ownership

Requires milestone 06. Integrator owns the workspace `Cargo.toml`, the move of the core into `crates/orderable`, `crates/orderable-provider/**` and `docs/contracts/providers.md`.

Linked decision: [0008](../decisions/0008-headless-checkout-workspace.md).

## Work

1. Move the core into `crates/orderable` without changing its behavior; shared `[workspace.package]` metadata.
2. Write `docs/contracts/providers.md` and implement `orderable-provider`: the `Provider` trait with boxed-future methods, request and result types, and `ProviderError` that keeps ambiguous sends apart from definite failures.
3. Update the checks in `AGENTS.md` for the workspace.

## Acceptance criteria

- All core tests pass unchanged from `crates/orderable`.
- `cargo tree -e normal --no-default-features -p orderable` lists only `orderable`.
- A fake in-memory provider in the trait crate's tests drives an attempt from start to paid.

## Evidence and handoff

Write `docs/evidence/m08-workspace-and-provider-trait.md`. Consumed by milestones 07 and 09 to 12.
