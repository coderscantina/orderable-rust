# Changelog

All notable changes to this crate are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the crate follows [Semantic Versioning](https://semver.org/).

## [0.1.0] - 2026-12-11

First release.

### Added

- PayPal Orders v2 adapter: orders with capture or authorize intent, confirm after the payer's approval, capture, void, refund and their lookups, webhook verification through PayPal's verify endpoint, and a cached OAuth token.
- Every confirm and lookup checks the payee merchant id and the order reference.
