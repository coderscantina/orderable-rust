# Changelog

All notable changes to this crate are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the crate follows [Semantic Versioning](https://semver.org/).

## [0.1.0] - 2026-12-11

First release.

### Added

- Stripe PaymentIntents adapter: immediate and authorize-then-capture payments, capture, void, refund and their lookups, `client_secret` for Stripe.js, and HMAC-signed webhooks with a timestamp tolerance.
- `confirm` only reads the PaymentIntent; the page confirms through Stripe.js. Evidence comes only from Stripe API lookups.
