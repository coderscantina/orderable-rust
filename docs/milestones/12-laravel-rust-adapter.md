# Milestone 12: Laravel Rust adapter

## Outcome

`orderable-laravel` wires sessions, attempts, operations, cancellations and providers into a Laravel Rust 0.2 app: service provider, migrations, state storage, provider webhook and return routes, reconciliation and expiry jobs.

## Dependencies and ownership

Requires milestones 07 to 11. Laravel engineer owns `crates/orderable-laravel/**` and `docs/contracts/laravel.md`.

Linked decision: [0008](../decisions/0008-headless-checkout-workspace.md).

## Work

1. Write `docs/contracts/laravel.md`: tables, unique indexes (compensation per `(provider_tx_id, effect kind)`, operation ids), transaction boundaries, routes, jobs.
2. Store states as JSON columns via Laravel Rust's database layer; run each transition and its effects' records in one transaction.
3. Webhook and return routes verify through the provider adapter and feed verified evidence only.
4. Reconciliation job for `Unknown` operations; expiry job sending `Expire`.

## Acceptance criteria

- Integration tests on SQLite run in CI; MySQL/MariaDB tests run when `DATABASE_URL` is set.
- A duplicate webhook delivery changes nothing and starts no second operation.
- Workspace checks pass.

## Evidence and handoff

Write `docs/evidence/m12-laravel-rust-adapter.md`. Consumed by milestone 13.
