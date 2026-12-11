# Provider contract

Owns `orderable-provider`, the framework-agnostic trait every payment provider adapter implements, and the rules each adapter (`orderable-stripe`, `orderable-paypal`, `orderable-mpay24`) follows. Adapters do network I/O; the `orderable` core still does none. See [decision 0008](../decisions/0008-headless-checkout-workspace.md).

## Shape

```rust
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait Provider: Send + Sync {
    fn id(&self) -> &str;
    fn start<'a>(&'a self, request: &'a StartRequest) -> BoxFuture<'a, Result<Started, ProviderError>>;
    fn confirm<'a>(&'a self, request: &'a ConfirmRequest) -> BoxFuture<'a, Result<VerifiedEvidence, ProviderError>>;
    fn capture<'a>(&'a self, request: &'a CaptureRequest) -> BoxFuture<'a, Result<OperationResult, ProviderError>>;
    fn void<'a>(&'a self, request: &'a VoidRequest) -> BoxFuture<'a, Result<OperationResult, ProviderError>>;
    fn refund<'a>(&'a self, request: &'a RefundRequest) -> BoxFuture<'a, Result<OperationResult, ProviderError>>;
    fn lookup<'a>(&'a self, request: &'a LookupRequest) -> BoxFuture<'a, Result<Option<VerifiedEvidence>, ProviderError>>;
    fn lookup_operation<'a>(&'a self, request: &'a OperationLookup) -> BoxFuture<'a, Result<Option<OperationResult>, ProviderError>>;
    fn verify_webhook<'a>(&'a self, webhook: &'a Webhook) -> BoxFuture<'a, Result<WebhookRef, ProviderError>>;
}
```

Methods return boxed futures, so `dyn Provider` works and no `async-trait` dependency is needed. Every type below is a plain struct or enum with public fields, `Debug`, `Clone`, `PartialEq`, `Eq`. Secrets never appear in `Debug` output.

## Types

- `StartRequest { mode: AttemptMode, expected: ExpectedPayment, idempotency_key: String, return_url: String, cancel_url: String, description: Option<String> }`. `mode` is `Immediate` or `Authorize`; other modes return `ProviderError::InvalidRequest`.
- `Started { provider_ref: String, next: NextAction, evidence: Option<VerifiedEvidence> }`. `provider_ref` is the provider's payment object (PaymentIntent, Order, Mpay24 transaction). `evidence` is set only when the provider's API response already settles the outcome.
- `NextAction`: `None` or `Redirect { url: String }`.
- `ConfirmRequest { expected: ExpectedPayment, provider_ref: String, idempotency_key: String }`: run after the customer approved (the session's `StartConfirmOperation`).
- `CaptureRequest { provider_tx_id: String, amount: Money, idempotency_key: String }`, `VoidRequest { provider_tx_id: String, idempotency_key: String }`, `RefundRequest { provider_tx_id: String, amount: Money, idempotency_key: String }`. The idempotency key is the consumer's operation id.
- `OperationResult { outcome: OperationOutcome, provider_op_ref: Option<String>, amount: Option<Money> }`, with `OperationOutcome` `Succeeded`, `Pending` or `Failed`. Maps to `ProviderSucceeded`, `ProviderAccepted`, `ProviderFailed` on the `Operation` machine, or `ReconcileSucceeded`/`ReconcileFailed` after a lookup.
- `LookupRequest { expected: ExpectedPayment, provider_ref: String }`. `Ok(None)` means the provider has no record yet, which is never failure evidence.
- `OperationLookup { kind: OperationKind, provider_tx_id: String, idempotency_key: String, provider_op_ref: Option<String> }`.
- `Webhook { headers: Vec<(String, String)>, body: Vec<u8> }` and `WebhookRef { provider_ref: String }`.

## Errors

`ProviderError` (non-exhaustive, `Display`, `std::error::Error`):

| Variant | Meaning | Consumer action |
| --- | --- | --- |
| `NotSent` | The request never left (connect failure, DNS, local validation). | Safe to retry with the same key. |
| `Ambiguous` | Sent, outcome unknown (timeout, connection reset, 5xx after send). | `SendAmbiguous` / `TimeoutOrAmbiguous`, then reconcile with a lookup. Never treat as failure. |
| `Declined { code: String }` | The provider definitely refused. | `ProviderFailed`, or a `Failed` outcome. |
| `InvalidRequest` | The request breaks the adapter's or provider's rules. | Bug; do not retry unchanged. |
| `Unauthorized` | Credentials rejected. | Configuration problem. |
| `InvalidWebhook` | Signature missing, wrong or stale, or the body does not parse. | Respond 400, change nothing. |
| `Mismatch` | The provider response does not belong to the request (other reference or account). | Treat as a security event; change nothing. |

## Evidence rules

1. `VerifiedEvidence` is built only from a provider API response the adapter fetched itself over TLS with its own credentials, never from webhook or return-URL fields.
2. `verify_webhook` checks the signature where the provider offers one (Stripe HMAC-SHA256 with a timestamp tolerance, PayPal's verify endpoint) and returns only the `provider_ref` to fetch. Mpay24 callbacks carry no signature, so its adapter only parses the reference and the consumer must look it up.
3. `account` in evidence is the merchant account the adapter is configured for, as the provider reports it. `reference` is the order reference the adapter sent as provider metadata, read back from the provider.
4. Amounts convert between provider units and `Money` exactly; a provider amount with more precision than the currency exponent is `Mismatch`.
5. Capture confirmations never become attempt evidence; they arrive as an `OperationResult` for the capture operation ([decision 0009](../decisions/0009-lifecycle-replay-and-claim-fixes.md)).

## Adapter rules

- Configuration structs take secrets as values the caller loads; adapters read no environment variables outside `#[ignore]` sandbox tests.
- Every network call has a timeout. A timeout after the request was written is `Ambiguous`.
- Idempotency keys go to the provider wherever it supports them (Stripe `Idempotency-Key`, PayPal `PayPal-Request-Id`).
- Unit tests run against recorded fixtures through a fake HTTP transport. Live sandbox tests are `#[ignore]`.
