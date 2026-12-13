# Provider contract

Owns `orderable-provider`, the framework-agnostic trait every payment provider adapter implements, and the rules each adapter (`orderable-stripe`, `orderable-paypal`, `orderable-mpay24`) follows. Adapters do network I/O; the `orderable` core still does none. See [decision 0008](../decisions/0008-headless-checkout-workspace.md).

## Shape

```rust
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait Provider: Send + Sync {
    fn id(&self) -> &str;
    fn payment_form<'a>(&'a self, request: &'a PaymentFormRequest) -> BoxFuture<'a, Result<Option<PaymentForm>, ProviderError>> { /* Ok(None) */ }
    fn wallet_session<'a>(&'a self, request: &'a WalletRequest) -> BoxFuture<'a, Result<Option<WalletSession>, ProviderError>> { /* Ok(None) */ }
    fn start<'a>(&'a self, request: &'a StartRequest) -> BoxFuture<'a, Result<Started, ProviderError>>;
    fn confirm<'a>(&'a self, request: &'a ConfirmRequest) -> BoxFuture<'a, Result<VerifiedEvidence, ProviderError>>;
    fn capture<'a>(&'a self, request: &'a CaptureRequest) -> BoxFuture<'a, Result<OperationResult, ProviderError>>;
    fn void<'a>(&'a self, request: &'a VoidRequest) -> BoxFuture<'a, Result<OperationResult, ProviderError>>;
    fn refund<'a>(&'a self, request: &'a RefundRequest) -> BoxFuture<'a, Result<OperationResult, ProviderError>>;
    fn cancel_start<'a>(&'a self, request: &'a CancelStartRequest) -> BoxFuture<'a, Result<(), ProviderError>>;
    fn lookup<'a>(&'a self, request: &'a LookupRequest) -> BoxFuture<'a, Result<Option<VerifiedEvidence>, ProviderError>>;
    fn lookup_operation<'a>(&'a self, request: &'a OperationLookup) -> BoxFuture<'a, Result<Option<OperationResult>, ProviderError>>;
    fn verify_webhook<'a>(&'a self, webhook: &'a Webhook) -> BoxFuture<'a, Result<Option<WebhookRef>, ProviderError>>;
}
```

Methods return boxed futures, so `dyn Provider` works and no `async-trait` dependency is needed. `payment_form` and `wallet_session` are the only methods with a default; a provider without an embedded card form or its own wallet tokens doesn't implement them. Every type below is a plain struct or enum with public fields, `Debug`, `Clone`, `PartialEq`, `Eq`. Secrets never appear in `Debug` output: `PaymentToken` prints `PaymentToken(<redacted>)`, `HttpRequest` and `HttpResponse` redact any header whose name contains `authorization`, `cookie`, `password`, `secret`, `token`, `key` or `signature`, print the request URL without its query string and show the body length, not the body. `Webhook` redacts its headers by the same rule, prints its body as `body_len` and its query as `query_keys`, the keys without their values.

## Types

- `PaymentFormRequest { reference: String, language: Option<String> }` and `PaymentForm { url: String, token: PaymentToken }`, with `PaymentToken(pub String)`: a card form the page embeds in an iframe before the attempt starts, for providers that collect card details in their own page (mPAY24's tokenizer). `reference` is the reference the next attempt will expect, `language` an ISO 639-1 code. The consumer keeps `token` on the server, never sends it to the browser, and passes it to that attempt's `start`. `Ok(None)` (the default) means the provider has no form. See [decision 0012](../decisions/0012-payment-form-and-requote.md).
- `Wallet` (`ApplePay`, `GooglePay`, `#[non_exhaustive]`), `WalletRequest { wallet: Wallet, reference: String, amount: Money, domain: Option<String>, language: Option<String> }` and `WalletSession { client_key: String, token: PaymentToken }`: for providers that tokenize Apple Pay or Google Pay themselves (mPAY24). `domain` is the shop's web origin, which Apple Pay validates. The page initializes the provider's wallet script with `client_key`; the token stays on the server and goes to the attempt's `start` like a form's. `Ok(None)` (the default) means the provider has no wallet session; Stripe's wallets ride on `card` and need none. See [decision 0017](../decisions/0017-provider-wallet-sessions.md).
- `StartRequest { mode: AttemptMode, expected: ExpectedPayment, idempotency_key: String, return_url: String, cancel_url: String, description: Option<String>, payment_token: Option<PaymentToken> }`. `mode` is `Immediate` or `Authorize`; other modes return `ProviderError::InvalidRequest`. `return_url` and `cancel_url` are used per provider: PayPal and mPAY24 send them, Stripe does not (the page passes `return_url` to Stripe.js when it confirms, so Stripe's `confirm` only fetches the PaymentIntent and never posts `/confirm`). Stripe offers the account's enabled payment methods minus the types given to `Stripe::excluding` (`excluded_payment_method_types[]`, [decision 0016](../decisions/0016-stripe-method-exclusions.md)); `Stripe::enabled_payment_method_types` reads the enabled ones. `payment_token` is the token of the form the customer filled in for this attempt; a provider with a form pays with it, the others ignore it. Without one, `start` works as without forms.
- `Started { provider_ref: String, next: NextAction, evidence: Option<VerifiedEvidence> }`. `provider_ref` is the provider's payment object (PaymentIntent, Order, Mpay24 transaction). `evidence` is set only when the provider's API response already settles the outcome.
- `NextAction`: `None` or `Redirect { url: String }`.
- `CancelStartRequest { provider_ref: String, idempotency_key: String }`: makes a started, unpaid payment unpayable, so an abandoned attempt can end. After `Ok`, a lookup reports the payment `Cancelled`, or the provider guarantees no money can move without the consumer's own `confirm` call. Providers where a late payment stays possible say so, and the consumer relies on late-payment compensation. Stripe cancels the PaymentIntent (already canceled is `Ok`; succeeded or `requires_capture` is `InvalidRequest`, since money moved). PayPal sends nothing: an order moves no money until the adapter's own `confirm` captures or authorizes it. mPAY24 sends nothing and can't close its payment page, so a late payment stays possible and is compensated through `VerifiedLatePayment`.
- `ConfirmRequest { expected: ExpectedPayment, provider_ref: String, idempotency_key: String }`: run after the customer approved (the session's `StartConfirmOperation`).
- `CaptureRequest { provider_tx_id: String, amount: Money, idempotency_key: String }`, `VoidRequest { provider_tx_id: String, idempotency_key: String }`, `RefundRequest { provider_tx_id: String, amount: Money, idempotency_key: String }`. The idempotency key is the consumer's operation id. `RefundRequest.provider_tx_id` may be an authorization id for `Authorize` payments; the adapter resolves the capture (PayPal does).
- `OperationResult { outcome: OperationOutcome, provider_op_ref: Option<String>, amount: Option<Money> }`, with `OperationOutcome` `Succeeded`, `Pending` or `Failed`. Maps to `ProviderSucceeded`, `ProviderAccepted`, `ProviderFailed` on the `Operation` machine, or `ReconcileSucceeded`/`ReconcileFailed` after a lookup.
- `LookupRequest { expected: ExpectedPayment, provider_ref: String }`. `Ok(None)` means the provider has no record yet, which is never failure evidence.
- `OperationLookup { kind: OperationKind, provider_tx_id: String, idempotency_key: String, provider_op_ref: Option<String>, currency: Currency }`. `currency` is the operation's currency. Stripe and PayPal read `OperationResult.amount` from the provider's answer in it, and a different currency from the provider is `Mismatch`. A PayPal or mPAY24 refund lookup without `provider_op_ref` may return `Ok(None)`. A capture lookup answers `Succeeded` with the captured amount when it can (Stripe `amount_received`, PayPal the capture's amount); mPAY24 answers `Succeeded` without an amount. The consumer detects a capture made outside the adapter through it, not through `lookup`, which may report the authorized amount or `Authorized`.
- `Webhook { headers: Vec<(String, String)>, body: Vec<u8>, query: String, remote_addr: Option<IpAddr> }` and `WebhookRef { provider_ref: String }`. `query` is the raw query string without the leading `?`, empty when none. `remote_addr` is the TCP peer, when known.
- `verify_webhook` returns `Ok(None)` for an authentic webhook that is not about a payment or payment operation (a Stripe customer event, a PayPal dispute event). The consumer answers 2xx and ignores it. mPAY24 never returns `None`.

## Errors

`ProviderError` (non-exhaustive, `Display`, `std::error::Error`):

| Variant | Meaning | Consumer action |
| --- | --- | --- |
| `NotSent` | The request never left (connect failure, DNS, local validation). | `OperationEvent::NotSent` back to `Queued`; safe to send again with the same key. |
| `Ambiguous` | Sent, outcome unknown (timeout, connection reset, 5xx after send, Stripe 409 because a concurrent request holds the idempotency key). | `TimeoutOrAmbiguous`, then reconcile: a lookup, or for `start` the same `start` again (see [adapter rules](#adapter-rules)). Never treat as failure. |
| `Declined { code: String }` | The provider definitely refused. | `ProviderFailed`, or a `Failed` outcome. |
| `InvalidRequest` | The request breaks the adapter's or provider's rules. | Bug; do not retry unchanged. |
| `Unauthorized` | Credentials rejected. | Configuration problem. |
| `InvalidWebhook` | Signature missing, wrong or stale, or the body does not parse. | Respond 400, change nothing. |
| `Mismatch` | The provider response does not belong to the request (other reference or account). | Treat as a security event; change nothing. |

## Evidence rules

1. `VerifiedEvidence` is built only from a provider API response the adapter fetched itself over TLS with its own credentials, never from webhook or return-URL fields.
2. `verify_webhook` checks the signature where the provider offers one (Stripe HMAC-SHA256 with a timestamp tolerance, PayPal's verify endpoint) and returns only the `provider_ref` to fetch. Mpay24 callbacks carry no signature, so its adapter only parses the `TID` (from `query` first, since the callback is a `GET`, else from the body) and the consumer must look it up. `Mpay24Config.check_source_ip` (off by default, defense in depth) rejects a callback whose `remote_addr` is missing or not an mPAY24 confirmation source with `InvalidWebhook`.
3. `account` in evidence is the merchant account the adapter is configured for, as the provider reports it. `reference` is the order reference the adapter sent as provider metadata, read back from the provider.
4. Amounts convert between provider units and `Money` exactly; a provider amount with more precision than the currency exponent is `Mismatch`.
5. Capture confirmations never become attempt evidence; they arrive as an `OperationResult` for the capture operation ([decision 0009](../decisions/0009-lifecycle-replay-and-claim-fixes.md)).

## Adapter rules

- Configuration structs take secrets as values the caller loads; adapters read no environment variables outside `#[ignore]` sandbox tests.
- `ReqwestClient` reads at most 1 MiB of response body; a longer one is `Ambiguous`, since the server did answer.
- Every network call has a timeout. A timeout after the request was written is `Ambiguous`.
- Idempotency keys go to the provider wherever it supports them (Stripe `Idempotency-Key`, PayPal `PayPal-Request-Id`). Providers without them (mPAY24) rely on the `Operation` machine never resending an operation in `Sending` or `Unknown`, and on a lookup before any retry. mPAY24 allows one credit per transaction: its `refund` looks the transaction up first and refuses a payment whose `STATUS` is already `CREDITED` with `InvalidRequest`, sending nothing (an ambiguous status answer is `NotSent`). Its refund lookup answers `Succeeded` on `CREDITED` only with a `provider_op_ref`, which only an accepted `ManualCredit` of that operation hands out; without one the credit can't be tied to the operation and the lookup returns `Ok(None)`.
- `start` must be idempotent by `idempotency_key`, so the consumer reconciles an ambiguous start by calling `start` again with the same key until it answers. Without a `payment_token` it never moves money. Stripe creates an unconfirmed PaymentIntent under `Idempotency-Key`, PayPal creates an order under `PayPal-Request-Id`, and both replay the first answer. mPAY24's `SelectPayment` only opens a payment page; its `provider_ref` is the reference (`Tid`) itself, so a repeated start names the same payment.
- A start with a `payment_token` charges the card, so the adapter makes it idempotent itself. mPAY24 looks the `Tid` up before `AcceptPayment` and answers a payment it already knows with that payment's evidence instead of paying again; an ambiguous status answer is `NotSent`, since the payment never left. A refused token payment (`Declined`) moved no money, like any refused start.
- `ExpectedPayment.reference` must be unique per attempt. The session gives `{session_id}-{n}`; mPAY24 uses it as `Tid` and PayPal as `custom_id`.
- Unit tests run against recorded fixtures through a fake HTTP transport. Live sandbox tests are `#[ignore]`.
