//! What goes out, and what the client refuses to send or to start with.

use std::error::Error as _;
use std::time::Duration;

use super::support::{API_KEY, decides, echo, fails};
use super::{Pipes, call, client_on, connect, connect_with, ended, error, fallback, seconds};
use crate::{Client, ClientBuilder, Decimal, ExecuteResult, Object, Reason, facts};

#[tokio::test(start_paused = true)]
async fn the_request() {
    let (client, fake) = connect(vec![decides()]);
    let call = client.execute("group-1", facts! { "amount": 1 }, fallback);
    assert_eq!(ended(&call.idempotency_key("key-1").await.unwrap()), "decision");
    let requests = fake.requests();
    assert_eq!(requests[0].line, "POST /api/v1/execution/groups/group-1 HTTP/1.1");
    let headers = requests[0].headers.iter().map(|(name, value)| (name.as_str(), value.as_str()));
    assert_eq!(
        headers.collect::<Vec<_>>(),
        [
            ("accept", "application/json"),
            ("content-length", "22"),
            ("content-type", "application/json"),
            ("host", "localhost"),
            ("idempotency-key", "key-1"),
            ("user-agent", concat!("lexq-sdk-rust/", env!("CARGO_PKG_VERSION"))),
            ("x-api-key", API_KEY),
        ]
    );
    assert_eq!(requests[0].body, r#"{"facts":{"amount":1}}"#);
}

#[tokio::test(start_paused = true)]
async fn the_contexts_go_out_when_the_call_has_them() {
    for (contexts, want) in [
        (None, r#"{"facts":{}}"#),
        (Some(Object::new()), r#"{"facts":{},"contexts":{}}"#),
        (Some(facts! { "trafficKey": "k" }), r#"{"facts":{},"contexts":{"trafficKey":"k"}}"#),
    ] {
        let (client, fake) = connect(vec![decides()]);
        let mut call = call(&client);
        if let Some(contexts) = contexts {
            call = call.contexts(contexts);
        }
        _ = call.await.unwrap();
        assert_eq!(fake.requests()[0].body, want);
    }
}

/// LexQ checks these limits, and its answer names the one that a request is past.
#[tokio::test(start_paused = true)]
async fn what_is_past_a_limit_that_lexq_checks_goes_out() {
    let long_number = format!("{}.{}", "1".repeat(35), "1".repeat(35));
    let facts = facts! {
        "list": vec![0; 1_001],
        "text": "t".repeat(4_097),
        ("k".repeat(257)): 1,
        "number": long_number.parse::<Decimal>().unwrap(),
        "wide": "w".repeat(1 << 20),
    };
    let (client, fake) = connect(vec![decides()]);
    let call = client.execute("g", facts.clone(), fallback).contexts(facts);
    assert_eq!(ended(&call.await.unwrap()), "decision");
    let facts = [
        format!(r#""{}":1"#, "k".repeat(257)),
        format!(r#""list":[0{}]"#, ",0".repeat(1_000)),
        format!(r#""number":{long_number}"#),
        format!(r#""text":"{}""#, "t".repeat(4_097)),
        format!(r#""wide":"{}""#, "w".repeat(1 << 20)),
    ];
    let facts = facts.join(",");
    let want = format!(r#"{{"facts":{{{facts}}},"contexts":{{{facts}}}}}"#);
    assert!(fake.requests()[0].body == want, "the request changed what it holds");
}

#[tokio::test(start_paused = true)]
async fn the_path_and_the_host() {
    for (base, group_id, host, path) in [
        (
            "http://localhost",
            "a b/c?d#e%f+g~\u{20ac};h,i",
            "localhost",
            "/api/v1/execution/groups/a%20b%2Fc%3Fd%23e%25f%2Bg~%E2%82%AC%3Bh%2Ci",
        ),
        ("http://localhost", "...", "localhost", "/api/v1/execution/groups/..."),
        ("http://localhost", "%2F", "localhost", "/api/v1/execution/groups/%252F"),
        ("http://localhost/", "g", "localhost", "/api/v1/execution/groups/g"),
        ("http://localhost/a%2Fb/c//", "g", "localhost", "/a%2Fb/c/api/v1/execution/groups/g"),
        ("http://localhost:", "g", "localhost", "/api/v1/execution/groups/g"),
        ("http://LocalHost:8080", "g", "LocalHost:8080", "/api/v1/execution/groups/g"),
        ("http://[::1]:8080/", "g", "[::1]:8080", "/api/v1/execution/groups/g"),
        ("https://api.example.com/v", "g", "api.example.com", "/v/api/v1/execution/groups/g"),
    ] {
        let (client, fake) = connect_with(vec![decides()], |options| options.base_url(base));
        _ = client.execute(group_id, Object::new(), fallback).await.unwrap();
        let requests = fake.requests();
        assert_eq!((requests[0].header("host"), requests[0].path()), (host, path), "{base}");
    }
}

#[tokio::test(start_paused = true)]
async fn idempotency_keys() {
    const PRINTABLE: &str = "the idempotency key must be printable ASCII with no space at either end, \
        so a header carries it unchanged. Hash an ID that is not ASCII first";
    let longer_than_lexq_takes = "k".repeat(300);
    for key in ["a b~!", longer_than_lexq_takes.as_str()] {
        let (client, fake) = connect(vec![decides()]);
        let call = call(&client).idempotency_key(key);
        assert_eq!(ended(&call.await.unwrap()), "decision");
        assert_eq!(fake.requests()[0].header("idempotency-key"), key);
    }
    for (key, want) in [
        ("", "the idempotency key is empty"),
        (" ", PRINTABLE),
        (" a", PRINTABLE),
        ("a ", PRINTABLE),
        ("a\nb", PRINTABLE),
        ("a\tb", PRINTABLE),
        ("\u{e9}", PRINTABLE),
        ("a\u{7f}", PRINTABLE),
    ] {
        let (client, fake) = connect(vec![decides()]);
        let call = call(&client).idempotency_key(key);
        let failed = error(call.await.unwrap());
        assert_eq!((failed.reason(), failed.to_string().as_str()), (Reason::InvalidInput, want));
        assert_eq!((failed.idempotency_key(), failed.attempts().len()), (None, 0), "{key:?}");
        assert_eq!(
            failed.source().unwrap().to_string(),
            "an idempotency key is printable ASCII with no space at either end"
        );
        assert_eq!(fake.state().connections, 0);
    }
}

#[tokio::test(start_paused = true)]
async fn a_refused_value_is_named_by_its_key_path_and_not_quoted() {
    let (client, fake) = connect(vec![decides()]);
    let facts = facts! { "items": vec![1.0, f64::NEG_INFINITY] };
    let call = client.execute("g", facts, fallback).idempotency_key("key-1");
    let failed = error(call.await.unwrap());
    assert_eq!(failed.reason(), Reason::InvalidInput);
    assert_eq!(failed.to_string(), "facts.items[1] is -Infinity, which JSON cannot carry");
    assert_eq!(failed.source().unwrap().to_string(), "-Infinity, which JSON cannot carry");
    assert_eq!((failed.idempotency_key(), failed.attempts().len()), (Some("key-1"), 0));
    assert_eq!((failed.status(), failed.error_code(), failed.trace_id()), (None, None, None));
    assert_eq!(fake.state().connections, 0);
}

#[tokio::test(start_paused = true)]
async fn numbers_come_back_as_they_went_out() {
    let client = client_on(Pipes(|stream| _ = tokio::spawn(echo(stream))), |options| options);
    let written = [
        "1234567890123456789012345678901234567890.0123456789",
        "1.50",
        "1E+400",
        "0.0000001",
        "-0.0",
        "1e-7",
        "150000",
    ];
    let numbers = written.map(|number| number.parse::<Decimal>().unwrap());
    let call = client.execute("g", facts! { "numbers": numbers }, fallback);
    let ExecuteResult::Decision(decision) = call.await.unwrap() else { panic!("no decision") };
    let numbers = decision.input_facts()["numbers"].as_list().unwrap().iter();
    let read: Vec<_> = numbers.map(|number| number.as_number().unwrap().as_str()).collect();
    assert_eq!(read, written);

    // What a decision holds goes out again with the same text.
    let call = client.execute("g", decision.input_facts().clone(), fallback);
    let ExecuteResult::Decision(again) = call.await.unwrap() else { panic!("no decision") };
    let numbers = again.input_facts()["numbers"].as_list().unwrap().iter();
    let read: Vec<_> = numbers.map(|number| number.as_number().unwrap().as_str()).collect();
    assert_eq!(read, written);
}

#[test]
fn options_out_of_range() {
    type Set = fn(ClientBuilder) -> ClientBuilder;
    let cases: [(Set, &str); 5] = [
        (|c| c.deadline(Duration::ZERO), "the deadline must be more than 0"),
        (|c| c.deadline(Duration::MAX), "the deadline is longer than 292 years"),
        (|c| c.attempt_timeout(Duration::ZERO), "the attempt timeout must be more than 0"),
        (|c| c.breaker_threshold(0), "the breaker threshold must be at least 1"),
        (|c| c.breaker_cooldown(Duration::ZERO), "the breaker cool-down must be more than 0"),
    ];
    for (set, want) in cases {
        let failed = set(Client::builder(API_KEY)).build().unwrap_err();
        assert_eq!(failed.to_string(), want);
    }
    for api_key in ["", "a secret", " key", "key\n", "k\u{20ac}y", "key\0", "key\u{7f}"] {
        let failed = Client::new(api_key).unwrap_err();
        let want = "the API key must be a LexQ API key: printable ASCII with no spaces";
        assert_eq!(failed.to_string(), want, "{api_key:?}");
        assert!(!format!("{failed:?}").contains("secret"));
    }
}

#[tokio::test(start_paused = true)]
async fn nothing_prints_the_api_key() {
    let (client, _) = connect_with(vec![fails(401, "A-003")], |options| {
        assert_eq!(format!("{options:?}"), "ClientBuilder { .. }");
        options.deadline(seconds(1))
    });
    assert_eq!(format!("{client:?}"), "Client { .. }");
    // hyper then leaves the value out of what it prints.
    assert!(client.0.transport.headers["x-api-key"].is_sensitive());
    let call = client.execute("g", facts! { "a": "secret" }, fallback);
    assert_eq!(format!("{call:?}"), "Execute { .. }");
    let call = std::future::IntoFuture::into_future(call);
    assert_eq!(format!("{call:?}"), "Execution { .. }");
    let failed = error(call.await.unwrap());
    assert!(!format!("{failed:?} {failed}").contains(API_KEY));
}
