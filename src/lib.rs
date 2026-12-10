//! Exact order pricing and pure payment lifecycle state machines.
//!
//! Money is stored as `i64` minor units next to its [`Currency`]. Rates are
//! exact decimals parsed from strings, and every intermediate calculation runs
//! in checked `i128` integers. Nothing in this crate uses floats, performs I/O
//! or panics on invalid input.
//!
//! ```
//! use orderable::{Currency, Error, Money, Rate};
//!
//! let eur = Currency::new("EUR", 2)?;
//! let total = Money::new(10_000, eur).add(Money::new(2_000, eur))?;
//! assert_eq!(total.minor(), 12_000);
//!
//! let vat = Rate::percent("20")?;
//! assert_eq!(vat.to_string(), "0.2");
//! # Ok::<(), Error>(())
//! ```
//!
//! Enable the `serde` feature to serialize money and rates without floats.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod error;
pub mod lifecycle;
mod math;
mod money;
mod pricing;
mod quote;
mod rate;
mod tax;

pub use error::Error;
pub use money::{Currency, Money};
pub use pricing::{Discount, DiscountKind, DiscountTarget, Line, Rounding, quote};
pub use quote::{
    AllocationPlan, LineDiscount, Portion, Quote, QuoteChange, QuoteLine, RefundLine, RefundedLine,
    allocate_refund, diff,
};
pub use rate::Rate;
pub use tax::{
    SplitPortion, TaxComponent, TaxMethod, TaxPolicy, TaxPolicyKind, TaxRule, TaxSummary,
};
