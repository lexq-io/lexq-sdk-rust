//! Opens connections, and names what goes wrong with one.

use std::borrow::Cow;
use std::future::{Future, poll_fn};
use std::io;
use std::net::{SocketAddr, ToSocketAddrs};
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::task::{Context, Poll, ready};
use std::thread;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, oneshot};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::crypto::{CryptoProvider, aws_lc_rs};
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{self, CertificateError, ClientConfig, RootCertStore};

use crate::base_url::BaseUrl;
use crate::error::ArgumentError;

/// The algorithms of TLS and the source of random bytes. The client passes them on explicitly, so
/// it neither needs nor changes the default that rustls keeps for the process.
pub(crate) static PROVIDER: LazyLock<Arc<CryptoProvider>> =
    LazyLock::new(|| Arc::new(aws_lc_rs::default_provider()));

/// The most DNS lookups that a client has running at once. A lookup holds a thread until the
/// operating system gives up on it, so without a limit, calls during a DNS outage could start more
/// threads than the process can have.
pub(crate) const MOST_LOOKUPS: usize = 16;

/// How long an address has to itself before the next one is tried beside it.
pub(crate) const HEAD_START: Duration = Duration::from_millis(250);

/// What kept an attempt from getting a whole answer, in words that quote no part of an answer.
pub(crate) type Name = Cow<'static, str>;

/// Bytes in both directions.
pub(crate) trait Stream: AsyncRead + AsyncWrite + Send + Unpin {
    /// Reports whether nothing waits to be read, neither bytes nor the end of the stream.
    fn is_quiet(&self) -> bool;
}

impl Stream for TcpStream {
    /// Asks the operating system. Tokio knows only what its I/O driver found when it last ran, and
    /// it can have rested since then, as it does between two calls of a thread that makes each one
    /// with `Runtime::block_on`.
    fn is_quiet(&self) -> bool {
        #[cfg(windows)]
        let copy = std::os::windows::io::AsSocket::as_socket(self).try_clone_to_owned();
        #[cfg(not(windows))]
        let copy = std::os::fd::AsFd::as_fd(self).try_clone_to_owned();
        let Ok(copy) = copy.map(std::net::TcpStream::from) else {
            // The process has no descriptor left for the copy, so this cannot tell.
            return true;
        };
        let found = copy.set_nonblocking(true).and_then(|()| copy.peek(&mut [0]));
        found.is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
    }
}

/// The stream under a TLS session. It follows the records that the session reads, because the
/// session says nothing of a record before the whole of it is there.
pub(crate) struct Records<S> {
    stream: S,
    /// What is there of the header of a record.
    header: Vec<u8>,
    /// How many bytes behind the header are still to come.
    left: usize,
}

impl<S> Records<S> {
    pub(crate) fn new(stream: S) -> Records<S> {
        Records { stream, header: Vec::with_capacity(5), left: 0 }
    }

    fn follow(&mut self, mut read: &[u8]) {
        while let [first, rest @ ..] = read {
            if self.left > 0 {
                let part = self.left.min(read.len());
                self.left -= part;
                read = &read[part..];
                continue;
            }
            self.header.push(*first);
            read = rest;
            // The last two of its five bytes hold the length of the rest of the record.
            if let [_, _, _, high, low] = self.header[..] {
                self.left = u16::from_be_bytes([high, low]).into();
                self.header.clear();
            }
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Records<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        into: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = into.filled().len();
        ready!(Pin::new(&mut self.stream).poll_read(cx, into))?;
        self.follow(&into.filled()[before..]);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Records<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        from: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, from)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        from: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write_vectored(cx, from)
    }
}

impl<S: Stream> Stream for TlsStream<Records<S>> {
    /// A part of a record waits for the rest of it, wherever that part is by now.
    fn is_quiet(&self) -> bool {
        let records = self.get_ref().0;
        records.left == 0 && records.header.is_empty() && records.stream.is_quiet()
    }
}

/// What opens the connections of a client. The tests have one that opens them in memory.
pub(crate) trait Connect: Send + Sync {
    fn connect(&self) -> Connecting<'_>;
}

pub(crate) type Connecting<'a> =
    Pin<Box<dyn Future<Output = Result<Box<dyn Stream>, Name>> + Send + 'a>>;

/// Opens TCP connections to LexQ, with TLS on them unless the base URL says `http`.
pub(crate) struct Network {
    host: String,
    port: u16,
    tls: Option<Tls>,
    pub(crate) lookups: Lookups,
}

struct Tls {
    /// `None` when the operating system trusts no root certificate, so that no server could prove
    /// who it is.
    connector: Option<TlsConnector>,
    name: ServerName<'static>,
}

impl Network {
    /// Returns what connects to the host of a base URL. It reads the roots only for `https`.
    pub(crate) fn new(
        base: &BaseUrl,
        roots: impl FnOnce() -> RootCertStore,
    ) -> Result<Network, ArgumentError> {
        let tls = if base.https {
            let name = base.host.clone().try_into();
            let name = name.map_err(|_| {
                ArgumentError::new("the base URL has a host that no certificate can name")
            })?;
            Some(Tls { connector: trusting(roots()), name })
        } else {
            None
        };
        Ok(Network { host: base.host.clone(), port: base.port, tls, lookups: Lookups::default() })
    }

    /// Returns the addresses of the host. An IP address needs no lookup, and so no thread.
    async fn addresses(&self) -> Result<Vec<SocketAddr>, Name> {
        if let Ok(address) = self.host.parse() {
            return Ok(vec![SocketAddr::new(address, self.port)]);
        }
        let host = (self.host.clone(), self.port);
        let found = self.lookups.run(move || host.to_socket_addrs()).await;
        let found = found.ok_or("the process could start no thread for the DNS lookup")?;
        Ok(found.map_err(|_| "the DNS lookup failed")?.collect())
    }
}

/// Runs DNS lookups, at most [`MOST_LOOKUPS`] at once.
pub(crate) struct Lookups(Arc<Semaphore>);

impl Default for Lookups {
    fn default() -> Lookups {
        Lookups(Arc::new(Semaphore::new(MOST_LOOKUPS)))
    }
}

impl Lookups {
    /// Runs one lookup when its turn comes, and returns `None` when the process can start no thread
    /// for it. It cannot be stopped, so it keeps its place until it ends, even when the attempt that
    /// waits for it has ended before.
    pub(crate) async fn run<T: Send + 'static>(
        &self,
        lookup: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let place = self.0.clone().acquire_owned().await.ok()?;
        let (tell, found) = oneshot::channel();
        // Tokio's own threads for such work are no choice: without a thread for it, Tokio panics.
        let thread = thread::Builder::new().name("lexq-dns".to_owned());
        let started = thread.spawn(move || {
            let _place = place;
            _ = tell.send(lookup());
        });
        started.ok()?;
        found.await.ok()
    }
}

/// Returns the root certificates that the operating system trusts.
pub(crate) fn system_roots() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    // A certificate that cannot be read is left out.
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    roots
}

/// Returns what makes TLS connections to servers that one of the roots vouches for.
pub(crate) fn trusting(roots: RootCertStore) -> Option<TlsConnector> {
    if roots.is_empty() {
        return None;
    }
    let mut config = ClientConfig::builder_with_provider(PROVIDER.clone())
        .with_safe_default_protocol_versions()
        .expect("aws-lc-rs has the algorithms of TLS 1.2 and 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Some(Arc::new(config).into())
}

impl Connect for Network {
    fn connect(&self) -> Connecting<'_> {
        Box::pin(async move {
            let tls = match &self.tls {
                None => None,
                Some(Tls { connector: None, .. }) => {
                    return Err("the operating system has no trusted root certificates".into());
                }
                Some(Tls { connector: Some(connector), name }) => Some((connector, name)),
            };
            let stream = connect_to_any(self.addresses().await?).await?;
            // Only the speed of a call depends on this option.
            _ = stream.set_nodelay(true);
            Ok(match tls {
                None => Box::new(stream) as Box<dyn Stream>,
                Some((connector, host)) => {
                    let stream = connector.connect(host.clone(), Records::new(stream)).await;
                    Box::new(stream.map_err(|error| name(&error))?)
                }
            })
        })
    }
}

/// Connects to the first address that answers. The next address gets its turn once one has failed,
/// or once none has answered for [`HEAD_START`]. When all fail, it returns the first failure.
pub(crate) async fn connect_to_any(addresses: Vec<SocketAddr>) -> Result<TcpStream, Name> {
    let mut next = in_turns(addresses).into_iter();
    let mut trying: Vec<Pin<Box<dyn Future<Output = io::Result<TcpStream>> + Send>>> = Vec::new();
    let mut failure = None;
    loop {
        if let Some(address) = next.next() {
            trying.push(Box::pin(TcpStream::connect(address)));
        } else if trying.is_empty() {
            return Err(failure.map_or("the host has no address".into(), |error| name(&error)));
        }
        let any = poll_fn(|cx| {
            for at in 0..trying.len() {
                if let Poll::Ready(ended) = trying[at].as_mut().poll(cx) {
                    drop(trying.remove(at));
                    return Poll::Ready(ended);
                }
            }
            Poll::Pending
        });
        match timeout(HEAD_START, any).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(error)) => _ = failure.get_or_insert(error),
            Err(_) => {}
        }
    }
}

/// Orders the addresses so that IPv6 and IPv4 take turns, starting with the first address. A
/// network that drops one kind then costs one head start, however many addresses it has.
pub(crate) fn in_turns(addresses: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let count = addresses.len();
    let first_is_ipv6 = addresses.first().is_some_and(SocketAddr::is_ipv6);
    let (first, second): (Vec<_>, Vec<_>) =
        addresses.into_iter().partition(|address| address.is_ipv6() == first_is_ipv6);
    let (mut first, mut second) = (first.into_iter(), second.into_iter());
    let mut ordered = Vec::with_capacity(count);
    while ordered.len() < count {
        ordered.extend(first.next());
        ordered.extend(second.next());
    }
    ordered
}

/// Names an error of a connection. It uses the text of an error only when the operating system
/// wrote it, because another text can quote the certificate or the answer of a server.
pub(crate) fn name(error: &io::Error) -> Name {
    if let Some(error) = error.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
        return tls_name(error).into();
    }
    if error.kind() == io::ErrorKind::UnexpectedEof {
        return "the connection closed before the whole answer arrived".into();
    }
    let Some(code) = error.raw_os_error() else {
        return "the HTTP exchange failed".into();
    };
    // The kind of an error, such as "connection refused", has the same words on every system. An
    // error without a kind of its own has the text of the system.
    let kind = error.kind();
    if kind == io::Error::from_raw_os_error(i32::MAX).kind() {
        return io::Error::from_raw_os_error(code).to_string().into();
    }
    kind.to_string().into()
}

fn tls_name(error: &rustls::Error) -> &'static str {
    let rustls::Error::InvalidCertificate(error) = error else {
        return "the TLS connection failed";
    };
    match error {
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
            "the certificate of the server has expired"
        }
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
            "the certificate of the server is not valid yet"
        }
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            "the certificate of the server is for another host"
        }
        CertificateError::UnknownIssuer => {
            "the certificate of the server comes from an unknown authority"
        }
        CertificateError::Revoked => "the certificate of the server was revoked",
        _ => "the certificate of the server is not valid",
    }
}
