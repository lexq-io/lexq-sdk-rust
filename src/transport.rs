//! Makes the attempts of a client, and keeps connections open between calls.

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use hyper::body::Bytes;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Uri};
use tokio::runtime::{self, Handle};
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep_until, timeout_at};

use crate::answer::Answer;
use crate::connection::{Connection, Whole, lock};
use crate::network::{Connect, Name};

const USER_AGENT: &str = concat!("lexq-sdk-rust/", env!("CARGO_PKG_VERSION"));
const JSON: HeaderValue = HeaderValue::from_static("application/json");
const API_KEY: HeaderName = HeaderName::from_static("x-api-key");
const IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");

/// The most connections that a client keeps open between calls, and how long each can go unused.
pub(crate) const MOST_UNUSED: usize = 64;
pub(crate) const LONGEST_UNUSED: Duration = Duration::from_secs(30);

/// Makes the attempts of a client.
///
/// It speaks HTTP/1.1, so a connection serves one attempt at a time. Over HTTP/2 all attempts would
/// share one, and once a network device dropped that connection, every call would wait on it.
pub(crate) struct Transport {
    network: Box<dyn Connect>,
    /// The headers that every request has.
    pub(crate) headers: HeaderMap,
    unused: Arc<Mutex<Unused>>,
}

/// What every attempt of a call sends.
pub(crate) struct Request {
    pub(crate) target: Uri,
    pub(crate) idempotency_key: HeaderValue,
    pub(crate) body: Bytes,
}

/// Why an attempt got no whole answer.
pub(crate) struct Failure {
    /// What broke the exchange, or `None` when the time ran out.
    pub(crate) broken: Option<Name>,
    /// Whether the attempt had an open connection.
    pub(crate) connected: bool,
}

/// What an attempt knows of its connection.
#[derive(Default)]
struct Used {
    /// Whether it is open.
    open: bool,
    /// Whether an earlier attempt opened it.
    kept: bool,
}

/// The connections that no attempt uses.
#[derive(Default)]
struct Unused {
    /// In the order in which attempts gave them back.
    connections: Vec<Kept>,
    /// The tasks that close connections in time, one for each runtime that has any.
    closers: Vec<(runtime::Id, AbortHandle)>,
}

impl Drop for Unused {
    fn drop(&mut self) {
        self.closers.iter().for_each(|(_, closer)| closer.abort());
    }
}

struct Kept {
    connection: Connection,
    /// When an attempt gave it back, having read a whole answer from it.
    since: Instant,
    /// The runtime that watches the socket. An attempt on another one would hear from it only while
    /// this one runs.
    runtime: runtime::Id,
}

impl Transport {
    pub(crate) fn new(
        network: Box<dyn Connect>,
        host: HeaderValue,
        api_key: HeaderValue,
    ) -> Transport {
        let headers = [
            (header::HOST, host),
            (header::USER_AGENT, HeaderValue::from_static(USER_AGENT)),
            (header::ACCEPT, JSON),
            (header::CONTENT_TYPE, JSON),
            (API_KEY, api_key),
        ];
        Transport { network, headers: headers.into_iter().collect(), unused: Arc::default() }
    }

    /// Makes one attempt, which ends at `end` at the latest, and reads the whole answer. A `fresh`
    /// attempt opens a connection of its own.
    pub(crate) async fn send(
        &self,
        request: &Request,
        fresh: bool,
        end: Instant,
    ) -> Result<Answer, Failure> {
        let began = Instant::now();
        let mut used = Used::default();
        let broken = match timeout_at(end, self.exchange(request, fresh, &mut used)).await {
            Ok(Ok(answer)) => return Ok(answer),
            Ok(Err(name)) => Some(name),
            Err(_) => None,
        };
        // A canceled call never gets here: a cancellation says nothing about the connections.
        if used.kept {
            // What broke this connection, such as a network device that dropped it, may have broken
            // the unused ones too, and later calls would take them. Those that have brought an
            // answer since this attempt began most likely work.
            let mut unused = lock(&self.unused);
            let stale = unused.connections.partition_point(|other| other.since < began);
            let stale: Vec<Kept> = unused.connections.drain(..stale).collect();
            drop(unused);
            drop(stale);
        }
        Err(Failure { broken, connected: used.open })
    }

    /// Sends a request and reads the answer.
    async fn exchange(
        &self,
        request: &Request,
        fresh: bool,
        used: &mut Used,
    ) -> Result<Answer, Name> {
        let unused = if fresh { None } else { self.take_unused().await };
        used.kept = unused.is_some();
        let mut connection = match unused {
            Some(connection) => connection,
            None => Connection::open(self.network.connect().await?).await?,
        };
        used.open = true;
        let mut message = hyper::Request::new(Whole(Some(request.body.clone())));
        *message.method_mut() = Method::POST;
        *message.uri_mut() = request.target.clone();
        *message.headers_mut() = self.headers.clone();
        message.headers_mut().insert(IDEMPOTENCY_KEY, request.idempotency_key.clone());

        let answer = connection.exchange(message).await?;
        if answer.body.is_some() && connection.settle().await {
            self.keep(connection);
        }
        Ok(answer)
    }

    #[cfg(test)]
    pub(crate) fn count_unused(&self) -> usize {
        lock(&self.unused).connections.len()
    }

    /// Takes the unused connection that was used last, among those that still work.
    async fn take_unused(&self) -> Option<Connection> {
        let runtime = Handle::current().id();
        loop {
            let mut connection = {
                let connections = &mut lock(&self.unused).connections;
                let fits =
                    |kept: &Kept| kept.runtime == runtime && kept.since.elapsed() < LONGEST_UNUSED;
                let newest = connections.iter().rposition(fits)?;
                connections.remove(newest).connection
            };
            if connection.settle().await && connection.is_quiet() {
                return Some(connection);
            }
        }
    }

    fn keep(&self, connection: Connection) {
        let runtime = Handle::current().id();
        let mut unused = lock(&self.unused);
        let since = Instant::now();
        unused.connections.push(Kept { connection, since, runtime });
        let surplus =
            (unused.connections.len() > MOST_UNUSED).then(|| unused.connections.remove(0));
        // The closer of a runtime that has shut down is finished.
        unused.closers.retain(|(_, closer)| !closer.is_finished());
        if unused.closers.iter().all(|(id, _)| *id != runtime) {
            let closer = close_in_time(Arc::downgrade(&self.unused), runtime, since);
            unused.closers.push((runtime, tokio::spawn(closer).abort_handle()));
        }
        drop(unused);
        drop(surplus);
    }
}

/// Closes each connection that goes unused for too long, and ends once the runtime has none left.
/// `since` is when an attempt gave back the first one.
async fn close_in_time(unused: Weak<Mutex<Unused>>, runtime: runtime::Id, mut since: Instant) {
    loop {
        sleep_until(since + LONGEST_UNUSED).await;
        let Some(unused) = unused.upgrade() else {
            return;
        };
        let mut unused = lock(&unused);
        let old = unused.connections.partition_point(|kept| kept.since.elapsed() >= LONGEST_UNUSED);
        let old: Vec<Kept> = unused.connections.drain(..old).collect();
        let oldest =
            unused.connections.iter().find(|kept| kept.runtime == runtime).map(|kept| kept.since);
        if oldest.is_none() {
            unused.closers.retain(|(id, _)| *id != runtime);
        }
        drop(unused);
        drop(old);
        match oldest {
            Some(oldest) => since = oldest,
            None => return,
        }
    }
}
