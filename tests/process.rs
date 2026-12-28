//! What a client shares with the rest of its process: the variables that name the trusted
//! certificates, and the output. The calls of these tests run in a process of their own.

mod support;

use std::env;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

use lexq::{Client, ClientBuilder, ExecuteResult, Object, Reason, facts};
use tokio::time::timeout;
use tokio_rustls::rustls::version::TLS13;

use support::authority::{Authority, NOW};
use support::{API_KEY, Fake, Reply, decides, drops, fails, hangs, listen, raw};

/// Runs an ignored test of this file in a process of its own.
fn run(test: &str, set: impl FnOnce(&mut Command)) -> Output {
    let mut command = Command::new(env::current_exe().unwrap());
    command.args([test, "--exact", "--ignored", "--nocapture"]);
    command.env_remove("SSL_CERT_FILE").env_remove("SSL_CERT_DIR");
    set(&mut command);
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    output
}

const BASE_URL: &str = "LEXQ_TEST_BASE_URL";

#[tokio::test]
#[ignore = "other tests start it"]
async fn one_call() {
    let base_url = env::var(BASE_URL).unwrap();
    let client = Client::builder(API_KEY).base_url(base_url).retries(false).build().unwrap();
    println!(
        "<{}>",
        match client.execute("g", Object::new(), |_| ()).await.unwrap() {
            ExecuteResult::Decision(_) => "decision".to_owned(),
            ExecuteResult::Fallback { error, .. } => error.to_string(),
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_trusts_what_the_operating_system_trusts() {
    let authority = Authority::new("A");
    let acceptor = authority.acceptor("127.0.0.1", NOW, &[&TLS13]);
    let fake = Fake::new(vec![decides()]);
    let address = listen(move |stream| {
        let (acceptor, fake) = (acceptor.clone(), fake.clone());
        tokio::spawn(async move {
            if let Ok(stream) = acceptor.accept(stream).await {
                fake.serve(stream).await;
            }
        });
    });
    let base_url = format!("https://{}", address.await);

    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let own = folder.join("own-roots.pem");
    std::fs::write(&own, &authority.pem).unwrap();
    let none = folder.join("no-roots.pem");
    std::fs::write(&none, "").unwrap();
    for (file, want) in [
        (Some(&own), "decision"),
        (
            Some(&none),
            "could not reach LexQ: the operating system has no trusted root certificates",
        ),
        // The real store of this machine does not hold the authority of this test.
        (
            None,
            "could not reach LexQ: the certificate of the server comes from an unknown authority",
        ),
    ] {
        let output = tokio::task::block_in_place(|| {
            run("one_call", |command| {
                command.env(BASE_URL, &base_url);
                if let Some(file) = file {
                    command.env("SSL_CERT_FILE", file);
                }
            })
        });
        let printed = String::from_utf8_lossy(&output.stdout);
        assert!(printed.contains(&format!("<{want}>")), "{printed} without {want}");
    }
}

#[cfg(unix)]
#[test]
fn a_call_in_a_process_that_can_start_no_thread() {
    for (base_url, want) in [
        ("http://localhost:1", "the process could start no thread for the DNS lookup"),
        // An IP address needs no lookup.
        ("http://127.0.0.1:1", "connection refused"),
    ] {
        let output = run("one_call", |command| {
            // The operating system refuses a thread with a stack of this size.
            command.env(BASE_URL, base_url).env("RUST_MIN_STACK", (1u64 << 60).to_string());
        });
        let printed = String::from_utf8_lossy(&output.stdout);
        assert!(printed.contains(&format!("<could not reach LexQ: {want}>")), "{printed}");
    }
}

/// Makes a call that ends in the given way.
async fn ends(
    reply: Reply,
    set: fn(ClientBuilder) -> ClientBuilder,
    facts: Object,
    want: Option<Reason>,
) {
    let base_url = Fake::new(vec![reply]).listen().await;
    let client = set(Client::builder(API_KEY).base_url(base_url)).build().unwrap();
    let result = client.execute("g", facts, |_| ()).await.unwrap();
    let reason = match &result {
        ExecuteResult::Decision(_) => None,
        ExecuteResult::Fallback { error, .. } => Some(error.reason()),
    };
    assert_eq!(reason, want);
}

#[tokio::test]
#[ignore = "the next test starts it"]
async fn a_call_for_every_end() {
    const SHORT: Duration = Duration::from_millis(100);
    let as_it_is: fn(ClientBuilder) -> ClientBuilder = |options| options;
    let none = Object::new;
    print!("<");
    ends(decides(), as_it_is, none(), None).await;
    ends(hangs(), |options| options.deadline(SHORT), none(), Some(Reason::Deadline)).await;
    ends(hangs(), |options| options.attempt_timeout(SHORT), none(), Some(Reason::Timeout)).await;
    ends(drops(), as_it_is, none(), Some(Reason::Connection)).await;
    ends(raw(200, "", "<html>"), as_it_is, none(), Some(Reason::Response)).await;
    ends(fails(503, ""), as_it_is, none(), Some(Reason::Response)).await;
    ends(decides(), as_it_is, facts! { "a": f64::NAN }, Some(Reason::InvalidInput)).await;

    let client = Client::builder(API_KEY).base_url(Fake::new(vec![hangs()]).listen().await);
    let client = client.breaker_threshold(1).deadline(SHORT).build().unwrap();
    // This call is canceled, on a slow machine too.
    let call = client.execute("g", none(), |_| ()).deadline(Duration::from_secs(60));
    assert!(timeout(SHORT / 2, call).await.is_err());
    assert!(client.execute("", none(), |_| ()).await.is_err());
    for want in [Reason::Deadline, Reason::BreakerOpen] {
        let result = client.execute("g", none(), |_| ()).await.unwrap();
        assert!(matches!(result, ExecuteResult::Fallback { error, .. } if error.reason() == want));
    }
    print!(">");
}

#[test]
fn a_client_prints_nothing() {
    let output = run("a_call_for_every_end", |_| {});
    let printed = String::from_utf8(output.stdout).unwrap();
    assert!(printed.contains("<>"), "{printed}");
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
}
