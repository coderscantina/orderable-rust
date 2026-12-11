# Milestone 08 evidence: workspace split and provider trait

Completed 2026-12-11 by the integrator.

- The core moved to `crates/orderable` with `git mv`; its manifest takes version, edition, MSRV and license from `[workspace.package]`. `README.md` and `CHANGELOG.md` moved with it, so the README doctest path is unchanged. `LICENSE-MIT` is a symlink in each crate; `cargo package --list` for `orderable` includes it.
- `crates/orderable-provider` implements [contracts/providers.md](../contracts/providers.md): the `Provider` trait with boxed futures (usable as `dyn Provider`, no `async-trait`), request and result types, and `ProviderError` that keeps `NotSent` and `Ambiguous` apart from `Declined`. `send_event` and `reconcile_event` map answers onto `OperationEvent`. Its only dependency is `orderable`.
- `tests/fake_provider.rs` drives an attempt from start to paid through a `Box<dyn Provider>` and checks every operation answer maps to the right `Operation` state.
- Checks: every command in `AGENTS.md` passes. `cargo tree -e normal --no-default-features -p orderable` lists only `orderable`. Cargo warns that the workspace dependency `orderable-provider` is unused until the adapters land.
