# Changelog

All notable changes to this crate are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the crate follows [Semantic Versioning](https://semver.org/).

## [0.1.1] - 2026-12-13

### Added

- Apple Pay and Google Pay: `wallet_session` sends `CreateApplePayToken` (with the shop's domain) or `CreateGooglePayToken` and answers the `apiKey` and the token, which `start` pays with through `AcceptPayment` like a card token. `Environment::wallet_script` and `Environment::wallet_api` give mPAY24's script and tokenizer API URLs, `APPLE_PAY_TEST_MERCHANT` and `GOOGLE_PAY_GATEWAY` the values for the wallets' own configuration. Built from mPAY24's documentation and not yet run against mPAY24.

## [0.1.0] - 2026-12-11

First release.

### Added

- mPAY24 SOAP adapter for card payments: the hosted payment page (`SelectPayment`), the embedded tokenizer form (`CreatePaymentToken` and `AcceptPayment` with a token), capture (`ManualClear`), void, one credit per payment, `TransactionStatus` lookups and callback parsing with an optional source IP check.
