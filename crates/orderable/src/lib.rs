//! Exact order pricing and pure payment lifecycle state machines.
//!
//! `orderable` prices orders in exact integer money and models the payment
//! side of an order as pure state transitions. It performs no I/O, never uses
//! floats and never panics on invalid input, so it fits into any web or
//! commerce stack without taking over its database or framework.
//!
//! # Money and rates
//!
//! [`Money`] is `i64` minor units next to its [`Currency`]. [`Rate`] is an
//! exact decimal parsed from a string. Intermediate math runs in checked
//! `i128` and rounds half up, away from zero.
//!
//! ```
//! use orderable::{Currency, Error, Money, Rate};
//!
//! let eur = Currency::new("EUR", 2)?;
//! let total = Money::new(10_000, eur).checked_add(Money::new(2_000, eur))?;
//! assert_eq!(total.minor(), 12_000);
//!
//! let vat = Rate::percent("20")?;
//! assert_eq!(vat.to_string(), "0.2");
//! # Ok::<(), Error>(())
//! ```
//!
//! # Pricing
//!
//! [`quote()`] takes gross [`Line`]s, each under a [`TaxPolicy`], applies
//! ordered [`Discount`]s and returns an immutable, validated [`Quote`]. Tax
//! components keep their own id, so [`Quote::tax_totals`] gives invoice and
//! accounting totals per tax id.
//!
//! ```
//! use orderable::*;
//!
//! let eur = Currency::new("EUR", 2)?;
//! let vat = TaxRule { id: "vat_20".into(), rate: Rate::percent("20")?, method: TaxMethod::Extract, label: "20% VAT".into() };
//! let line = Line { key: "tour".into(), quantity: 2, unit_gross: Money::new(5_000, eur), tax: TaxPolicy::Inclusive(vat), discount_base_cap: None };
//! let partner = Discount { key: "partner".into(), kind: DiscountKind::Percent(Rate::percent("10")?), target: DiscountTarget::All, stacks: false };
//!
//! let order = quote(eur, Rounding::PerUnit, &[line], &[partner])?;
//! assert_eq!(order.total(), Money::new(9_000, eur));
//! assert_eq!((order.discount_total().minor(), order.tax_total().minor()), (1_000, 1_500));
//! # Ok::<(), Error>(())
//! ```
//!
//! # Verifying and refunding a frozen quote
//!
//! Store the accepted quote as a snapshot. At checkout, recompute it on the
//! server and compare the two with [`diff()`]; an empty result means nothing
//! priced changed. Refunds and partial captures read the stored quote through
//! [`allocate_refund()`], which splits gross, net and every tax id by line
//! quantity so repeated partial refunds never return more than was paid.
//!
//! # Payment lifecycle
//!
//! [`lifecycle`] holds three pure state machines: an [`Attempt`] to collect
//! payment, one outbound provider [`Operation`] and the money owed back after
//! a [`Cancellation`]. Each transition returns the next state and the effects
//! the consumer runs, or an error that changes nothing.
//!
//! [`Attempt`]: lifecycle::transition_attempt
//! [`Operation`]: lifecycle::transition_operation
//! [`Cancellation`]: lifecycle::transition_cancellation
//!
//! # Checkout session
//!
//! [`session`] ties one checkout together: it holds the frozen quote the
//! customer accepted, asks them to accept a server re-quote that differs,
//! runs payment attempts one after another with at most one active, emits
//! hold effects, expires only when the consumer says so, and owns
//! cancellations and refunds after payment. It drives the lifecycle machines
//! instead of copying their rules; [`session::transition_session`] has the
//! same shape as the lifecycle transitions.
//!
//! # Features
//!
//! - `serde` (off by default) derives `Serialize` and `Deserialize` without
//!   floats: amounts are integer minor units and rates are decimal strings.
//!   [`Quote`] snapshots carry `"schema_version": 1` and re-check every
//!   invariant when they load, so a tampered snapshot fails. The currency
//!   appears once on the quote, so its lines, portions, discounts and taxes
//!   serialize on their own but only load as part of a quote. [`QuoteChange`]
//!   and every lifecycle and session state, event and effect serialize too,
//!   so states can be stored and effects queued. Pricing inputs and refund plans do not
//!   serialize.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod error;
pub mod lifecycle;
mod math;
mod money;
mod pricing;
mod quote;
mod rate;
pub mod session;
mod tax;

pub use error::Error;
pub use money::{Currency, Money};
pub use pricing::{Discount, DiscountKind, DiscountTarget, Line, Rounding, quote};
pub use quote::{
    AllocationPlan, LineDiscount, Portion, Quote, QuoteChange, QuoteLine, RefundLine,
    RefundTaxTotal, RefundedLine, allocate_refund, diff,
};
pub use rate::Rate;
pub use tax::{
    SplitPortion, TaxComponent, TaxMethod, TaxPolicy, TaxPolicyKind, TaxRule, TaxSummary,
};

/// Compiles and runs the code blocks in `README.md` as doctests.
#[cfg(all(doctest, feature = "serde"))]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
