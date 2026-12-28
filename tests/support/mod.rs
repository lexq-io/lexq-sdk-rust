//! A stand-in for LexQ. No test calls LexQ itself.

// Each test program uses a part of this module.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, sleep};

pub mod authority;

pub const API_KEY: &str = "test-key-1";

pub const A_DECISION: &str = r#"{"result":"SUCCESS","data":{"traceId":"trace-1","executedAt":"2026-12-01T00:00:00Z","totalProcessingTimeMs":3}}"#;

/// What LexQ does with a request: it writes each piece after a wait.
#[derive(Clone)]
pub struct Reply {
    pub pieces: Vec<(Duration, Vec<u8>)>,
    pub then: Then,
}

/// What LexQ does with the connection after a reply.
#[derive(Clone, Copy)]
pub enum Then {
    /// It takes the next request.
    Listen,
    Close,
    /// It says nothing more.
    Hang,
}

impl Reply {
    pub fn after(mut self, wait: Duration) -> Reply {
        self.pieces.insert(0, (wait, Vec::new()));
        self
    }
}

/// Writes the bytes, whatever they are.
pub fn bytes(bytes: impl Into<Vec<u8>>, then: Then) -> Reply {
    Reply { pieces: vec![(Duration::ZERO, bytes.into())], then }
}

/// Answers with the status, the lines of further headers, and the body.
pub fn raw(status: u16, headers: &str, body: &str) -> Reply {
    let length = body.len();
    let head = format!(
        "HTTP/1.1 {status} Any\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n"
    );
    bytes(format!("{head}{headers}\r\n{body}"), Then::Listen)
}

/// Answers with a decision.
pub fn decides() -> Reply {
    raw(200, "", A_DECISION)
}

/// Answers with an error of LexQ, which has no code when `code` is empty.
pub fn fails(status: u16, code: &str) -> Reply {
    fails_with(status, code, "")
}

pub fn fails_with(status: u16, code: &str, headers: &str) -> Reply {
    let code = if code.is_empty() { String::new() } else { format!(r#""errorCode":"{code}","#) };
    raw(
        status,
        headers,
        &format!(r#"{{"result":"ERROR",{code}"message":"Something went wrong."}}"#),
    )
}

/// Never answers.
pub fn hangs() -> Reply {
    bytes("", Then::Hang)
}

/// Closes the connection without an answer.
pub fn drops() -> Reply {
    bytes("", Then::Close)
}

/// A stand-in for LexQ that gives the n-th request the n-th reply, and every later one the last.
pub struct Fake(Mutex<State>);

pub struct State {
    replies: Vec<Reply>,
    pub requests: Vec<Request>,
    /// How many connections it accepted, and how many of them are open.
    pub connections: usize,
    pub open: usize,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub line: String,
    /// The headers, with their names in lower case and in order.
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub at: Instant,
}

impl Request {
    pub fn header(&self, name: &str) -> &str {
        let header = self.headers.iter().find(|(each, _)| each == name);
        &header.unwrap_or_else(|| panic!("the request has no {name}")).1
    }

    pub fn path(&self) -> &str {
        self.line.split(' ').nth(1).expect("a request line has a path")
    }
}

impl Fake {
    pub fn new(replies: Vec<Reply>) -> Arc<Fake> {
        Arc::new(Fake(Mutex::new(State { replies, requests: Vec::new(), connections: 0, open: 0 })))
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().expect("no test panics while it looks")
    }

    pub fn requests(&self) -> Vec<Request> {
        self.state().requests.clone()
    }

    /// Gives every request from now on this reply.
    pub fn replies(&self, reply: Reply) {
        self.state().replies = vec![reply];
    }

    /// Answers the requests on a connection until either side closes it.
    pub async fn serve(self: Arc<Fake>, mut stream: impl AsyncRead + AsyncWrite + Unpin) {
        {
            let mut state = self.state();
            state.connections += 1;
            state.open += 1;
        }
        let mut read = Vec::new();
        while let Some(request) = read_request(&mut stream, &mut read).await {
            let reply = {
                let mut state = self.state();
                state.requests.push(request);
                let turn = state.requests.len().min(state.replies.len()) - 1;
                state.replies[turn].clone()
            };
            if !write_reply(&mut stream, &reply).await {
                break;
            }
        }
        self.state().open -= 1;
    }

    /// Serves on a port of this machine, and returns its base URL.
    pub async fn listen(self: &Arc<Fake>) -> String {
        let fake = self.clone();
        let address = listen(move |stream| _ = tokio::spawn(fake.clone().serve(stream))).await;
        format!("http://{address}")
    }
}

/// Gives each connection to a port of this machine to the function.
pub async fn listen(serve: impl Fn(TcpStream) + Send + 'static) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("the machine has a free port");
    let address = listener.local_addr().expect("a listener has an address");
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            // Otherwise the operating system can hold back a second write for a while.
            stream.set_nodelay(true).expect("a stream takes this option");
            serve(stream);
        }
    });
    address
}

/// Answers each request with a decision whose `inputFacts` are the facts that came with it.
pub async fn echo(mut stream: impl AsyncRead + AsyncWrite + Unpin) {
    let mut read = Vec::new();
    while let Some(request) = read_request(&mut stream, &mut read).await {
        let facts =
            request.body.strip_prefix(r#"{"facts":"#).and_then(|rest| rest.strip_suffix('}'));
        let facts = facts.expect("the request has facts and no contexts");
        let data = format!(
            r#""traceId":"t","executedAt":"now","totalProcessingTimeMs":1,"inputFacts":{facts}"#
        );
        let reply = raw(200, "", &format!(r#"{{"result":"SUCCESS","data":{{{data}}}}}"#));
        if !write_reply(&mut stream, &reply).await {
            return;
        }
    }
}

/// Writes a reply, and reports whether the connection stays open for the next request.
async fn write_reply(stream: &mut (impl AsyncRead + AsyncWrite + Unpin), reply: &Reply) -> bool {
    for (wait, piece) in &reply.pieces {
        sleep(*wait).await;
        if stream.write_all(piece).await.is_err() || stream.flush().await.is_err() {
            return false;
        }
    }
    match reply.then {
        Then::Listen => true,
        Then::Close => false,
        Then::Hang => {
            // This ends once the client closes the connection.
            _ = stream.read_to_end(&mut Vec::new()).await;
            false
        }
    }
}

/// Reads one request. `read` holds what has arrived and belongs to no request yet.
pub async fn read_request(
    stream: &mut (impl AsyncRead + Unpin),
    read: &mut Vec<u8>,
) -> Option<Request> {
    let head = loop {
        if let Some(end) = read.windows(4).position(|four| four == b"\r\n\r\n") {
            break read.drain(..end + 4).collect::<Vec<u8>>();
        }
        more(stream, read).await?;
    };
    let head = String::from_utf8(head).expect("the head of a request is ASCII");
    let mut lines = head.trim_end().split("\r\n");
    let line = lines.next().expect("split gives one part at least").to_owned();
    let mut headers: Vec<(String, String)> = lines
        .map(|line| line.split_once(": ").expect("a header has a colon"))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
        .collect();
    headers.sort();
    let mut request = Request { line, headers, body: String::new(), at: Instant::now() };
    let length: usize = request.header("content-length").parse().expect("a length is a number");
    while read.len() < length {
        more(stream, read).await?;
    }
    request.body = String::from_utf8(read.drain(..length).collect()).expect("a body is UTF-8");
    request.at = Instant::now();
    Some(request)
}

async fn more(stream: &mut (impl AsyncRead + Unpin), read: &mut Vec<u8>) -> Option<()> {
    match stream.read_buf(read).await {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(()),
    }
}
