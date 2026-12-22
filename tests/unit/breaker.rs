//! When the circuit breaker opens, what its trial does, and what leaves it alone.

use std::future::{Future, IntoFuture, poll_fn};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use tokio::time::{Instant, sleep, timeout};

use super::support::{A_DECISION, Fake, Reply, decides, drops, fails, hangs, raw};
use super::{SetCall, call, connect, connect_with, ended, error, execute, fallback, ms, seconds};
use crate::{Client, ClientBuilder, ExecuteResult, Object, Reason, facts};

/// A client without retries, whose calls end as the reply given last says.
struct Lab {
    client: Client,
    fake: Arc<Fake>,
}

fn lab(set: impl FnOnce(ClientBuilder) -> ClientBuilder) -> Lab {
    let (client, fake) = connect_with(vec![decides()], |options| set(options.retries(false)));
    Lab { client, fake }
}

impl Lab {
    /// Makes calls that end as the reply says, and fails the test unless each reached LexQ.
    async fn calls(&self, count: usize, reply: Reply) {
        self.calls_with(count, reply, |call| call).await;
    }

    async fn calls_with(&self, count: usize, reply: Reply, set: SetCall) {
        self.fake.replies(reply);
        for _ in 0..count {
            let before = self.fake.requests().len();
            let result = set(call(&self.client)).await.unwrap();
            assert!(self.fake.requests().len() > before, "{} without a request", ended(&result));
        }
    }

    /// Fails the test unless the breaker keeps a call from LexQ.
    async fn is_open(&self) {
        let before = self.fake.requests().len();
        assert_eq!(ended(&execute(&self.client).await), "breaker_open after 0 attempts");
        assert_eq!(self.fake.requests().len(), before);
    }
}

#[tokio::test(start_paused = true)]
async fn it_opens_after_counted_calls_in_a_row() {
    let lab = lab(|options| options);
    lab.calls(5, fails(503, "")).await;
    let began = Instant::now();
    let failed = error(execute(&lab.client).await);
    assert_eq!((failed.reason(), began.elapsed()), (Reason::BreakerOpen, ms(0)));
    assert_eq!(failed.to_string(), "the circuit breaker is open, so the call did not reach LexQ");
    assert!(failed.idempotency_key().is_some());
    sleep(ms(9_999)).await;
    lab.is_open().await;
    sleep(ms(1)).await;
    lab.calls(1, decides()).await;
    lab.calls(4, fails(503, "")).await;
    lab.calls(1, decides()).await;
}

#[tokio::test(start_paused = true)]
async fn it_counts_calls_and_not_attempts() {
    let lab = lab(|options| options.breaker_threshold(2));
    lab.calls_with(2, fails(503, ""), |call| call.retries(true)).await;
    lab.is_open().await;
    assert_eq!(lab.fake.requests().len(), 8);
}

#[tokio::test(start_paused = true)]
async fn what_counts() {
    for (name, counted) in [
        ("a deadline", hangs()),
        ("a lost connection", drops()),
        ("a 500", fails(500, "C-004")),
        ("a 599", raw(599, "", "")),
        ("a 502 that is HTML", raw(502, "", "<html>")),
        ("a 503 with SUCCESS", raw(503, "", A_DECISION)),
        ("a 500 with I-002", fails(500, "I-002")),
        ("a 500 with B-008", fails(500, "B-008")),
        ("a 500 with a code that begins as P-003 does", fails(500, "P-0031")),
        ("a 500 with P-003 in lower case", fails(500, "p-003")),
        ("a 500 with no error", raw(500, "", r#"{"result":"ERROR"}"#)),
    ] {
        println!("{name}");
        let lab = lab(|options| options.breaker_threshold(2));
        lab.calls(2, counted).await;
        lab.is_open().await;
    }
    // A timeout needs a retry, because without one the attempt has the whole deadline.
    let lab = lab(|options| options.breaker_threshold(1));
    lab.calls_with(1, hangs(), |call| call.retries(true).deadline(seconds(60))).await;
    lab.is_open().await;
}

#[tokio::test(start_paused = true)]
async fn what_sets_the_count_back() {
    for (name, reset) in [
        ("a decision", decides()),
        ("P-003", fails(500, "P-003")),
        ("P-003 on a 503", fails(503, "P-003")),
        ("a 400", fails(400, "P-015")),
        ("a 429", fails(429, "C-007")),
        ("I-002", fails(409, "I-002")),
        ("a redirect", raw(302, "Location: /\r\n", "")),
        ("a 200 that is not JSON", raw(200, "", "<html>")),
        ("a 600", raw(600, "", "")),
    ] {
        println!("{name}");
        let lab = lab(|options| options.breaker_threshold(2));
        for _ in 0..3 {
            lab.calls(1, fails(503, "")).await;
            lab.calls(1, reset.clone()).await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_call_that_sends_nothing_leaves_it_alone() {
    let lab = lab(|options| options.breaker_threshold(2));
    let sends_nothing = async || {
        let call = lab.client.execute("g", facts! { "a": f64::NAN }, fallback);
        assert_eq!(ended(&call.await.unwrap()), "invalid_input after 0 attempts");
    };
    lab.calls(1, fails(503, "")).await;
    sends_nothing().await;
    // The call neither added to the count nor set it back to zero.
    lab.calls(1, fails(503, "")).await;
    lab.is_open().await;
    // Nor does such a call use up the trial.
    sleep(seconds(10)).await;
    sends_nothing().await;
    lab.calls(3, decides()).await;
}

/// The one test here on the real clock: writing the facts takes longer than the deadline.
#[tokio::test]
async fn a_deadline_that_ends_before_the_first_attempt_leaves_it_alone() {
    let lab = lab(|options| options.breaker_threshold(2).breaker_cooldown(ms(100)));
    let sends_nothing = async || {
        let facts: Object = (0..1000).map(|n| (n.to_string(), n)).collect();
        let call = lab.client.execute("g", facts, fallback).deadline(Duration::from_nanos(1));
        assert_eq!(ended(&call.await.unwrap()), "deadline after 0 attempts");
    };
    lab.calls(1, fails(503, "")).await;
    sends_nothing().await;
    lab.calls(1, fails(503, "")).await;
    lab.is_open().await;
    sleep(ms(100)).await;
    sends_nothing().await;
    lab.calls(3, decides()).await;
}

#[tokio::test(start_paused = true)]
async fn a_request_that_the_client_refuses_is_named_as_one_while_it_is_open() {
    let lab = lab(|options| options.breaker_threshold(1));
    lab.calls(1, fails(503, "")).await;
    for call in [
        lab.client.execute("g", facts! { "a": f64::NAN }, fallback),
        lab.client.execute("g", Object::new(), fallback).idempotency_key(""),
    ] {
        assert_eq!(ended(&call.await.unwrap()), "invalid_input after 0 attempts");
    }
}

#[tokio::test(start_paused = true)]
async fn the_trial() {
    for (name, reply, closes) in [
        ("a decision closes the breaker", decides(), true),
        ("an answer that does not count closes it", fails(400, "P-015"), true),
        ("P-003 closes it", fails(500, "P-003"), true),
        ("a counted failure opens it again", fails(503, ""), false),
        ("a deadline opens it again", hangs(), false),
    ] {
        println!("{name}");
        let lab = lab(|options| options.breaker_threshold(2).breaker_cooldown(seconds(5)));
        lab.calls(2, fails(503, "")).await;
        lab.is_open().await;
        sleep(seconds(5)).await;
        // The trial takes a second or more, in which other calls get the fallback.
        lab.fake.replies(reply.after(seconds(1)));
        let trial = call(&lab.client).deadline(seconds(60));
        let trial = tokio::spawn(trial.into_future());
        sleep(ms(500)).await;
        lab.is_open().await;
        _ = trial.await.unwrap().unwrap();
        assert_eq!(lab.fake.requests().len(), 3);
        if closes {
            // Closed, the breaker counts from zero.
            lab.calls(1, fails(503, "")).await;
            lab.calls(1, decides()).await;
            lab.calls(2, fails(503, "")).await;
        }
        // The next trial waits only for a new cool-down, not for the deadline of this one.
        sleep(ms(4_999)).await;
        lab.is_open().await;
        sleep(ms(1)).await;
        lab.calls(1, decides()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_trial_goes_through_with_its_retries() {
    let (client, fake) = connect_with(vec![fails(503, ""), fails(503, ""), decides()], |options| {
        options.breaker_threshold(1)
    });
    _ = call(&client).retries(false).await.unwrap();
    sleep(seconds(10)).await;
    assert_eq!(ended(&execute(&client).await), "decision");
    assert_eq!(fake.requests().len(), 3);
}

/// Drops a call after a second, while it waits for an answer.
async fn cancel(lab: &Lab) {
    lab.fake.replies(hangs());
    let before = lab.fake.requests().len();
    let call = call(&lab.client);
    assert!(timeout(seconds(1), call.into_future()).await.is_err());
    assert_eq!(lab.fake.requests().len(), before + 1);
}

#[tokio::test(start_paused = true)]
async fn a_canceled_trial_is_free_for_the_next_call() {
    let lab = lab(|options| options.breaker_threshold(1));
    lab.calls(1, fails(503, "")).await;
    sleep(seconds(10)).await;
    cancel(&lab).await;
    lab.calls(2, decides()).await;
}

#[tokio::test(start_paused = true)]
async fn a_trial_that_nobody_polls_gives_up_its_place() {
    const DECIDED: &str = "decision";
    const FAILED: &str = "response 503 after 1 attempts";
    let reply = |how| if how == DECIDED { decides() } else { fails(503, "") };
    // How the first trial ends once somebody goes on with it, or that it is dropped, how the second
    // one ends, and whether the first one ends before the second.
    for (first_ends, second_ends, first_is_first) in [
        (Some(DECIDED), DECIDED, true),
        (Some(FAILED), DECIDED, true),
        (None, DECIDED, true),
        (Some(FAILED), DECIDED, false),
        (Some(DECIDED), FAILED, false),
    ] {
        println!("{first_ends:?}, {second_ends}, {first_is_first}");
        let lab = lab(|options| options.breaker_threshold(1));
        lab.calls(1, fails(503, "")).await;
        sleep(seconds(10)).await;
        lab.fake.replies(reply(first_ends.unwrap_or(DECIDED)));
        let mut first = Box::pin(call(&lab.client).deadline(seconds(2)).into_future());
        assert!(poll_fn(|cx| Poll::Ready(first.as_mut().poll(cx).is_pending())).await);
        // It keeps the others out for its deadline and one second more.
        sleep(ms(2_999)).await;
        lab.is_open().await;
        sleep(ms(1)).await;
        lab.fake.replies(reply(second_ends).after(seconds(5)));
        let mut second = tokio::spawn(call(&lab.client).into_future());
        sleep(ms(1)).await;
        assert_eq!(lab.fake.requests().len(), 3);

        if !first_is_first {
            assert_eq!(ended(&(&mut second).await.unwrap().unwrap()), second_ends);
        }
        match first_ends {
            Some(how) => assert_eq!(ended(&first.await.unwrap()), how),
            None => drop(first),
        }
        if first_is_first {
            lab.is_open().await;
            assert_eq!(ended(&second.await.unwrap().unwrap()), second_ends);
        }
        if second_ends == DECIDED {
            lab.calls(1, decides()).await;
        } else {
            lab.is_open().await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_canceled_call_leaves_the_count_alone() {
    let lab = lab(|options| options.breaker_threshold(2));
    lab.calls(1, fails(503, "")).await;
    cancel(&lab).await;
    lab.calls(1, fails(503, "")).await;
    lab.is_open().await;
}

#[tokio::test(start_paused = true)]
async fn a_call_from_before_it_opened_neither_closes_it_nor_starts_the_cool_down_over() {
    for (reply, how) in [(decides(), "decision"), (fails(503, ""), "response 503 after 1 attempts")]
    {
        let lab = lab(|options| options.breaker_threshold(1));
        lab.fake.replies(reply.after(seconds(2)));
        let early = tokio::spawn(call(&lab.client).into_future());
        sleep(ms(1)).await;
        lab.calls(1, fails(503, "")).await;
        let opened = Instant::now();
        assert_eq!(ended(&early.await.unwrap().unwrap()), how);
        lab.is_open().await;
        sleep(seconds(10) - opened.elapsed()).await;
        lab.calls(1, decides()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_call_from_before_it_opened_lets_no_second_trial_in() {
    for (reply, canceled) in [(decides(), false), (fails(503, ""), false), (hangs(), true)] {
        let lab = lab(|options| options.breaker_threshold(1).breaker_cooldown(seconds(1)));
        lab.fake.replies(reply.after(seconds(3)));
        let early = tokio::spawn(call(&lab.client).into_future());
        sleep(ms(1)).await;
        lab.calls(1, fails(503, "")).await;
        sleep(seconds(1)).await;
        lab.fake.replies(decides().after(seconds(5)));
        let trial = tokio::spawn(call(&lab.client).into_future());
        sleep(seconds(1)).await;
        if canceled {
            early.abort();
        }
        assert_eq!(early.await.is_err(), canceled);
        lab.is_open().await;
        assert_eq!(ended(&trial.await.unwrap().unwrap()), "decision");
        lab.calls(1, decides()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn each_client_has_its_own_and_a_clone_shares_it() {
    let lab = lab(|options| options.breaker_threshold(1));
    lab.calls(1, fails(503, "")).await;
    lab.is_open().await;
    let result: ExecuteResult<_> = execute(&lab.client.clone()).await;
    assert_eq!(ended(&result), "breaker_open after 0 attempts");
    let (other, _) = connect(vec![decides()]);
    assert_eq!(ended(&execute(&other).await), "decision");
}

#[tokio::test(start_paused = true)]
async fn it_can_be_turned_off() {
    let lab = lab(|options| options.breaker(false).breaker_threshold(1));
    lab.calls(20, fails(503, "")).await;
}
