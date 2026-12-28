# Client contract

The Rust client follows v0.3.0 of the LexQ SDK specification. The specification's version
numbers are separate from the client's. [spec/SPEC.md](spec/SPEC.md) is an unchanged copy
of that version and says what the client must do when it calls LexQ. This file lists where
the client does not yet do what that version says, and it maps the specification onto Rust.

## Not followed yet

Until an item is closed, the client does what the item says instead.

- **Unpaired surrogates** ([Sending a request](spec/SPEC.md#sending-a-request)): a Rust
  `String` is UTF-8, which has no form for an unpaired surrogate. The client reads the escape
  of one in a response, such as `\ud800`, as U+FFFD, the replacement character, so the text
  differs from the one LexQ sent.
- **Where the client starts** ([Sending a request](spec/SPEC.md#sending-a-request)): the
  crate does not compile for WebAssembly, on a server or anywhere else.
- **Early answers** ([Connections](spec/SPEC.md#connections)): a server can answer before it has
  the whole request and then close the connection. An operating system can drop such an answer
  before the client reads it, and the attempt then fails as `connection`. In the client's tests,
  Linux and macOS never do that.
- **An answer that no request asked for** ([Connections](spec/SPEC.md#connections)): before the
  client uses an open connection again, it checks whether such an answer has arrived there. The
  check needs one more file descriptor for a moment. When the process has none left, the client
  can fail to notice the answer, and the next call then takes it for its own.

## Language mapping

| What the specification leaves to each SDK | The Rust client |
|---|---|
| The shape of a call | `Client::execute` takes the group ID, the facts, and the fallback. It returns an `Execute`, which has methods for the other options and makes the call when it is awaited. There is no blocking form. The output is a `Result` whose `Ok` holds an `ExecuteResult`, an enum: `Decision` holds LexQ's decision, and `Fallback` holds the fallback's value and the error. The fallback is a closure that runs in the task that awaits the call, and a panic in it goes on to that task. It is a parameter, so a call without one does not compile, and a documentation test fails if the compiler accepts such a call. |
| The error type, and how a programming error is reported | The fallback receives an `&Error`. A programming error is an `ArgumentError`, which comes back in the `Err` of a `Result` before anything is sent. `Client::new` and `ClientBuilder::build` return one for an API key or a base URL the client cannot use, a deadline of 0 or of more than `i64::MAX` nanoseconds, and an attempt timeout, a breaker threshold, or a cool-down of 0. A call returns one for such a deadline, and for a group ID that the specification rules out or that is too long for a URL. An argument of the wrong type does not compile. |
| How it writes the reasons and the two values of `source` | As the variants of two enums: `Reason` has `BreakerOpen`, `InvalidInput`, `Deadline`, `Timeout`, `Connection`, and `Response`, and `Source` has `Lexq` and `Fallback`. `as_str` gives the text that the specification uses, such as `breaker_open`. A later version of the client can add a `Reason`, so the enum is `#[non_exhaustive]`, and a `match` on one needs a `_` arm. |
| The exact decimal type, and how to compare two numbers by value | `Decimal`, a type of this crate that holds the text LexQ wrote, so `1.50` stays `1.50`. Rust's standard library has no decimal type. `==`, `<`, and the other comparisons go by value, so `20` equals `20.0`, and equal numbers have the same hash. A `Decimal` does no arithmetic. `as_str` gives its text to a crate that does, `i64::try_from(&number)` and its like convert a whole number, and `to_f64` gives the nearest `f64`. `total_processing_time_ms` returns an `i64`. |
| The text it writes for a number that carries no text of its own | An `f64` or an `f32` goes out with the shortest digits that read back as the same value of its type, laid out as JavaScript writes a number. So `0.1` goes out as `0.1`, `150000.0` as `150000`, `0.000001` as `0.000001`, `0.0000001` as `1e-7`, `1e20` as `100000000000000000000`, `1e21` as `1e+21`, and negative zero as `0`. An integer goes out as its decimal digits. |
| The cancellation mechanism | Dropping the future of the call, as `tokio::time::timeout`, `tokio::select!`, and aborting its task do. The client closes the connection of the attempt in flight, and the fallback does not run. A dropped future has no output, so nothing reports the cancellation. |
| Where it refuses to start | The compiler refuses the crate where `target_os` is `android`, `ios` (Mac Catalyst included), `tvos`, `visionos`, or `watchos`, where `target_env` is `ohos`, and on WebAssembly, as in a web page. A desktop app looks like a server to the compiler, so the crate compiles there, and the documentation says to keep the client out of desktop apps. |
| How a field LexQ adds later reaches the caller | `Decision::data` returns every field of LexQ's `data`, nested objects and lists included, so a field LexQ adds, even one inside a trace, reaches the caller before the client names it. When a later release gives such a field a method of its own, the method returns an `Option`, which is `None` where LexQ leaves the field out or sends `null`. A trace is an `Object`, so any value of a LexQ enum, `null` included, arrives in it. |
| Which collections it refuses because it cannot rely on their order | `HashSet`, whose order can differ between two sets with the same elements. The client makes a JSON list only of a `Vec`, a slice, or an array, so passing a set, even a `BTreeSet`, or an iterator does not compile, and a documentation test fails if the compiler accepts a `HashSet`. A `HashMap` or a `BTreeMap` goes out as a JSON object, with its keys sorted. |
| Which key names could change how its own objects behave or which types its parser creates, and how it keeps them ordinary keys | None. The client reads each JSON object into an `Object`, which maps keys to values, so a key only ever names an entry of a map. |
| How one client is shared across concurrent calls | A service creates one client and shares it, by reference or as clones. A clone is cheap, and shares the breaker and the open connections of the client it was made from. `Client` is `Send` and `Sync`, so calls can run on many tasks and threads at once. |
| The version of HTTP it uses with LexQ, and how it follows [Connections](spec/SPEC.md#connections) | HTTP/1.1 only. See **HTTP** under [Rules only Rust has](#rules-only-rust-has). |
| Any rule that only its language has | See [Rules only Rust has](#rules-only-rust-has). |

## Rules only Rust has

**Values.** The facts and contexts hold values of the enum `Value`. `From` makes one from a
`bool`, an integer, an `f64` or `f32`, a `Decimal`, a `String` or `&str`, an `Option`, a `Vec`,
a slice, an array, an `Object`, and a `HashMap` or `BTreeMap` whose keys are strings. Passing
a type without such a conversion does not compile.

- `None` goes out as `null`, and a `Vec<u8>` as a list of numbers.
- NaN and the infinities become `Value::NotFinite`. A call whose facts or contexts hold one ends
  as `invalid_input`, and the error names the value by its key path.
- A `Decimal` parses only a number as JSON writes one, so `.5`, `+1`, and `1_000` are errors.
- An `Object` has each key once, and the last value of a repeated key counts. Its keys go out
  sorted, so the order in which they were added does not change the bytes.
- The text of a Rust string has no unpaired surrogate, so none can go out.

**Printing.** With `{:?}` or `{:#?}`, a `Decision` prints only its trace ID, and an `ExecuteResult`
only the name of its variant with the trace ID or the reason. That holds inside another value too,
such as a `Vec`. Neither has a `Display`, so `{}` does not compile. A `Value`, an `Object`, and a
`Decimal` print what they hold, so printing a layer of a decision writes facts. A `Client` and a
`ClientBuilder` never print the API key.

**Polling.** A call goes on only while something polls its future. When nothing polls the trial
call of the circuit breaker, it keeps its place until one second after its deadline. From then on,
another call can be the trial.

**HTTP.** The client opens and keeps its own connections, and `hyper` reads and writes HTTP/1.1
on them.

- `hyper`'s connections follow no redirect and send no request again, so every attempt is one
  that the client counts.
- The client uses HTTP/1.1 only. Over HTTP/2, all calls of a client would share one connection,
  and every one of them would wait when a network device drops it.
- The client connects to LexQ directly. It ignores `HTTPS_PROXY` and has no option for a proxy.
- When a host has several addresses, the client tries them in turn, IPv6 and IPv4 alternating.
  When one fails, or has not answered after 250 ms, the client starts on the next.
- The operating system looks up the addresses of a host name, in a thread that the client starts
  for each lookup. Nothing stops a lookup, so one that gets no answer goes on after its attempt has
  ended. A client has at most 16 lookups running at once, and an attempt that needs another waits
  for its turn within its timeout.
- When an open connection breaks, brings a `101`, or brings no whole answer in time, or when the
  answer is a `502` or `504` without `I-002`, each later attempt of the call opens a new
  connection. One that was open before can be broken too, and the call has no second retry for
  that. When the connection that failed was one the client had kept, the client also closes the
  unused connections that have had no answer since the failed attempt began. A canceled attempt
  closes no other connection.
- Once any part of an answer arrives on a connection that no attempt is using, the client does
  not use that connection again, except as [Not followed yet](#not-followed-yet) says. Over
  HTTP/1.1, an answer does not say which request it is for, so the client cannot recognize an
  answer that nobody asked for once the next request is on its way.
- `hyper` reads at most 100 header lines of an answer, and about 400 KB of them. An interim answer
  such as a `103` counts as an answer of its own. An attempt whose answer goes past either limit
  ends as `connection`.
- A call that opens a connection waits for that one, even when another becomes free. A connection
  that is still opening closes when its attempt ends.
- The client keeps up to 64 connections open between calls. A connection stays with the Tokio
  runtime that opened it, and calls on another runtime open their own. While its runtime is
  running, the client closes a connection that no call uses for 30 seconds. Once the runtime has
  shut down, the connection can stay open until the client is dropped.
- A call needs a Tokio runtime with its I/O and time drivers on, as `#[tokio::main]` makes. It
  panics without one.

**TLS.** `rustls` secures the connections, with TLS 1.2 or 1.3 and the algorithms of its default
library, `aws-lc-rs`.

- The client trusts the root certificates of the operating system. It reads them once, when it
  is built. When the environment variable `SSL_CERT_FILE` or `SSL_CERT_DIR` is set, it reads
  those that the variables name instead.
- Windows downloads a root certificate when it first checks a certificate that needs it. The
  client checks a certificate itself, so it trusts only the roots that Windows holds when the
  client is built.
- When there is no root certificate, the client starts all the same. Every call to an `https`
  URL then ends as `connection`, or as `breaker_open` while the circuit breaker is open.

**Text.** The standard library cannot recognize format characters (`Cf`), so the client has a
table of those in Unicode 18. The table also holds the code points that Unicode keeps for
invisible characters it may add.
