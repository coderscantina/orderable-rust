# orderable-provider

The payment provider trait for [orderable](https://crates.io/crates/orderable) adapters.

An adapter implements `Provider` and turns provider API answers into orderable's pure lifecycle events: `start`, `confirm`, `capture`, `void`, `refund`, `cancel_start`, `lookup`, `lookup_operation`, `verify_webhook`, an optional `payment_form` step for embedded card forms and an optional `wallet_session` step for providers that tokenize Apple Pay and Google Pay themselves. Methods return boxed futures, so `dyn Provider` works.

Two rules matter most:

- `VerifiedEvidence` comes only from a provider API answer the adapter fetched itself, never from webhook or return URL fields.
- A request that was sent but whose outcome is unknown is `ProviderError::Ambiguous`, never a failure.

The `reqwest` feature adds `ReqwestClient`, the production HTTP transport: https only, no redirects, a 1 MiB body cap.

Adapters: [orderable-stripe](https://crates.io/crates/orderable-stripe), [orderable-paypal](https://crates.io/crates/orderable-paypal), [orderable-mpay24](https://crates.io/crates/orderable-mpay24). The Laravel Rust integration is [orderable-laravel](https://crates.io/crates/orderable-laravel). The full contract is in [docs/contracts/providers.md](https://github.com/coderscantina/orderable-rust/blob/main/docs/contracts/providers.md).

## License

MIT
