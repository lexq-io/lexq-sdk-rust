//! One HTTP/1.1 connection.

use std::convert::Infallible;
use std::error::Error as _;
use std::future::{Future, poll_fn};
use std::io;
use std::mem::MaybeUninit;
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, ready};

use hyper::body::{Body, Bytes, Frame, SizeHint};
use hyper::client::conn::http1::{self, SendRequest};
use hyper::header::RETRY_AFTER;
use hyper::{Request, StatusCode, rt};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::task::unconstrained;

use crate::answer::Answer;
use crate::contract::MAX_RESPONSE_BYTES;
use crate::network::{self, Name, Stream};

const CLOSED: &str = "the connection closed before the whole answer arrived";

/// A connection to LexQ. It reads and writes only while one of its methods runs, so dropping the
/// future of a method stops everything at once. Dropping the connection closes the socket.
pub(crate) struct Connection {
    sender: SendRequest<Whole>,
    io: http1::Connection<Io, Whole>,
    /// Whether the connection has ended. It must not be polled after that.
    ended: bool,
    link: Arc<Mutex<Link>>,
}

impl Connection {
    pub(crate) async fn open(stream: Box<dyn Stream>) -> Result<Connection, Name> {
        let link = Arc::new(Mutex::new(Link { stream, sent: true, broken: false }));
        let io = http1::handshake(Io(link.clone())).await;
        let (sender, io) = io.map_err(|error| name(&error))?;
        Ok(Connection { sender, io, ended: false, link })
    }

    /// Sends a request and reads the whole answer, or its head when the body is larger than the
    /// client reads.
    pub(crate) async fn exchange(&mut self, request: Request<Whole>) -> Result<Answer, Name> {
        // hyper skips every interim answer except a 101. It neither follows a redirect nor sends a
        // request again by itself.
        let response = self.sender.send_request(request);
        let (head, mut body) = self.run(response).await?.into_parts();
        if head.status == StatusCode::SWITCHING_PROTOCOLS {
            // The client asks for no other protocol.
            return Err("101 Switching Protocols".into());
        }
        let retry_after = head.headers.get(RETRY_AFTER).and_then(|value| value.to_str().ok());
        let mut answer = Answer {
            status: head.status.as_u16(),
            retry_after: retry_after.map(str::to_owned),
            body: None,
        };
        if body.size_hint().upper().is_some_and(|declared| declared > MAX_RESPONSE_BYTES as u64) {
            return Ok(answer);
        }
        let mut read = Vec::new();
        while let Some(frame) = self
            .run(poll_fn(|cx| Pin::new(&mut body).poll_frame(cx).map(Option::transpose)))
            .await?
        {
            // A frame without data holds the trailers.
            let data = frame.into_data().unwrap_or_default();
            if read.len() + data.len() > MAX_RESPONSE_BYTES {
                return Ok(answer);
            }
            read.extend_from_slice(&data);
        }
        answer.body = Some(read);
        Ok(answer)
    }

    /// Reads and writes while it waits for the work.
    async fn run<T>(&mut self, work: impl Future<Output = hyper::Result<T>>) -> Result<T, Name> {
        let mut work = pin!(work);
        let done = poll_fn(|cx| {
            self.read_and_write(cx);
            work.as_mut().poll(cx)
        });
        done.await.map_err(|error| name(&error))
    }

    /// Reads and writes what it can without waiting.
    fn read_and_write(&mut self, cx: &mut Context<'_>) {
        // An error that ends the connection also ends the work that waits for it.
        self.ended = self.ended || Pin::new(&mut self.io).poll(cx).is_ready();
    }

    /// Does what can be done without waiting, and reports whether the connection can take another
    /// request. It cannot once LexQ has closed it or has sent something that no request asked for,
    /// nor while a part of the last request has not gone out, as when LexQ answered before it had
    /// read the whole request.
    pub(crate) async fn settle(&mut self) -> bool {
        // Tokio tells a task that has done a lot in one go that every socket has to wait. A closed
        // connection would then look open, so this part is exempt.
        let turn = poll_fn(|cx| {
            self.read_and_write(cx);
            Poll::Ready(())
        });
        unconstrained(turn).await;
        !self.ended && self.sender.is_ready() && lock(&self.link).sent
    }

    /// Reports whether nothing has come from LexQ that Tokio has yet to notice, not even the end of
    /// the connection.
    pub(crate) fn is_quiet(&self) -> bool {
        lock(&self.link).stream.is_quiet()
    }
}

/// Names what broke a connection, without the text of hyper's error, which can quote the answer.
fn name(error: &hyper::Error) -> Name {
    let mut source = error.source();
    while let Some(cause) = source {
        if let Some(cause) = cause.downcast_ref::<io::Error>() {
            return network::name(cause);
        }
        source = cause.source();
    }
    if error.is_incomplete_message() || error.is_canceled() || error.is_closed() {
        return CLOSED.into();
    }
    "the HTTP exchange failed".into()
}

/// The body of a request, which goes out in one piece.
pub(crate) struct Whole(pub(crate) Option<Bytes>);

impl Body for Whole {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        Poll::Ready(self.0.take().map(|bytes| Ok(Frame::data(bytes))))
    }

    fn is_end_stream(&self) -> bool {
        self.0.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.0.as_ref().map_or(0, |bytes| bytes.len() as u64))
    }
}

/// The stream under a connection. hyper keeps what it reads from and writes to, so this is shared
/// with it.
struct Link {
    stream: Box<dyn Stream>,
    /// Whether the stream has sent everything that hyper wrote to it.
    sent: bool,
    /// Whether a write has failed.
    broken: bool,
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing that holds a lock of the client can panic halfway through a change.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Link {
    /// Writes to the stream. Once a write has failed, hyper only learns that it has to wait.
    ///
    /// A server can answer before it has read the whole request, for example with 413 for a body
    /// that is too large, and then close the connection. hyper gives up on the answer when a write
    /// fails, but this way it reads on, and what arrived before the connection broke still counts.
    fn write<T>(
        &mut self,
        cx: &mut Context<'_>,
        write: impl FnOnce(Pin<&mut dyn Stream>, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if self.broken {
            return Poll::Pending;
        }
        self.sent = false;
        let written = write(Pin::new(&mut *self.stream), cx);
        if let Poll::Ready(Err(_)) = written {
            self.broken = true;
            // The end of the stream may have come since hyper last read, so it has to read again.
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        written
    }
}

/// Lets hyper read and write the stream.
struct Io(Arc<Mutex<Link>>);

impl rt::Read for Io {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut into: rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        // Only unsafe code can read straight into hyper's buffer, so the bytes go through this one.
        // It holds as much as one TLS record.
        let mut space = [const { MaybeUninit::uninit() }; 16 * 1024];
        let room = into.remaining().min(space.len());
        let mut read = ReadBuf::uninit(&mut space[..room]);
        ready!(Pin::new(&mut lock(&self.0).stream).poll_read(cx, &mut read))?;
        into.put_slice(read.filled());
        Poll::Ready(Ok(()))
    }
}

impl rt::Write for Io {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        from: &[u8],
    ) -> Poll<io::Result<usize>> {
        lock(&self.0).write(cx, |stream, cx| stream.poll_write(cx, from))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut link = lock(&self.0);
        let flushed = link.write(cx, |stream, cx| stream.poll_flush(cx));
        link.sent = flushed.is_ready();
        flushed
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut lock(&self.0).stream).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        lock(&self.0).stream.is_write_vectored()
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        from: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        lock(&self.0).write(cx, |stream, cx| stream.poll_write_vectored(cx, from))
    }
}
