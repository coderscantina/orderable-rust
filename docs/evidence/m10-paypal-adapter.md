# Milestone 10 evidence: PayPal adapter

Branch `worktree-agent-a01d472fbeb682573`, based on `3c9ab00`. Completed 2026-12-11 by the provider engineer.

## Behavior and files

New crate `crates/orderable-paypal` (picked up by `members = ["crates/*"]`; no shared file edited except the generated `Cargo.lock`):

- `Cargo.toml`: version, edition, MSRV and license from `[workspace.package]`; depends on `orderable`, `orderable-provider`, `serde`, `serde_json`; dev-dependency `tokio`; feature `reqwest` forwards to `orderable-provider/reqwest`. No new dependencies.
- `LICENSE-MIT`: symlink to `../../LICENSE-MIT`.
- `src/lib.rs`: `PayPal`, `PayPalConfig`, `Environment`, the `Provider` impl, OAuth token cache, status mapping, path id validation and a small base64 encoder for Basic auth.
- `src/amount.rs`: exact `Money` to decimal string conversion and back, with PayPal's currency table.
- `src/api.rs`: PayPal JSON shapes and the mapping to `VerifiedEvidence` and `OperationResult`.
- `src/tests.rs`: 24 unit tests through a fake `HttpClient` that records every request.
- `tests/fixtures/*.json`: recorded-shape PayPal answers and webhook events.
- `tests/sandbox.rs`: one `#[ignore]` live sandbox test, built only with `--features reqwest`.
- `README.md`: calls, mappings and choices.

## Public API

- `Environment { Sandbox, Live }` with `base_url()`.
- `PayPalConfig { client_id, client_secret, webhook_id, merchant_id, environment }`, `Debug` redacts `client_secret`.
- `PayPal<C>` with `PayPal::new(config, http: C)` where `C: HttpClient`, `Debug` (config only), and `impl Provider` with id `"paypal"`.
- Doc tests: crate root, `Environment`, `PayPalConfig`, `PayPal`.

The clock is a private field so tests can drive token expiry; it is not public API.

## Choices not settled by the contract

1. `provider_tx_id` is the capture id (`Immediate`), the authorization id (`Authorize`), or the order id before a payment exists. A captured authorization still reports `Authorized` with the authorization id, per decision 0009.
2. `refund` accepts an authorization id and resolves it to the order's single capture, because `Paid.provider_tx_id` keeps the authorization id after a capture and PayPal refunds only captures.
3. `confirm` reads the order first: it checks reference and payee before capturing, learns the intent (the request carries no mode) and returns the current evidence without capturing when the order is not `APPROVED`, so a replayed confirm never captures twice.
4. Order `APPROVED` maps to `RequiresAction`, not `Pending`: mapping it to `Pending` would let a webhook lookup move the attempt past `RequiresAction` and the return's `ConfirmApproval` would then be refused, leaving nobody to capture.
5. A different but representable amount is returned as evidence (the lifecycle refuses it with `EvidenceMismatch` and the consumer keeps the transaction id for a manual refund). Reference, payee, currency and over-precise amounts are `Mismatch`.
6. Currency exponent must equal PayPal's decimals (HUF and TWD take 0); no rescaling.
7. Token request failures are `NotSent` (the API call never left); `400`, `401`, `403` from the token endpoint are `Unauthorized`. `403` on API calls is `Unauthorized`; `404` on actions is `InvalidRequest`, on lookups `Ok(None)`.
8. Void and capture lookups read the authorization status. An `EXPIRED` or `DENIED` authorization counts as a successful void (no funds held) and a failed capture.
9. `AUTHORIZATION_ALREADY_CAPTURED` and `PREVIOUSLY_VOIDED` are `Ambiguous` so the consumer reconciles through `lookup_operation`.
10. Webhook bodies are embedded byte for byte by splicing them into the verify request after checking they parse, instead of enabling `serde_json`'s `raw_value` feature. The test fixture carries a number an `f64` round trip would change.
11. Orders do not set `invoice_id` (PayPal requires it unique per account, which breaks a second attempt) and use `user_action: PAY_NOW`.
12. The sandbox test also reads `PAYPAL_MERCHANT_ID`, since the payee check needs the merchant id.

## Suggested contract or trait changes

- `ConfirmRequest` has no `mode`; PayPal needs the intent, so the adapter spends a GET. Adding `mode` would be cheap, though the GET also serves the ownership check.
- `Paid.provider_tx_id` holds the authorization id after a capture. Adapters for providers that give captures their own id (PayPal, Adyen) must resolve it on refund. Storing the capture's `provider_op_ref` on `CaptureSucceeded`, or documenting that `RefundRequest.provider_tx_id` may be an authorization id, would make that explicit.
- `OperationLookup` carries no currency; the adapter reads PayPal amounts through its own currency table.
- `verify_webhook` cannot say "authentic, but not about a payment" (disputes, onboarding events). Those return `InvalidWebhook`, and PayPal retries them. A `WebhookRef` variant or `Option` for ignorable events would let the consumer answer `200`.
- A refund without `provider_op_ref` cannot be looked up on PayPal; the contract could note that adapters may return `Ok(None)` there.

## Checks run

Toolchain: `rustc 1.100.0`, `cargo 1.100.0`, with `CARGO_TARGET_DIR=$HOME/.cache/orderable-m10-target`. All workspace-wide:

- `cargo fmt --check`: pass
- `cargo clippy --all-targets --no-default-features -- -D warnings`: pass
- `cargo clippy --all-targets --all-features -- -D warnings`: pass
- `cargo test --no-default-features`: pass (paypal: 24 unit tests, 4 doc tests)
- `cargo test --all-features`: pass (sandbox test compiled and ignored)
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features`: pass
- `cargo tree -e normal --no-default-features -p orderable`: lists only `orderable`. Workspace-wide, `orderable-paypal` adds `serde` and `serde_json` as approved in decision 0008.

Cargo still warns that the workspace dependencies `hmac`, `sha2` and `quick-xml` are unused; they belong to other adapters.

Not verified: the live sandbox test (no credentials here), and PayPal issue names such as `PREVIOUSLY_VOIDED` and `AUTHORIZATION_ALREADY_CAPTURED` against a live account; fixtures follow PayPal's documented shapes, not recorded traffic.
