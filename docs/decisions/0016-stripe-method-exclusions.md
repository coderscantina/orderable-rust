# 0016: Stripe PaymentIntents leave out payment methods by exclusion

Status: Adopted by Mike on 2026-12-13 (release approved in the ticketing thread, which needs it for its Stripe checkout).

## Problem

The ticketing platform offers card and PayPal as separate methods, both through Stripe, and lets office switch methods on and off. Each attempt's PaymentIntent must offer only the method the customer picked. Stripe removed `payment_method_types` from PaymentIntents in API version `2026-09-30` (the adapter pins `2026-11-18.endive`, and Stripe answers 400 for it), so the only per-request control left is `excluded_payment_method_types[]` next to `automatic_payment_methods`. The adapter sends neither today, so every intent offers whatever the dashboard turns on (Klarna, EPS and more in an Austrian test account).

## Choice

1. `Stripe::excluding(types)` (builder, `#[must_use]`) stores payment method types that every `start` sends as `excluded_payment_method_types[]`.
2. `Stripe::enabled_payment_method_types()` reads the account's default payment method configuration (`GET /v1/payment_method_configurations`) and returns the types that are available and on. A consumer excludes everything but what it offers. Stripe refuses to exclude the wallets `apple_pay`, `google_pay` and `link`, which ride on `card`; the docs say so and point to Stripe.js `wallets`.

## Rejected alternatives

- A field on `StripeConfig`: it has public fields and no `#[non_exhaustive]`, so a new field breaks struct literals and needs 0.2.0.
- Allowed types in the adapter that compute the exclusions on each `start`: one more API call per payment, and the consumer can cache the configuration better.
- A payment method configuration per method, passed as `payment_method_configuration`: needs configurations created and kept in sync in each account.

## Consequences

- `orderable-stripe` 0.1.1 adds two methods; no other crate changes. Verified live against a Stripe sandbox on 2026-12-13: a card-only intent offers `card` (plus `link`), a PayPal-only intent `paypal`.

## Affected contracts

- [Providers contract](../contracts/providers.md)
