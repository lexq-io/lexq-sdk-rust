//! The tests that look inside the client.
//!
//! Most of them call a stand-in for LexQ through a pipe in memory, on a clock that moves only while
//! every task waits. A test of the 15-second deadline measures exactly 15 seconds and takes none.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{DuplexStream, duplex};

use crate::network::{Connect, Connecting, Stream};
use crate::{Client, ClientBuilder, Error, Execute, ExecuteResult, Object};

mod answers;
mod base_urls;
mod breaker;
mod calls;
mod connections;
mod contract;
mod decimals;
mod jsons;
mod network;
mod requests;
mod retry_after;
mod spec;
#[path = "../support/mod.rs"]
mod support;
mod texts;
mod values;

use support::{API_KEY, Fake, Reply};

const fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

const fn seconds(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

/// The start of the year 2000, which every client of these tests takes for the current time.
fn now() -> SystemTime {
    UNIX_EPOCH + seconds(946_684_800)
}

/// Opens each connection as a pipe in memory, and gives its other end to the function.
struct Pipes<F>(F);

/// How many bytes a pipe holds in each direction.
const PIPE: usize = 64 * 1024;

impl Stream for DuplexStream {
    /// A pipe wakes the task that reads it, so nothing goes unnoticed.
    fn is_quiet(&self) -> bool {
        true
    }
}

impl<F: Fn(DuplexStream) + Send + Sync> Connect for Pipes<F> {
    fn connect(&self) -> Connecting<'_> {
        let (client, server) = duplex(PIPE);
        self.0(server);
        Box::pin(async { Ok(Box::new(client) as Box<dyn Stream>) })
    }
}

/// Returns a client of a stand-in for LexQ that gives these replies.
fn connect(replies: Vec<Reply>) -> (Client, Arc<Fake>) {
    connect_with(replies, |options| options)
}

fn connect_with(
    replies: Vec<Reply>,
    set: impl FnOnce(ClientBuilder) -> ClientBuilder,
) -> (Client, Arc<Fake>) {
    let fake = Fake::new(replies);
    let lexq = fake.clone();
    let network = Pipes(move |stream| _ = tokio::spawn(lexq.clone().serve(stream)));
    (client_on(network, set), fake)
}

fn client_on(
    network: impl Connect + 'static,
    set: impl FnOnce(ClientBuilder) -> ClientBuilder,
) -> Client {
    let options = set(Client::builder(API_KEY).base_url("http://localhost"));
    options.build_on(|_| Ok(Box::new(network)), now).expect("the options are in range")
}

/// A call without facts, whose fallback returns "fallback".
type Call = Execute<fn(&Error) -> &'static str>;

type SetCall = fn(Call) -> Call;

fn call(client: &Client) -> Call {
    client.execute("g", Object::new(), fallback as fn(&Error) -> &'static str)
}

async fn execute(client: &Client) -> ExecuteResult<&'static str> {
    call(client).await.expect("the arguments are in range")
}

fn fallback(_: &Error) -> &'static str {
    "fallback"
}

/// Returns the error of a call that ended with its fallback.
fn error<T>(result: ExecuteResult<T>) -> Error {
    match result {
        ExecuteResult::Fallback { error, .. } => error,
        ExecuteResult::Decision(decision) => panic!("the call got {decision:?}"),
    }
}

/// Describes how a call ended: with a decision, or with its reason, status, code, and attempts.
fn ended<T>(result: &ExecuteResult<T>) -> String {
    let ExecuteResult::Fallback { error, .. } = result else {
        return "decision".to_owned();
    };
    let mut text = error.reason().to_string();
    if let Some(status) = error.status() {
        text += &format!(" {status}");
    }
    if let Some(code) = error.error_code() {
        text += &format!(" {code}");
    }
    format!("{text} after {} attempts", error.attempts().len())
}
