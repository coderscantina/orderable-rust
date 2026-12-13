# orderable-mpay24

mPAY24 card, Apple Pay and Google Pay payments for [`orderable`](https://docs.rs/orderable), over the SOAP ETP interface v1.5. `Mpay24` implements `orderable_provider::Provider` on any `orderable_provider::http::HttpClient`.

```rust,no_run
use std::time::Duration;
use orderable_mpay24::{Environment, Mpay24, Mpay24Config};
use orderable_provider::http::ReqwestClient;

let mpay24 = Mpay24::new(
    Mpay24Config {
        merchant_id: "91234".into(),
        soap_password: "loaded from your secret store".into(),
        environment: Environment::Test,
        confirmation_url: Some("https://shop.example/mpay24/confirm".into()),
        check_source_ip: false,
    },
    ReqwestClient::new(Duration::from_secs(30))?,
)?;
# Ok::<(), orderable_provider::ProviderError>(())
```

## Transport

- `POST` to `https://test.mpay24.com/app/bin/etpproxy_v15` or `https://www.mpay24.com/app/bin/etpproxy_v15`, `Content-Type: text/xml; charset=utf-8`, `SOAPAction: "<Operation>"`.
- Basic auth with user `u<merchant id>` and the SOAP password. The `u` prefix comes from the official mpay24-php SDK; the docs only say "Username/Password specified by mPAY24".
- Every value placed into XML is escaped. The MDXI order is built as escaped XML and then escaped again as the text of `<mdxi>`.
- Responses are read with quick-xml. A `DOCTYPE` is refused, only the five predefined entities and character references resolve, and quick-xml never loads external entities.

## Mapping

| Trait method | mPAY24 call | Notes |
| --- | --- | --- |
| `payment_form` | `CreatePaymentToken` | `pType` `CC`, `language` upper case when given. Returns the tokenizer `location` as `url` and the `token`. See [card form](#card-form). |
| `wallet_session` | `CreateApplePayToken` or `CreateGooglePayToken` | `amount` in cents, `currency`, `language` upper case when given, and for Apple Pay the shop's `domain` (an `http(s)` origin). Returns the `apiKey` as `client_key` and the `token`. See [wallets](#wallets). |
| `start` with `payment_token` | `TransactionStatus` by `tid`, then `AcceptPayment` | `tid` = order reference, `pType` `TOKEN`, `payment` of type `PaymentTOKEN` with `amount` in cents, `currency`, `manualClearing` and the `token`, `successURL` and `errorURL` = `return_url`, `confirmationURL` = config. `REDIRECT` is the 3-D Secure step: `NextAction::Redirect` to `location`. `OK` is decided, and the evidence comes from a `TransactionStatus` by `tid`. `provider_ref` = `Tid`. `description` and `cancel_url` are not sent. |
| `start` | `SelectPayment` | MDXI `Order`: `Tid` = order reference, `PaymentTypes Enable="true"` with `Payment Type="CC"` (every card brand the merchant contract enables), `ShoppingCart/Description` from `description` (control characters become spaces, cut to 255 characters), `ManualClearing`, `Price` as an exact two-decimal string from `Money`, `Currency`, `URL/Success` and `URL/Error` = `return_url`, `URL/Confirmation` = config, `URL/Cancel` = `cancel_url`. Returns `provider_ref` = `Tid` and `NextAction::Redirect` to the returned `location`. |
| `lookup` | `TransactionStatus` by `tid` | Evidence from the returned parameters only. |
| `confirm` | `TransactionStatus` by `tid` | mPAY24 never asks for a separate confirm, so this is a lookup. No transaction yet is `InvalidRequest`. |
| `capture` | `ManualClear` | `clearingDetails` with `mpayTID` and `amount` in cents. |
| `void` | `ManualReverse` | `mpayTID`. |
| `refund` | `TransactionStatus` by `mpayTID`, then `ManualCredit` | `mpayTID` and `amount` in cents. `STATUS` `CREDITED` is `InvalidRequest` and sends no credit, see [one credit per payment](#one-credit-per-payment). |
| `cancel_start` | none | Returns `Ok`; mPAY24 can't close a payment page. |
| `lookup_operation` | `TransactionStatus` by `mpayTID` | See the operation table below. |
| `verify_webhook` | none | Reads `TID` from the callback query. |

### Card form

The checkout page embeds mPAY24's tokenizer instead of redirecting to the payment page:

1. `payment_form` sends `CreatePaymentToken` and answers the tokenizer URL and a token. The page shows the URL in an iframe; the token stays on the server (`orderable-laravel` stores it for the session's next attempt). A token lives for an hour and pays once, so every new attempt needs a new form.
2. `start` with that `payment_token` first looks the `Tid` up. A `Tid` mPAY24 already knows is never paid again: the answer is that payment's evidence, with `NextAction::None`. Otherwise it sends `AcceptPayment`. `REDIRECT` sends the customer to 3-D Secure, which returns to `return_url`; the return route and the confirmation callback look the payment up as usual. `OK` is decided and its evidence comes from `TransactionStatus`, never from the `AcceptPayment` answer. `ERROR` is `Declined { code: returnCode }`, which includes a token mPAY24 no longer takes (expired or used).
3. Without a `payment_token`, `start` opens the payment page with `SelectPayment` as before.

The iframe talks to the page with `message` events. Check that `event.origin` is the mPAY24 host (`https://test.mpay24.com` or `https://www.mpay24.com`) and parse `event.data`, a JSON string:

- `brandChange` with the card brand, while the customer types the card number,
- `valid` with `response`, which carries the `brand`, the masked card number as `identifier` and the `expiry`. Enable the pay button only while `valid` is `true`.

The exact value formats come from mPAY24 and are not checked by this crate.

### Wallets

Apple Pay and Google Pay run like the card form, with mPAY24's wallet scripts in place of the iframe. This follows mPAY24's documentation and has not run against mPAY24 yet.

1. `wallet_session` sends `CreateApplePayToken` or `CreateGooglePayToken` for the amount and answers the `apiKey` and a token. The token stays on the server, the page gets the `apiKey`. The amount and currency must match the payment.
2. The page loads `Environment::wallet_script(wallet)`.
   - Apple Pay: `new ApplePayAPI(merchantIdentifier, Environment::wallet_api(Wallet::ApplePay))`, then `isAvailable()`, `init(apiKey)` and `authorisePayment()` from the button's click. On the test system the merchant identifier is `APPLE_PAY_TEST_MERCHANT`; live, mPAY24 validates the domain or registers the merchant's own identity.
   - Google Pay: Google's `PaymentsClient` with the `tokenizationSpecification` gateway `GOOGLE_PAY_GATEWAY` and `gatewayMerchantId` the mPAY24 merchant id, then `new GooglePayAPI(apiKey).processPayment(paymentData)` with Google's answer.
3. Once the script reports success, `start` with the token sends `AcceptPayment` with `pType` `TOKEN`, exactly as for a card token.

```js
window.addEventListener('message', ({ origin, data }) => {
  if (!/^https:\/\/(test|www)\.mpay24\.com$/.test(origin)) return
  const { brandChange, valid, response } = JSON.parse(data)
  if (brandChange !== undefined) showBrand(brandChange)
  if (valid && response) enablePayButton(response.brand, response.identifier, response.expiry)
})
```

These messages only drive the page. The page never sends card data or the token to the server; it calls the app's own pay endpoint, which starts the payment.

### Abandoned payments

`cancel_start` sends nothing, because mPAY24 has no call that closes a payment page. A customer who still pays after the attempt ended is a late payment, which the consumer compensates through `VerifiedLatePayment`.

### Clearing modes

`Authorize` sends `<ManualClearing>true</ManualClearing>` (MDXI v3 schema), or `<manualClearing>true</manualClearing>` in the `AcceptPayment` payment, so the card is only reserved and needs `capture` or `void`. `Immediate` sends `false`, so mPAY24 clears at once. Both are explicit, so the merchant's default in the mPAY24 Preferences page doesn't decide. Authorizations usually expire after about 14 days, and mPAY24 sends no warning.

A `RESERVED` payment is cleared only by `capture` (`ManualClear`), which the consumer runs as a capture operation, so it is billed and refunds credit it. `lookup` and `confirm` never clear: they are reads, can't tell an `Authorize` reservation from any other, and a clear outside an `Operation` would move money nothing tracks or reconciles. An `Immediate` payment never stays `RESERVED`, since it asks mPAY24 to clear at once.

### Payment evidence

`VerifiedEvidence` comes only from a `TransactionStatus` response:

- `reference` = `TID`, which must equal the `provider_ref` looked up, or `Mismatch`.
- `provider_tx_id` = `MPAYTID`, which must be a number, or `Mismatch`.
- `account` = the configured merchant id. mPAY24 doesn't echo it; the credentials scope the answer to that merchant.
- `amount` = `PRICE` (integer cents) in the expected currency. `CURRENCY` must equal the expected currency code, and `PRICE` must be plain digits, or `Mismatch`. A wrong amount still comes back as evidence, so the lifecycle machine rejects it with `EvidenceMismatch`.
- A missing required parameter or a repeated parameter name is `Ambiguous`.
- `NOT_FOUND` / `NOTFOUND` or an answer without parameters is `Ok(None)`.

| `STATUS` | `ProviderOutcome` | Why |
| --- | --- | --- |
| `RESERVED` | `Authorized` | Amount reserved, not billed. |
| `BILLED` | `Paid` | The only state in which the merchant receives the money. |
| `CREDITED` | `Paid` | It was billed, then credited. The refund belongs to the refund `Operation`, not the attempt. |
| `REVERSED` | `Cancelled` | Reservation released. |
| `ERROR` | `Pending` | The last try failed, but the customer can retry on the same payment page under the same `Tid`. `Failed` would hide a later `BILLED`. |
| `SUSPENDED` | `Pending` | Waiting for an external interface. |
| anything else (`*_REVERSAL` chargebacks, `REDIRECTED`, `CALLBACK`, ...) | `Pending` | The adapter never invents a final outcome; disputes need an operator. |

Only currencies with two decimals are supported, because `PRICE` and `amount` count cents and MDXI `Price` has exactly two decimals. Other currencies are `InvalidRequest`.

### Operations

The manual calls read the returned `transaction`: `mpayTID` must match (`Mismatch` otherwise), `tStatus` equal to the done state (`BILLED`, `REVERSED`, `CREDITED`) is `Succeeded`, `FAILED` is `Failed`, any other state is `Pending`, and no `transaction` element is `Pending`. `stateID` becomes `provider_op_ref`. mPAY24 reports no operation amount, so `amount` is `None`.

`lookup_operation` reads `STATUS` by `mpayTID`:

| Kind | `Succeeded` | `Ok(None)` (not visible yet) | `Failed` | `Pending` |
| --- | --- | --- | --- | --- |
| `Capture` | `BILLED`, `CREDITED` | `RESERVED` | `REVERSED`, `ERROR` | other |
| `Void` | `REVERSED` | `RESERVED` | `BILLED`, `CREDITED`, `ERROR` | other |
| `Refund` | `CREDITED` with a `provider_op_ref` | `BILLED`, `CREDITED` without a `provider_op_ref` | `RESERVED`, `REVERSED`, `ERROR` | other |

Other operation kinds are `InvalidRequest`.

### One credit per payment

mPAY24 allows one credit per transaction, and `TransactionStatus` shows only that a credit exists, not which request made it. `ManualCredit` takes no reference of ours, so the adapter can't send the operation id along.

- `refund` looks the transaction up first and refuses with `InvalidRequest` when `STATUS` is `CREDITED`, before sending `ManualCredit`. That one status check is enough: mPAY24 has no state for "credited twice", and a refund on any other state goes to mPAY24, which decides. An ambiguous status answer is `NotSent`, since the credit never left, so the `Operation` machine queues it again.
- `lookup_operation` for a refund counts `CREDITED` as `Succeeded` only when the lookup carries a `provider_op_ref`. Only an accepted `ManualCredit` of this operation hands one out (its `stateID`), and since a transaction takes one credit, that credit is this operation's. Without one, the credit may come from another operation or from the mPAY24 merchant interface, so the lookup returns `Ok(None)` and the consumer settles the operation by hand, like a PayPal refund lookup without `provider_op_ref`.
- Two refunds sent at the same moment can both pass the status check. The consumer runs at most one refund per payment at a time.

### No idempotency keys

mPAY24 takes no idempotency keys, so the adapter can't pass the operation id along. Double sends are avoided on the consumer side:

- The `Operation` machine never dispatches an operation twice. One in `Sending` or `Unknown` is reconciled with `lookup_operation`, never resent. `start` is the exception, see below.
- After `Ambiguous`, look up before queuing a new operation. A capture is done once `STATUS` is `BILLED`, a void once it is `REVERSED`, a refund once it is `CREDITED`.
- mPAY24 allows one credit per transaction, so treat refunds as one per payment. See [one credit per payment](#one-credit-per-payment).
- `SelectPayment` only opens a payment page and moves no money, and `provider_ref` is the `Tid`, the attempt reference itself. A repeated start is harmless and names the same payment, so the consumer resends an ambiguous start.
- `AcceptPayment` charges the card, so a token start looks the `Tid` up first and never pays a `Tid` mPAY24 already knows. A resent ambiguous token start therefore answers with the first payment's evidence. An ambiguous status answer is `NotSent`, since the payment never left. A first `AcceptPayment` whose answer was lost after a 3-D Secure redirect leaves the attempt `Pending` without the redirect; it ends through session expiry like an abandoned payment page.

## Errors

| Answer | `ProviderError` |
| --- | --- |
| Transport error before send | `NotSent` (from the `HttpClient`) |
| Timeout or reset after send | `Ambiguous` |
| HTTP 401 or 403 | `Unauthorized` |
| SOAP fault with `faultcode` `Client` | `InvalidRequest` |
| Any other SOAP fault, HTTP 5xx or other non-2xx outside 4xx | `Ambiguous` |
| Other HTTP 4xx | `InvalidRequest` |
| 2xx with malformed XML, no `<Operation>Response`, an unknown `status` or no `returnCode` | `Ambiguous` |
| `status` `ERROR`, `returnCode` `ACCESS_DENIED` | `Unauthorized` |
| `status` `ERROR` on `SelectPayment`, `CreatePaymentToken`, `AcceptPayment` or a manual call | `Declined { code: returnCode }` |
| `status` `ERROR` on `TransactionStatus`, other than not found | `Ambiguous` |
| Request values mPAY24 can't take (reference over 32 characters or with control characters, non-`http(s)` URL, amount out of range, non-numeric `mpayTID`, a form `language` that isn't two letters) | `InvalidRequest`, nothing sent |

mPAY24 publishes no list of `returnCode` values. `ACCESS_DENIED`, `NOT_FOUND` and `NOTFOUND` are taken from the SDK and the `TStatus` enum of the WSDL; every other code passes through as `Declined { code }`.

## Confirmation callback

mPAY24 calls the confirmation URL with `GET` and query parameters such as `TID`, `MPAYTID`, `STATUS`, `PRICE` and `CURRENCY`, unsigned. It may call more than once for the same transaction.

- `verify_webhook` reads `TID` from `Webhook::query` (the raw query string, without `?`). Only a callback with an empty `query`, such as a `POST`, is read from `Webhook::body`. Headers are ignored.
- `verify_webhook` returns `Some(WebhookRef { provider_ref: TID })` and nothing else, never `None`. Every other field is ignored, so a forged callback can at most trigger a lookup.
- `InvalidWebhook` when `TID` is missing, repeated, empty, longer than 32 characters or holds control characters, when `MPAYTID` is present but not a number, or when the query is not valid percent-encoded UTF-8.
- Always follow with `lookup`.
- `Environment::is_confirmation_source` checks the TCP peer against the addresses mPAY24 publishes (`37.221.72.0/24` live, `18.192.138.119` test). It is defense in depth only.
- `Mpay24Config::check_source_ip` (off by default) runs that check inside `verify_webhook`: with it on, a missing `Webhook::remote_addr` or an address outside the list is `InvalidWebhook`. Set `remote_addr` to the TCP peer, not a forwarded header.

## Order references

`Tid` is the order reference, at most 32 characters. Several mPAY24 transactions can share one `Tid` (for example a declined card and a retry on the same payment page), and `TransactionStatus` by `tid` returns one of them. `ExpectedPayment.reference` must be unique per attempt: the session gives `{session_id}-{n}`, which the adapter uses as `Tid`.

## Tests

`tests/adapter.rs` runs against SOAP fixtures in `tests/fixtures` through a fake `HttpClient` that records every request. The fixtures follow the WSDL types and the SDK's recorded responses; none come from a live account. `tests/live.rs` is `#[ignore]`, talks to the test system, opens a payment page and creates a tokenizer:

```bash
MPAY24_MERCHANT_ID=9xxxx MPAY24_SOAP_PASSWORD=... cargo test -p orderable-mpay24 --test live -- --ignored
```
