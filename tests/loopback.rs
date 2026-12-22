//! The client on real sockets, through nothing but its public API.

mod support;

use std::future::{Future, IntoFuture};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Waker};
use std::time::Duration;

use lexq::{Client, Error, ExecuteResult, Object, Outcome, Reason, facts};
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Runtime};
use tokio::time::{sleep, timeout};

use support::{API_KEY, Fake, decides, echo, hangs, listen};

/// Returns a client without retries.
fn client(base_url: impl Into<String>) -> Client {
    Client::builder(API_KEY).base_url(base_url).retries(false).build().unwrap()
}

/// Returns the error of a call to a server that cannot answer.
async fn error(client: &Client) -> Error {
    match client.execute("g", Object::new(), |_| ()).await.unwrap() {
        ExecuteResult::Fallback { error, .. } => error,
        ExecuteResult::Decision(decision) => panic!("the call got {decision:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn calls_at_the_same_time_get_their_own_answers() {
    let connections = Arc::new(AtomicUsize::new(0));
    let count = connections.clone();
    let address = listen(move |stream| {
        count.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(echo(stream));
    });
    let client = client(format!("http://{}", address.await));
    let tasks: Vec<_> = (0..8)
        .map(|task| {
            let client = client.clone();
            tokio::spawn(async move {
                for call in 0..50 {
                    let facts = facts! { "task": task, "call": call };
                    let result = client.execute("g", facts.clone(), |_| ()).await.unwrap();
                    let ExecuteResult::Decision(decision) = result else {
                        panic!("the call ended with {result:?}");
                    };
                    assert_eq!(decision.input_facts(), &facts);
                }
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
    // A task makes its calls one after another, so there are at most 8 calls at once.
    let connections = connections.load(Ordering::Relaxed);
    assert!((1..=8).contains(&connections), "{connections} connections");
}

#[test]
fn a_client_moves_from_one_runtime_to_another() {
    let fake = Fake::new(vec![decides()]);
    let server = Runtime::new().unwrap();
    let client = client(server.block_on(fake.listen()));
    for _ in 0..2 {
        // The connections of a runtime stop working when it shuts down.
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        for _ in 0..2 {
            let result = runtime.block_on(client.execute("g", Object::new(), |_| ()).into_future());
            assert!(matches!(result, Ok(ExecuteResult::Decision(_))), "{result:?}");
        }
    }
    assert_eq!((fake.requests().len(), fake.state().connections), (4, 2));
}

#[test]
fn a_call_needs_a_runtime_with_both_drivers() {
    let client = client("http://127.0.0.1:1");
    let panics = |call: &mut dyn FnMut()| catch_unwind(AssertUnwindSafe(call)).is_err();
    let call = || client.execute("g", Object::new(), |_| ()).into_future();
    assert!(panics(&mut || {
        _ = pin!(call()).poll(&mut Context::from_waker(Waker::noop()));
    }));
    let run = |options: &mut Builder| _ = options.build().unwrap().block_on(call()).unwrap();
    assert!(panics(&mut || run(&mut Builder::new_current_thread())));
    assert!(panics(&mut || run(Builder::new_current_thread().enable_time())));
    assert!(panics(&mut || run(Builder::new_current_thread().enable_io())));
    run(Builder::new_current_thread().enable_io().enable_time());
}

#[tokio::test]
async fn a_dropped_call_closes_its_connection() {
    let fake = Fake::new(vec![hangs()]);
    let client = client(fake.listen().await);
    let call = client.execute("g", Object::new(), |_| panic!("the fallback ran"));
    tokio::select! {
        result = call.into_future() => panic!("the call ended with {result:?}"),
        // This drops the call.
        () = until(|| fake.requests().len() == 1) => {}
    }
    until(|| fake.state().open == 0).await;
}

/// Waits until the condition holds.
async fn until(holds: impl Fn() -> bool) {
    let held = async {
        while !holds() {
            sleep(Duration::from_millis(1)).await;
        }
    };
    timeout(Duration::from_secs(10), held).await.expect("the condition never held");
}

#[tokio::test]
async fn an_ipv6_address() {
    let fake = Fake::new(vec![decides()]);
    let Ok(listener) = TcpListener::bind("[::1]:0").await else {
        eprintln!("this machine has no IPv6, so this test checked nothing");
        return;
    };
    let address = listener.local_addr().unwrap();
    let lexq = fake.clone();
    tokio::spawn(async move { lexq.serve(listener.accept().await.unwrap().0).await });
    let result = client(format!("http://{address}")).execute("g", Object::new(), |_| ()).await;
    assert!(matches!(result, Ok(ExecuteResult::Decision(_))), "{result:?}");
    assert_eq!(fake.requests()[0].header("host"), address.to_string());
}

#[tokio::test]
async fn a_port_where_nothing_listens() {
    let failed = error(&client("http://127.0.0.1:1")).await;
    assert_eq!(failed.to_string(), "could not reach LexQ: connection refused");
    assert_eq!(failed.reason(), Reason::Connection);
    assert_eq!(failed.attempts()[0].outcome, Outcome::Connection);
}

#[tokio::test]
async fn a_host_without_an_address() {
    // RFC 6761 keeps every name that ends in .invalid without an address.
    let failed = error(&client("https://lexq.invalid")).await;
    assert_eq!(failed.to_string(), "could not reach LexQ: the DNS lookup failed");
    assert_eq!(failed.reason(), Reason::Connection);
}
