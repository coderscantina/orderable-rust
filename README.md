# orderable

A headless checkout toolkit for Rust: exact order pricing, pure payment lifecycle state machines and the adapters that connect them to payment providers and Laravel Rust.

| Crate | What it does |
| --- | --- |
| [`orderable`](crates/orderable) | Pure core: integer money, tax policies, discounts, quotes, refunds and lifecycle state machines. No I/O, no runtime dependencies. |
| [`orderable-provider`](crates/orderable-provider) | The `Provider` trait every payment adapter implements, plus a shared HTTP seam. |
| [`orderable-stripe`](crates/orderable-stripe) | Stripe PaymentIntents. |
| [`orderable-paypal`](crates/orderable-paypal) | PayPal Orders v2. |
| [`orderable-mpay24`](crates/orderable-mpay24) | mPAY24 cards over SOAP. |
| [`orderable-laravel`](crates/orderable-laravel) | Laravel Rust 0.2 integration: migrations, `Checkout` service, outbox runner, webhook and return routes, jobs. |

Licensed under the [MIT license](LICENSE-MIT).
