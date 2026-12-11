# Milestone 11 evidence: mPAY24 adapter

Completed 2026-12-11 by the provider engineer on a task branch. The integrator moves this to `docs/evidence/m11-mpay24-adapter.md`.

## Behavior and files

`orderable-mpay24` implements `orderable_provider::Provider` for mPAY24 cards over SOAP ETP v1.5 through the shared `HttpClient` seam. The mapping, error table, clearing modes, callback handling and double-send rules are in [README.md](README.md).

- `crates/orderable-mpay24/Cargo.toml`: depends on `orderable`, `orderable-provider` and `quick-xml` (all workspace dependencies already declared); dev-dependencies `orderable-provider` with `reqwest` and `tokio`. No new dependencies.
- `crates/orderable-mpay24/LICENSE-MIT`: symlink to `../../LICENSE-MIT`.
- `crates/orderable-mpay24/src/lib.rs`: config, adapter, mapping.
- `crates/orderable-mpay24/src/soap.rs`: envelope builder with escaping, and a quick-xml tree reader that refuses `DOCTYPE` and unknown entities.
- `crates/orderable-mpay24/src/callback.rs`: confirmation query parsing.
- `crates/orderable-mpay24/tests/adapter.rs`, `tests/fixtures/*`: 16 tests through a recording fake transport.
- `crates/orderable-mpay24/tests/live.rs`: one `#[ignore]` test against the mPAY24 test system, reading `MPAY24_MERCHANT_ID` and `MPAY24_SOAP_PASSWORD`.
- `crates/orderable-mpay24/README.md`: provider notes.
- `Cargo.lock`: gains `orderable-mpay24` and `quick-xml`.

## Public API

All new, each with a doc test:

- `Environment { Test, Live }` with `endpoint()` and `is_confirmation_source(IpAddr)`.
- `Mpay24Config { merchant_id, soap_password, environment, confirmation_url: Option<String> }`, `Debug` hides the password.
- `Mpay24<C>` with `new(config, client) -> Result<Self, ProviderError>` and `impl<C: HttpClient> Provider for Mpay24<C>` (`id()` is `"mpay24"`).

`confirmation_url` and `is_confirmation_source` go beyond the config the brief named. `confirmation_url` is needed because MDXI `URL/Confirmation` is how mPAY24 learns where to send callbacks. `is_confirmation_source` is a helper, because `Webhook` carries no peer address the adapter could check.

## Choices not settled by the contract

- `provider_ref` is the MDXI `Tid`, which is the order reference. `SelectPayment` returns no `mpayTID`, so nothing else exists at start. Lookups go by `tid`; evidence `provider_tx_id` is `MPAYTID`.
- `Authorize` sends MDXI `ManualClearing` `true`, `Immediate` sends `false`. The element is in the MDXI v3 XSD.
- `URL/Error` uses `return_url`, so a declined card returns the customer to the route that looks the payment up.
- `confirm` is a lookup. No transaction is `InvalidRequest`, since mPAY24 never reports `RequiresAction`.
- Unknown `STATUS` values, including chargeback states, map to `Pending`.
- `CREDITED` maps to `Paid` on the attempt, as the brief asked.
- Only two-decimal currencies are supported.
- `TransactionStatus` `ERROR` other than not found is `Ambiguous`, not `Declined`, so a lookup error never reads as a payment decline.
- A SOAP `Client` fault is `InvalidRequest`; a `Server` fault is `Ambiguous`.

## API facts

Verified from the docs at docs.mpay24.com (SOAP interface, payment notification, transaction states, test and productive system, clearing, MDXI pages), the live WSDL `https://www.mpay24.com/soap/etp/1.5/ETP.wsdl`, the MDXI v3 XSD, and the official mpay24-php SDK 4.3.3 (the version the legacy shop locked):

- Endpoints, namespace, element names and types of `SelectPayment`, `TransactionStatus`, `ManualClear` (`clearingDetails`), `ManualReverse`, `ManualCredit`, `Transaction` (`mpayTID`, `tStatus`, `stateID`, `tid`), `Parameter`, and the `TStatus` and `Status` enums.
- MDXI `Tid` is 1 to 32 characters, `Price` matches `\d{1,9}(\.\d{2})?`, `URL` children match `(http://|https://).{5,2040}`, `mdxi` is at most 8192 characters.
- `PRICE` in status and callback is integer cents; SOAP `amount` is cents (`unsignedInt`).
- The callback is an unsigned `GET`; mPAY24 publishes source addresses `37.221.72.0/24` (live) and `18.192.138.119` (test).
- Several transactions can share a `tid`; the docs recommend `mpaytid` for status calls.
- Credits are allowed in general once per transaction, only after clearing.

Not verified:

- The `u` prefix on the Basic auth user comes from the SDK only; the docs don't state the format.
- No `returnCode` list is published (the return-codes page is a 404). `ACCESS_DENIED`, `NOT_FOUND` and `NOTFOUND` are assumptions from the SDK and the `TStatus` enum; `EXTERNAL_ERROR` appears in an SDK fixture.
- Which transaction `TransactionStatus` by `tid` returns when several share it.
- Whether `STATUS` or `PRICE` change after a partial clear or credit.
- The fixtures are built from the WSDL types and the SDK's recorded responses, not recorded from a live account. The live test was not run; no credentials were available.

## Contract and trait gaps

1. `Webhook` has headers and body but no query string or peer address. mPAY24 confirms with `GET`, so the consumer has to put the query string into `body`, and the adapter can't check the source address. A `query: String` (or `url`) and `remote_addr: Option<IpAddr>` on `Webhook` would fix both.
2. `ExpectedPayment.reference` doubles as the mPAY24 `Tid`. With several attempts per session for the same order reference, `TransactionStatus` by `tid` may return the wrong attempt. The session contract should say a provider reference is unique per attempt, or `StartRequest` should carry an attempt reference.
3. The contract's idempotency rule has no answer for providers without keys. The README documents the consumer-side rule (never resend `Sending`/`Unknown`, look up before retrying); the providers contract could state it once for all such providers.
4. `OperationLookup` can't tell two refunds on one transaction apart for providers without operation ids. mPAY24 allows one credit per transaction in general, so the consumer should cap mPAY24 refunds at one per payment.

## Checks run

rustc 1.100.0, `CARGO_TARGET_DIR=$HOME/.cache/orderable-m11-target`:

- `cargo fmt --all --check`: pass
- `cargo clippy --workspace --all-targets --no-default-features -- -D warnings`: pass
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`: pass
- `cargo test --workspace --no-default-features`: pass (mpay24: 7 unit, 16 adapter, 1 ignored live, 5 doc)
- `cargo test --workspace --all-features`: pass
- `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features`: pass
- `cargo tree -e normal --no-default-features -p orderable`: lists only `orderable`
- `cargo package -p orderable-mpay24 --list`: src, tests, fixtures, README, LICENSE-MIT, Cargo.toml

Cargo still warns that the workspace dependencies `hmac` and `sha2` are unused; they belong to the Stripe adapter.
