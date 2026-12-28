//! The Rust client for the [LexQ](https://lexq.io) execution API.
//!
//! A backend service sends facts, such as an order's amount and the customer's tier. LexQ evaluates
//! the deployed rules and returns the decision. The client makes that call with a deadline, retries
//! that send the same idempotency key, a circuit breaker, and a fallback that every call must have.
//!
//! ```no_run
//! use lexq::{Client, ExecuteResult, facts};
//!
//! # async fn check() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::new(std::env::var("LEXQ_API_KEY")?)?;
//!
//! let facts = facts! { "customerTier": "VIP", "paymentAmount": 150_000 };
//! let result = client.execute("your-group-id", facts, |_| "no discount").await?;
//! match result {
//!     ExecuteResult::Decision(decision) => println!("{}", decision.trace_id()),
//!     ExecuteResult::Fallback { value, error } => println!("{value}: {error}"),
//! }
//! # Ok(())
//! # }
//! ```
//!
//! A call needs a Tokio runtime with its I/O and time drivers on, which `#[tokio::main]` gives.
//!
//! The [README](https://github.com/lexq-io/lexq-sdk-rust#readme) shows how to read a decision and
//! how to notice a block.

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(missing_debug_implementations)]

// In a web page or a mobile app, the API key would reach every user. This check leaves out WASI,
// which runs WebAssembly on servers, but the crate does not compile there either.
#[cfg(any(
    target_os = "android",
    target_os = "ios",
    target_os = "tvos",
    target_os = "visionos",
    target_os = "watchos",
    target_env = "ohos",
    all(target_family = "wasm", not(target_os = "wasi")),
))]
compile_error!(
    "lexq runs on servers only: in a web page or a mobile app, the API key would reach every user"
);

mod answer;
mod base_url;
mod breaker;
mod client;
mod connection;
mod contract;
mod decimal;
mod error;
mod execute;
mod http_date;
mod json;
mod network;
mod random;
mod result;
mod retry;
mod text;
mod transport;
mod value;

#[cfg(test)]
#[path = "../tests/unit/mod.rs"]
mod tests;

pub use client::{Client, ClientBuilder};
pub use decimal::{Decimal, NotFinite, ParseDecimalError, TryFromDecimalError};
pub use error::{ArgumentError, Attempt, Error, Outcome, Reason};
pub use execute::{Execute, Execution};
pub use result::{Decision, ExecuteResult, Source};
pub use value::{IntoIter, Iter, Object, Value};
