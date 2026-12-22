//! When a connection is used again, and when it is closed.

use std::future::{IntoFuture, pending, poll_fn};
use std::io::Write;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::task::coop::{consume_budget, has_budget_remaining};
use tokio::time::{sleep, timeout};
use tokio_rustls::rustls::version::TLS13;
use tokio_rustls::{TlsConnector, server};

use super::support::authority::{Authority, NOW};
use super::support::{
    A_DECISION, Fake, Reply, Then, bytes, decides, drops, fails, hangs, raw, read_request,
};
use super::{
    PIPE, Pipes, call, client_on, connect, connect_with, ended, execute, fallback, ms, seconds,
};
use crate::contract::MAX_RESPONSE_BYTES;
use crate::network::{Connect, Connecting, Records, Stream, trusting};
use crate::{Client, ExecuteResult, facts};

/// Fails the test unless this many requests came on this many connections, some of them still open.
#[track_caller]
fn assert_counts(fake: &Fake, requests: usize, connections: usize, open: usize) {
    let state = fake.state();
    let counts = (state.requests.len(), state.connections, state.open);
    assert_eq!(counts, (requests, connections, open), "requests, connections, open connections");
}

/// Makes calls at the same time, and fails the test unless each gets a decision.
async fn together(client: &Client, count: usize) {
    let calls: Vec<_> = (0..count).map(|_| tokio::spawn(call(client).into_future())).collect();
    for call in calls {
        assert_eq!(ended(&call.await.unwrap().unwrap()), "decision");
    }
    // Time for the other ends to notice what closed.
    sleep(ms(1)).await;
}

#[tokio::test(start_paused = true)]
async fn calls_one_after_another_share_a_connection() {
    let redirect = raw(302, "Location: /elsewhere\r\n", "");
    let (client, fake) =
        connect(vec![decides(), fails(400, "P-015"), redirect, fails(503, ""), decides()]);
    for _ in 0..4 {
        _ = execute(&client).await;
    }
    assert_counts(&fake, 5, 1, 1);
}

#[tokio::test(start_paused = true)]
async fn a_redirect_is_not_followed() {
    for status in [301, 302, 303, 307, 308] {
        let redirect = raw(status, "Location: /elsewhere\r\n", "");
        let (client, fake) = connect(vec![redirect, decides()]);
        let want = format!("response {status} after 1 attempts");
        assert_eq!(ended(&execute(&client).await), want);
        assert_counts(&fake, 1, 1, 1);
    }
}

#[tokio::test(start_paused = true)]
async fn an_unused_connection_is_closed_after_30_seconds() {
    let (client, fake) = connect(vec![decides()]);
    _ = execute(&client).await;
    sleep(ms(29_999)).await;
    _ = execute(&client).await;
    assert_counts(&fake, 2, 1, 1);
    sleep(ms(29_999)).await;
    assert_counts(&fake, 2, 1, 1);
    sleep(ms(2)).await;
    assert_counts(&fake, 2, 1, 0);
    _ = execute(&client).await;
    assert_counts(&fake, 3, 2, 1);
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_was_to_be_closed_is_not_used() {
    let (client, fake) = connect(vec![decides()]);
    _ = execute(&client).await;
    // As on a platform that freezes a process between two calls, the next call starts before the
    // task that closes connections in time has had a turn.
    let mut advance = pin!(tokio::time::advance(seconds(30)));
    poll_fn(|cx| Poll::Ready(_ = advance.as_mut().poll(cx))).await;
    assert_eq!(client.0.transport.count_unused(), 1);
    _ = execute(&client).await;
    sleep(ms(1)).await;
    assert_counts(&fake, 2, 2, 1);
}

#[tokio::test(start_paused = true)]
async fn each_unused_connection_is_closed_in_its_own_time() {
    let (client, fake) = connect(vec![decides().after(seconds(1))]);
    let calls = [0, 10, 20].map(|late| {
        let client = client.clone();
        async move {
            sleep(seconds(late)).await;
            // Two at a time, so that every pair needs a connection more than the last left behind.
            together(&client, 2).await;
        }
    });
    let [first, second, third] = calls;
    tokio::join!(first, second, third);
    assert_counts(&fake, 6, 2, 2);
    sleep(seconds(31)).await;
    assert_counts(&fake, 6, 2, 0);

    // The two connections were given back at different times.
    let slow = tokio::spawn(call(&client).into_future());
    sleep(ms(500)).await;
    _ = execute(&client).await;
    _ = slow.await.unwrap().unwrap();
    assert_counts(&fake, 8, 4, 2);
    sleep(ms(29_999)).await;
    assert_counts(&fake, 8, 4, 1);
    sleep(ms(500)).await;
    assert_counts(&fake, 8, 4, 0);
}

#[tokio::test(start_paused = true)]
async fn a_call_takes_the_connection_that_was_used_last() {
    let slow = decides().after(seconds(1));
    let (client, fake) = connect(vec![slow.clone(), slow, decides()]);
    together(&client, 2).await;
    // The calls do not need the other connection, so it goes unused until it is closed.
    for _ in 0..4 {
        sleep(seconds(10)).await;
        _ = execute(&client).await;
    }
    assert_counts(&fake, 6, 2, 1);
}

#[tokio::test(start_paused = true)]
async fn dropping_the_client_closes_its_connections() {
    let (client, fake) = connect(vec![decides()]);
    _ = execute(&client).await;
    // By now, the task that closes connections in time is waiting.
    sleep(ms(1)).await;
    drop(client);
    sleep(ms(1)).await;
    assert_counts(&fake, 1, 1, 0);
    assert_eq!(Handle::current().metrics().num_alive_tasks(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_connection_outlives_the_attempt_that_opened_it() {
    let (client, fake) = connect_with(vec![decides()], |options| options.attempt_timeout(ms(100)));
    _ = execute(&client).await;
    sleep(seconds(1)).await;
    _ = execute(&client).await;
    assert_counts(&fake, 2, 1, 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_attempt_closes_its_connection() {
    let replies = vec![hangs(), decides(), hangs(), decides()];
    let (client, fake) = connect_with(replies, |options| options.attempt_timeout(seconds(1)));
    for _ in 0..2 {
        assert_eq!(ended(&execute(&client).await), "decision");
    }
    // The first connection hung as a new one, and the second after an answer.
    assert_counts(&fake, 4, 3, 1);
}

#[tokio::test(start_paused = true)]
async fn a_request_is_not_sent_again_unless_the_call_does_it() {
    // Many HTTP clients send a request again when a kept connection closes without an answer.
    let (client, fake) =
        connect_with(vec![decides(), drops(), decides()], |options| options.retries(false));
    _ = execute(&client).await;
    assert_eq!(ended(&execute(&client).await), "connection after 1 attempts");
    assert_counts(&fake, 2, 1, 0);
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_lexq_closed_is_not_used() {
    for goodbye in ["", "HTTP/1.1 408 Request Timeout\r\nContent-Length: 0\r\n\r\n"] {
        let mut reply = decides();
        reply.pieces.push((seconds(1), goodbye.into()));
        reply.then = Then::Close;
        let (client, fake) = connect_with(vec![reply], |options| options.retries(false));
        for _ in 0..2 {
            assert_eq!(ended(&execute(&client).await), "decision");
            sleep(seconds(2)).await;
        }
        assert_counts(&fake, 2, 2, 0);
    }
}

#[tokio::test(start_paused = true)]
async fn after_a_closed_connection_a_call_takes_the_next_one_that_works() {
    let mut last = decides().after(seconds(2));
    last.pieces.push((seconds(1), Vec::new()));
    last.then = Then::Close;
    let (client, fake) = connect(vec![decides().after(seconds(1)), last, decides()]);
    together(&client, 2).await;
    sleep(seconds(2)).await;
    assert_counts(&fake, 2, 2, 1);
    assert_eq!(ended(&execute(&client).await), "decision");
    assert_counts(&fake, 3, 2, 1);
}

#[tokio::test(start_paused = true)]
async fn a_closed_connection_is_noticed_in_a_task_that_has_done_a_lot() {
    let mut reply = decides();
    reply.pieces.push((seconds(1), Vec::new()));
    reply.then = Then::Close;
    let (client, fake) = connect_with(vec![reply], |options| options.retries(false));
    _ = execute(&client).await;
    sleep(seconds(2)).await;
    // From here on, Tokio tells the task to wait, whatever it reads or writes.
    while has_budget_remaining() {
        consume_budget().await;
    }
    assert_eq!(ended(&execute(&client).await), "decision");
    assert_eq!(fake.state().connections, 2);
}

#[tokio::test(start_paused = true)]
async fn a_connection_whose_answer_was_not_read_to_the_end_is_closed() {
    // The rest of the answer has arrived by the time the client gives up on it.
    let size = MAX_RESPONSE_BYTES + 1;
    let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    let answer = format!("{head}{size:x}\r\n{}\r\n0\r\n\r\n", " ".repeat(size));
    let (client, fake) = connect(vec![bytes(answer, Then::Listen)]);
    assert_eq!(ended(&execute(&client).await), "response 200 after 1 attempts");
    sleep(ms(1)).await;
    assert_counts(&fake, 1, 1, 0);
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_lexq_asks_to_close_is_not_used() {
    let (client, fake) = connect(vec![raw(400, "Connection: close\r\n", "{}")]);
    for _ in 0..2 {
        _ = execute(&client).await;
    }
    sleep(ms(1)).await;
    assert_counts(&fake, 2, 2, 0);
}

/// Reads only the start of a request and answers it. Then it closes the connection, or leaves it
/// open and reads no more.
pub(super) async fn answer_early(mut stream: impl AsyncRead + AsyncWrite + Unpin, closes: bool) {
    stream.read_exact(&mut [0; 1000]).await.unwrap();
    let body = r#"{"result":"ERROR","errorCode":"C-011","message":"Too large."}"#;
    let head = format!("HTTP/1.1 413 Any\r\nContent-Length: {}\r\n\r\n", body.len());
    stream.write_all((head + body).as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    if !closes {
        pending::<()>().await;
    }
}

/// Fails the test unless a call with a text of this size gets the answer, and unless its connection
/// is then closed, because the rest of the request would go out in front of the next one.
async fn gets_the_early_answer(client: Client, size: usize) {
    let result = client.execute("g", facts! { "pad": "x".repeat(size) }, fallback).await.unwrap();
    assert_eq!(ended(&result), "response 413 C-011 after 1 attempts");
    assert_eq!(client.0.transport.count_unused(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_comes_before_the_whole_request_counts() {
    for closes in [true, false] {
        let network = Pipes(move |stream| _ = tokio::spawn(answer_early(stream, closes)));
        gets_the_early_answer(client_on(network, |options| options), 2 * PIPE).await;
    }
}

/// Puts TLS on the connections of another network.
struct Encrypted<C>(C, TlsConnector);

impl Stream for Box<dyn Stream> {
    fn is_quiet(&self) -> bool {
        (**self).is_quiet()
    }
}

impl<C: Connect> Connect for Encrypted<C> {
    fn connect(&self) -> Connecting<'_> {
        Box::pin(async move {
            let stream = Records::new(self.0.connect().await?);
            let host = "localhost".try_into().unwrap();
            Ok(Box::new(self.1.connect(host, stream).await.unwrap()) as Box<dyn Stream>)
        })
    }
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_comes_before_the_whole_request_counts_over_tls_too() {
    let authority = Authority::new("A");
    for closes in [true, false] {
        let acceptor = authority.acceptor("localhost", NOW, &[&TLS13]);
        let pipes = Pipes(move |stream| {
            let accept = acceptor.accept(stream);
            tokio::spawn(async move { answer_early(accept.await.unwrap(), closes).await });
        });
        let network = Encrypted(pipes, trusting(authority.roots.clone()).unwrap());
        // The pipe cannot take the whole request, but the TLS library keeps the rest of it.
        gets_the_early_answer(client_on(network, |options| options), PIPE + PIPE / 2).await;
    }
}

/// Answers each request with a decision that has the idempotency key for a trace ID, and puts
/// another decision behind it. Of that one, `part` bytes go out after a wait, and the rest once the
/// next request is there.
async fn answer_twice(
    mut session: server::TlsStream<impl AsyncRead + AsyncWrite + Unpin>,
    part: usize,
    wait: Duration,
) {
    let (mut read, mut held) = (Vec::new(), Vec::new());
    while let Some(request) = read_request(&mut session, &mut read).await {
        let (stream, tls) = session.get_mut();
        for trace_id in [request.header("idempotency-key"), "unasked"] {
            let answer = raw(200, "", &A_DECISION.replace("trace-1", trace_id)).pieces.remove(0).1;
            tls.writer().write_all(&answer).unwrap();
            tls.write_tls(&mut held).unwrap();
            if trace_id != "unasked" {
                stream.write_all(&held).await.unwrap();
                held.clear();
                sleep(wait).await;
            }
        }
        let rest = held.split_off(part.min(held.len()));
        stream.write_all(&held).await.unwrap();
        held = rest;
    }
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_no_request_asked_for_reaches_no_call() {
    let authority = Authority::new("A");
    // A part of the header of its TLS record, the whole header, more, and all of it.
    for part in [1, 4, 5, 6, 100, usize::MAX] {
        for wait in [ms(0), seconds(1)] {
            let acceptor = authority.acceptor("localhost", NOW, &[&TLS13]);
            let pipes = Pipes(move |stream| {
                let accept = acceptor.accept(stream);
                tokio::spawn(async move { answer_twice(accept.await.unwrap(), part, wait).await });
            });
            let network = Encrypted(pipes, trusting(authority.roots.clone()).unwrap());
            let client = client_on(network, |options| options.retries(false));
            for key in ["1", "2", "3"] {
                match call(&client).idempotency_key(key).await.unwrap() {
                    ExecuteResult::Decision(decision) => assert_eq!(decision.trace_id(), key),
                    fallback => panic!("{part} bytes after {wait:?}: {}", ended(&fallback)),
                }
                sleep(seconds(2)).await;
            }
        }
    }
}

const SWITCHES: &str =
    "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: other\r\n\r\n";

#[tokio::test(start_paused = true)]
async fn after_a_kept_connection_fails_the_retry_takes_a_new_one() {
    let half = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{";
    // As when a network device drops the connections it tracks, closing them or staying silent,
    // before an answer or in the middle of one. The last case is a 101, which is no answer to this
    // client.
    for (words, then) in [
        ("", Then::Hang),
        ("", Then::Close),
        (half, Then::Hang),
        (half, Then::Close),
        (SWITCHES, Then::Hang),
    ] {
        let slow = decides().after(seconds(1));
        let (client, fake) = connect(vec![slow.clone(), slow, bytes(words, then), decides()]);
        together(&client, 2).await;
        assert_counts(&fake, 2, 2, 2);
        assert_eq!(ended(&execute(&client).await), "decision");
        sleep(ms(1)).await;
        assert_counts(&fake, 4, 3, 1);
    }
}

#[tokio::test(start_paused = true)]
async fn after_a_kept_connection_fails_those_that_brought_an_answer_since_stay_open() {
    let mut replies = vec![decides().after(seconds(1)); 4];
    replies.extend([hangs(), decides()]);
    let (client, fake) =
        connect_with(replies, |options| options.retries(false).deadline(seconds(2)));
    together(&client, 4).await;
    let silent = tokio::spawn(call(&client).into_future());
    sleep(ms(1)).await;
    together(&client, 2).await;
    assert_counts(&fake, 7, 4, 4);
    assert_eq!(ended(&silent.await.unwrap().unwrap()), "deadline after 1 attempts");
    sleep(ms(1)).await;
    // Besides the one that failed, only the one that no call has used since then is closed.
    assert_counts(&fake, 7, 4, 2);
    together(&client, 2).await;
    assert_counts(&fake, 9, 4, 2);
}

#[tokio::test(start_paused = true)]
async fn after_a_connection_fails_the_retry_does_not_trust_a_late_answer_on_another() {
    // As when a network device drops both connections right after the answer on one of them.
    let last_answer = Reply { then: Then::Hang, ..decides() };
    for lost in [hangs(), bytes(SWITCHES, Then::Hang).after(ms(1))] {
        for kept in [0, 2] {
            let mut replies = vec![decides().after(seconds(1)); kept];
            replies.extend([lost.clone(), last_answer.clone(), decides()]);
            let (client, fake) = connect(replies);
            together(&client, kept).await;
            together(&client, 2).await;
            assert_counts(&fake, kept + 3, 3, 2);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn after_a_502_or_504_the_next_attempt_opens_a_connection() {
    for (failures, connections) in [
        (vec![fails(502, "")], 2),
        (vec![fails(504, "")], 2),
        (vec![fails(503, "")], 1),
        (vec![fails(502, "I-002")], 1),
        (vec![fails(503, ""), fails(502, "")], 2),
    ] {
        let requests = failures.len() + 1;
        let (client, fake) = connect([failures, vec![decides()]].concat());
        together(&client, 1).await;
        assert_counts(&fake, requests, connections, connections);
    }
}

#[tokio::test(start_paused = true)]
async fn a_502_leaves_the_other_connections_open() {
    let slow = decides().after(seconds(1));
    let (client, fake) = connect(vec![slow.clone(), slow, fails(502, ""), decides()]);
    together(&client, 2).await;
    together(&client, 1).await;
    assert_counts(&fake, 4, 3, 3);
}

#[tokio::test(start_paused = true)]
async fn after_a_connection_fails_each_later_attempt_of_the_call_opens_one() {
    // The connection that brought the 503 works, but another call can take that one first.
    let (client, fake) = connect(vec![decides(), drops(), fails(503, ""), decides()]);
    together(&client, 1).await;
    together(&client, 1).await;
    assert_counts(&fake, 4, 3, 2);
}

/// Opens a few connections.
struct Few<C> {
    network: C,
    left: AtomicUsize,
    /// How long it takes to find out that it cannot open another.
    wait: Duration,
}

impl<C: Connect> Connect for Few<C> {
    fn connect(&self) -> Connecting<'_> {
        let left = self.left.load(Ordering::Relaxed);
        if left > 0 {
            self.left.store(left - 1, Ordering::Relaxed);
            return self.network.connect();
        }
        Box::pin(async {
            sleep(self.wait).await;
            Err("the DNS lookup failed".into())
        })
    }
}

#[tokio::test(start_paused = true)]
async fn when_no_connection_opens_the_retry_takes_a_kept_one() {
    let closes = Reply { then: Then::Close, ..fails(503, "") };
    for (before, wait) in [
        // The attempt ends when it finds that out, or before, by its timeout.
        (vec![], seconds(2)),
        (vec![], seconds(60)),
        // The attempt before that one had a connection.
        (vec![closes], seconds(2)),
    ] {
        let connections = before.len() + 1;
        let replies = [vec![decides().after(seconds(1))], before, vec![decides()]].concat();
        let fake = Fake::new(replies);
        let lexq = fake.clone();
        let network = Pipes(move |stream| _ = tokio::spawn(lexq.clone().serve(stream)));
        let few = Few { network, left: AtomicUsize::new(connections), wait };
        let client = client_on(few, |options| options);
        together(&client, 2).await;
        assert_counts(&fake, connections + 1, connections, 1);
    }
}

#[tokio::test(start_paused = true)]
async fn a_canceled_call_leaves_the_other_connections_open() {
    let slow = decides().after(seconds(1));
    let (client, fake) = connect(vec![slow.clone(), slow, hangs(), decides()]);
    together(&client, 2).await;
    let call = call(&client).into_future();
    assert!(timeout(seconds(1), call).await.is_err());
    sleep(ms(1)).await;
    assert_counts(&fake, 3, 2, 1);
    _ = execute(&client).await;
    assert_counts(&fake, 4, 2, 1);
}

#[tokio::test(start_paused = true)]
async fn at_most_64_unused_connections_stay_open() {
    let (client, fake) = connect(vec![decides().after(seconds(1))]);
    together(&client, 70).await;
    assert_counts(&fake, 70, 70, 64);
    together(&client, 70).await;
    assert_counts(&fake, 140, 76, 64);
    // The stand-in has a task for each open connection. The client has one for all of them.
    assert_eq!(Handle::current().metrics().num_alive_tasks(), 64 + 1);
}

/// Returns a runtime whose clock moves only while every task waits.
fn runtime() -> Runtime {
    Builder::new_current_thread().enable_all().start_paused(true).build().unwrap()
}

#[test]
fn a_failure_on_a_new_connection_leaves_those_of_another_runtime_open() {
    let (client, fake) =
        connect_with(vec![decides(), drops(), decides()], |options| options.retries(false));
    let (one, other) = (runtime(), runtime());
    assert_eq!(ended(&one.block_on(execute(&client))), "decision");
    let later = async {
        sleep(ms(1)).await;
        execute(&client).await
    };
    assert_eq!(ended(&other.block_on(later)), "connection after 1 attempts");
    assert_eq!(ended(&one.block_on(execute(&client))), "decision");
    assert_eq!((fake.requests().len(), fake.state().connections), (3, 2));
}

#[test]
fn after_a_kept_connection_fails_those_of_another_runtime_are_closed_too() {
    let (client, _fake) =
        connect_with(vec![decides(), decides(), drops()], |options| options.retries(false));
    let (one, other) = (runtime(), runtime());
    assert_eq!(ended(&one.block_on(execute(&client))), "decision");
    other.block_on(async {
        sleep(ms(1)).await;
        assert_eq!(ended(&execute(&client).await), "decision");
        assert_eq!(client.0.transport.count_unused(), 2);
        sleep(ms(1)).await;
        assert_eq!(ended(&execute(&client).await), "connection after 1 attempts");
        assert_eq!(client.0.transport.count_unused(), 0);
    });
}

#[test]
fn a_client_works_on_one_runtime_after_another() {
    let (client, fake): (Client, Arc<Fake>) = connect(vec![decides()]);
    for count in 1..=3 {
        runtime().block_on(async {
            for _ in 0..2 {
                assert_eq!(ended(&execute(&client).await), "decision");
            }
            // The connection of the runtime before is not used, because nothing watches it anymore.
            assert_eq!(fake.state().connections, count);
        });
    }
    // A runtime closes the connections of an earlier one when their time has come.
    runtime().block_on(async {
        _ = execute(&client).await;
        let unused = || client.0.transport.count_unused();
        assert_eq!(unused(), 4);
        sleep(Duration::from_secs(31)).await;
        assert_eq!(unused(), 0);
    });
}
