//! The error of a call that ended with its fallback, and the error of a wrong argument.

use std::fmt;
use std::time::Duration;

use crate::json::{Cause, Refusal};

/// Why a call ended with its fallback.
///
/// A later version of this crate can add a reason, so a `match` on one needs a `_` arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Reason {
    /// The circuit breaker is open, so nothing was sent.
    BreakerOpen,
    /// The client refused to send the request, because of a value in the facts or contexts or
    /// because of the idempotency key.
    InvalidInput,
    /// The call's deadline ran out before LexQ's whole answer arrived.
    Deadline,
    /// The last attempt did not get its whole answer within its own timeout, which ended before
    /// the call's deadline, and no retry followed.
    Timeout,
    /// The last attempt could not connect, its connection broke, or what came back was not an HTTP
    /// response the client can read.
    Connection,
    /// An answer came back that is not a decision.
    Response,
}

impl Reason {
    /// Returns the name of the reason in the LexQ SDK specification, such as `breaker_open`.
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::BreakerOpen => "breaker_open",
            Reason::InvalidInput => "invalid_input",
            Reason::Deadline => "deadline",
            Reason::Timeout => "timeout",
            Reason::Connection => "connection",
            Reason::Response => "response",
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

/// How a failed attempt ended.
///
/// A later version of this crate can add an outcome, so a `match` on one needs a `_` arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Outcome {
    /// The whole answer did not arrive within the attempt's timeout.
    Timeout,
    /// The attempt could not connect, its connection broke, or what came back was not an HTTP
    /// response the client can read.
    Connection,
    /// An answer came back that is not a decision.
    Response,
}

impl Outcome {
    /// Returns the name of the outcome, such as `timeout`.
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Timeout => "timeout",
            Outcome::Connection => "connection",
            Outcome::Response => "response",
        }
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

/// One failed attempt to reach LexQ. An attempt that gets a decision ends the call, so an
/// [`Error`] never lists one.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Attempt {
    /// How the attempt ended.
    pub outcome: Outcome,
    /// The HTTP status of the answer, when the outcome is [`Outcome::Response`].
    pub status: Option<u16>,
    /// LexQ's `errorCode` in the answer, when the answer has one of the form the client keeps.
    pub error_code: Option<String>,
    /// How long the attempt took.
    pub duration: Duration,
}

/// Why a call ended with its fallback.
///
/// Its text is one line and can include the message that LexQ sent. The client itself puts neither
/// the API key, nor a value from the facts or contexts, nor a raw response body in that text or in
/// the [`Debug`](fmt::Debug) output.
#[derive(Clone)]
pub struct Error(pub(crate) Box<Details>);

#[derive(Clone)]
pub(crate) struct Details {
    pub(crate) reason: Reason,
    pub(crate) message: String,
    pub(crate) status: Option<u16>,
    pub(crate) error_code: Option<String>,
    pub(crate) trace_id: Option<String>,
    pub(crate) attempts: Vec<Attempt>,
    pub(crate) idempotency_key: Option<String>,
    pub(crate) cause: Option<Cause>,
}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Error {
        let mut error = Error::new(Reason::InvalidInput, refusal.message);
        error.0.cause = Some(refusal.cause);
        error
    }
}

impl Error {
    pub(crate) fn new(reason: Reason, message: impl Into<String>) -> Error {
        Error(Box::new(Details {
            reason,
            message: message.into(),
            status: None,
            error_code: None,
            trace_id: None,
            attempts: Vec::new(),
            idempotency_key: None,
            cause: None,
        }))
    }

    /// Returns why the call ended with its fallback.
    pub fn reason(&self) -> Reason {
        self.0.reason
    }

    /// Returns the HTTP status of the answer the call ended on, when the reason is
    /// [`Reason::Response`].
    pub fn status(&self) -> Option<u16> {
        self.0.status
    }

    /// Returns LexQ's `errorCode` in the answer the call ended on.
    pub fn error_code(&self) -> Option<&str> {
        self.0.error_code.as_deref()
    }

    /// Returns the trace ID of the record that LexQ keeps of a failed execution in its execution
    /// history, when the answer the call ended on carries one. Store it as you would the trace ID
    /// of a [`Decision`](crate::Decision).
    pub fn trace_id(&self) -> Option<&str> {
        self.0.trace_id.as_deref()
    }

    /// Returns every attempt in order. There is none when the call made no attempt.
    pub fn attempts(&self) -> &[Attempt] {
        &self.0.attempts
    }

    /// Returns the idempotency key the call used, or `None` when the client refused the key the
    /// caller gave.
    pub fn idempotency_key(&self) -> Option<&str> {
        self.0.idempotency_key.as_deref()
    }
}

/// Writes the message of the error. It can include the message LexQ sent.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.message)
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Error")
            .field("reason", &self.0.reason)
            .field("message", &self.0.message)
            .field("status", &self.0.status)
            .field("error_code", &self.0.error_code)
            .field("trace_id", &self.0.trace_id)
            .field("attempts", &self.0.attempts)
            .field("idempotency_key", &self.0.idempotency_key)
            .finish()
    }
}

/// The source is what stopped the request when the reason is [`Reason::InvalidInput`]. Any other
/// error has none.
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.cause.as_ref().map(Cause::as_error)
    }
}

/// The error of an argument or option that is out of range.
///
/// It means a bug in the calling code, so the call sends nothing and the fallback does not run.
#[derive(Clone, Debug)]
pub struct ArgumentError(&'static str);

impl ArgumentError {
    pub(crate) const fn new(message: &'static str) -> ArgumentError {
        ArgumentError(message)
    }
}

impl fmt::Display for ArgumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for ArgumentError {}
