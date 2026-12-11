# Changelog

All notable changes to this crate are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the crate follows [Semantic Versioning](https://semver.org/).

## [0.1.0] - 2026-12-11

First release.

### Added

- mPAY24 SOAP adapter for card payments: the hosted payment page (`SelectPayment`), the embedded tokenizer form (`CreatePaymentToken` and `AcceptPayment` with a token), capture (`ManualClear`), void, one credit per payment, `TransactionStatus` lookups and callback parsing with an optional source IP check.
