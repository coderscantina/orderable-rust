# Changelog

All notable changes to this crate are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the crate follows [Semantic Versioning](https://semver.org/).

## [0.1.2] - 2026-12-13

### Added

- `Checkout::wallet_session` creates a provider's Apple Pay or Google Pay session for the next attempt, keeps its token on the server like a card form's and answers the key for the page.

## [0.1.1] - 2026-12-11

### Added

- `Checkout::cancel_attempt` ends an open payment attempt so the cart can pay another way, and `CheckoutError::AttemptNotCancellable` (`409`) refuses it while money may move.

### Changed

- A provider webhook now confirms an approval like the return route does, so a payer who approves and closes the tab still pays. Whichever arrives first confirms, once.

## [0.1.0] - 2026-12-11

First release.

### Added

- Laravel Rust 0.3 integration: `OrderableServiceProvider`, the `Checkout` service over `orderable::session`, five migrations, an effect outbox runner, webhook, confirm and return routes, and the scheduled `Reconcile` and `ExpireSessions` jobs with cache locks.
- `mysql` and `sqlite` features; `CheckoutHooks` for the app's holds, orders and manual refunds.
