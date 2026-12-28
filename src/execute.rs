//! One call: its options, its attempts, and its end.

use std::fmt;
use std::future::{Future, IntoFuture};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use hyper::header::HeaderValue;
use tokio::time::{Instant, sleep};

use crate::client::Shared;
use crate::contract::MAX_ATTEMPTS;
use crate::error::{ArgumentError, Attempt, Error, Outcome, Reason};
use crate::json::{self, Cause, Refusal, Rule};
use crate::random;
use crate::result::{Decision, ExecuteResult};
use crate::retry::{self, ACTION_FAILED};
use crate::transport::{Failure, Request};
use crate::value::Object;

/// The options that a client has and a call can change for itself.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) deadline: Duration,
    pub(crate) retries: bool,
}

/// The longest deadline. The limit only keeps the clock's arithmetic in range.
const LONGEST_DEADLINE: Duration = Duration::from_nanos(i64::MAX as u64);

impl Limits {
    pub(crate) fn check(&self) -> Result<(), ArgumentError> {
        if self.deadline.is_zero() {
            return Err(ArgumentError::new("the deadline must be more than 0"));
        }
        if self.deadline > LONGEST_DEADLINE {
            return Err(ArgumentError::new("the deadline is longer than 292 years"));
        }
        Ok(())
    }
}

/// A call that has not started. Set its options, then `.await` it.
///
/// [`Client::execute`](crate::Client::execute) returns one and says what the call does.
#[must_use = "a call sends nothing until it is awaited"]
pub struct Execute<F> {
    pub(crate) client: Arc<Shared>,
    pub(crate) group_id: String,
    pub(crate) facts: Object,
    pub(crate) contexts: Option<Object>,
    pub(crate) idempotency_key: Option<String>,
    pub(crate) limits: Limits,
    pub(crate) fallback: F,
}

impl<F> Execute<F> {
    /// Sends contexts with the facts. LexQ stores the whole object with the execution, so keep
    /// personal data out of it.
    ///
    /// A/B routing reads `trafficKey` from here: make it a surrogate key or a keyed hash, never an
    /// email address or a phone number. Send it as a string: LexQ routes a JSON number by the way it
    /// is written, so `109` and `109.0` can get different versions. In the facts, LexQ ignores
    /// `trafficKey`.
    pub fn contexts(mut self, contexts: impl Into<Object>) -> Execute<F> {
        self.contexts = Some(contexts.into());
        self
    }

    /// Sets the key that every attempt of the call sends. Without it, the client makes one for the
    /// call.
    ///
    /// A key is one or more printable ASCII characters with no space at either end, and LexQ takes
    /// up to 255 of them. LexQ stores the key with the execution, so keep personal data out of it,
    /// and hash an ID that is longer or not ASCII.
    pub fn idempotency_key(mut self, key: impl Into<String>) -> Execute<F> {
        self.idempotency_key = Some(key.into());
        self
    }

    /// Sets how long this call can take from when it is awaited, in place of the client's deadline.
    pub fn deadline(mut self, deadline: Duration) -> Execute<F> {
        self.limits.deadline = deadline;
        self
    }

    /// Turns retries on or off for this call.
    pub fn retries(mut self, retries: bool) -> Execute<F> {
        self.limits.retries = retries;
        self
    }
}

impl<F> fmt::Debug for Execute<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Execute").finish_non_exhaustive()
    }
}

impl<T, F: FnOnce(&Error) -> T> IntoFuture for Execute<F> {
    type Output = Result<ExecuteResult<T>, ArgumentError>;
    type IntoFuture = Execution<F>;

    fn into_future(self) -> Execution<F> {
        let call = Call { client: self.client, limits: self.limits, end: Instant::now() };
        Execution {
            call: Box::pin(call.run(
                self.group_id,
                self.facts,
                self.contexts,
                self.idempotency_key,
            )),
            fallback: Some(self.fallback),
        }
    }
}

/// The future of a call. It is [`Send`] when the fallback is, and does not borrow the client.
#[must_use = "a call sends nothing until it is awaited"]
pub struct Execution<F> {
    call: Pin<Box<dyn Future<Output = Result<Ended, ArgumentError>> + Send>>,
    fallback: Option<F>,
}

/// How a call ended, before the fallback has run.
type Ended = Result<Decision, Error>;

impl<F> Unpin for Execution<F> {}

impl<T, F: FnOnce(&Error) -> T> Future for Execution<F> {
    type Output = Result<ExecuteResult<T>, ArgumentError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Poll::Ready(Ok(match ready!(self.call.as_mut().poll(cx))? {
            Ok(decision) => ExecuteResult::Decision(decision),
            Err(error) => {
                // The call is over, and polling it once more would have panicked.
                let fallback = self.fallback.take().expect("a call ends once");
                ExecuteResult::Fallback { value: fallback(&error), error }
            }
        }))
    }
}

impl<F> fmt::Debug for Execution<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Execution").finish_non_exhaustive()
    }
}

/// A call that is under way.
struct Call {
    client: Arc<Shared>,
    limits: Limits,
    /// When the deadline is over.
    end: Instant,
}

impl Call {
    async fn run(
        mut self,
        group_id: String,
        facts: Object,
        contexts: Option<Object>,
        idempotency_key: Option<String>,
    ) -> Result<Ended, ArgumentError> {
        let target = self.client.base.group(&group_id)?;
        self.limits.check()?;
        // This is the first time that the call is polled, so the time before it does not count.
        self.end = Instant::now() + self.limits.deadline;

        let key = idempotency_key.unwrap_or_else(random::uuid);
        let header = match check_key(&key) {
            Ok(header) => header,
            // The error leaves the key out, because such a key can hold a line break.
            Err(refusal) => return Ok(Err(refusal.into())),
        };
        let mut attempts = Vec::new();
        let ended = match json::write_body(&facts, contexts.as_ref()) {
            Err(refusal) => Err(refusal.into()),
            Ok(body) => {
                drop((facts, contexts));
                let request = Request { target, idempotency_key: header, body: body.into() };
                self.pass_breaker(&request, &mut attempts).await
            }
        };
        Ok(ended.map_err(|mut error| {
            error.0.attempts = attempts;
            error.0.idempotency_key = Some(key);
            error
        }))
    }

    /// Makes the attempts unless the circuit breaker is open, and tells the breaker how they ended.
    async fn pass_breaker(&self, request: &Request, made: &mut Vec<Attempt>) -> Ended {
        let Some(breaker) = &self.client.breaker else {
            return self.attempt(request, made).await;
        };
        let ticket = breaker.enter(self.end).ok_or_else(|| {
            Error::new(
                Reason::BreakerOpen,
                "the circuit breaker is open, so the call did not reach LexQ",
            )
        })?;
        let ended = self.attempt(request, made).await;
        match &ended {
            // Nothing was sent. Dropping the ticket leaves the count alone.
            Err(_) if made.is_empty() => {}
            Err(failed) if counts(failed) => ticket.failed(),
            _ => ticket.answered(),
        }
        ended
    }

    /// Sends the request until it gets a decision, gets an answer that is not worth another
    /// attempt, or runs out of time or attempts.
    async fn attempt(&self, request: &Request, made: &mut Vec<Attempt>) -> Ended {
        let mut resent = false;
        let mut fresh = false;
        loop {
            let started = Instant::now();
            let left = self.end.saturating_duration_since(started);
            if left.is_zero() {
                return Err(self.out_of_time());
            }
            let timeout =
                if self.limits.retries { left.min(self.client.attempt_timeout) } else { left };
            let sent = self.client.transport.send(request, fresh, started + timeout).await;
            let connected = sent.as_ref().map_or_else(|failure| failure.connected, |_| true);
            let mut retry_after = None;
            let (outcome, failed) = match sent {
                Ok(mut answer) => {
                    retry_after = answer.retry_after.take();
                    match answer.read() {
                        Ok(decision) => return Ok(decision),
                        Err(failed) => (Outcome::Response, failed),
                    }
                }
                Err(Failure { broken: Some(name), .. }) => {
                    let message = format!("could not reach LexQ: {name}");
                    (Outcome::Connection, Error::new(Reason::Connection, message))
                }
                Err(_) if timeout == left => (Outcome::Timeout, self.out_of_time()),
                Err(_) => {
                    let message = format!(
                        "LexQ did not answer within the {} ms attempt timeout",
                        milliseconds(timeout)
                    );
                    (Outcome::Timeout, Error::new(Reason::Timeout, message))
                }
            };
            let attempt = Attempt {
                outcome,
                status: failed.0.status,
                error_code: failed.0.error_code.clone(),
                duration: started.elapsed(),
            };
            made.push(attempt.clone());
            if failed.0.reason == Reason::Deadline
                || !self.limits.retries
                || made.len() == MAX_ATTEMPTS
            {
                return Err(failed);
            }
            let wait = retry::retry_wait(
                &attempt,
                made.len(),
                resent,
                retry_after.as_deref(),
                (self.client.now)(),
            );
            match wait {
                Some(wait) if wait < self.end.saturating_duration_since(Instant::now()) => {
                    sleep(wait).await
                }
                _ => return Err(failed),
            }
            if retry::may_have_run(&attempt) {
                resent = true;
                // From here on, another lost connection ends the call. An unused connection may
                // already be lost too, because of what broke this one or caused the 502 or 504, so
                // each later attempt opens its own. When no connection opened here, an unused one
                // is the better choice.
                fresh = connected;
            }
        }
    }

    fn out_of_time(&self) -> Error {
        let deadline = milliseconds(self.limits.deadline);
        Error::new(
            Reason::Deadline,
            format!("LexQ did not answer within the {deadline} ms deadline"),
        )
    }
}

/// Reports whether a call that made attempts and ended with this error adds one to the breaker's
/// count. A P-003 does not: LexQ answered, and an action of one rule failed.
fn counts(failed: &Error) -> bool {
    match failed.status() {
        Some(status) => (500..600).contains(&status) && failed.error_code() != Some(ACTION_FAILED),
        None => true,
    }
}

/// Returns the header value of an idempotency key, or the refusal of one that a header would not
/// carry unchanged.
fn check_key(key: &str) -> Result<HeaderValue, Refusal> {
    let refuse = |message: &str| Refusal {
        message: message.to_owned(),
        cause: Cause::Rule(Rule(
            "an idempotency key is printable ASCII with no space at either end",
        )),
    };
    if key.is_empty() {
        return Err(refuse("the idempotency key is empty"));
    }
    let printable = key.bytes().all(|byte| matches!(byte, b' '..=b'~'));
    HeaderValue::from_str(key)
        .ok()
        .filter(|_| printable && key.trim_matches(' ') == key)
        .ok_or_else(|| {
            refuse(
                "the idempotency key must be printable ASCII with no space at either end, \
             so a header carries it unchanged. Hash an ID that is not ASCII first",
            )
        })
}

/// Returns the duration in milliseconds, rounded to the nearest.
fn milliseconds(duration: Duration) -> u128 {
    (duration.as_nanos() + 500_000) / 1_000_000
}
