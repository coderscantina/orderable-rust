# orderable

A headless checkout toolkit for Rust: exact order pricing, pure payment lifecycle state machines and the adapters that connect them to payment providers and Laravel Rust.

| Crate | What it does |
| --- | --- |
| [`orderable`](crates/orderable) | Pure core: integer money, tax policies, discounts, quotes, refunds and lifecycle state machines. No I/O, no runtime dependencies. |
| [`orderable-provider`](crates/orderable-provider) | The `Provider` trait every payment adapter implements. |

Licensed under the [MIT license](LICENSE-MIT).
