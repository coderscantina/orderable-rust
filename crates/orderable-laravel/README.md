# orderable-laravel

[Laravel Rust](https://crates.io/crates/laravel-rust) 0.3 integration for [`orderable`](https://docs.rs/orderable). It keeps checkout sessions in your database, runs each transition in one transaction with a row lock and a version check, sends provider operations through an outbox so a crash never sends one twice, and receives provider webhooks and customer returns.

It ships no JSON checkout API. Your endpoints call `Checkout`.

## Wiring

```rust,no_run
use std::sync::Arc;
use laravel::Application;
use orderable_laravel::{CheckoutHooks, OrderableServiceProvider, Providers};
# fn hooks() -> Arc<dyn CheckoutHooks> { unimplemented!() }
# fn stripe() -> Box<dyn orderable_provider::Provider> { unimplemented!() }

Application::configure()
    .with_providers(|providers| {
        providers.add(OrderableServiceProvider);
    })
    .with_services(|app| {
        app.instance(Providers::new().with(stripe()));
        app.instance_as(hooks());
    })
    .create();
```

Enable your database driver on your app's own `laravel-rust` dependency (`database-mysql`, `database-postgres` or `database-sqlite`). Laravel Rust 0.3 doesn't compile its database layer without one, so building this crate alone needs its `mysql` or `sqlite` feature.

`OrderableServiceProvider` registers:

- the config section `OrderableConfig`: `ORDERABLE_RETURN_REDIRECT` (required, `{session}` becomes the session id), `ORDERABLE_SESSION_TTL` (minutes, default 60), `ORDERABLE_SENDING_TIMEOUT` (minutes, default 10) and `ORDERABLE_AUTH_TTL` (minutes, default 4320, three days);
- five migrations: `orderable_sessions`, `orderable_operations`, `orderable_compensations`, `orderable_effects` and `orderable_payment_forms`;
- the routes, outside the `web` and `api` groups;
- the `Checkout` singleton;
- the `Reconcile` and `ExpireSessions` jobs, every minute. Each run takes a lock in the default cache store and skips while another run holds it. `ExpireSessions` voids authorizations nobody captured within `ORDERABLE_AUTH_TTL` (or marks them paid when the provider reports a capture) and cancels attempts the customer abandoned with their provider before it expires the session.

## Routes

| Route | Purpose |
| --- | --- |
| `POST /orderable/webhooks/{provider}` | Provider webhook: verify, look the payment up, apply the evidence |
| `GET` or `POST /orderable/confirm/{provider}` | The same, for providers that confirm with a request to a URL (mPAY24) |
| `GET /orderable/return/{provider}?session={id}` | The customer is back: look the payment up, confirm an approval, redirect to `ORDERABLE_RETURN_REDIRECT`. Limited to 30 requests a minute per client address |

Evidence only ever comes from a provider lookup, never from the request.

## Checkout

```rust,no_run
use orderable::lifecycle::AttemptMode;
use orderable_laravel::{Checkout, PaymentRequest, PaymentStart};
# async fn example(checkout: &Checkout, quote: orderable::Quote) -> laravel::Result<()> {

checkout.open("checkout-17", quote.clone()).await?;
let request = PaymentRequest {
    mode: AttemptMode::Immediate,
    provider: Some("stripe".into()),
    account: "acct_1".into(),
    quote,
    description: None,
};
match checkout.start_payment("checkout-17", request).await? {
    PaymentStart::QuoteChanged { revision } => { /* ask the customer, then accept_quote */ }
    PaymentStart::Started(payment) => { /* send the customer to payment.redirect_url */ }
}
# Ok(()) }
```

For a provider with an embedded card form (mPAY24), call `payment_form(id, provider, language)` before `start_payment` and show the returned URL in an iframe. The form's token stays on the server and `start_payment` on that provider pays with it. For Apple Pay and Google Pay through a provider that tokenizes them itself (mPAY24), `wallet_session(id, provider, wallet, domain, language)` works the same way and answers the key for the provider's wallet script.

The other methods are `accept_quote`, `cancel`, `cancel_attempt` (end an open payment attempt so the customer can pay another way), `cancel_lines`, `requote` (a new price for a paid order or a pending invoice: a lower total is refunded, a higher one is recorded as due), `capture` and `void` (for `Authorize` payments), `retry_refund` (after a cancellation or requote refund failed), `resolve_operation` (an operator settles a provider call the provider has no record of), `apply` (staff actions such as an invoice settlement), `refresh`, `session` and `payment`.

## Hooks

Effects that belong to your app (holds, orders, invoice refunds) go to your `CheckoutHooks`. The runner calls the hook inside the transaction that marks the outbox row done, so database writes on the default connection commit exactly once. Work outside the database must be idempotent by `AppEffect::id`.

## Testing

The crate's tests run on in-memory SQLite. Set `DATABASE_URL` to a MySQL or MariaDB database when building the tests to run the same scenarios there.

The full contract is `docs/contracts/laravel.md` in the repository.

## License

MIT
