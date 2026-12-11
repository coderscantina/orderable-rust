# orderable-paypal

PayPal Orders v2 adapter for [`orderable`](../orderable). `PayPal` implements `orderable_provider::Provider` over any `orderable_provider::http::HttpClient`. Enable the `reqwest` feature for `ReqwestClient`, which sets the per-request timeout.

```rust,ignore
let paypal = PayPal::new(
    PayPalConfig { client_id, client_secret, webhook_id, merchant_id, environment: Environment::Live },
    ReqwestClient::new(Duration::from_secs(30))?,
);
```

## API calls

| Trait method | PayPal call |
| --- | --- |
| `start` | `POST /v2/checkout/orders`, intent `CAPTURE` (`Immediate`) or `AUTHORIZE` (`Authorize`), redirect to the `payer-action` link |
| `confirm` | `GET /v2/checkout/orders/{id}`, then `POST .../capture` or `.../authorize` when the order is `APPROVED` |
| `capture` | `POST /v2/payments/authorizations/{id}/capture` with `final_capture: true` |
| `void` | `POST /v2/payments/authorizations/{id}/void` |
| `refund` | `POST /v2/payments/captures/{id}/refund` |
| `cancel_start` | no call, returns `Ok` |
| `lookup` | `GET /v2/checkout/orders/{id}` |
| `lookup_operation` | `GET` of the refund, capture or authorization |
| `verify_webhook` | `POST /v1/notifications/verify-webhook-signature` |

Every POST sends the idempotency key as `PayPal-Request-Id` and asks for `Prefer: return=representation`. Creating an order moves no money, and PayPal answers a resend of `start` with the same `PayPal-Request-Id` with the same order.

## Behavior worth knowing

- **Account and reference.** `ExpectedPayment::account` must be the configured `merchant_id`; `start` refuses anything else. The order carries the reference as `custom_id`, which must be unique per attempt (the session gives `{session_id}-{n}`) and the merchant as `payee.merchant_id`. `invoice_id` is not used, since PayPal requires it to be unique per account and a second attempt for the same order would fail.
- **Amounts.** Exact decimal strings, no floats. The currency must be one PayPal supports with the exponent PayPal uses (`JPY`, `HUF` and `TWD` take exponent 0, the others 2). Anything else, including 3-decimal currencies, is `InvalidRequest`. A reported amount with more decimals than that is `Mismatch`.
- **`provider_tx_id`.** The capture id for `Immediate`, the authorization id for `Authorize`, the order id before either exists. An authorization stays `Authorized` in evidence after it is captured: captures come back as the capture operation's `OperationResult` (decision 0009).
- **Refunds after an authorization.** The lifecycle keeps the authorization id on `Paid`, so `refund` accepts it (`RefundRequest.provider_tx_id` may be an authorization id): when PayPal answers `404` for it as a capture, the adapter reads the authorization, its order and the order's single capture, and refunds that.
- **Status mapping.** `APPROVED` is `RequiresAction`, because the merchant's confirm is still owed. Order `VOIDED` is `Cancelled`. Captures: `COMPLETED`, `PARTIALLY_REFUNDED`, `REFUNDED` are `Paid`; `PENDING` is `Pending`; `DECLINED`, `FAILED` are `Failed`. Authorizations: `CREATED`, `CAPTURED`, `PARTIALLY_CAPTURED` are `Authorized`; `PENDING` is `Pending`; `DENIED` is `Failed`; `VOIDED`, `EXPIRED` are `Cancelled`. Unknown statuses are `Ambiguous`.
- **Errors.** `400` and `404` are `InvalidRequest`, `403` and a second `401` are `Unauthorized`, `422` is `Declined { code }` with the first detail's issue, `429`, `5xx`, other statuses and unparseable `2xx` bodies are `Ambiguous`. A failed token request means the API call never left, so it is `NotSent` unless PayPal rejected the credentials.
- **Already done.** `AUTHORIZATION_ALREADY_CAPTURED` on capture and `PREVIOUSLY_VOIDED` on void are `Ambiguous`, so the consumer reconciles with `lookup_operation`, which reads the authorization. `ORDER_ALREADY_CAPTURED` and `ORDER_ALREADY_AUTHORIZED` on confirm re-read the order.
- **Operation lookups.** A refund is found only through the `provider_op_ref` its send returned; without it the lookup may return `Ok(None)`. Amounts come from PayPal's answer and must be in `OperationLookup.currency`, or the lookup is `Mismatch`. A capture without `provider_op_ref` and a void are read from the authorization's status.
- **Webhooks.** The adapter takes the order id from the event (`resource.supplementary_data.related_ids.order_id`, or `resource.id` for `CHECKOUT.ORDER.*` events), then asks PayPal to verify the five `PAYPAL-*` transmission headers. The raw body is embedded byte for byte as `webhook_event`, so numbers are never re-serialized. Only `SUCCESS` passes. A verified event that names no order (a dispute, say) is `Ok(None)`: answer 2xx and ignore it. A failed signature check is `InvalidWebhook`.
- **Abandoned orders.** `cancel_start` sends nothing. An Orders v2 order moves no money until the adapter itself calls capture or authorize in `confirm`, so a customer who approved at PayPal and never came back cannot be charged by PayPal on its own; the order simply expires.
- **Token.** OAuth client credentials, cached in memory until 5 minutes before expiry (or half its lifetime when shorter), and never for more than a day whatever `expires_in` says. A `401` on an API call refreshes it and resends once with the same `PayPal-Request-Id`.

## Sandbox test

```bash
PAYPAL_CLIENT_ID=.. PAYPAL_CLIENT_SECRET=.. PAYPAL_MERCHANT_ID=.. \
  cargo test -p orderable-paypal --features reqwest -- --ignored
```
