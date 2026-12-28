// Generated from spec/values.json by tests/unit/contract.rs, which says how. Do not edit.

//! The values of the LexQ SDK specification that the client uses.

use std::time::Duration;

use crate::retry::WaitRange;

/// How many levels of objects and lists a request body may nest, counting the body's outermost
/// braces. LexQ refuses a deeper one.
pub(crate) const MAX_REQUEST_NESTING_DEPTH: usize = 32;

/// Where calls go unless the client is given another base URL.
pub(crate) const BASE_URL: &str = "https://api.lexq.io";

/// The deadline for a call. It covers every attempt and every wait between attempts.
pub(crate) const DEADLINE: Duration = Duration::from_millis(15000);

/// The timeout for one attempt while retries are on.
pub(crate) const ATTEMPT_TIMEOUT: Duration = Duration::from_millis(10000);

/// The most attempts a call makes, counting the first.
pub(crate) const MAX_ATTEMPTS: usize = 4;

/// The wait before the next attempt: the first range after the first failed attempt, the second
/// after the second, and so on.
pub(crate) const BACKOFF: [WaitRange; 3] = [
    WaitRange::from_millis(50, 100),
    WaitRange::from_millis(100, 200),
    WaitRange::from_millis(200, 400),
];

/// The wait after a 429 that has no Retry-After.
pub(crate) const RATE_LIMIT_WAIT: WaitRange = WaitRange::from_millis(1000, 1500);

/// The wait after I-002.
pub(crate) const KEY_IN_USE_WAIT: WaitRange = WaitRange::from_millis(1000, 1500);

/// How many counted calls in a row open the breaker.
pub(crate) const BREAKER_THRESHOLD: u32 = 5;

/// How long the breaker stays open before it lets a trial call through.
pub(crate) const BREAKER_COOLDOWN: Duration = Duration::from_millis(10000);

/// The largest response body the client reads, in bytes.
pub(crate) const MAX_RESPONSE_BYTES: usize = 16777216;

/// How many levels of objects and lists a response body may nest, counting the body's outermost
/// braces.
pub(crate) const MAX_RESPONSE_NESTING_DEPTH: usize = 64;

/// The longest number a response body may hold, in characters as the body writes it.
pub(crate) const MAX_RESPONSE_NUMBER_LENGTH: usize = 10000;

/// The longest part of LexQ's message that an error message keeps, in UTF-16 code units.
pub(crate) const MAX_MESSAGE_LENGTH: usize = 1000;

/// The longest key path that an error message keeps, in UTF-16 code units.
pub(crate) const MAX_KEY_PATH_LENGTH: usize = 300;

/// The longest errorCode that an error keeps, in characters.
pub(crate) const MAX_ERROR_CODE_LENGTH: usize = 32;

/// The longest trace ID of a failed execution that an error keeps, in characters.
pub(crate) const MAX_TRACE_ID_LENGTH: usize = 64;
