//! `Content-Length` framing and a JSON-RPC 2.0 connection to a child process, shared by the
//! rust-analyzer client and the plugin host.
//!
//! [`Connection`] owns the child. A reader thread parses framed messages from the child's
//! stdout and hands them over an mpsc channel, so the child can never block on a full stdout
//! pipe while we are still writing pipelined requests to its stdin. Requests that the child
//! sends to us are answered with `null` automatically.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::json::{self, Value};

/// Messages larger than this are rejected as corrupt.
const MAX_MESSAGE: usize = 512 * 1024 * 1024;

/// Reads and writes `Content-Length: N\r\n\r\n<body>` messages.
pub struct Framing<R, W> {
    pub reader: R,
    pub writer: W,
}

impl<R: BufRead, W: Write> Framing<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        Framing { reader, writer }
    }

    /// Reads one message body. `Ok(None)` at end of stream.
    pub fn read(&mut self) -> io::Result<Option<Vec<u8>>> {
        read_message(&mut self.reader)
    }

    /// Writes one message body with its header and flushes.
    pub fn write(&mut self, body: &[u8]) -> io::Result<()> {
        write_message(&mut self.writer, body)
    }
}

/// Reads one framed message body. `Ok(None)` on a clean end of stream before a header.
///
/// Header names are case-insensitive, lines may end in `\r\n` or `\n`, and headers other
/// than `Content-Length` (such as `Content-Type`) are ignored.
pub fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut length = None;
    let mut line = Vec::new();
    let mut first = true;
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            if first {
                return Ok(None);
            }
            return Err(invalid(
                io::ErrorKind::UnexpectedEof,
                "end of stream inside a header",
            ));
        }
        first = false;
        let text = std::str::from_utf8(&line)
            .map_err(|_| invalid(io::ErrorKind::InvalidData, "header is not UTF-8"))?
            .trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            break;
        }
        let Some((name, value)) = text.split_once(':') else {
            return Err(invalid(io::ErrorKind::InvalidData, "malformed header line"));
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            let n: usize = value
                .trim()
                .parse()
                .map_err(|_| invalid(io::ErrorKind::InvalidData, "bad Content-Length"))?;
            length = Some(n);
        }
    }
    let Some(length) = length else {
        return Err(invalid(
            io::ErrorKind::InvalidData,
            "missing Content-Length",
        ));
    };
    if length > MAX_MESSAGE {
        return Err(invalid(io::ErrorKind::InvalidData, "message too large"));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(Some(body))
}

/// Writes one framed message and flushes.
pub fn write_message<W: Write>(writer: &mut W, body: &[u8]) -> io::Result<()> {
    let mut buf = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    buf.extend_from_slice(body);
    writer.write_all(&buf)?;
    writer.flush()
}

fn invalid(kind: io::ErrorKind, msg: &str) -> io::Error {
    io::Error::new(kind, msg.to_string())
}

// ---------------------------------------------------------------------------------------
// JSON-RPC

/// Standard JSON-RPC and LSP error codes.
pub mod code {
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const REQUEST_CANCELLED: i64 = -32800;
    pub const CONTENT_MODIFIED: i64 = -32801;
    pub const SERVER_CANCELLED: i64 = -32802;
}

/// An error response.
#[derive(Clone, Debug, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

/// A message from the child that the caller has to handle.
#[derive(Clone, Debug)]
pub enum Incoming {
    Response {
        id: i64,
        result: Result<Value, RpcError>,
    },
    Notification {
        method: String,
        params: Value,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecvError {
    Timeout,
    /// The child closed its stdout or sent something that is not JSON-RPC.
    Closed(String),
}

enum ReaderEvent {
    Message(Value),
    Closed(String),
}

/// A JSON-RPC connection to a child process over its stdin and stdout.
///
/// Dropping the connection closes stdin, gives the child a moment to exit and then kills it.
pub struct Connection {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<ReaderEvent>,
    next_id: i64,
    closed: Option<String>,
    /// Responses received while waiting for a different id.
    parked: HashMap<i64, Result<Value, RpcError>>,
}

impl Connection {
    /// Spawns `command` with piped stdin and stdout. Stderr is left as configured on
    /// `command` (callers usually set it to null so that it cannot fill up and block).
    pub fn spawn(command: &mut Command) -> io::Result<Connection> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let stdin = child.stdin.take();
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(invalid(io::ErrorKind::BrokenPipe, "child has no stdout"));
        };
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("nlint-rpc-reader".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    let event = match read_message(&mut reader) {
                        Ok(Some(body)) => match json::parse_bytes(&body) {
                            Ok(v) => ReaderEvent::Message(v),
                            Err(e) => ReaderEvent::Closed(format!("invalid JSON from child: {e}")),
                        },
                        Ok(None) => ReaderEvent::Closed("child closed its output".to_string()),
                        Err(e) => ReaderEvent::Closed(format!("cannot read from child: {e}")),
                    };
                    let stop = matches!(event, ReaderEvent::Closed(_));
                    if tx.send(event).is_err() || stop {
                        return;
                    }
                }
            })?;
        Ok(Connection {
            child,
            stdin,
            rx,
            next_id: 1,
            closed: None,
            parked: HashMap::new(),
        })
    }

    fn send(&mut self, message: Value) -> io::Result<()> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(invalid(io::ErrorKind::BrokenPipe, "connection is closed"));
        };
        write_message(stdin, message.to_json().as_bytes())
    }

    /// Sends a request and returns its id without waiting for the response.
    pub fn request(&mut self, method: &str, params: Value) -> io::Result<i64> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(Value::object([
            ("jsonrpc", Value::from("2.0")),
            ("id", Value::Int(id)),
            ("method", Value::from(method)),
            ("params", params),
        ]))?;
        Ok(id)
    }

    pub fn notify(&mut self, method: &str, params: Value) -> io::Result<()> {
        self.send(Value::object([
            ("jsonrpc", Value::from("2.0")),
            ("method", Value::from(method)),
            ("params", params),
        ]))
    }

    /// Answers a request that the child sent.
    pub fn respond(&mut self, id: Value, result: Value) -> io::Result<()> {
        self.send(Value::object([
            ("jsonrpc", Value::from("2.0")),
            ("id", id),
            ("result", result),
        ]))
    }

    /// Asks the child to drop request `id` (LSP `$/cancelRequest`).
    pub fn cancel(&mut self, id: i64) -> io::Result<()> {
        self.notify("$/cancelRequest", Value::object([("id", Value::Int(id))]))
    }

    /// Receives the next response or notification, waiting until `deadline`. Requests from
    /// the child are answered with `null` and never returned.
    pub fn recv(&mut self, deadline: Instant) -> Result<Incoming, RecvError> {
        if let Some(&id) = self.parked.keys().next() {
            let result = self.parked.remove(&id).unwrap_or(Ok(Value::Null));
            return Ok(Incoming::Response { id, result });
        }
        loop {
            if let Some(reason) = &self.closed {
                return Err(RecvError::Closed(reason.clone()));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let msg = match self.rx.recv_timeout(remaining) {
                Ok(ReaderEvent::Message(v)) => v,
                Ok(ReaderEvent::Closed(reason)) => {
                    self.closed = Some(reason);
                    continue;
                }
                Err(RecvTimeoutError::Timeout) => return Err(RecvError::Timeout),
                Err(RecvTimeoutError::Disconnected) => {
                    self.closed = Some("reader thread stopped".to_string());
                    continue;
                }
            };
            let method = msg
                .get("method")
                .and_then(Value::as_str)
                .map(str::to_string);
            match (method, msg.get("id")) {
                (Some(_), Some(id)) => {
                    // A request from the child: we support none, so answer `null`.
                    if let Err(e) = self.respond(id.clone(), Value::Null) {
                        self.closed = Some(format!("cannot write to child: {e}"));
                    }
                }
                (Some(method), None) => {
                    let params = msg.get("params").cloned().unwrap_or(Value::Null);
                    return Ok(Incoming::Notification { method, params });
                }
                (None, Some(id)) => {
                    let Some(id) = id.as_i64() else { continue };
                    return Ok(Incoming::Response {
                        id,
                        result: response_result(&msg),
                    });
                }
                (None, None) => {}
            }
        }
    }

    /// Waits for the response to `id`. Notifications that arrive meanwhile are passed to
    /// `on_notification`; responses to other ids are kept for later [`Connection::recv`]
    /// calls.
    pub fn wait_for(
        &mut self,
        id: i64,
        deadline: Instant,
        mut on_notification: impl FnMut(&str, &Value),
    ) -> Result<Result<Value, RpcError>, RecvError> {
        if let Some(result) = self.parked.remove(&id) {
            return Ok(result);
        }
        loop {
            match self.recv_unparked(deadline)? {
                Incoming::Response { id: got, result } if got == id => return Ok(result),
                Incoming::Response { id: other, result } => {
                    self.parked.insert(other, result);
                }
                Incoming::Notification { method, params } => on_notification(&method, &params),
            }
        }
    }

    /// Like [`Connection::recv`] but never returns a parked response.
    fn recv_unparked(&mut self, deadline: Instant) -> Result<Incoming, RecvError> {
        let parked = std::mem::take(&mut self.parked);
        let r = self.recv(deadline);
        self.parked.extend(parked);
        r
    }

    /// True once the child has closed its output.
    pub fn is_closed(&self) -> bool {
        self.closed.is_some()
    }

    /// Closes stdin, waits up to `grace` for the child to exit, then kills it.
    pub fn close(&mut self, grace: Duration) {
        self.stdin = None;
        let deadline = Instant::now() + grace;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                _ => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.close(Duration::from_millis(500));
    }
}

fn response_result(msg: &Value) -> Result<Value, RpcError> {
    if let Some(err) = msg.get("error") {
        return Err(RpcError {
            code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        });
    }
    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
}
