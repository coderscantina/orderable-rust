# Changelog

All notable changes to this crate are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the crate follows [Semantic Versioning](https://semver.org/).

## [0.1.0] - 2026-12-11

First release.

### Added

- Laravel Rust 0.3 integration: `OrderableServiceProvider`, the `Checkout` service over `orderable::session`, five migrations, an effect outbox runner, webhook, confirm and return routes, and the scheduled `Reconcile` and `ExpireSessions` jobs with cache locks.
- `mysql` and `sqlite` features; `CheckoutHooks` for the app's holds, orders and manual refunds.
