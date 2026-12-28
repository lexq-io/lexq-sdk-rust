//! What the client makes of LexQ's answers.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio::time::sleep;

use super::support::{A_DECISION, Reply, Then, bytes, drops, fails, raw, read_request};
use super::{PIPE, Pipes, client_on, connect, connect_with, ended, error, execute, seconds};
use crate::contract::MAX_RESPONSE_BYTES;
use crate::{Decision, Error, ExecuteResult, Object, Reason, Source, Value, facts};

/// Makes one attempt that gets the reply.
async fn answered(reply: Reply) -> ExecuteResult<&'static str> {
    let (client, _) = connect_with(vec![reply], |options| options.retries(false));
    execute(&client).await
}

async fn decided(body: &str) -> Decision {
    match answered(raw(200, "", body)).await {
        ExecuteResult::Decision(decision) => decision,
        ExecuteResult::Fallback { error, .. } => panic!("the call ended with {error}"),
    }
}

/// Reads a decision that has these fields besides the three it needs.
async fn decided_with(fields: &str) -> Decision {
    decided(&success(&format!(
        r#""traceId":"t","executedAt":"now","totalProcessingTimeMs":1{fields}"#
    )))
    .await
}

fn success(data: &str) -> String {
    format!(r#"{{"result":"SUCCESS","data":{{{data}}}}}"#)
}

/// The single-group response that the Execution API reference shows
/// (<https://docs.lexq.io/api/execution.md>, "Response"), as the reference writes it.
const DOCUMENTED: &str = r#"{
  "result": "SUCCESS",
  "data": {
    "traceId": "2e31f2b8-...",
    "executedAt": "2026-04-27T09:44:10.512384Z",
    "totalProcessingTimeMs": 3,
    "inputFacts": {
      "userId": "user_abc",
      "paymentAmount": 150000,
      "customerTier": "VIP"
    },
    "inputContexts": {
      "channel": "mobile-app"
    },
    "mutatedFacts": {
      "paymentAmount": 135000
    },
    "generatedVariables": {
      "paymentAmount__delta": -15000
    },
    "executionTraces": [
      {
        "policyGroupId": "01f2b274-...",
        "policyVersionId": "a6062090-...",
        "ruleId": "3b16ced1-...",
        "ruleName": "VIP 10% Discount",
        "matched": true,
        "matchExpression": "(customerTier == 'VIP') && (paymentAmount >= 100000)",
        "generatedActions": [
          {
            "type": "MUTATE_FACT",
            "parameters": { "method": "PERCENTAGE", "operand": 10, "operator": "SUB", "targetVar": "paymentAmount" }
          }
        ]
      }
    ],
    "decisionTraces": [
      {
        "ruleId": "3b16ced1-...",
        "ruleName": "VIP 10% Discount",
        "policyGroupId": "01f2b274-...",
        "policyVersionId": "a6062090-...",
        "status": "SELECTED",
        "reasonCode": "FINAL_WINNER",
        "reasonDetail": null
      }
    ]
  }
}"#;

#[tokio::test(start_paused = true)]
async fn a_decision_holds_every_field_that_lexq_sent() {
    let decision = decided(DOCUMENTED).await;
    let trace = |rest: Object| {
        let mut trace = facts! {
            "policyGroupId": "01f2b274-...",
            "policyVersionId": "a6062090-...",
            "ruleId": "3b16ced1-...",
            "ruleName": "VIP 10% Discount",
        };
        trace.extend(rest);
        trace
    };
    let parameters = facts! {
        "method": "PERCENTAGE", "operand": 10, "operator": "SUB", "targetVar": "paymentAmount",
    };
    let input_facts =
        facts! { "userId": "user_abc", "paymentAmount": 150_000, "customerTier": "VIP" };
    let input_contexts = facts! { "channel": "mobile-app" };
    let mutated_facts = facts! { "paymentAmount": 135_000 };
    let generated_variables = facts! { "paymentAmount__delta": -15_000 };
    let execution_traces = [Value::from(trace(facts! {
        "matched": true,
        "matchExpression": "(customerTier == 'VIP') && (paymentAmount >= 100000)",
        "generatedActions": [facts! { "type": "MUTATE_FACT", "parameters": parameters }],
    }))];
    let decision_traces = [Value::from(trace(facts! {
        "status": "SELECTED", "reasonCode": "FINAL_WINNER", "reasonDetail": Value::Null,
    }))];

    assert_eq!(decision.trace_id(), "2e31f2b8-...");
    assert_eq!(decision.executed_at(), "2026-04-27T09:44:10.512384Z");
    assert_eq!(decision.total_processing_time_ms(), 3);
    assert_eq!(decision.input_facts(), &input_facts);
    assert_eq!(decision.input_contexts(), &input_contexts);
    assert_eq!(decision.mutated_facts(), &mutated_facts);
    assert_eq!(decision.generated_variables(), &generated_variables);
    assert_eq!(decision.execution_traces(), execution_traces);
    assert_eq!(decision.decision_traces(), decision_traces);
    let data = facts! {
        "traceId": "2e31f2b8-...",
        "executedAt": "2026-04-27T09:44:10.512384Z",
        "totalProcessingTimeMs": 3,
        "inputFacts": input_facts,
        "inputContexts": input_contexts,
        "mutatedFacts": mutated_facts,
        "generatedVariables": generated_variables,
        "executionTraces": execution_traces,
        "decisionTraces": decision_traces,
    };
    assert_eq!(decision.data(), &data);
    assert_eq!(decision.into_data(), data);
}

#[tokio::test(start_paused = true)]
async fn what_lexq_leaves_out_or_sends_as_null_is_empty() {
    let null = r#","inputFacts":null,"inputContexts":null,"mutatedFacts":null,"generatedVariables":null,"executionTraces":null,"decisionTraces":null"#;
    for fields in ["", null] {
        let decision = decided_with(fields).await;
        for layer in [
            decision.input_facts(),
            decision.input_contexts(),
            decision.mutated_facts(),
            decision.generated_variables(),
        ] {
            assert!(layer.is_empty(), "{layer:?}");
        }
        assert!(decision.execution_traces().is_empty() && decision.decision_traces().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_decision_takes_what_lexq_may_add() {
    let decision = decided_with(
        r#","later":{"rates":[1.50,1E+400]},"source":"fallback","decisionTraces":[{"status":null},{"status":"ADDED_LATER"}]"#,
    )
    .await;
    let rates = decision.data()["later"].get("rates").and_then(Value::as_list).unwrap();
    let rates: Vec<_> = rates.iter().map(|rate| rate.as_number().unwrap().as_str()).collect();
    assert_eq!(rates, ["1.50", "1E+400"]);
    assert_eq!(decision.data()["source"].as_str(), Some("fallback"));
    let statuses: Vec<_> =
        decision.decision_traces().iter().map(|trace| trace.get("status")).collect();
    assert_eq!(statuses, [Some(&Value::Null), Some(&Value::from("ADDED_LATER"))]);
    assert_eq!(ExecuteResult::<()>::Decision(decision).source(), Source::Lexq);
}

#[tokio::test(start_paused = true)]
async fn a_block_arrives_in_any_layer() {
    for layer in ["inputFacts", "mutatedFacts", "generatedVariables"] {
        let decision = decided_with(&format!(r#","{layer}":{{"isBlocked":true}}"#)).await;
        let blocks =
            [decision.input_facts(), decision.mutated_facts(), decision.generated_variables()]
                .map(|layer| layer.get("isBlocked") == Some(&Value::Bool(true)));
        assert_eq!(blocks.iter().filter(|blocks| **blocks).count(), 1, "{layer}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_processing_time_is_a_whole_number_however_it_is_written() {
    for (written, want) in [
        ("1.2e1", 12),
        ("3.0", 3),
        ("9223372036854775807", i64::MAX),
        ("-9223372036854775808", i64::MIN),
    ] {
        let body = success(&format!(
            r#""traceId":"t","executedAt":"now","totalProcessingTimeMs":{written}"#
        ));
        let decision = decided(&body).await;
        assert_eq!(decision.total_processing_time_ms(), want);
        assert_eq!(decision.data()["totalProcessingTimeMs"].as_number().unwrap().as_str(), written);
    }
}

#[tokio::test(start_paused = true)]
async fn a_decision_can_have_any_2xx_status() {
    for status in [200, 201, 299] {
        assert_eq!(ended(&answered(raw(status, "", A_DECISION)).await), "decision", "{status}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_numbers_in_a_trace_are_exact() {
    let numbers = "[1.50,12345678901234567890.10,1E+400,1e-7]";
    let trace = format!(r#"[{{"parameters":{{"operand":{numbers}}}}}]"#);
    let decision =
        decided_with(&format!(r#","executionTraces":{trace},"decisionTraces":{trace}"#)).await;
    for traces in [decision.execution_traces(), decision.decision_traces()] {
        let operand = traces[0].get("parameters").and_then(|parameters| parameters.get("operand"));
        let read = operand.and_then(Value::as_list).unwrap().iter();
        let read: Vec<_> = read.map(|number| number.as_number().unwrap().as_str()).collect();
        assert_eq!(format!("[{}]", read.join(",")), numbers);
    }
}

/// Returns a JSON list that nests so many levels.
fn nested(levels: usize) -> String {
    "[".repeat(levels) + &"]".repeat(levels)
}

#[tokio::test(start_paused = true)]
async fn answers_that_are_not_decisions() {
    const REDIRECT: &str = ", a redirect, which the client does not follow";
    const WHOLE: &str = "whose totalProcessingTimeMs is not a whole number that fits in 64 bits";
    let good = r#""traceId":"t","executedAt":"now","totalProcessingTimeMs":1"#;
    let timed = |time: &str| {
        success(&format!(r#""traceId":"t","executedAt":"now","totalProcessingTimeMs":{time}"#))
    };
    let with = |field: &str| success(&format!("{good},{field}"));
    let lacks = |problem: &str| format!("200 with result SUCCESS but a decision {problem}");
    let text = |count: usize, letter: &str| letter.repeat(count);
    // The status, the body, the message after "LexQ answered", the code, and the trace ID.
    let cases: Vec<(u16, String, String, &str, &str)> = vec![
        (
            400,
            r#"{"result":"ERROR","errorCode":"P-015","message":"Missing fact: tier","data":{"traceId":"trace_2-A"}}"#.into(),
            "400 P-015: Missing fact: tier".into(),
            "P-015",
            "trace_2-A",
        ),
        (
            200,
            r#"{"result":"ERROR","errorCode":"P-015","message":"m"}"#.into(),
            "200 P-015 without result SUCCESS: m".into(),
            "P-015",
            "",
        ),
        // An answer without a result keeps its code and its message.
        (404, r#"{"errorCode":"P-001","message":"m"}"#.into(), "404 P-001: m".into(), "P-001", ""),
        (
            200,
            r#"{"errorCode":"X-001","message":"m"}"#.into(),
            "200 X-001 without result SUCCESS: m".into(),
            "X-001",
            "",
        ),
        (401, "".into(), "401 with a body that is not JSON".into(), "", ""),
        (302, "".into(), format!("302{REDIRECT}"), "", ""),
        (
            307,
            r#"{"result":"ERROR","errorCode":"X-1","message":"m","data":{"traceId":"t"}}"#.into(),
            format!("307 X-1{REDIRECT}: m"),
            "X-1",
            "t",
        ),
        (300, A_DECISION.into(), format!("300{REDIRECT}"), "", ""),
        (307, A_DECISION.into(), format!("307{REDIRECT}"), "", ""),
        (399, A_DECISION.into(), format!("399{REDIRECT}"), "", ""),
        (502, "<html>secret</html>".into(), "502 with a body that is not JSON".into(), "", ""),
        (200, "[]".into(), "200 with JSON that is not an object".into(), "", ""),
        (200, r#"{"result":"success","data":{}}"#.into(), "200 without result SUCCESS".into(), "", ""),
        (200, r#"{"result":["SUCCESS"],"data":{}}"#.into(), "200 without result SUCCESS".into(), "", ""),
        (500, r#"{"timestamp":1}"#.into(), "500".into(), "", ""),
        (404, A_DECISION.into(), "404 with result SUCCESS, which only a 2xx status can carry".into(), "", ""),
        (500, A_DECISION.into(), "500 with result SUCCESS, which only a 2xx status can carry".into(), "", ""),
        (600, A_DECISION.into(), "600 with result SUCCESS, which only a 2xx status can carry".into(), "", ""),
        (200, r#"{"result":"SUCCESS"}"#.into(), "200 with result SUCCESS but no data".into(), "", ""),
        (200, r#"{"result":"SUCCESS","data":[]}"#.into(), "200 with result SUCCESS but no data".into(), "", ""),
        (200, success(r#""executedAt":"now""#), lacks("without a traceId"), "", ""),
        (200, success(r#""traceId":"""#), lacks("without a traceId"), "", ""),
        (200, success(r#""traceId":7"#), lacks("without a traceId"), "", ""),
        // A trace ID in a success is not one of a failed execution.
        (200, success(r#""traceId":"t""#), lacks("without executedAt"), "", ""),
        (200, success(r#""traceId":"t","executedAt":"""#), lacks("without executedAt"), "", ""),
        (200, timed(r#""1""#), lacks("whose totalProcessingTimeMs is not a number"), "", ""),
        (200, timed("null"), lacks("whose totalProcessingTimeMs is not a number"), "", ""),
        (200, timed("1.5"), lacks(WHOLE), "", ""),
        (200, timed("9223372036854775808"), lacks(WHOLE), "", ""),
        (200, timed("1e999999999"), lacks(WHOLE), "", ""),
        (200, with(r#""inputFacts":[]"#), lacks("whose inputFacts is not an object"), "", ""),
        (200, with(r#""inputContexts":"x""#), lacks("whose inputContexts is not an object"), "", ""),
        (200, with(r#""mutatedFacts":1"#), lacks("whose mutatedFacts is not an object"), "", ""),
        (200, with(r#""generatedVariables":[{}]"#), lacks("whose generatedVariables is not an object"), "", ""),
        (200, with(r#""executionTraces":{}"#), lacks("whose executionTraces is not a list of objects"), "", ""),
        (200, with(r#""decisionTraces":[{},1]"#), lacks("whose decisionTraces is not a list of objects"), "", ""),
        // An error code under another name, of another form, or too long is not kept.
        (400, r#"{"result":"ERROR","code":"P-015","message":"m"}"#.into(), "400: m".into(), "", ""),
        (400, r#"{"result":"ERROR","errorCode":"P 015","message":"m"}"#.into(), "400: m".into(), "", ""),
        (400, r#"{"result":"ERROR","errorCode":"","message":"m"}"#.into(), "400: m".into(), "", ""),
        (400, r#"{"result":"ERROR","errorCode":15,"message":"m"}"#.into(), "400: m".into(), "", ""),
        (400, format!(r#"{{"errorCode":"{}"}}"#, text(33, "A")), "400".into(), "", ""),
        (
            400,
            format!(
                r#"{{"result":"ERROR","errorCode":"{}","data":{{"traceId":"{}"}}}}"#,
                "Aa0-_".repeat(6) + "AA",
                "Bb9-_".repeat(12) + "BBBB"
            ),
            format!("400 {}AA", "Aa0-_".repeat(6)),
            "Aa0-_Aa0-_Aa0-_Aa0-_Aa0-_Aa0-_AA",
            "Bb9-_Bb9-_Bb9-_Bb9-_Bb9-_Bb9-_Bb9-_Bb9-_Bb9-_Bb9-_Bb9-_Bb9-_BBBB",
        ),
        (400, format!(r#"{{"result":"ERROR","data":{{"traceId":"{}"}}}}"#, text(65, "b")), "400".into(), "", ""),
        (400, r#"{"result":"ERROR","data":{"traceId":"a\nb"}}"#.into(), "400".into(), "", ""),
        (400, r#"{"data":{"traceId":"t"}}"#.into(), "400".into(), "", ""),
        // A message becomes one line of bounded length. An unpaired surrogate becomes a space.
        (400, r#"{"message":" \u2003a\n\r\u202eb\u2028 "}"#.into(), "400: a b".into(), "", ""),
        (400, r#"{"message":"a\ud800b\ud83d\ude00\udc00"}"#.into(), "400: a b\u{1f600}".into(), "", ""),
        (400, r#"{"message":"\n"}"#.into(), "400".into(), "", ""),
        (400, r#"{"message":["m"]}"#.into(), "400".into(), "", ""),
        (400, format!(r#"{{"message":"{}"}}"#, text(1000, "a")), format!("400: {}", text(1000, "a")), "", ""),
        (400, format!(r#"{{"message":"{}"}}"#, text(1001, "a")), format!("400: {}...", text(1000, "a")), "", ""),
        // The limits of a body.
        (200, format!(r#"{{"a":{}}}"#, nested(63)), "200 without result SUCCESS".into(), "", ""),
        (200, format!(r#"{{"a":{}}}"#, nested(64)), "200 with a body nested deeper than 64 levels".into(), "", ""),
        (200, format!(r#"{{"a":{}}}"#, text(10_000, "1")), "200 without result SUCCESS".into(), "", ""),
        (200, format!(r#"{{"a":-{}}}"#, text(10_000, "1")), "200 with a number longer than 10000 characters".into(), "", ""),
        (301, text(MAX_RESPONSE_BYTES + 1, " "), format!("301{REDIRECT}"), "", ""),
    ];
    for (status, body, message, code, trace_id) in cases {
        let failed = error(answered(raw(status, "", &body)).await);
        assert_eq!(failed.to_string(), format!("LexQ answered {message}"));
        assert_eq!(
            (failed.reason(), failed.status()),
            (Reason::Response, Some(status)),
            "{message}"
        );
        assert_eq!(failed.error_code().unwrap_or_default(), code, "{message}");
        assert_eq!(failed.trace_id().unwrap_or_default(), trace_id, "{message}");
    }
}

const TOO_LARGE: &str = "LexQ answered 200 with a body larger than 16777216 bytes";

#[tokio::test(start_paused = true)]
async fn a_decision_can_be_as_large_as_the_size_limit() {
    for (size, fits) in [(MAX_RESPONSE_BYTES, true), (MAX_RESPONSE_BYTES + 1, false)] {
        let body = A_DECISION.to_owned() + &" ".repeat(size - A_DECISION.len());
        let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
        let chunked = format!("{head}{size:x}\r\n{body}\r\n0\r\n\r\n");
        for reply in [raw(200, "", &body), bytes(chunked, Then::Listen)] {
            let result = answered(reply).await;
            if fits {
                assert_eq!(ended(&result), "decision");
            } else {
                assert_eq!(error(result).to_string(), TOO_LARGE);
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_body_past_the_size_limit_without_a_length_is_read_no_further() {
    for (header, before, after) in
        [("", "", ""), ("Transfer-Encoding: chunked\r\n", "10000\r\n", "\r\n")]
    {
        let written = Arc::new(AtomicUsize::new(0));
        let count = written.clone();
        let client = client_on(
            Pipes(move |mut stream: DuplexStream| {
                let count = count.clone();
                tokio::spawn(async move {
                    read_request(&mut stream, &mut Vec::new()).await.unwrap();
                    let head = format!("HTTP/1.1 200 OK\r\n{header}\r\n");
                    stream.write_all(head.as_bytes()).await.unwrap();
                    let chunk = format!("{before}{}{after}", " ".repeat(0x10000));
                    // It writes until the client closes the connection.
                    let mut rest = chunk.as_bytes();
                    while let Ok(some) = stream.write(rest).await {
                        count.fetch_add(some, Ordering::Relaxed);
                        rest = if some < rest.len() { &rest[some..] } else { chunk.as_bytes() };
                    }
                });
            }),
            |options| options.retries(false),
        );
        assert_eq!(error(execute(&client).await).to_string(), TOO_LARGE);
        // Whatever still reads gets a second to do so.
        sleep(seconds(1)).await;
        // The last bytes that the server wrote are still in the pipe.
        let past = written.load(Ordering::Relaxed) - MAX_RESPONSE_BYTES;
        assert!((1..=PIPE + 32 * 1024).contains(&past), "{past} bytes past the limit");
    }
}

#[tokio::test(start_paused = true)]
async fn a_body_declared_past_the_size_limit_is_not_read() {
    // The body never comes, so a client that waited for it would run into the deadline.
    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", MAX_RESPONSE_BYTES + 1);
    assert_eq!(error(answered(bytes(head, Then::Hang)).await).to_string(), TOO_LARGE);
}

#[tokio::test(start_paused = true)]
async fn trailers_after_a_body_are_skipped() {
    let length = A_DECISION.len();
    let answer = format!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Later\r\n\r\n{length:x}\r\n{A_DECISION}\r\n0\r\nX-Later: 1\r\n\r\n"
    );
    assert_eq!(ended(&answered(bytes(answer, Then::Listen)).await), "decision");
}

#[tokio::test(start_paused = true)]
async fn interim_answers_are_skipped() {
    let mut answer = "HTTP/1.1 100 Continue\r\n\r\n".repeat(10_000);
    answer += "HTTP/1.1 102 Processing\r\n\r\nHTTP/1.1 199 Later\r\n\r\n";
    // Each has as many header lines as the client takes for one answer, and together they are larger
    // than the head that it takes.
    let link = format!("Link: </{}>\r\n", "a".repeat(3_000));
    answer += &format!("HTTP/1.1 103 Early Hints\r\n{}\r\n", link.repeat(100)).repeat(40);
    answer +=
        &format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{A_DECISION}", A_DECISION.len());
    let (client, fake) = connect(vec![bytes(answer, Then::Listen)]);
    for _ in 0..2 {
        assert_eq!(ended(&execute(&client).await), "decision");
    }
    assert_eq!((fake.requests().len(), fake.state().connections), (2, 1));
}

#[tokio::test(start_paused = true)]
async fn answers_that_are_not_whole() {
    const CLOSED: &str = "the connection closed before the whole answer arrived";
    const FAILED: &str = "the HTTP exchange failed";
    let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    for (answer, want) in [
        (
            "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n"
                .to_owned(),
            "101 Switching Protocols",
        ),
        (String::new(), CLOSED),
        ("HTTP/1.1 200 OK\r\nContent-Length: 1".to_owned(), CLOSED),
        ("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{".to_owned(), CLOSED),
        (format!("{chunked}5\r\n{{"), CLOSED),
        (format!("{chunked}2\r\n{{}}\r\n"), CLOSED),
        ("secret\r\n\r\n".to_owned(), FAILED),
        (format!("{chunked}secret\r\n"), FAILED),
        ("HTTP/1.1 200 OK\r\nsecret\r\n\r\n".to_owned(), FAILED),
        // Heads past the limits of hyper: 100 header lines, and about 400 KB.
        (format!("HTTP/1.1 103 Any\r\n{}\r\n", "X: y\r\n".repeat(101)), FAILED),
        (format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "y".repeat(1 << 20)), FAILED),
    ] {
        let failed = error(answered(bytes(answer.clone(), Then::Close)).await);
        assert_eq!(failed.to_string(), format!("could not reach LexQ: {want}"), "{answer:?}");
        assert_eq!((failed.reason(), failed.status()), (Reason::Connection, None), "{answer:?}");
        assert!(std::error::Error::source(&failed).is_none());
        assert!(!format!("{failed:?}").contains("secret"));
    }
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_ends_with_its_connection_is_whole() {
    let answer = format!("HTTP/1.1 200 OK\r\n\r\n{A_DECISION}");
    let (client, fake) = connect(vec![bytes(answer, Then::Close)]);
    for _ in 0..2 {
        assert_eq!(ended(&execute(&client).await), "decision");
    }
    assert_eq!((fake.requests().len(), fake.state().connections), (2, 2));
}

#[tokio::test(start_paused = true)]
async fn what_is_printed_shows_no_fact() {
    let body = success(
        r#""traceId":"t\n1","executedAt":"now","totalProcessingTimeMs":1,"inputFacts":{"a":"secret"}"#,
    );
    let decision = decided(&body).await;
    assert_eq!(format!("{decision:?}"), r#"Decision { trace_id: "t\n1", .. }"#);
    let result = ExecuteResult::<&str>::Decision(decision);
    assert_eq!(format!("{result:?}"), r#"Decision(Decision { trace_id: "t\n1", .. })"#);
    let held = vec![Some(result)];
    for printed in [format!("{held:?}"), format!("{held:#?}")] {
        assert!(printed.contains("trace_id") && !printed.contains("secret"), "{printed}");
    }

    let failed: Error = error(answered(drops()).await);
    let result = ExecuteResult::Fallback { value: "secret", error: failed };
    assert_eq!(format!("{result:?}"), "Fallback { reason: Connection, .. }");
    assert!(!format!("{:#?}", vec![result]).contains("secret"));

    let failed = error(answered(fails(400, "P-015")).await);
    let mut printed = format!("{failed:?}");
    // The parts that differ from run to run.
    printed = printed.replace(failed.idempotency_key().unwrap(), "<key>");
    printed = printed.replace(&format!("{:?}", failed.attempts()[0].duration), "<duration>");
    assert_eq!(
        printed,
        "Error { reason: Response, message: \"LexQ answered 400 P-015: Something went wrong.\", \
         status: Some(400), error_code: Some(\"P-015\"), trace_id: None, \
         attempts: [Attempt { outcome: Response, status: Some(400), error_code: Some(\"P-015\"), duration: <duration> }], \
         idempotency_key: Some(\"<key>\") }"
    );
}
