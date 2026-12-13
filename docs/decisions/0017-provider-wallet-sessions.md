# 0017: Apple Pay and Google Pay through a provider's own wallet tokens

Status: Adopted by Mike on 2026-12-13 (asked in the ticketing thread to extend the mPAY24 integration with Apple Pay and Google Pay, built from the documentation without an mPAY24 test run).

## Problem

The ticketing platform offers Apple Pay and Google Pay. On Stripe they ride on `card` and need nothing from orderable. mPAY24 offers them through its own tokens: the server asks for a token (`CreateApplePayToken`, `CreateGooglePayToken`) and gets an `apiKey` for mPAY24's wallet scripts, the page runs the wallet with that key, and the server pays with the token through `AcceptPayment` as for a card token. The `Provider` trait only knows the card form (`payment_form`), which answers a URL for an iframe, and Apple Pay needs the shop's domain and the amount up front.

## Choice

1. `Provider::wallet_session(&WalletRequest) -> Option<WalletSession>` with a default of `Ok(None)`. `WalletRequest` carries the wallet, the next attempt's reference, the amount, an optional domain and language. `WalletSession` carries the `client_key` for the page and the `PaymentToken` for `start`.
2. `orderable-mpay24` implements it and adds `Environment::wallet_script` and `Environment::wallet_api` for the script and tokenizer URLs, and constants for the Apple Pay test merchant and the Google Pay gateway.
3. `orderable-laravel` adds `Checkout::wallet_session`, which mirrors `payment_form`: the amount is the session quote's total, and the token is stored for the next attempt in `orderable_payment_forms`, so `start_payment` pays with it unchanged.

## Rejected alternatives

- Reusing `payment_form` with a wallet field on `PaymentFormRequest`: its public fields would break struct literals (0.2.0), and a URL is the wrong answer for a wallet.
- Leaving the token calls to the consumer: the consumer would need its own SOAP client and the token would bypass the stored-form path that makes `start` pay with it.

## Consequences

- Releases: `orderable-provider` 0.1.1, `orderable-mpay24` 0.1.1, `orderable-laravel` 0.1.2. Adding a trait method with a default is compatible.
- The request shapes follow mPAY24's documentation (the SOAP operations, `applepay.js`, `googlepay.js`) and were not run against mPAY24, which has no public sandbox account for wallets. The first live test may need small fixes, in particular the domain format and the answer's field names.
- A re-quote that changes the total needs a new wallet session, since mPAY24 binds the token to the amount.

## Affected contracts

- [Providers contract](../contracts/providers.md)
