//! The client and its options.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use hyper::header::HeaderValue;

use crate::base_url::BaseUrl;
use crate::breaker::Breaker;
use crate::contract::{ATTEMPT_TIMEOUT, BASE_URL, BREAKER_COOLDOWN, BREAKER_THRESHOLD, DEADLINE};
use crate::error::{ArgumentError, Error};
use crate::execute::{Execute, Limits};
use crate::network::{Connect, Network, system_roots};
use crate::transport::Transport;
use crate::value::Object;

/// Calls the LexQ execution API.
///
/// A service creates one client and shares it. A clone is cheap and shares the circuit breaker and
/// the connections of the client it was made from, and a client is safe to use from many tasks and
/// threads at once.
#[derive(Clone)]
pub struct Client(pub(crate) Arc<Shared>);

/// What the calls of a client share.
pub(crate) struct Shared {
    pub(crate) base: BaseUrl,
    pub(crate) transport: Transport,
    /// `None` when the breaker is off.
    pub(crate) breaker: Option<Breaker>,
    pub(crate) attempt_timeout: Duration,
    /// Tells the date, for a `Retry-After` that names one. The tests have a clock of their own.
    pub(crate) now: fn() -> SystemTime,
    limits: Limits,
}

impl Client {
    /// Returns a client with the default options.
    ///
    /// Keep the API key on the server. This crate does not compile for a web page or a mobile app,
    /// where the key would reach every user. It cannot tell a desktop app from a server, so keep it
    /// out of desktop apps too.
    ///
    /// This reads the root certificates that the operating system trusts. The client does not read
    /// them again.
    ///
    /// # Errors
    ///
    /// The key is empty, or holds a space or a character outside printable ASCII.
    pub fn new(api_key: impl AsRef<str>) -> Result<Client, ArgumentError> {
        Client::builder(api_key).build()
    }

    /// Returns a builder that sets options before it makes a client.
    pub fn builder(api_key: impl AsRef<str>) -> ClientBuilder {
        let api_key = api_key.as_ref();
        let fits = !api_key.is_empty() && api_key.bytes().all(|byte| byte.is_ascii_graphic());
        let mut api_key = HeaderValue::from_str(api_key).ok().filter(|_| fits);
        if let Some(api_key) = &mut api_key {
            // Its Debug output then leaves the value out.
            api_key.set_sensitive(true);
        }
        ClientBuilder {
            api_key,
            base_url: BASE_URL.to_owned(),
            limits: Limits { deadline: DEADLINE, retries: true },
            attempt_timeout: ATTEMPT_TIMEOUT,
            breaker: true,
            breaker_threshold: BREAKER_THRESHOLD,
            breaker_cooldown: BREAKER_COOLDOWN,
        }
    }

    /// Sends the facts to a policy group. Awaiting the call gives LexQ's decision, or the value of
    /// the fallback when the call fails.
    ///
    /// The fallback receives the [`Error`] that ended the call and returns the caller's own value.
    /// It runs for every failure, in the task that awaits the call and outside the deadline. A
    /// panic in it goes on to that task. A fallback that can fail returns a [`Result`], and one
    /// that has to await something returns a marker, for the code after the call to act on.
    ///
    /// Every attempt of a call sends the same `Idempotency-Key` and the same bytes. Dropping the
    /// call before it ends cancels it: it closes the connection of the attempt in flight, and the
    /// fallback does not run.
    ///
    /// LexQ may still finish and bill a decision whose request went out before the call was
    /// canceled or ran out of time. If that decision succeeded, repeating the call with the same
    /// key within 24 hours returns it, unless a fault on LexQ's side keeps LexQ from finding it.
    /// The error of a call that ran out of time has the key. A canceled call reports none, so give
    /// a call that you may cancel a key of your own with [`Execute::idempotency_key`].
    ///
    /// # Errors
    ///
    /// The group ID or an option is out of range. The call then sends nothing, and the fallback
    /// does not run, because it is a bug in the calling code.
    ///
    /// # Panics
    ///
    /// The call is awaited outside of a Tokio runtime, in one without its I/O and time drivers, or
    /// in one that shuts down while another thread waits for the call in `Handle::block_on`.
    ///
    /// # Examples
    ///
    /// A call without a fallback does not compile:
    ///
    /// ```compile_fail,E0061
    /// # async fn call(client: lexq::Client) {
    /// _ = client.execute("group", lexq::facts! {}).await;
    /// # }
    /// ```
    ///
    /// With one, it does:
    ///
    /// ```
    /// # async fn call(client: lexq::Client) {
    /// _ = client.execute("group", lexq::facts! {}, |_| "allow").await;
    /// # }
    /// ```
    pub fn execute<T, F>(&self, group_id: &str, facts: impl Into<Object>, fallback: F) -> Execute<F>
    where
        F: FnOnce(&Error) -> T,
    {
        Execute {
            client: self.0.clone(),
            group_id: group_id.to_owned(),
            facts: facts.into(),
            contexts: None,
            idempotency_key: None,
            limits: self.0.limits,
            fallback,
        }
    }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

/// Sets the options of a [`Client`]. [`Client::builder`] returns one.
#[derive(Clone)]
#[must_use = "a builder makes a client only when build is called"]
pub struct ClientBuilder {
    /// `None` when the key is empty, or holds a space or a character outside printable ASCII.
    api_key: Option<HeaderValue>,
    base_url: String,
    limits: Limits,
    attempt_timeout: Duration,
    breaker: bool,
    breaker_threshold: u32,
    breaker_cooldown: Duration,
}

impl ClientBuilder {
    /// Sets the URL that calls go to, `https://api.lexq.io` by default. A path in it stays in front
    /// of the path of the API. Plain `http` is accepted only for `localhost`, `127.0.0.1`, and
    /// `[::1]`.
    pub fn base_url(mut self, base_url: impl Into<String>) -> ClientBuilder {
        self.base_url = base_url.into();
        self
    }

    /// Sets how long a call can take, 15 seconds by default. The deadline covers every attempt and
    /// every wait between attempts, but not the fallback. It must be more than 0 and at most
    /// [`i64::MAX`] nanoseconds, about 292 years.
    pub fn deadline(mut self, deadline: Duration) -> ClientBuilder {
        self.limits.deadline = deadline;
        self
    }

    /// Sets how long one attempt can take while retries are on, 10 seconds by default. It is cut to
    /// the time left before the deadline.
    pub fn attempt_timeout(mut self, timeout: Duration) -> ClientBuilder {
        self.attempt_timeout = timeout;
        self
    }

    /// Turns retries on or off. They are on by default. With retries off, a call makes one attempt,
    /// which has the whole deadline.
    pub fn retries(mut self, retries: bool) -> ClientBuilder {
        self.limits.retries = retries;
        self
    }

    /// Turns the circuit breaker on or off. It is on by default.
    pub fn breaker(mut self, breaker: bool) -> ClientBuilder {
        self.breaker = breaker;
        self
    }

    /// Sets how many counted calls in a row open the circuit breaker, 5 by default.
    pub fn breaker_threshold(mut self, threshold: u32) -> ClientBuilder {
        self.breaker_threshold = threshold;
        self
    }

    /// Sets how long the circuit breaker stays open before it lets a trial call through, 10 seconds
    /// by default.
    pub fn breaker_cooldown(mut self, cooldown: Duration) -> ClientBuilder {
        self.breaker_cooldown = cooldown;
        self
    }

    /// Returns a client with these options. For an `https` base URL, it reads the root certificates
    /// that the operating system trusts.
    ///
    /// # Errors
    ///
    /// The API key or an option is out of range.
    pub fn build(self) -> Result<Client, ArgumentError> {
        self.build_on(|base| Ok(Box::new(Network::new(base, system_roots)?)), SystemTime::now)
    }

    /// Returns a client that connects through the given network and tells the date by `now`.
    pub(crate) fn build_on(
        self,
        network: impl FnOnce(&BaseUrl) -> Result<Box<dyn Connect>, ArgumentError>,
        now: fn() -> SystemTime,
    ) -> Result<Client, ArgumentError> {
        let api_key = self.api_key.ok_or(ArgumentError::new(
            "the API key must be a LexQ API key: printable ASCII with no spaces",
        ))?;
        self.limits.check()?;
        if self.attempt_timeout.is_zero() {
            return Err(ArgumentError::new("the attempt timeout must be more than 0"));
        }
        if self.breaker_threshold == 0 {
            return Err(ArgumentError::new("the breaker threshold must be at least 1"));
        }
        if self.breaker_cooldown.is_zero() {
            return Err(ArgumentError::new("the breaker cool-down must be more than 0"));
        }
        let base = BaseUrl::read(&self.base_url)?;
        let network = network(&base)?;
        Ok(Client(Arc::new(Shared {
            transport: Transport::new(network, base.authority.clone(), api_key),
            base,
            breaker: self
                .breaker
                .then(|| Breaker::new(self.breaker_threshold, self.breaker_cooldown)),
            attempt_timeout: self.attempt_timeout,
            now,
            limits: self.limits,
        })))
    }
}

impl fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientBuilder").finish_non_exhaustive()
    }
}
