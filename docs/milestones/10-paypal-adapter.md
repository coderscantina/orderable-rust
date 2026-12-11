# Milestone 10: Paypal adapter

## Outcome

`orderable-paypal` implements `orderable_provider::Provider`: PayPal Orders v2 REST, OAuth client credentials, webhook verification through PayPal's verify endpoint plus re-fetch.

## Dependencies and ownership

Requires milestone 08. Provider engineer owns `crates/orderable-paypal/**` and its section of `docs/contracts/providers.md`.

Linked decision: [0008](../decisions/0008-headless-checkout-workspace.md).

## Work

1. Map start, confirm, capture, void, refund, lookup and webhook verification to the provider API.
2. Build `VerifiedEvidence` only from a provider API response, never from callback fields.
3. Map timeouts and ambiguous network failures after a send to an ambiguous error, never a definite failure.
4. Pass idempotency keys to the provider where it supports them.

## Acceptance criteria

- Unit tests run against recorded fixtures through a fake HTTP transport; live sandbox tests are `#[ignore]` and read credentials from environment variables.
- Tampered or unsigned webhooks are rejected; evidence never comes from the callback body.
- Workspace checks pass.

## Evidence and handoff

Write `docs/evidence/m10-paypal-adapter.md`. Consumed by milestone 12.
