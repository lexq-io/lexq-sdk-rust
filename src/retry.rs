//! Decides whether a failed attempt is sent again, and after how long.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::contract::{BACKOFF, KEY_IN_USE_WAIT, RATE_LIMIT_WAIT};
use crate::error::{Attempt, Outcome};
use crate::http_date::read_http_date;
use crate::random;

// The error codes that the retry table of the specification names. The client branches on these and
// no others, and a code wins over the status it came with.
pub(crate) const KEY_IN_USE: &str = "I-002";
pub(crate) const KEY_SPENT: &str = "I-001";
pub(crate) const QUOTA_EXCEEDED: &str = "B-008";
pub(crate) const ACTION_FAILED: &str = "P-003";

/// The bounds of a random wait. Being random, the wait keeps clients that failed at the same moment
/// from trying again at the same moment.
pub(crate) struct WaitRange {
    pub(crate) shortest: Duration,
    pub(crate) longest: Duration,
}

impl WaitRange {
    pub(crate) const fn from_millis(shortest: u64, longest: u64) -> WaitRange {
        WaitRange {
            shortest: Duration::from_millis(shortest),
            longest: Duration::from_millis(longest),
        }
    }

    /// Returns a whole number of milliseconds, because Tokio rounds any other wait up to one.
    pub(crate) fn draw(&self) -> Duration {
        let span = (self.longest - self.shortest).as_millis() as u64 + 1;
        self.shortest + Duration::from_millis(u64::from_le_bytes(random::bytes()) % span)
    }
}

/// Reports whether LexQ may have run the decision of a failed attempt: the attempt timed out, its
/// connection failed, or it got a 502 or 504 whose code the retry table does not name. A call
/// sends such an attempt again only once.
pub(crate) fn may_have_run(failed: &Attempt) -> bool {
    match (failed.outcome, failed.error_code.as_deref()) {
        (Outcome::Timeout | Outcome::Connection, _) => true,
        (_, Some(KEY_IN_USE | KEY_SPENT | QUOTA_EXCEEDED | ACTION_FAILED)) => false,
        _ => matches!(failed.status, Some(502 | 504)),
    }
}

/// Returns how long to wait before the next attempt, or `None` when the failed attempt is not sent
/// again. `attempts` counts the attempts so far, `resent` says whether the call has already used
/// its one retry of an attempt that LexQ may have run, and `retry_after` is the header of the
/// answer.
pub(crate) fn retry_wait(
    failed: &Attempt,
    attempts: usize,
    resent: bool,
    retry_after: Option<&str>,
    now: SystemTime,
) -> Option<Duration> {
    if may_have_run(failed) {
        return (!resent).then(|| BACKOFF[attempts - 1].draw());
    }
    match (failed.error_code.as_deref(), failed.status) {
        (Some(KEY_IN_USE), _) => Some(KEY_IN_USE_WAIT.draw()),
        (Some(KEY_SPENT | QUOTA_EXCEEDED | ACTION_FAILED), _) => None,
        (_, Some(503)) => Some(BACKOFF[attempts - 1].draw()),
        (_, Some(429)) => {
            let asked = retry_after.and_then(|value| read_retry_after(value, now));
            Some(asked.unwrap_or_else(|| RATE_LIMIT_WAIT.draw()))
        }
        _ => None,
    }
}

/// Returns the wait that a `Retry-After` value asks for, or `None` when the value is neither a
/// whole number of seconds nor an HTTP date. A date in the past asks for no wait.
pub(crate) fn read_retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim_matches([' ', '\t']);
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        // A number that a u64 does not hold is longer than any deadline.
        return Some(Duration::from_secs(value.parse().unwrap_or(u64::MAX)));
    }
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let date = read_http_date(value, now.as_secs())?;
    let date = Duration::from_secs(u64::try_from(date).unwrap_or(0));
    Some(date.saturating_sub(now))
}
