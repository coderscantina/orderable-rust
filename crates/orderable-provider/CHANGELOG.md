# Changelog

All notable changes to this crate are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the crate follows [Semantic Versioning](https://semver.org/).

## [0.1.1] - 2026-12-13

### Added

- `Provider::wallet_session` (default `Ok(None)`), with `Wallet` (`ApplePay`, `GooglePay`), `WalletRequest` and `WalletSession`: a provider that tokenizes Apple Pay or Google Pay itself answers the key the page initializes its wallet script with, and a token the attempt's `start` pays with.

## [0.1.0] - 2026-12-11

First release.

### Added

- `Provider`: an object-safe async trait every payment adapter implements: `start`, `confirm`, `capture`, `void`, `refund`, `cancel_start`, `lookup`, `lookup_operation`, `verify_webhook`, and an optional `payment_form` step for embedded card forms.
- Request, result and error types (`ProviderError` with `NotSent`, `Ambiguous`, `Declined`, `InvalidRequest`, `Unauthorized`, `InvalidWebhook`, `Mismatch`), and `send_event` / `reconcile_event` to turn answers into operation events.
- An HTTP seam (`HttpClient`, `HttpRequest`, `HttpResponse`) with redacted `Debug` output, and `ReqwestClient` behind the `reqwest` feature: https only, no redirects, a 1 MiB body cap.
