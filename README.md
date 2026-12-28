# LexQ Rust SDK

The Rust client for the [LexQ](https://lexq.io) execution API. It needs Rust 1.85 or later
and runs on Tokio. Building it also takes a C compiler, because
[`aws-lc-rs`](https://github.com/aws/aws-lc-rs), the cryptography library that its TLS library
uses, compiles C code.

```sh
cargo add lexq
cargo add tokio --features macros,rt-multi-thread
```

The [Execution API reference](https://docs.lexq.io/api/execution) describes the API this
crate calls, and
[When LexQ Is Slow or Unavailable](https://docs.lexq.io/api/execution#when-lexq-is-slow-or-unavailable)
covers what to do when a call fails.

Your backend sends facts, such as an order's amount, and LexQ evaluates your rules and
returns the decision. This crate makes that call, with four safeguards:

- Every call has a deadline that covers its retries.
- An attempt that times out or hits a temporary error is sent again with the same
  `Idempotency-Key`. If LexQ has already finished an earlier attempt successfully, it
  returns that result instead of running the decision again, unless a fault on LexQ's side
  keeps it from finding that result. LexQ may have run an attempt that timed out, lost its
  connection, or got a `502` or `504`, so these failures share one retry per call. An
  attempt that could not connect, or got back something other than an HTTP answer the
  client can read, such as a `101`, counts as one of them. After a `503`, a `429`, or the
  error code `I-002`, the call tries again while its deadline and the limit of 4 attempts
  allow. In an organization that uses
  [Fail-open](https://docs.lexq.io/glossary#billing-and-infrastructure), LexQ keeps
  running calls through some outages in its own infrastructure. If the first attempt or a
  retry arrives during an outage that keeps LexQ from checking whether the key is already
  in use, a retry that arrives before LexQ has finished an earlier attempt may run the
  decision again and be billed as a new call.
- A circuit breaker stops calling LexQ for a while when calls keep failing.
- Every call requires a fallback, which returns the value your service uses when the call
  fails.

[spec/SPEC.md](https://github.com/lexq-io/lexq-sdk-rust/blob/v0.1.0/spec/SPEC.md) spells out
each safeguard and how the crate reads LexQ's responses. It is an unchanged copy of one
version of the LexQ SDK specification.
[CONTRACT.md](https://github.com/lexq-io/lexq-sdk-rust/blob/v0.1.0/CONTRACT.md) says which
version that is, where the crate does not yet do what that version says, and how the
specification maps onto Rust.

## Usage

Run the client on a server. The crate does not compile for Android, iOS, tvOS, visionOS,
watchOS, OpenHarmony, or a web page, where the API key would reach every user of the app or
the page. Keep the client out of a desktop app, or any other app that runs on its users' own
machines, for the same reason. The crate compiles there, because it cannot tell such an app
from a server.

```rust
use std::env;

use lexq::{ArgumentError, Client, Decimal, ExecuteResult, Value, facts};

/// Returns what to charge for an order, and whether a rule blocked it.
pub async fn charge(
    client: &Client,
    group_id: &str,
    order_id: &str,
    customer_key: &str,
    amount: Decimal,
) -> Result<(Decimal, bool), ArgumentError> {
    let facts = facts! { "paymentAmount": &amount, "customerTier": "VIP" };
    let result = client
        // The closure says what your service does when the call fails: here, charge the full amount.
        .execute(group_id, facts, |_error| amount.clone())
        // A/B routing reads trafficKey from the contexts. In the facts it is ignored.
        // Make it a surrogate key or a keyed hash, never an email address or a phone number.
        // Send it as a string: as JSON numbers, 109 and 109.0 can get different versions.
        .contexts(facts! { "trafficKey": customer_key })
        .idempotency_key(format!("checkout-{order_id}"))
        // An error here means that an argument is out of range.
        .await?;

    let decision = match result {
        ExecuteResult::Decision(decision) => decision,
        // value is what the fallback returned, and error says why the call failed.
        ExecuteResult::Fallback { value, error: _ } => return Ok((value, false)),
    };
    // Store decision.trace_id() with the order.
    // A rule that changed paymentAmount put the new value in mutated_facts.
    let changed = decision.mutated_facts().get("paymentAmount").and_then(Value::as_number);
    let amount = changed.unwrap_or(&amount).clone();
    // A BLOCK action does not fail the call. It sets isBlocked: true in one of the layers.
    let layers = [decision.generated_variables(), decision.mutated_facts(), decision.input_facts()];
    let is_blocked = |value: &Value| value.as_bool() == Some(true);
    let blocked = layers.iter().any(|layer| layer.get("isBlocked").is_some_and(is_blocked));
    // decision.decision_traces() says why each rule LexQ evaluated fired or did not.
    Ok((amount, blocked))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Create one client and share it: its circuit breaker and connections belong to it.
    let client = Client::new(env::var("LEXQ_API_KEY")?)?;

    let amount = "150000".parse()?;
    let (amount, blocked) = charge(&client, "your-group-id", "42", "customer-key", amount).await?;
    println!("charge {amount}, blocked: {blocked}");
    Ok(())
}
```

Awaiting a call gives an `ExecuteResult`, or an `ArgumentError` when an argument is out of
range. An `ExecuteResult` is a `Decision`, or a `Fallback` with the fallback's value and the
error that says why the call failed.

A `Decision` carries LexQ's `data`. `data()` returns every field, including any that LexQ
adds later, and each field that the
[Execution API reference](https://docs.lexq.io/api/execution) shows in `data` for
single-group execution also has a method of its own, in snake case: `trace_id`,
`executed_at`, `total_processing_time_ms`, `input_facts`, `input_contexts`,
`mutated_facts`, `generated_variables`, `execution_traces`, and `decision_traces`. The
facts come in three layers: `input_facts` as LexQ received them, `mutated_facts` with the
new value of each fact the request sent that a rule changed, and `generated_variables` with
the keys the request did not send, such as a `SET_FACT` target. A `MUTATE_FACT` that changes
`paymentAmount` also adds `paymentAmount__delta` to `generated_variables`: the net change
from the value the request sent, not the new value. The method for a layer, the contexts, or
a trace list that LexQ leaves out or sends as `null` returns an empty one.

To send a decision's facts in a later call, take each value from `mutated_facts` or
`generated_variables` when it is there and from `input_facts` otherwise, and leave out
`isBlocked` and the keys that end in `__delta`. LexQ answers `400` (`P-068`) when a key
that ends in `__delta` is directly under `facts`, and the fallback runs. Send an earlier
block under another key, such as `previouslyBlocked`: a request that sends
`isBlocked: true` looks blocked whether or not a rule blocked it.

Every number in a decision's facts, contexts, and traces is a `Decimal` that holds the text
LexQ wrote, so `1.50` stays `1.50`. `total_processing_time_ms` returns an `i64`. `==`, `<`,
and the other comparisons of two `Decimal`s go by value, so `20` equals `20.0`. To calculate
with one, give its text, which `as_str` returns, to a crate that calculates with decimals.
To send an exact amount, pass a `Decimal`: `"150000.50".parse()` makes one. An `f64` goes out
with the shortest digits that read back as the same value, so `0.1` goes out as `0.1` and
`0.0000001` as `1e-7`. NaN or an infinity ends the call with the fallback, because JSON
cannot carry it.
[CONTRACT.md](https://github.com/lexq-io/lexq-sdk-rust/blob/v0.1.0/CONTRACT.md#rules-only-rust-has)
lists the types that facts and contexts can hold. A string such as `"150000"` stays a string,
and when an enabled rule reads a fact registered as NUMBER, LexQ can answer it with `400`
(`P-060`).

To send a fact you have no value for, put `Value::Null` in its place, or an `Option` that is
`None`. LexQ keeps the key, but a condition on a `null` value does not match, even in a rule
that blocks. Make sure the group still decides such a request, as
[When an input is null](https://docs.lexq.io/guides/policy-rules#when-an-input-is-null)
shows. If an enabled rule reads a key that the facts leave out, LexQ answers `400`
(`P-015`) and the call uses the fallback.
[Required vs Optional Facts](https://docs.lexq.io/guides/fact-definitions#required-vs-optional-facts)
says which keys a request must send, and what happens when a `MUTATE_FACT` target is
`null`.

LexQ stores the whole `contexts` object and the idempotency key with the execution, so keep
personal data out of both. An idempotency key is one or more printable ASCII characters
with no space at either end, and LexQ takes up to 255 of them, so hash an ID that is longer
or not ASCII.

By default a call has a 15-second deadline and 10 seconds per attempt. Set a shorter
`deadline` on a call that cannot wait that long. Keep the deadline longer than it takes to
open a connection to LexQ and get an answer: a call that finds no open connection free has
to open one first. The deadline covers every attempt and every wait between them, but not
the fallback. When the deadline runs out after a request was sent, LexQ may still finish and
bill that decision. If it succeeded, repeating the call within 24 hours with the error's
`idempotency_key` returns it instead of running it again, unless a fault on LexQ's side
keeps LexQ from finding it.
[Retrying a Failed Call](https://docs.lexq.io/api/execution#retrying-a-failed-call) says
what a repeat gets otherwise.

Dropping a call before it ends cancels it, as `tokio::time::timeout` and `tokio::select!`
can do. The client closes the connection of the attempt in flight, and the fallback does not
run. LexQ may still finish and bill the decision, and a repeat within 24 hours returns it if
it succeeded, as after a deadline. A canceled call does not report its idempotency key, so
pass your own with `idempotency_key` when a call may be canceled but you still want its
decision.

A call that makes an attempt counts toward the circuit breaker when its deadline runs out,
or its last attempt times out, cannot connect, loses its connection, gets back something
other than an HTTP answer the client can read, such as a `101` that switches protocols, or
gets a 5xx that does not carry `P-003`. `P-003` means an action of one of your rules
failed, not that LexQ is down. By default, after 5 counted calls in a row, calls go
straight to the fallback for 10 seconds, and then one trial call goes through while the
others still get the fallback. If the trial counts, the breaker opens again. If the trial
ends with an answer that does not count, the breaker closes. If the trial makes no attempt
or is canceled, the next call is the trial.

The fallback receives a `&lexq::Error`. `reason` says why the call ended without LexQ's
decision, and `status` and `error_code` return the HTTP status and `errorCode` of the answer
that ended the call, if an answer did. When that answer reports a failed execution that
LexQ recorded, such as one that got `P-015`, `trace_id` returns the trace ID of its record:
store it as you would a decision's `trace_id`. A `500` with `C-004` carries no trace ID.
`attempts` lists every attempt, and `idempotency_key` returns the key the call used, unless
the key itself was refused. The message is one line and can include LexQ's own message.
The client itself puts neither the API key nor a raw response body in it. When the client
refuses a value in the facts or the contexts, the message names it by its key path, such as
`facts.items[3]`, instead of quoting it. The crate logs nothing itself.

A client is safe to use from many tasks and threads at once. Their calls share its circuit
breaker and its connections, and so do the calls of a clone of it. The client keeps a
connection open after an answer. While the Tokio runtime is running, the client closes a
connection that no call uses for 30 seconds. It connects to LexQ directly, not through the
proxy that `HTTPS_PROXY` names. It trusts the root certificates of the operating system,
which it reads once, when it is created. A minimal container image can lack them. Every call
then ends with the fallback. Unless the circuit breaker is open, the error says that the
operating system has no trusted root certificates: add a package such as `ca-certificates` to
the image. The [documentation of the crate](https://docs.rs/lexq) lists every option and its
default.

A new Windows server holds only a few of the root certificates that Windows trusts. Windows
downloads another one when it first checks a certificate that needs it, but the client itself
checks LexQ's certificate. When an error says that this certificate comes from an unknown
authority, let Windows check it once: run `Invoke-WebRequest https://api.lexq.io` in
PowerShell, which reports a `404`, and create the client again.

## Development

The tests need Rust 1.85 or later:

```sh
cargo test --locked
```

They also check that the copies in `spec/` match the SHA-256 values in `spec/spec.lock`,
that `CONTRACT.md` names the version the lock records, and that `src/contract.rs` is what
`UPDATE_CONTRACT=1 cargo test --lib contract` writes from `spec/values.json`.

## Maintenance

I'm Sanghyun Park, and I maintain this package. I write most of it with AI coding
tools, mainly Claude Code. I decide each change, read every commit and diff before I
push it, and merge every pull request myself. Dependabot pushes its own branches to
propose new versions of the CI actions and of the crates this one uses, and I read those
changes before I merge them. The rules for changing the package are in
[CONTRIBUTING.md](https://github.com/lexq-io/lexq-sdk-rust/blob/v0.1.0/CONTRIBUTING.md).

## Security

Report a vulnerability privately, as described in
[SECURITY.md](https://github.com/lexq-io/lexq-sdk-rust/blob/v0.1.0/SECURITY.md).

## License

[Apache-2.0](https://github.com/lexq-io/lexq-sdk-rust/blob/v0.1.0/LICENSE)
