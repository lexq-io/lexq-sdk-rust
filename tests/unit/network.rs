//! Real connections, with TLS on them and without.

use std::future::pending;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, SystemTime};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::Barrier;
use tokio::time::{pause, resume, sleep, timeout};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::RootCertStore;
use tokio_rustls::rustls::version::{TLS12, TLS13};

use super::connections::answer_early;
use super::support::authority::{Authority, NOW};
use super::support::{API_KEY, Fake, decides, listen, read_request};
use super::{ended, error, execute, fallback, ms, seconds};
use crate::base_url::BaseUrl;
use crate::network::{Connect, Network, connect_to_any, in_turns, name};
use crate::{Client, ClientBuilder, Decimal, Object, Reason, facts};

/// Serves decisions over TLS.
async fn serve(acceptor: TlsAcceptor) -> (SocketAddr, Arc<Fake>) {
    let fake = Fake::new(vec![decides()]);
    let lexq = fake.clone();
    let address = listen(move |stream| {
        let (acceptor, lexq) = (acceptor.clone(), lexq.clone());
        tokio::spawn(async move {
            if let Ok(stream) = acceptor.accept(stream).await {
                assert_eq!(stream.get_ref().1.alpn_protocol(), Some(b"http/1.1".as_slice()));
                lexq.serve(stream).await;
            }
        });
    });
    (address.await, fake)
}

fn client(base_url: String, roots: RootCertStore) -> Client {
    client_with(|options| options, base_url, &roots)
}

fn client_with(
    options: impl FnOnce(ClientBuilder) -> ClientBuilder,
    base_url: String,
    roots: &RootCertStore,
) -> Client {
    let options = options(Client::builder(API_KEY).base_url(base_url).retries(false));
    let network = |base: &_| Ok(Box::new(Network::new(base, || roots.clone())?) as Box<_>);
    options.build_on(network, SystemTime::now).unwrap()
}

#[tokio::test]
async fn a_server_with_a_trusted_certificate_for_the_host() {
    let authority = Authority::new("A");
    for versions in [[&TLS12], [&TLS13]] {
        let (address, fake) = serve(authority.acceptor("127.0.0.1", NOW, &versions)).await;
        let client = client(format!("https://{address}"), authority.roots.clone());
        for _ in 0..3 {
            assert_eq!(ended(&execute(&client).await), "decision");
        }
        assert_eq!((fake.requests().len(), fake.state().connections), (3, 1));
        assert_eq!(fake.requests()[0].header("host"), address.to_string());
    }
}

#[tokio::test]
async fn a_host_name() {
    let authority = Authority::new("A");
    let (address, fake) = serve(authority.acceptor("localhost", NOW, &[&TLS13])).await;
    let client = client(format!("https://localhost:{}", address.port()), authority.roots.clone());
    // On most machines localhost is ::1 too, where nothing listens.
    assert_eq!(ended(&execute(&client).await), "decision");
    assert_eq!(fake.requests()[0].header("host"), format!("localhost:{}", address.port()));
}

#[tokio::test]
async fn a_server_that_the_client_does_not_trust() {
    let authority = Authority::new("A");
    let roots = &authority.roots;
    for (host, years, roots, want) in [
        ("127.0.0.1", NOW, &Authority::new("B").roots, "comes from an unknown authority"),
        // Another authority that has taken the name of the one that the client trusts.
        ("127.0.0.1", NOW, &Authority::new("A").roots, "is not valid"),
        ("localhost", NOW, roots, "is for another host"),
        ("127.0.0.1", [2019, 2020], roots, "has expired"),
        ("127.0.0.1", [3000, 9999], roots, "is not valid yet"),
    ] {
        let (address, fake) = serve(authority.acceptor(host, years, &[&TLS13])).await;
        let client = client(format!("https://{address}"), roots.clone());
        let failed = error(execute(&client).await);
        let want = format!("could not reach LexQ: the certificate of the server {want}");
        assert_eq!(failed.to_string(), want);
        assert_eq!((failed.reason(), fake.requests().len()), (Reason::Connection, 0));
    }
}

#[tokio::test]
async fn a_client_without_trusted_roots() {
    let client = client("https://127.0.0.1:1".to_owned(), RootCertStore::empty());
    let failed = error(execute(&client).await);
    let want = "could not reach LexQ: the operating system has no trusted root certificates";
    assert_eq!((failed.reason(), failed.to_string().as_str()), (Reason::Connection, want));
}

#[tokio::test]
async fn a_server_that_does_not_speak_tls() {
    let authority = Authority::new("A");
    let plain = listen(|mut stream| {
        tokio::spawn(async move {
            stream.write_all(b"HTTP/1.1 400 secret\r\n\r\n").await.unwrap();
            // Closing the socket before it has read what the client sent would send a reset, which
            // can take away what the client has not read yet.
            stream.read_to_end(&mut Vec::new()).await
        });
    });
    let client = client(format!("https://{}", plain.await), authority.roots);
    let failed = error(execute(&client).await);
    assert_eq!(failed.to_string(), "could not reach LexQ: the TLS connection failed");
}

#[tokio::test]
async fn a_connection_that_is_reset() {
    // Before an answer, and inside the body of one.
    for start in ["", "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{"] {
        let address = listen(move |mut stream| {
            tokio::spawn(async move {
                read_request(&mut stream, &mut Vec::new()).await;
                stream.write_all(start.as_bytes()).await.unwrap();
                // A reset can take away what the client has not read yet.
                sleep(ms(100)).await;
                // Closing the socket now sends a reset. Tokio warns of a longer time than zero.
                #[allow(deprecated)]
                stream.set_linger(Some(Duration::ZERO)).unwrap();
            });
        });
        let client = client(format!("http://{}", address.await), RootCertStore::empty());
        let failed = error(execute(&client).await);
        assert_eq!(failed.to_string(), "could not reach LexQ: connection reset", "{start}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_comes_before_the_connection_breaks_counts() {
    let authority = Authority::new("A");
    for scheme in ["http", "https"] {
        let acceptor = authority.acceptor("127.0.0.1", NOW, &[&TLS13]);
        // It answers while the client is still writing. Closing a connection with bytes in it that
        // nobody has read breaks the connection, so most of these calls fail to write the rest.
        let address = listen(move |stream| {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                match scheme {
                    "https" => answer_early(acceptor.accept(stream).await.unwrap(), true).await,
                    _ => answer_early(stream, true).await,
                }
            });
        });
        let base_url = format!("{scheme}://{}", address.await);
        // Five calls in a row can lose their answer on Windows, which would open the breaker.
        let client = client_with(|options| options.breaker(false), base_url, &authority.roots);
        for _ in 0..20 {
            let facts = facts! { "pad": "x".repeat(1 << 20) };
            let ended = ended(&client.execute("g", facts, fallback).await.unwrap());
            // By RFC 9112, section 9.6, a system can drop what it holds of an answer when the
            // connection breaks. Windows does.
            if cfg!(windows) && ended == "connection after 1 attempts" {
                continue;
            }
            assert_eq!(ended, "response 413 C-011 after 1 attempts", "{scheme}");
        }
    }
}

/// What LexQ does with a connection that no call uses.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Close,
    Reset,
    /// It leaves the connection open.
    None,
}

/// Answers a request on each connection. When the test says so, it writes a few bytes more and ends
/// the connection.
#[derive(Clone)]
struct Later {
    more: Vec<u8>,
    end: End,
    turn: Arc<Barrier>,
    connections: Arc<AtomicUsize>,
}

impl Later {
    async fn serve(self, mut stream: impl AsyncRead + AsyncWrite + Unpin) {
        self.connections.fetch_add(1, Ordering::Relaxed);
        read_request(&mut stream, &mut Vec::new()).await;
        stream.write_all(&decides().pieces[0].1).await.unwrap();
        stream.flush().await.unwrap();
        self.turn.wait().await;
        stream.write_all(&self.more).await.unwrap();
        stream.flush().await.unwrap();
        if self.end == End::None {
            self.turn.wait().await;
            pending::<()>().await;
        }
        drop(stream);
        self.turn.wait().await;
    }
}

/// Fails the test unless a call notices what LexQ did on the connection of the call before it,
/// although no part of Tokio has run since then.
fn is_noticed(server: &Runtime, more: &[u8], end: End, tls: bool, busy: bool) {
    let (turn, connections) = (Arc::new(Barrier::new(2)), Arc::default());
    let lexq = Later { more: more.to_vec(), end, turn, connections };
    let authority = Authority::new("A");
    let acceptor = tls.then(|| authority.acceptor("127.0.0.1", NOW, &[&TLS13]));
    let serve = lexq.clone();
    let address = server.block_on(listen(move |stream| {
        let (acceptor, lexq) = (acceptor.clone(), serve.clone());
        if end == End::Reset {
            // Closing the socket then sends a reset. Tokio warns of a longer time than zero.
            #[allow(deprecated)]
            stream.set_linger(Some(Duration::ZERO)).unwrap();
        }
        tokio::spawn(async move {
            match acceptor {
                Some(acceptor) => lexq.serve(acceptor.accept(stream).await.unwrap()).await,
                None => lexq.serve(stream).await,
            }
        });
    }));
    let scheme = if tls { "https" } else { "http" };
    let client = client(format!("{scheme}://{address}"), authority.roots.clone());

    let mut options =
        if busy { Builder::new_multi_thread() } else { Builder::new_current_thread() };
    let runtime = options.worker_threads(1).enable_all().build().unwrap();
    assert_eq!(ended(&runtime.block_on(execute(&client))), "decision");
    let (end_work, work_ends) = mpsc::channel::<()>();
    if busy {
        // The only worker of the runtime, which would have looked at the sockets, does other work.
        let (begin, begins) = mpsc::channel();
        runtime.spawn(async move {
            begin.send(()).unwrap();
            _ = work_ends.recv();
        });
        begins.recv().unwrap();
    }
    server.block_on(async {
        lexq.turn.wait().await;
        lexq.turn.wait().await;
    });
    // Time for what the server did to arrive.
    thread::sleep(ms(100));
    thread::spawn(move || {
        thread::sleep(ms(50));
        drop(end_work);
    });
    let case = format!("{} bytes, end: {end:?}, TLS: {tls}, busy: {busy}", more.len());
    assert_eq!(ended(&runtime.block_on(execute(&client))), "decision", "{case}");
    assert_eq!(lexq.connections.load(Ordering::Relaxed), 2, "{case}");
}

#[test]
fn what_lexq_did_while_tokio_rested_is_noticed() {
    let server = &Runtime::new().unwrap();
    let goodbye = b"HTTP/1.1 408 Request Timeout\r\nContent-Length: 0\r\n\r\n";
    let second_answer = &decides().pieces.remove(0).1[..];
    thread::scope(|threads| {
        for (more, end) in [
            (&b""[..], End::Close),
            (b"", End::Reset),
            (goodbye, End::Close),
            (second_answer, End::None),
        ] {
            for (tls, busy) in [(false, false), (true, false), (false, true), (true, true)] {
                threads.spawn(move || is_noticed(server, more, end, tls, busy));
            }
        }
    });
}

#[test]
fn an_error_is_named_in_words_that_quote_no_server() {
    // The operating system wrote this text. It has no kind for the number.
    let unknown = io::Error::from_raw_os_error(i32::MAX);
    assert_eq!(name(&unknown), unknown.to_string());
    for error in [io::Error::other("secret"), io::Error::new(io::ErrorKind::NotFound, "secret")] {
        assert_eq!(name(&error), "the HTTP exchange failed");
    }
}

/// Makes a call that gets no answer, and ends it once `until` is over: by its deadline, or by
/// dropping it.
async fn end<T>(
    client: &Client,
    facts: Object,
    by_deadline: bool,
    until: impl Future<Output = T>,
) -> T {
    let mut call = client.execute("g", facts, fallback).into_future();
    let output = tokio::select! {
        result = &mut call => panic!("the call ended too early: {}", ended(&result.unwrap())),
        output = until => output,
    };
    if by_deadline {
        // Nothing else is left to do, so the paused clock leaps to the deadline.
        pause();
        assert_eq!(ended(&call.await.unwrap()), "deadline after 1 attempts");
        resume();
    }
    output
}

#[tokio::test]
async fn a_connection_that_is_not_ready_closes_with_the_call() {
    const LARGE: usize = 16 << 20;
    let roots = Authority::new("A").roots;
    for (scheme, size) in [
        // A handshake that gets no answer.
        ("https", 1),
        // A request that the server does not read. The sockets hold only a part of it.
        ("http", LARGE),
    ] {
        // The text of a number goes out as it is, so that writing the request takes no time.
        let number: Decimal = "1".repeat(size).parse().unwrap();
        for by_deadline in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let client = client(format!("{scheme}://{address}"), roots.clone());
            let first_byte = async {
                let (mut stream, _) = listener.accept().await.unwrap();
                let read = vec![stream.read_u8().await.unwrap()];
                (stream, read)
            };
            let facts = facts! { "pad": number.clone() };
            let (mut stream, mut read) = end(&client, facts, by_deadline, first_byte).await;
            let closed = timeout(seconds(5), stream.read_to_end(&mut read)).await;
            assert!(closed.is_ok(), "{scheme} {by_deadline}: the connection stayed open");
            // The call ended before the whole request was out, except on Windows, where a socket can
            // take all of it at once.
            let whole = read.len() >= LARGE;
            assert!(!whole || cfg!(windows), "{scheme}: {} bytes arrived", read.len());
        }
    }
}

/// An address that never answers. Its listener accepts nothing, and its queue is full.
#[cfg(target_os = "linux")]
struct Unanswered {
    address: SocketAddr,
    _listener: TcpListener,
    _queue: Vec<tokio::net::TcpStream>,
}

#[cfg(target_os = "linux")]
impl Unanswered {
    async fn new() -> Unanswered {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let listener = socket.listen(0).unwrap();
        let address = listener.local_addr().unwrap();
        let mut queue = Vec::new();
        while let Ok(stream) = timeout(ms(100), tokio::net::TcpStream::connect(address)).await {
            queue.push(stream.unwrap());
        }
        Unanswered { address, _listener: listener, _queue: queue }
    }

    /// Reports whether a connection to the address is waiting for an answer.
    fn is_opening(&self) -> bool {
        // The remote port of a connection, and the number of the state SYN_SENT.
        let opening = format!(":{:04X} 02 ", self.address.port());
        std::fs::read_to_string("/proc/net/tcp").unwrap().contains(&opening)
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_address_that_never_answers() {
    let silent = Unanswered::new().await;
    let options = Client::builder(API_KEY).base_url(format!("http://{}", silent.address));
    let client = options.attempt_timeout(ms(200)).build().unwrap();
    assert_eq!(ended(&execute(&client).await), "timeout after 2 attempts");
    for by_deadline in [true, false] {
        assert!(!silent.is_opening());
        let opening = async {
            while !silent.is_opening() {
                sleep(ms(1)).await;
            }
        };
        let options = Client::builder(API_KEY).base_url(format!("http://{}", silent.address));
        let client = options.retries(false).build().unwrap();
        end(&client, Object::new(), by_deadline, opening).await;
        assert!(!silent.is_opening());
    }
}

#[tokio::test]
async fn at_most_16_lookups_run_at_once() {
    let base = BaseUrl::read("http://localhost:1").unwrap();
    let network = Arc::new(Network::new(&base, RootCertStore::empty).unwrap());
    let begun = Arc::new(AtomicUsize::new(0));
    // Each message lets one lookup end.
    let (end_one, ends) = mpsc::channel::<()>();
    let ends = Arc::new(Mutex::new(ends));
    let attempt = || {
        let (network, begun, ends) = (network.clone(), begun.clone(), ends.clone());
        tokio::spawn(async move {
            let lookup = move || {
                begun.fetch_add(1, Ordering::Relaxed);
                _ = ends.lock().unwrap().recv();
            };
            network.lookups.run(lookup).await
        })
    };
    // Waits up to 10 seconds for that many lookups to begin, and then for one too many.
    let begin = async |count: usize| {
        for _ in 0..1000 {
            if begun.load(Ordering::Relaxed) >= count {
                break;
            }
            sleep(ms(10)).await;
        }
        sleep(ms(200)).await;
        assert_eq!(begun.load(Ordering::Relaxed), count);
    };
    let attempts: Vec<_> = (0..20).map(|_| attempt()).collect();
    begin(16).await;
    // The end of an attempt does not end its lookup.
    attempts.iter().for_each(|attempt| attempt.abort());
    let last = attempt();
    begin(16).await;
    // A connection waits for its turn, too.
    let mut connecting = network.connect();
    assert!(timeout(ms(200), connecting.as_mut()).await.is_err());
    end_one.send(()).unwrap();
    begin(17).await;
    drop(end_one);
    assert_eq!(last.await.unwrap(), Some(()));
    assert_eq!(connecting.await.err().as_deref(), Some("connection refused"));
}

/// A port where nothing listens.
const REFUSES: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 1);

#[tokio::test]
async fn the_addresses_of_a_host() {
    let listens = listen(drop).await;
    // The operating system itself turns down a TCP connection to the address of every host.
    let every_host = SocketAddr::from((Ipv4Addr::BROADCAST, 9));
    for (addresses, want) in [
        (vec![listens], None),
        (vec![REFUSES, every_host, listens], None),
        (vec![REFUSES, REFUSES, REFUSES], Some("connection refused")),
        (vec![], Some("the host has no address")),
    ] {
        assert_eq!(connect_to_any(addresses).await.err().as_deref(), want);
    }
    // It names the first failure, whichever address it was.
    let failure = connect_to_any(vec![every_host, REFUSES]).await.unwrap_err();
    assert_ne!(failure, "connection refused");
    // Windows tries a refused connection again for a while, so there the other address fails first.
    #[cfg(not(windows))]
    {
        let failure = connect_to_any(vec![REFUSES, every_host]).await.unwrap_err();
        assert_eq!(failure, "connection refused");
    }
    // The next address does not wait once one has failed. It would wait 10 seconds in all here.
    let addresses = [vec![every_host; 40], vec![listens]].concat();
    timeout(seconds(5), connect_to_any(addresses)).await.expect("it did not wait").unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_address_that_never_answers_beside_others() {
    let silent = Unanswered::new().await;
    let listens = listen(drop).await;
    // The failure of one address does not end the wait for the other.
    for addresses in [vec![REFUSES, silent.address], vec![silent.address, REFUSES]] {
        assert!(timeout(ms(500), connect_to_any(addresses)).await.is_err());
    }
    // The next address gets its turn while this one is still silent.
    let connecting = connect_to_any(vec![silent.address, listens]);
    timeout(seconds(5), connecting).await.expect("the other address answers").unwrap();
    assert!(!silent.is_opening());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_address_has_250_ms_before_the_next_one_gets_its_turn() {
    let silent = Unanswered::new().await;
    let listens = listen(drop).await;
    // The silent address in the form of an IPv6 one, as on a network that drops IPv6.
    let SocketAddr::V4(address) = silent.address else { unreachable!() };
    let ipv6 = SocketAddr::from((address.ip().to_ipv6_mapped(), address.port()));
    for (before, takes) in [
        (vec![silent.address; 4], ms(1000)..ms(3000)),
        // The only IPv4 address comes second. If it came last, as the host has it, it would take 2
        // seconds.
        (vec![ipv6; 8], ms(250)..ms(2000)),
    ] {
        let began = std::time::Instant::now();
        connect_to_any([before, vec![listens]].concat()).await.unwrap();
        let took = began.elapsed();
        assert!(takes.contains(&took), "{took:?}, not {takes:?}");
    }
}

#[test]
fn ipv6_and_ipv4_take_turns() {
    let [a, b, c] = [1, 2, 3].map(|last| SocketAddr::from(([127, 0, 0, last], 1)));
    let [x, y, z] = [1, 2, 3].map(|last| SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, last], 1)));
    for (given, want) in [
        (vec![], vec![]),
        (vec![b, a], vec![b, a]),
        (vec![x, y, z, a], vec![x, a, y, z]),
        (vec![a, b, c, x, y], vec![a, x, b, y, c]),
        (vec![a, x, b], vec![a, x, b]),
    ] {
        assert_eq!(in_turns(given), want);
    }
}

#[tokio::test]
async fn a_host_that_no_certificate_can_name() {
    for host in ["-", "a..b", "a-.example", "1.2.3"] {
        let options = Client::builder(API_KEY).base_url(format!("https://{host}"));
        let failed = options.build().unwrap_err();
        assert_eq!(
            failed.to_string(),
            "the base URL has a host that no certificate can name",
            "{host}"
        );
    }
}
