# orderable-stripe

Stripe adapter for [`orderable`](https://docs.rs/orderable): PaymentIntents behind the `orderable_provider::Provider` trait. It does network I/O through the `orderable_provider::http::HttpClient` seam, so tests swap the network for recorded fixtures.

```rust,ignore
use std::time::Duration;
use orderable_provider::http::ReqwestClient;
use orderable_stripe::{Stripe, StripeConfig};

let stripe = Stripe::new(
    StripeConfig { secret_key, webhook_secret, account: "acct_123".into() },
    ReqwestClient::new(Duration::from_secs(30))?,
);
```

To offer only some of the account's payment methods, exclude the rest. Stripe dropped `payment_method_types` in API version `2026-09-30`; exclusions are what is left:

```rust,ignore
let enabled = stripe.enabled_payment_method_types().await?; // the dashboard's default configuration
let others: Vec<String> = enabled
    .into_iter()
    .filter(|kind| !matches!(kind.as_str(), "card" | "apple_pay" | "google_pay" | "link"))
    .collect();
let card_only = stripe.excluding(others); // `start` sends excluded_payment_method_types[]
```

Stripe refuses to exclude the wallets `apple_pay`, `google_pay` and `link`. They ride on `card`: hide them in Stripe.js (`wallets` on the Payment Element, `paymentMethods` on the Express Checkout Element), or exclude `card`.

The default `reqwest` feature turns on `orderable_provider::http::ReqwestClient`. Without it, bring your own `HttpClient`.

## Flow

1. `start` creates a PaymentIntent with `automatic_payment_methods[enabled]=true`, the types from `excluding` as `excluded_payment_method_types[]`, and the order reference in `metadata[orderable_reference]`. `Immediate` sends `capture_method=automatic`, `Authorize` sends `capture_method=manual`. The request's idempotency key goes out as `Idempotency-Key`. `Started.provider_ref` is the PaymentIntent id. The intent is not confirmed, so `start` moves no money, and Stripe replays the first answer to a resend with the same key.
2. The payment page calls `Stripe::client_secret(provider_ref)` and hands the secret to Stripe.js (Payment Element, `stripe.confirmPayment`). Call it again whenever the page reloads; nothing else stores the secret. Your `return_url` goes into `stripe.confirmPayment` in the browser, because Stripe only accepts it on a confirming request. `StartRequest.return_url` and `cancel_url` are not sent. `ExpectedPayment.reference` should be unique per attempt (the session gives `{session_id}-{n}`).
3. After the customer returns, or when a webhook names the PaymentIntent, call `lookup`. Evidence comes only from that GET.
4. `confirm` fetches the PaymentIntent and returns its evidence, like `lookup`. It never confirms: Stripe requires a `return_url` on a confirming request when automatic payment methods are on, and Stripe.js sends it from the page. An intent still in `requires_confirmation` reads as `Pending`.
5. `capture` posts `/capture` with `amount_to_capture`, `void` posts `/cancel`, `refund` posts `/v1/refunds` with `metadata[orderable_operation]` set to the operation id. All three send the operation id as `Idempotency-Key`.

`start` returns `NextAction::Redirect` only when Stripe's answer is `requires_action` with `next_action.redirect_to_url`. A `use_stripe_sdk` action is handled by Stripe.js with the client secret, so it returns `NextAction::None`.

## Status mapping

| PaymentIntent status | `ProviderOutcome` |
| --- | --- |
| `requires_payment_method`, with or without `last_payment_error` | `Pending` |
| `requires_confirmation`, `processing` | `Pending` |
| `requires_action` | `RequiresAction` |
| `requires_capture` | `Authorized` |
| `succeeded` | `Paid` |
| `canceled` | `Cancelled` |

A status this table doesn't know fails to parse and returns `Ambiguous`.

A declined card leaves the PaymentIntent in `requires_payment_method` with a `last_payment_error`, and Stripe.js still lets the customer retry with the same client secret. The adapter reports that as `Pending`, never `Failed`, so a retry that succeeds is not a lost sale (and a refund fee). The attempt ends when the customer pays, or when you call `cancel_start`.

`cancel_start` first reads the PaymentIntent, then posts `/cancel` with the request's idempotency key. An already canceled PaymentIntent answers `Ok`. A `succeeded` or `requires_capture` one is `InvalidRequest`, because money moved or is held. After `Ok` Stripe.js can't pay it any more.

`OperationLookup.currency` is the currency the adapter reads Stripe's amounts in: a succeeded capture reports `amount_received` and a found refund its `amount`, and a different currency from Stripe is `Mismatch`. Operation lookups read the PaymentIntent for captures and voids (`requires_capture` means nothing happened yet, so `Ok(None)`), and the refund by id or by `metadata[orderable_operation]` for refunds. The list lookup reads the first 100 refunds of the PaymentIntent; past that it returns `Ambiguous` rather than claim the refund doesn't exist.

## Evidence checks

Every PaymentIntent the adapter reads must have the requested id, `livemode` matching the key (`sk_live_`/`rk_live_` means live, anything else test), the expected currency, `metadata[orderable_reference]` equal to the expected reference and an amount the currency holds exactly. Anything else is `ProviderError::Mismatch`.

`VerifiedEvidence.account` is `StripeConfig.account`. A PaymentIntent object carries no account id, so the adapter trusts that the configured secret key belongs to that account and checks `ExpectedPayment.account == StripeConfig.account` before sending (`InvalidRequest` otherwise). Use one `Stripe` per account. Stripe Connect (`Stripe-Account` header) is not supported.

`VerifiedEvidence.amount` is the PaymentIntent's `amount`, the amount it charges or authorizes.

## Amounts

Stripe amounts are integers in Stripe's decimals for the currency: zero for BIF, CLP, DJF, GNF, JPY, KMF, KRW, MGA, PYG, RWF, VND, VUV, XAF, XOF, XPF; three for BHD, JOD, KWD, OMR, TND; two for every other currency, including ISK and UGX, which Stripe still takes with two decimals that are always `00`. The adapter rescales between that and your `Currency` exponent, so 5 ISK at exponent 0 is sent as `500`. An outgoing amount that can't be sent exactly is `InvalidRequest`; an incoming one with more precision than your exponent is `Mismatch`.

## Webhooks

`verify_webhook` checks `Stripe-Signature`: HMAC-SHA256 with the endpoint secret over `"{t}.{body}"`, compared in constant time, any of several `v1` signatures accepted, `t` within 300 seconds of now in either direction. `Stripe::verify_webhook_at` takes the clock as Unix seconds for tests.

It returns the PaymentIntent id: the object id for `payment_intent` events, `payment_intent` for `charge` and `refund` events. A signed event about any other object (a customer, say), a `payment_intent` object without an id (`balance.available`), or a charge without a PaymentIntent, is `Ok(None)`: answer 2xx and ignore it. A bad signature or unreadable body is `InvalidWebhook`. Look the PaymentIntent up to get evidence; the event body is never evidence.

## Errors

| Stripe answer | `ProviderError` |
| --- | --- |
| 2xx with a readable body | parsed |
| 2xx with a body the adapter can't read | `Ambiguous` |
| 402, or 400 with `type: card_error` | `Declined { code }` (`decline_code`, else `code`) |
| 401, 403 | `Unauthorized` |
| 409 (a concurrent request holds the idempotency key), 429, 5xx | `Ambiguous` |
| other 4xx | `InvalidRequest` |

Transport errors pass through from the `HttpClient`: `NotSent` when the request never left, `Ambiguous` otherwise. Retrying an ambiguous send with the same idempotency key is safe on Stripe's side for 24 hours, but the adapter still reports `Ambiguous` and leaves the retry to the consumer.

## API version

Every request pins `Stripe-Version: 2026-11-18.endive` (`STRIPE_VERSION`), the current version on 2026-12-11. Webhook payloads follow the endpoint's own version; the adapter only reads `data.object.object`, `id` and `payment_intent`, which are stable across versions.

## Live sandbox test

```bash
STRIPE_SECRET_KEY=sk_test_... cargo test -p orderable-stripe --test live -- --ignored
```

Last run on 2026-12-13 against an Austrian test account, all three passing. One test starts an `Authorize` PaymentIntent, reads its client secret, looks it up and voids it. The other pays it with Stripe's test card the way Stripe.js does, then confirms, captures part of it, refunds part of that and checks the capture and refund lookups. The third excludes every enabled type but `card` and checks that the intent offers only the card.
