//! The deadline, the retries, the fallback, and the cancellation of a call.

use std::future::{Future, IntoFuture};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::time::{Instant, sleep, timeout};

use super::support::{Reply, Request, Then, bytes, decides, drops, fails, fails_with, hangs, raw};
use super::{
    Call, SetCall, call, connect, connect_with, ended, error, execute, fallback, ms, seconds,
};
use crate::{Client, ClientBuilder, Error, ExecuteResult, Object, Outcome, Reason, Source, facts};

async fn run(call: Call) -> ExecuteResult<&'static str> {
    call.await.expect("the arguments are in range")
}

#[tokio::test(start_paused = true)]
async fn a_call_that_gets_no_answer_ends_at_its_deadline() {
    let (client, fake) = connect(vec![hangs()]);
    let began = Instant::now();
    let result = execute(&client).await;
    assert_eq!(began.elapsed(), seconds(15));
    assert_eq!(ended(&result), "deadline after 2 attempts");
    assert_eq!((result.source(), result.source().as_str()), (Source::Fallback, "fallback"));
    let ExecuteResult::Fallback { value, error } = result else { unreachable!() };
    assert_eq!(value, "fallback");
    assert_eq!(error.to_string(), "LexQ did not answer within the 15000 ms deadline");
    let [first, second] = error.attempts() else { unreachable!() };
    assert_eq!((first.outcome, first.duration), (Outcome::Timeout, seconds(10)));
    assert_eq!(second.outcome, Outcome::Timeout);
    // The second attempt had what was left after a wait of 50 to 100 ms.
    assert!((ms(4900)..=ms(4950)).contains(&second.duration), "{:?}", second.duration);
    assert_eq!(fake.requests().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn deadlines() {
    type Set = fn(ClientBuilder) -> ClientBuilder;
    let cases: [(&str, Set, SetCall, Duration, &str); 7] = [
        (
            "the client's",
            |c| c.deadline(seconds(3)),
            |c| c,
            seconds(3),
            "deadline after 1 attempts",
        ),
        (
            "the call's over the client's",
            |c| c.deadline(seconds(3)),
            |c| c.deadline(seconds(4)),
            seconds(4),
            "deadline after 1 attempts",
        ),
        (
            "the whole deadline for one attempt without retries",
            |c| c,
            |c| c.retries(false),
            seconds(15),
            "deadline after 1 attempts",
        ),
        (
            "the attempt timeout once it used up the one retry",
            |c| c,
            |c| c.deadline(seconds(60)),
            seconds(20),
            "timeout after 2 attempts",
        ),
        (
            "a shorter attempt timeout",
            |c| c.attempt_timeout(seconds(1)),
            |c| c,
            seconds(2),
            "timeout after 2 attempts",
        ),
        (
            "an attempt timeout past the deadline",
            |c| c.attempt_timeout(Duration::MAX),
            |c| c,
            seconds(15),
            "deadline after 1 attempts",
        ),
        (
            "the longest deadline",
            |c| c,
            |c| c.deadline(Duration::from_nanos(i64::MAX as u64)),
            seconds(20),
            "timeout after 2 attempts",
        ),
    ];
    for (name, set, set_call, want, how) in cases {
        let (client, _) = connect_with(vec![hangs()], set);
        let began = Instant::now();
        let result = run(set_call(call(&client))).await;
        let mut took = began.elapsed();
        if let ExecuteResult::Fallback { error, .. } = &result {
            if error.reason() == Reason::Timeout {
                // The wait before the second attempt.
                took -= ms(took.subsec_millis().into());
            }
        }
        assert_eq!((ended(&result).as_str(), took), (how, want), "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_message_of_a_timeout_names_the_attempts_own() {
    let (client, _) =
        connect_with(vec![hangs()], |c| c.attempt_timeout(Duration::from_micros(1500)));
    let failed = error(execute(&client).await);
    assert_eq!(failed.to_string(), "LexQ did not answer within the 2 ms attempt timeout");
}

#[tokio::test(start_paused = true)]
async fn the_deadline_starts_when_the_call_is_awaited() {
    let (client, _) = connect(vec![decides().after(seconds(2))]);
    let waiting = call(&client).deadline(seconds(3)).into_future();
    sleep(seconds(60)).await;
    assert_eq!(ended(&waiting.await.unwrap()), "decision");
}

#[tokio::test(start_paused = true)]
async fn the_timeout_covers_the_whole_body() {
    let mut slow = bytes("HTTP/1.1 200 OK\r\nContent-Length: 200\r\n\r\n", Then::Hang);
    slow.pieces.extend((0..200).map(|_| (ms(100), b" ".to_vec())));
    let (client, _) = connect(vec![slow]);
    let began = Instant::now();
    let result = run(call(&client).deadline(seconds(1))).await;
    assert_eq!(ended(&result), "deadline after 1 attempts");
    assert_eq!(began.elapsed(), seconds(1));
}

#[tokio::test(start_paused = true)]
async fn a_decision_after_a_timeout() {
    let (client, _) = connect(vec![hangs(), decides()]);
    let result = execute(&client).await;
    assert_eq!((result.source(), result.source().as_str()), (Source::Lexq, "lexq"));
    let ExecuteResult::Decision(decision) = result else { unreachable!() };
    assert_eq!(decision.trace_id(), "trace-1");
}

/// Returns the time from each request to the next, when each was answered at once.
fn waits(requests: &[Request]) -> Vec<Duration> {
    requests.windows(2).map(|two| two[1].at - two[0].at).collect()
}

#[tokio::test(start_paused = true)]
async fn retries() {
    let first = (50, 100);
    let second = (100, 200);
    let third = (200, 400);
    let long = (1000, 1500);
    let after = |value: &str| fails_with(429, "", &format!("Retry-After: {value}\r\n"));
    let as_it_is: SetCall = |call| call;
    // The replies, the options, the bounds of each wait in milliseconds, and how the call ends.
    type Case = (&'static str, Vec<Reply>, SetCall, Vec<(u64, u64)>, &'static str);
    let cases: Vec<Case> = vec![
        (
            "502 once",
            vec![fails(502, "X-001")],
            as_it_is,
            vec![first],
            "response 502 X-001 after 2 attempts",
        ),
        (
            "504 once",
            vec![raw(504, "", "")],
            as_it_is,
            vec![first],
            "response 504 after 2 attempts",
        ),
        (
            "a lost connection once",
            vec![drops()],
            as_it_is,
            vec![first],
            "connection after 2 attempts",
        ),
        (
            "502, 504, and a lost connection share the one retry",
            vec![fails(502, ""), drops()],
            as_it_is,
            vec![first],
            "connection after 2 attempts",
        ),
        (
            "504 after a timeout",
            vec![hangs(), fails(504, "")],
            |call| call.deadline(seconds(60)),
            vec![(10_050, 10_100)],
            "response 504 after 2 attempts",
        ),
        (
            "a timeout after a 504",
            vec![fails(504, ""), hangs()],
            |call| call.deadline(seconds(60)),
            vec![first],
            "timeout after 2 attempts",
        ),
        (
            "504 after a lost connection",
            vec![drops(), fails(504, "")],
            as_it_is,
            vec![first],
            "response 504 after 2 attempts",
        ),
        (
            "429 leaves the one retry",
            vec![fails(429, "C-007"), fails(502, ""), decides()],
            as_it_is,
            vec![long, second],
            "decision",
        ),
        (
            "I-002 leaves the one retry",
            vec![fails(409, "I-002"), drops(), decides()],
            as_it_is,
            vec![long, second],
            "decision",
        ),
        (
            "503 up to four attempts",
            vec![fails(503, "")],
            as_it_is,
            vec![first, second, third],
            "response 503 after 4 attempts",
        ),
        (
            "503 leaves the one retry",
            vec![fails(503, ""), fails(502, ""), fails(503, ""), decides()],
            as_it_is,
            vec![first, second, third],
            "decision",
        ),
        (
            "502 after a 503 after a 502",
            vec![fails(502, ""), fails(503, ""), fails(502, "")],
            as_it_is,
            vec![first, second],
            "response 502 after 3 attempts",
        ),
        (
            "429 without Retry-After",
            vec![fails(429, "C-007")],
            as_it_is,
            vec![long, long, long],
            "response 429 C-007 after 4 attempts",
        ),
        ("429 with seconds", vec![after("2"), decides()], as_it_is, vec![(2000, 2000)], "decision"),
        (
            "429 with a date",
            vec![after("Sat, 01 Jan 2000 00:00:07 GMT"), decides()],
            as_it_is,
            vec![(7000, 7000)],
            "decision",
        ),
        (
            "429 with a Retry-After of another form",
            vec![after("soon"), decides()],
            as_it_is,
            vec![long],
            "decision",
        ),
        (
            "429 with a Retry-After that is not ASCII",
            vec![after("\u{e9}"), decides()],
            as_it_is,
            vec![long],
            "decision",
        ),
        (
            "429 past the deadline",
            vec![after("15")],
            as_it_is,
            vec![],
            "response 429 after 1 attempts",
        ),
        (
            "429 with a Retry-After longer than a u64 holds",
            vec![after("99999999999999999999")],
            |call| call.deadline(seconds(3600)),
            vec![],
            "response 429 after 1 attempts",
        ),
        (
            "Retry-After counts for no other status",
            vec![fails_with(503, "", "Retry-After: 5\r\n"), decides()],
            as_it_is,
            vec![first],
            "decision",
        ),
        (
            "I-002",
            vec![fails(409, "I-002")],
            as_it_is,
            vec![long, long, long],
            "response 409 I-002 after 4 attempts",
        ),
        (
            "Retry-After counts for no I-002",
            vec![fails_with(409, "I-002", "Retry-After: 5\r\n"), decides()],
            as_it_is,
            vec![long],
            "decision",
        ),
        (
            "I-002 with another status",
            vec![fails(502, "I-002"), fails(400, "I-002"), decides()],
            as_it_is,
            vec![long, long],
            "decision",
        ),
        (
            "I-002 with a 502 leaves the one retry",
            vec![fails(502, "I-002"), fails(502, ""), decides()],
            as_it_is,
            vec![long, second],
            "decision",
        ),
        (
            "a wait that ends at the deadline",
            vec![after("1")],
            |call| call.deadline(seconds(1)),
            vec![],
            "response 429 after 1 attempts",
        ),
        (
            "none when they are off",
            vec![fails(503, "")],
            |call| call.retries(false),
            vec![],
            "response 503 after 1 attempts",
        ),
    ];
    for (name, replies, set, want, how) in cases {
        let (client, fake) = connect(replies);
        assert_eq!(ended(&run(set(call(&client))).await), how, "{name}");
        let waited = waits(&fake.requests());
        assert_eq!(waited.len(), want.len(), "{name}: {waited:?}");
        for (waited, (shortest, longest)) in waited.into_iter().zip(want) {
            assert!((ms(shortest)..=ms(longest)).contains(&waited), "{name}: {waited:?}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn answers_that_are_not_sent_again() {
    let codes = ["I-001", "B-008", "P-003"].into_iter();
    let coded = codes
        .flat_map(|code| [400, 403, 409, 429, 500, 502, 503, 504].map(|status| (status, code)));
    let plain = [400, 401, 403, 404, 408, 409, 413, 415, 422, 500, 501, 505, 599]
        .map(|status| (status, ""));
    for (status, code) in coded.chain(plain) {
        let (client, fake) = connect(vec![fails(status, code)]);
        let failed = error(execute(&client).await);
        let attempts = failed.attempts().len();
        assert_eq!((attempts, fake.requests().len()), (1, 1), "{status} {code}");
        assert_eq!(
            (failed.status(), failed.error_code().unwrap_or_default()),
            (Some(status), code)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_code_that_only_resembles_one_of_the_table_leaves_it_to_the_status() {
    let of_503 = ["P-0031", "p-003", "I-0011", "I-0021", "B-0081", "B-001"];
    let of_409 = ["I-0021", "I-002X", "i-002", "XI-002"];
    let cases = of_503.map(|code| (503, code, 4)).into_iter();
    for (status, code, attempts) in cases.chain(of_409.map(|code| (409, code, 1))) {
        let (client, fake) = connect(vec![fails(status, code)]);
        let want = format!("response {status} {code} after {attempts} attempts");
        assert_eq!(ended(&execute(&client).await), want);
        // The wait after an I-002 is a second or more.
        assert!(waits(&fake.requests()).iter().all(|wait| *wait <= ms(400)), "{status} {code}");
    }
}

#[tokio::test(start_paused = true)]
async fn retries_can_be_turned_off_and_on() {
    for (of_client, of_call, want) in [
        (None, None, 4),
        (Some(false), None, 1),
        (Some(false), Some(true), 4),
        (Some(true), Some(false), 1),
    ] {
        let (client, _) = connect_with(vec![fails(503, "")], |options| match of_client {
            Some(retries) => options.retries(retries),
            None => options,
        });
        let mut call = call(&client);
        if let Some(retries) = of_call {
            call = call.retries(retries);
        }
        let attempts = error(run(call).await).attempts().len();
        assert_eq!(attempts, want, "the client's {of_client:?} and the call's {of_call:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn every_attempt_sends_the_same_key_and_bytes() {
    let (client, fake) = connect(vec![fails(503, ""), fails(503, ""), decides()]);
    let facts = facts! { "b": 1, "a": [facts! { "z": 0.1, "y": "\u{2028}" }], "c": None::<bool> };
    let contexts = facts! { "trafficKey": "k" };
    let sent = client.execute("g", facts.clone(), fallback).contexts(contexts).await;
    assert_eq!(ended(&sent.unwrap()), "decision");
    let sent = client.execute("g", facts, fallback).idempotency_key("checkout-1").await;
    assert_eq!(ended(&sent.unwrap()), "decision");

    let requests = fake.requests();
    let [first, second, third, other] = requests.as_slice() else { panic!("{requests:?}") };
    assert_eq!(
        first.body,
        "{\"facts\":{\"a\":[{\"y\":\"\u{2028}\",\"z\":0.1}],\"b\":1,\"c\":null},\"contexts\":{\"trafficKey\":\"k\"}}"
    );
    for request in [second, third] {
        assert_eq!((&request.body, &request.headers), (&first.body, &first.headers));
    }
    assert_eq!(other.header("idempotency-key"), "checkout-1");

    // The client made a UUID of version 4.
    let key = first.header("idempotency-key");
    let form = key.chars().map(|c| if "0123456789abcdef".contains(c) { 'x' } else { c });
    assert_eq!(form.collect::<String>(), "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx", "{key}");
    assert!(key[14..].starts_with('4') && key[19..].starts_with(['8', '9', 'a', 'b']), "{key}");
}

#[tokio::test(start_paused = true)]
async fn each_call_gets_its_own_key() {
    let (client, fake) = connect(vec![decides()]);
    _ = execute(&client).await;
    _ = execute(&client).await;
    let requests = fake.requests();
    assert_ne!(requests[0].header("idempotency-key"), requests[1].header("idempotency-key"));
}

#[tokio::test(start_paused = true)]
async fn the_error_lists_every_attempt() {
    let (client, fake) = connect(vec![
        hangs(),
        fails(503, "X-001"),
        fails_with(429, "C-007", "Retry-After: 0\r\n"),
        fails(400, "P-015").after(ms(20)),
    ]);
    let failed = error(execute(&client).await);
    let attempts = failed.attempts().iter();
    let attempts: Vec<_> = attempts
        .map(|a| (a.outcome.as_str(), a.status, a.error_code.as_deref(), a.duration))
        .collect();
    assert_eq!(
        attempts,
        [
            ("timeout", None, None, seconds(10)),
            ("response", Some(503), Some("X-001"), ms(0)),
            ("response", Some(429), Some("C-007"), ms(0)),
            ("response", Some(400), Some("P-015"), ms(20)),
        ]
    );
    let requests = fake.requests();
    assert_eq!(failed.idempotency_key(), Some(requests[0].header("idempotency-key")));
}

#[tokio::test(start_paused = true)]
async fn an_attempt_without_an_answer_keeps_nothing_of_an_earlier_answer() {
    let body = r#"{"result":"ERROR","errorCode":"X-001","message":"m","data":{"traceId":"t"}}"#;
    for (then, deadline, want) in [
        (hangs(), seconds(5), "deadline after 2 attempts"),
        (hangs(), seconds(60), "timeout after 3 attempts"),
        (drops(), seconds(60), "connection after 3 attempts"),
    ] {
        let (client, _) = connect(vec![raw(503, "", body), then]);
        let result = run(call(&client).deadline(deadline).idempotency_key("key-1")).await;
        // The description names the status and the code when there are any.
        assert_eq!(ended(&result), want);
        let failed = error(result);
        assert_eq!((failed.trace_id(), failed.idempotency_key()), (None, Some("key-1")), "{want}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_fallback_gets_the_error_and_gives_the_value() {
    let (client, _) = connect(vec![fails(400, "P-015")]);
    let result = client.execute("g", Object::new(), |error| error.to_string()).await.unwrap();
    let ExecuteResult::Fallback { value, error } = result else { panic!("got {result:?}") };
    assert_eq!(value, error.to_string());
    assert_eq!(value, "LexQ answered 400 P-015: Something went wrong.");

    // A fallback that can fail returns a Result, which the caller gets as the value.
    let result = client.execute("g", Object::new(), |_| Err::<u8, _>("no value")).await.unwrap();
    assert!(matches!(result, ExecuteResult::Fallback { value: Err("no value"), .. }), "{result:?}");
}

#[tokio::test(start_paused = true)]
async fn a_panic_in_the_fallback_goes_on_to_the_caller() {
    let (client, _) = connect_with(vec![fails(503, "")], |c| c.breaker_threshold(1).retries(false));
    let panics = client.execute("g", Object::new(), |_| -> u8 { panic!("the caller's own") });
    let mut call = AssertUnwindSafe(panics.into_future());
    let caught = std::future::poll_fn(|cx| {
        let polled = std::panic::catch_unwind(AssertUnwindSafe(|| {
            std::pin::Pin::new(&mut call.0).poll(cx).map(drop)
        }));
        match polled {
            Ok(polled) => polled.map(|()| None),
            Err(panic) => std::task::Poll::Ready(Some(panic)),
        }
    });
    let panic = caught.await.expect("the call panics");
    assert_eq!(*panic.downcast::<&str>().unwrap(), "the caller's own");
    // The breaker had counted the call before the fallback ran.
    assert_eq!(ended(&execute(&client).await), "breaker_open after 0 attempts");
}

/// Runs a call that is dropped after the given time, and fails if its fallback runs.
async fn cancel(client: &Client, after: Duration) {
    let ran = Arc::new(AtomicBool::new(false));
    let fallback = {
        let ran = ran.clone();
        move |_: &Error| ran.store(true, Ordering::Relaxed)
    };
    let call = client.execute("g", Object::new(), fallback).into_future();
    let began = Instant::now();
    assert!(timeout(after, call).await.is_err(), "the call ended by itself");
    assert_eq!(began.elapsed(), after);
    // Whatever was in flight has ended by now.
    sleep(ms(1)).await;
    assert!(!ran.load(Ordering::Relaxed), "the fallback ran");
}

#[tokio::test(start_paused = true)]
async fn dropping_a_call_cancels_it() {
    // During an attempt.
    let (client, fake) = connect(vec![hangs()]);
    cancel(&client, seconds(1)).await;
    assert_eq!((fake.requests().len(), fake.state().open), (1, 0));

    // During the wait before the next attempt.
    let (client, fake) = connect(vec![fails_with(429, "", "Retry-After: 5\r\n"), decides()]);
    cancel(&client, seconds(1)).await;
    sleep(seconds(10)).await;
    assert_eq!(fake.requests().len(), 1);

    // Before it was awaited.
    let (client, fake) = connect(vec![decides()]);
    drop(call(&client).into_future());
    sleep(seconds(1)).await;
    assert_eq!(fake.state().connections, 0);
}

#[tokio::test(start_paused = true)]
async fn an_argument_out_of_range_sends_nothing_and_skips_the_fallback() {
    const PATH: &str = "in a URL it moves the request to another path";
    let (client, fake) = connect(vec![decides()]);
    let never = |_: &Error| panic!("the fallback ran");
    let cases = [
        (client.execute("", Object::new(), never), "the group ID is empty".to_owned()),
        (
            client.execute(".", Object::new(), never),
            format!(r#"the group ID cannot be ".": {PATH}"#),
        ),
        (
            client.execute("..", Object::new(), never),
            format!(r#"the group ID cannot be "..": {PATH}"#),
        ),
        (
            client.execute(&"g".repeat(65_535), Object::new(), never),
            "the group ID is too long for a URL".to_owned(),
        ),
        (
            client.execute("g", Object::new(), never).deadline(Duration::ZERO),
            "the deadline must be more than 0".to_owned(),
        ),
        (
            client
                .execute("g", Object::new(), never)
                .deadline(Duration::from_nanos(i64::MAX as u64 + 1)),
            "the deadline is longer than 292 years".to_owned(),
        ),
        // An argument out of range is named before a key that the client refuses.
        (
            client.execute("", Object::new(), never).idempotency_key(""),
            "the group ID is empty".to_owned(),
        ),
    ];
    for (call, want) in cases {
        let result: Result<ExecuteResult<()>, _> = call.await;
        assert_eq!(result.unwrap_err().to_string(), want);
    }
    assert_eq!(fake.state().connections, 0);
}

#[test]
fn a_call_can_move_to_another_task() {
    fn moves<T: Send + 'static>(_: T) {}
    fn shares<T: Clone + Send + Sync + 'static>(_: &T) {}
    let (client, _) = connect(vec![]);
    shares(&client);
    moves(call(&client));
    moves(call(&client).into_future());
    fn is_an_error<T: std::error::Error + Clone + Send + Sync + 'static>() {}
    is_an_error::<Error>();
    is_an_error::<crate::ArgumentError>();
}
