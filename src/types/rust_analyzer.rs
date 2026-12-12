//! The rust-analyzer type backend: LSP over the child's stdio.
//!
//! - Discovery: the `--rust-analyzer` value, then `NLINT_RUST_ANALYZER`, then
//!   `rustup which rust-analyzer` (run in the project root so that its toolchain file
//!   applies), then `PATH`. An explicit flag or variable that does not work makes the backend
//!   unavailable; it does not fall through to the next source. Every candidate must answer
//!   `--version`.
//! - Startup: `initialize` with `checkOnSave: false` and `cachePriming.enable: false`,
//!   asking for UTF-8 positions, plain-text hover and `experimental/serverStatus`.
//! - Readiness: the first `serverStatus` with `quiescent: true`, waited for up to a timeout.
//!   No request is sent before that, so no early `null` is ever taken as an answer.
//!   `health: "error"` means degraded.
//! - Queries: `TypeOf` is a hover over a range, accepted only when the hover's range is the
//!   requested range (otherwise it describes an enclosing expression). `TypeDefinition` is the
//!   first "go to type" hover action of the same hover (rust-analyzer's `HoverAction::GoToType`,
//!   whose tooltip is the type's module path and name), with the same range check, so one
//!   request answers both. `Definition` and
//!   `Implementations` are the standard requests; `Implements` asks
//!   `rust-analyzer/evaluatePredicate` for `<TypeOf>: <trait path>` at the start of the span,
//!   and asks once more without the default allocator argument (`, Global`) when the first
//!   answer is `invalid`. Requests are pipelined, retried up to three times on
//!   content-modified or cancelled errors, and cached per run by `(file, content hash, query)`.
//! - Files are opened with `didOpen` for their queries and closed with `didClose` when the
//!   engine is done with them, so the server does not keep every buffer of the run.
//! - A server that exits during the run (its output closes or a write fails) reports itself
//!   [`Readiness::Unavailable`] from then on. Requests that get no answer within the request
//!   timeout are answered as unknown and counted ([`TypeBackend::timed_out`]).
//!
//! Protocol details follow rust-analyzer's `crates/rust-analyzer/src/lsp/ext.rs`,
//! `handlers/request.rs` (`handle_hover`, `handle_evaluate_predicate`),
//! `lsp/capabilities.rs` (`negotiated_encoding`) and `reload.rs` (`current_status`).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::text::{Encoding, LineIndex, normalize, path_to_uri, uri_to_path};
use super::{Answer, Location, Query, Readiness, TypeBackend};
use crate::engine::Span;
use crate::json::Value;
use crate::lsp::{Connection, Incoming, RecvError, RpcError, code};

/// How many times a request is re-sent after a content-modified or cancelled error.
const MAX_RETRIES: u32 = 3;

/// How long nlint waits for readiness before it prints a line saying it is waiting.
const READY_NOTICE_AFTER: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub struct Options {
    /// The `--rust-analyzer` command-line value, if given.
    pub binary: Option<PathBuf>,
    /// How long to wait for the server to finish loading the workspace.
    pub ready_timeout: Duration,
    /// How long to wait for a batch of answers without receiving any.
    pub request_timeout: Duration,
    /// Offer UTF-8 positions. Turned off only to test the UTF-16 conversion.
    pub offer_utf8: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            binary: None,
            ready_timeout: Duration::from_secs(120),
            request_timeout: Duration::from_secs(30),
            offer_utf8: true,
        }
    }
}

/// A running rust-analyzer, or the reason why there is none.
pub struct RustAnalyzer {
    state: State,
    /// Timed-out requests of a server that has since stopped.
    timed_out_before: usize,
}

enum State {
    Unavailable(String),
    Running(Box<Server>),
}

struct Server {
    conn: Connection,
    binary: PathBuf,
    version: String,
    encoding: Encoding,
    started: Instant,
    ready_deadline: Instant,
    request_timeout: Duration,
    /// `Some` once the server was quiescent.
    ready: Option<Readiness>,
    /// Why the server stopped working during the run, once it has.
    lost: Option<String>,
    /// Requests given up on after the request timeout.
    timed_out: usize,
    ready_after: Option<Duration>,
    health: String,
    status_message: String,
    files: HashMap<PathBuf, FileState>,
    cache: HashMap<CacheKey, Answer>,
    predicate_supported: bool,
}

struct FileState {
    text: String,
    hash: u64,
    index: LineIndex,
    /// The version sent with `didOpen`/`didChange`, if the file was opened.
    version: Option<i64>,
}

type CacheKey = (PathBuf, u64, Query);

/// One request in a batch.
struct Pending {
    key: CacheKey,
    method: &'static str,
    params: Value,
    attempts: u32,
    /// The predicate was re-sent without `, Global`.
    stripped: bool,
}

impl RustAnalyzer {
    /// Finds, starts and initialises rust-analyzer for the workspace at `root`. Never fails:
    /// problems show up as [`Readiness::Unavailable`].
    pub fn start(root: &Path, options: &Options) -> RustAnalyzer {
        let state = match Server::start(root, options) {
            Ok(server) => State::Running(Box::new(server)),
            Err(reason) => State::Unavailable(reason),
        };
        RustAnalyzer {
            state,
            timed_out_before: 0,
        }
    }

    /// The binary in use and its `--version` output.
    pub fn binary(&self) -> Option<(&Path, &str)> {
        match &self.state {
            State::Running(s) => Some((&s.binary, &s.version)),
            State::Unavailable(_) => None,
        }
    }

    pub fn encoding(&self) -> Option<Encoding> {
        match &self.state {
            State::Running(s) => Some(s.encoding),
            State::Unavailable(_) => None,
        }
    }

    /// How long the server took to become quiescent, once it has.
    pub fn ready_after(&self) -> Option<Duration> {
        match &self.state {
            State::Running(s) => s.ready_after,
            State::Unavailable(_) => None,
        }
    }

    /// Waits for readiness and returns the server, or `None` if it is not usable.
    fn usable(&mut self) -> Option<&mut Server> {
        let readiness = self.readiness();
        if !matches!(readiness, Readiness::Ready | Readiness::Degraded(_)) {
            return None;
        }
        match &mut self.state {
            State::Running(s) => Some(s),
            State::Unavailable(_) => None,
        }
    }
}

impl TypeBackend for RustAnalyzer {
    fn readiness(&mut self) -> Readiness {
        let server = match &mut self.state {
            State::Running(server) => server,
            State::Unavailable(reason) => return Readiness::Unavailable(reason.clone()),
        };
        if let Some(why) = server.lost.clone() {
            let reason = format!("rust-analyzer stopped: {why}");
            self.timed_out_before += server.timed_out;
            self.state = State::Unavailable(reason.clone());
            return Readiness::Unavailable(reason);
        }
        match server.wait_ready() {
            Ok(r) => r,
            Err(reason) => {
                self.timed_out_before += server.timed_out;
                self.state = State::Unavailable(reason.clone());
                Readiness::Unavailable(reason)
            }
        }
    }

    fn prefetch(&mut self, file: &Path, queries: &[Query]) {
        if let Some(server) = self.usable() {
            server.prefetch(file, queries, true);
        }
    }

    fn query(&mut self, file: &Path, query: &Query) -> Answer {
        let Some(server) = self.usable() else {
            return Answer::Unknown;
        };
        server.prefetch(file, std::slice::from_ref(query), false);
        server.cached(file, query).unwrap_or(Answer::Unknown)
    }

    fn done(&mut self, file: &Path) {
        if let State::Running(server) = &mut self.state {
            server.close_file(file);
        }
    }

    fn timed_out(&self) -> usize {
        self.timed_out_before
            + match &self.state {
                State::Running(s) => s.timed_out,
                State::Unavailable(_) => 0,
            }
    }
}

impl Drop for RustAnalyzer {
    fn drop(&mut self) {
        if let State::Running(server) = &mut self.state {
            server.shutdown();
        }
    }
}

// ---------------------------------------------------------------------------------------
// Discovery

/// Returns the binary to run and its `--version` output.
fn discover(root: &Path, flag: Option<&Path>) -> Result<(PathBuf, String), String> {
    if let Some(path) = flag {
        return probe(path, root).map_err(|e| format!("--rust-analyzer {}: {e}", path.display()));
    }
    if let Some(value) = std::env::var_os("NLINT_RUST_ANALYZER").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(value);
        return probe(&path, root)
            .map_err(|e| format!("NLINT_RUST_ANALYZER={}: {e}", path.display()));
    }
    let mut tried = Vec::new();
    match rustup_which(root) {
        Ok(path) => match probe(&path, root) {
            Ok(found) => return Ok(found),
            Err(e) => tried.push(format!("rustup ({}): {e}", path.display())),
        },
        Err(e) => tried.push(format!("rustup: {e}")),
    }
    match find_in_path() {
        Some(path) => match probe(&path, root) {
            Ok(found) => return Ok(found),
            Err(e) => tried.push(format!("PATH ({}): {e}", path.display())),
        },
        None => tried.push("PATH: not found".to_string()),
    }
    Err(format!(
        "rust-analyzer not found ({}); install it with `rustup component add rust-analyzer`",
        tried.join("; ")
    ))
}

fn rustup_which(root: &Path) -> Result<PathBuf, String> {
    let out = Command::new("rustup")
        .args(["which", "rust-analyzer"])
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(err.lines().next().unwrap_or("failed").trim().to_string());
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() {
        return Err("no output".to_string());
    }
    Ok(PathBuf::from(path))
}

fn find_in_path() -> Option<PathBuf> {
    let name = format!("rust-analyzer{}", std::env::consts::EXE_SUFFIX);
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(&name))
        .find(|p| p.is_file())
}

/// Runs `<path> --version` in `root`, the directory the server will run in, and returns the path
/// with the first line of output. The directory matters for the rustup proxy: it picks the
/// toolchain from `root`, so a toolchain without rust-analyzer fails here with rustup's message
/// instead of the server exiting right after it starts.
fn probe(path: &Path, root: &Path) -> Result<(PathBuf, String), String> {
    let out = Command::new(path)
        .arg("--version")
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let version = stdout.lines().next().unwrap_or("").trim().to_string();
    if !out.status.success() || !version.starts_with("rust-analyzer") {
        let err = String::from_utf8_lossy(&out.stderr);
        let detail = err.lines().next().unwrap_or("").trim();
        return Err(format!("`--version` failed ({}) {detail}", out.status)
            .trim_end()
            .to_string());
    }
    Ok((path.to_path_buf(), version))
}

// ---------------------------------------------------------------------------------------
// Server

impl Server {
    fn start(root: &Path, options: &Options) -> Result<Server, String> {
        let root = normalize(root);
        let (binary, version) = discover(&root, options.binary.as_deref())?;
        let started = Instant::now();
        let mut conn = Connection::spawn(
            Command::new(&binary)
                .current_dir(&root)
                .stderr(Stdio::null()),
        )
        .map_err(|e| format!("cannot start {}: {e}", binary.display()))?;

        let root_uri = path_to_uri(&root);
        let name = root
            .file_name()
            .map_or("root".to_string(), |n| n.to_string_lossy().into_owned());
        let params = Value::object([
            ("processId", Value::Int(i64::from(std::process::id()))),
            (
                "clientInfo",
                Value::object([
                    ("name", Value::from("nlint")),
                    ("version", Value::from(env!("CARGO_PKG_VERSION"))),
                ]),
            ),
            ("rootUri", Value::from(root_uri.as_str())),
            (
                "workspaceFolders",
                Value::Array(vec![Value::object([
                    ("uri", Value::from(root_uri.as_str())),
                    ("name", Value::from(name)),
                ])]),
            ),
            (
                "capabilities",
                Value::object([
                    (
                        "general",
                        Value::object([(
                            "positionEncodings",
                            Value::Array(if options.offer_utf8 {
                                vec!["utf-8".into(), "utf-16".into()]
                            } else {
                                vec!["utf-16".into()]
                            }),
                        )]),
                    ),
                    (
                        "textDocument",
                        Value::object([
                            (
                                "hover",
                                Value::object([(
                                    "contentFormat",
                                    Value::Array(vec!["plaintext".into()]),
                                )]),
                            ),
                            ("definition", Value::object([("linkSupport", false.into())])),
                            (
                                "implementation",
                                Value::object([("linkSupport", false.into())]),
                            ),
                        ]),
                    ),
                    (
                        "experimental",
                        Value::object([
                            ("serverStatusNotification", true.into()),
                            // Hover actions carry the type's definition and path.
                            ("hoverActions", true.into()),
                            (
                                "commands",
                                Value::object([(
                                    "commands",
                                    Value::Array(vec!["rust-analyzer.gotoLocation".into()]),
                                )]),
                            ),
                        ]),
                    ),
                ]),
            ),
            (
                "initializationOptions",
                Value::object([
                    ("checkOnSave", false.into()),
                    ("cachePriming", Value::object([("enable", false.into())])),
                ]),
            ),
        ]);
        // `initialize` gets the request timeout; the ready timeout starts after it.
        let deadline = started + options.request_timeout;
        let id = conn
            .request("initialize", params)
            .map_err(|e| format!("cannot talk to rust-analyzer: {e}"))?;
        // `initialize` is answered before any status notification, so none is lost here.
        let result = match conn.wait_for(id, deadline, |_, _| {}) {
            Ok(Ok(result)) => result,
            Ok(Err(e)) => return Err(format!("initialize failed: {}", e.message)),
            Err(RecvError::Timeout) => return Err("initialize timed out".to_string()),
            Err(RecvError::Closed(why)) => return Err(format!("rust-analyzer exited: {why}")),
        };
        let encoding = match result.get_path(&["capabilities", "positionEncoding"]) {
            Some(v) if v.as_str() == Some("utf-8") => Encoding::Utf8,
            _ => Encoding::Utf16,
        };
        conn.notify("initialized", Value::object::<&str>([]))
            .map_err(|e| format!("cannot talk to rust-analyzer: {e}"))?;
        Ok(Server {
            conn,
            binary,
            version,
            encoding,
            started,
            ready_deadline: Instant::now() + options.ready_timeout,
            request_timeout: options.request_timeout,
            ready: None,
            lost: None,
            timed_out: 0,
            ready_after: None,
            health: "ok".to_string(),
            status_message: String::new(),
            files: HashMap::new(),
            cache: HashMap::new(),
            predicate_supported: true,
        })
    }

    /// Handles a notification that arrives at any time.
    fn on_notification(&mut self, method: &str, params: &Value) {
        if method != "experimental/serverStatus" {
            return;
        }
        if let Some(h) = params.get("health").and_then(Value::as_str) {
            self.health = h.to_string();
        }
        self.status_message = params
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let quiescent = params.get("quiescent").and_then(Value::as_bool) == Some(true);
        if quiescent && self.ready.is_none() {
            self.ready_after = Some(self.started.elapsed());
            self.ready = Some(if self.health == "error" {
                let msg = if self.status_message.is_empty() {
                    "rust-analyzer reported an error".to_string()
                } else {
                    self.status_message.clone()
                };
                Readiness::Degraded(msg)
            } else {
                Readiness::Ready
            });
        }
    }

    /// Waits until the server is quiescent or the ready deadline passes. `Err` when the
    /// server is gone.
    fn wait_ready(&mut self) -> Result<Readiness, String> {
        if self.conn.is_closed() {
            return Err("rust-analyzer exited".to_string());
        }
        // Say on stderr why nothing happens when loading takes a while.
        let mut notice = (self.ready.is_none()).then(|| Instant::now() + READY_NOTICE_AFTER);
        while self.ready.is_none() {
            // After the deadline, still drain what already arrived without blocking.
            let until = notice.map_or(self.ready_deadline, |n| n.min(self.ready_deadline));
            let deadline = until.max(Instant::now());
            match self.conn.recv(deadline) {
                Ok(Incoming::Notification { method, params }) => {
                    self.on_notification(&method, &params);
                }
                Ok(Incoming::Response { .. }) => {}
                Err(RecvError::Timeout)
                    if notice.is_some() && Instant::now() < self.ready_deadline =>
                {
                    notice = None;
                    let left = self
                        .ready_deadline
                        .saturating_duration_since(Instant::now());
                    eprintln!(
                        "nlint: waiting for rust-analyzer to load the workspace (up to {}s more)",
                        left.as_secs()
                    );
                }
                Err(RecvError::Timeout) => return Ok(Readiness::Loading),
                Err(RecvError::Closed(why)) => return Err(format!("rust-analyzer exited: {why}")),
            }
        }
        Ok(self.ready.clone().unwrap_or(Readiness::Loading))
    }

    /// Loads `file` (re-reading it if `reload`), and tells the server about new content.
    fn load(&mut self, file: &Path, reload: bool) -> Option<PathBuf> {
        let path = normalize(file);
        if !reload && self.files.get(&path).is_some_and(|f| f.version.is_some()) {
            return Some(path);
        }
        let text = std::fs::read_to_string(&path).ok()?;
        let hash = hash_text(&text);
        let uri = path_to_uri(&path);
        let previous = self
            .files
            .get(&path)
            .and_then(|f| f.version.map(|v| (v, f.hash)));
        let sent = match previous {
            Some((_, h)) if h == hash => Ok(()),
            Some((v, _)) => {
                let params = Value::object([
                    (
                        "textDocument",
                        Value::object([
                            ("uri", Value::from(uri.as_str())),
                            ("version", Value::Int(v + 1)),
                        ]),
                    ),
                    (
                        "contentChanges",
                        Value::Array(vec![Value::object([("text", Value::from(text.as_str()))])]),
                    ),
                ]);
                self.conn.notify("textDocument/didChange", params)
            }
            None => {
                let params = Value::object([(
                    "textDocument",
                    Value::object([
                        ("uri", Value::from(uri.as_str())),
                        ("languageId", Value::from("rust")),
                        ("version", Value::Int(1)),
                        ("text", Value::from(text.as_str())),
                    ]),
                )]);
                self.conn.notify("textDocument/didOpen", params)
            }
        };
        if let Err(e) = sent {
            self.lost
                .get_or_insert_with(|| format!("the connection closed ({e})"));
            return None;
        }
        let version = match previous {
            Some((v, h)) if h == hash => v,
            Some((v, _)) => v + 1,
            None => 1,
        };
        let index = LineIndex::new(&text);
        self.files.insert(
            path.clone(),
            FileState {
                text,
                hash,
                index,
                version: Some(version),
            },
        );
        Some(path)
    }

    /// Sends `didClose` for `file` if it is open. Its cached answers stay; a later query
    /// opens it again.
    fn close_file(&mut self, file: &Path) {
        let path = normalize(file);
        let Some(state) = self.files.get_mut(&path) else {
            return;
        };
        if state.version.take().is_none() || self.lost.is_some() {
            return;
        }
        let params = Value::object([(
            "textDocument",
            Value::object([("uri", Value::from(path_to_uri(&path)))]),
        )]);
        if let Err(e) = self.conn.notify("textDocument/didClose", params) {
            self.lost
                .get_or_insert_with(|| format!("the connection closed ({e})"));
        }
    }

    fn cached(&self, file: &Path, query: &Query) -> Option<Answer> {
        let path = normalize(file);
        let hash = self.files.get(&path)?.hash;
        self.cache.get(&(path, hash, query.clone())).cloned()
    }

    fn prefetch(&mut self, file: &Path, queries: &[Query], reload: bool) {
        let Some(path) = self.load(file, reload) else {
            return;
        };
        let Some(state) = self.files.get(&path) else {
            return;
        };
        let hash = state.hash;
        let key = |q: &Query| (path.clone(), hash, q.clone());

        // Phase 1: everything except predicates, plus the type each predicate needs.
        let mut batch = Vec::new();
        let mut wanted = std::collections::HashSet::new();
        for q in queries {
            let q1 = match q {
                Query::Implements { span, .. } => Query::TypeOf(*span),
                other => other.clone(),
            };
            if !self.cache.contains_key(&key(&q1)) && wanted.insert(q1.clone()) {
                batch.push(self.request_for(&path, key(&q1)));
            }
        }
        self.run(batch);

        // Phase 2: predicates over the types from phase 1.
        let mut batch = Vec::new();
        for q in queries {
            let Query::Implements { span, trait_path } = q else {
                continue;
            };
            if self.cache.contains_key(&key(q)) || !wanted.insert(q.clone()) {
                continue;
            }
            match self.cache.get(&key(&Query::TypeOf(*span))) {
                Some(Answer::Type(ty)) if self.predicate_supported => {
                    let mut p = self.request_for(&path, key(q));
                    if let Value::Object(members) = &mut p.params {
                        members.push(("text".to_string(), format!("{ty}: {trait_path}").into()));
                    }
                    batch.push(p);
                }
                _ => {
                    self.cache.insert(key(q), Answer::Unknown);
                }
            }
        }
        self.run(batch);
    }

    /// Builds the request for `key` (the predicate text is added by the caller).
    fn request_for(&self, path: &Path, key: CacheKey) -> Pending {
        let state = &self.files[path];
        let pos = |offset: u32| {
            let (line, character) = state.index.position(&state.text, offset, self.encoding);
            Value::object([
                ("line", Value::from(line)),
                ("character", Value::from(character)),
            ])
        };
        let doc = Value::object([("uri", Value::from(path_to_uri(path)))]);
        let span = match &key.2 {
            Query::TypeOf(s)
            | Query::TypeDefinition(s)
            | Query::Definition(s)
            | Query::Implementations(s) => *s,
            Query::Implements { span, .. } => *span,
        };
        let (method, params) = match &key.2 {
            Query::TypeOf(_) | Query::TypeDefinition(_) => (
                "textDocument/hover",
                Value::object([
                    ("textDocument", doc),
                    (
                        "position",
                        Value::object([("start", pos(span.start)), ("end", pos(span.end))]),
                    ),
                ]),
            ),
            Query::Definition(_) => (
                "textDocument/definition",
                Value::object([("textDocument", doc), ("position", pos(span.start))]),
            ),
            Query::Implementations(_) => (
                "textDocument/implementation",
                Value::object([("textDocument", doc), ("position", pos(span.start))]),
            ),
            Query::Implements { .. } => (
                "rust-analyzer/evaluatePredicate",
                Value::object([("textDocument", doc), ("position", pos(span.start))]),
            ),
        };
        Pending {
            key,
            method,
            params,
            attempts: 0,
            stripped: false,
        }
    }

    /// Sends every request at once, then collects the answers into the cache.
    fn run(&mut self, batch: Vec<Pending>) {
        let mut pending: HashMap<i64, Pending> = HashMap::new();
        for p in batch {
            self.send(p, &mut pending);
        }
        let mut deadline = Instant::now() + self.request_timeout;
        let mut timed_out = false;
        while !pending.is_empty() {
            match self.conn.recv(deadline) {
                Ok(Incoming::Notification { method, params }) => {
                    self.on_notification(&method, &params);
                }
                Ok(Incoming::Response { id, result }) => {
                    // Responses to ids we gave up on are ignored.
                    let Some(p) = pending.remove(&id) else {
                        continue;
                    };
                    deadline = Instant::now() + self.request_timeout;
                    self.complete(p, result, &mut pending);
                }
                Err(RecvError::Timeout) => {
                    timed_out = true;
                    break;
                }
                Err(RecvError::Closed(why)) => {
                    self.lost.get_or_insert(why);
                    break;
                }
            }
        }
        if timed_out {
            self.timed_out += pending.len();
        }
        for (id, p) in pending {
            let _ = self.conn.cancel(id);
            self.cache.insert(p.key, Answer::Unknown);
        }
    }

    fn send(&mut self, p: Pending, pending: &mut HashMap<i64, Pending>) {
        match self.conn.request(p.method, p.params.clone()) {
            Ok(id) => {
                pending.insert(id, p);
            }
            Err(e) => {
                self.lost
                    .get_or_insert_with(|| format!("the connection closed ({e})"));
                self.cache.insert(p.key, Answer::Unknown);
            }
        }
    }

    fn complete(
        &mut self,
        mut p: Pending,
        result: Result<Value, RpcError>,
        pending: &mut HashMap<i64, Pending>,
    ) {
        let answer = match result {
            Err(e)
                if matches!(
                    e.code,
                    code::CONTENT_MODIFIED | code::SERVER_CANCELLED | code::REQUEST_CANCELLED
                ) && p.attempts < MAX_RETRIES =>
            {
                p.attempts += 1;
                self.send(p, pending);
                return;
            }
            Err(e) => {
                if e.code == code::METHOD_NOT_FOUND && p.method == "rust-analyzer/evaluatePredicate"
                {
                    self.predicate_supported = false;
                }
                Answer::Unknown
            }
            Ok(v)
                if p.method == "rust-analyzer/evaluatePredicate"
                    && !p.stripped
                    && v.get("status").and_then(Value::as_str) == Some("invalid") =>
            {
                // `Vec<u8, Global>: Clone` is invalid because `Global` is not in scope; the
                // type without the default allocator argument means the same.
                let text = p.params.get("text").and_then(Value::as_str);
                match text.and_then(strip_global) {
                    Some(t) => {
                        if let Value::Object(members) = &mut p.params {
                            members.retain(|(k, _)| k != "text");
                            members.push(("text".to_string(), t.into()));
                        }
                        p.stripped = true;
                        self.send(p, pending);
                        return;
                    }
                    None => Answer::Invalid,
                }
            }
            Ok(v) => match &p.key.2 {
                // One hover answers both: keep the other answer too. A hover over a range that
                // is not an expression describes the enclosing one; only an answer about exactly
                // the requested range is about this node.
                Query::TypeOf(s) | Query::TypeDefinition(s) => {
                    let (path, hash) = (p.key.0.clone(), p.key.1);
                    let same = v.get("range").and_then(|r| self.span_of(&path, r)) == Some(*s);
                    let (ty, def) = if same {
                        let ty = hover_type(&v).map_or(Answer::Unknown, Answer::Type);
                        (ty, self.type_definition(&v).unwrap_or(Answer::Unknown))
                    } else {
                        (Answer::Unknown, Answer::Unknown)
                    };
                    let (this, other) = match &p.key.2 {
                        Query::TypeOf(_) => (ty, (Query::TypeDefinition(*s), def)),
                        _ => (def, (Query::TypeOf(*s), ty)),
                    };
                    self.cache.entry((path, hash, other.0)).or_insert(other.1);
                    this
                }
                Query::Definition(_) | Query::Implementations(_) => {
                    Answer::Locations(self.locations(&v))
                }
                Query::Implements { .. } => match v.get("status").and_then(Value::as_str) {
                    Some("holds") => Answer::Holds,
                    Some("notProven") => Answer::NotProven,
                    Some("invalid") => Answer::Invalid,
                    _ => Answer::Unknown,
                },
            },
        };
        self.cache.insert(p.key, answer);
    }

    /// The first `rust-analyzer.gotoLocation` command of a hover's actions: the outermost
    /// named type. Its tooltip is the path (`alloc::vec::Vec`); the title (the bare name) is
    /// used when there is none.
    fn type_definition(&mut self, hover: &Value) -> Option<Answer> {
        let command = hover
            .get("actions")?
            .as_array()?
            .iter()
            .filter_map(|group| group.get("commands")?.as_array())
            .flatten()
            .find(|c| {
                c.get("command").and_then(Value::as_str) == Some("rust-analyzer.gotoLocation")
            })?;
        let path = command
            .get("tooltip")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .or_else(|| command.get("title").and_then(Value::as_str))?
            .to_string();
        let target = command.get("arguments")?.as_array()?.first()?;
        let location = self.locations(target).into_iter().next()?;
        Some(Answer::TypeDefinition { path, location })
    }

    /// Converts `Location | Location[] | LocationLink[] | null` into byte spans.
    fn locations(&mut self, v: &Value) -> Vec<Location> {
        let items: Vec<&Value> = match v {
            Value::Array(items) => items.iter().collect(),
            Value::Object(_) => vec![v],
            _ => Vec::new(),
        };
        let mut out = Vec::new();
        for item in items {
            let (uri, range) = match (item.get("targetUri"), item.get("uri")) {
                (Some(u), _) => (
                    u,
                    item.get("targetSelectionRange")
                        .or_else(|| item.get("targetRange")),
                ),
                (None, Some(u)) => (u, item.get("range")),
                (None, None) => continue,
            };
            let (Some(path), Some(range)) = (uri.as_str().and_then(uri_to_path), range) else {
                continue;
            };
            if let Some(span) = self.span_of(&path, range) {
                out.push(Location { file: path, span });
            }
        }
        out
    }

    /// The byte span of an LSP range in `path`, reading the file if needed.
    fn span_of(&mut self, path: &Path, range: &Value) -> Option<Span> {
        if !self.files.contains_key(path) {
            let text = std::fs::read_to_string(path).ok()?;
            let state = FileState {
                hash: hash_text(&text),
                index: LineIndex::new(&text),
                text,
                version: None,
            };
            self.files.insert(path.to_path_buf(), state);
        }
        let state = self.files.get(path)?;
        let offset = |p: &Value| {
            let line = u32::try_from(p.get("line")?.as_i64()?).ok()?;
            let ch = u32::try_from(p.get("character")?.as_i64()?).ok()?;
            state.index.offset(&state.text, line, ch, self.encoding)
        };
        Some(Span {
            start: offset(range.get("start")?)?,
            end: offset(range.get("end")?)?,
        })
    }

    /// `shutdown`, `exit`, then wait for the process and kill it if it lingers.
    fn shutdown(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        if !self.conn.is_closed()
            && let Ok(id) = self.conn.request("shutdown", Value::Null)
        {
            let _ = self.conn.wait_for(id, deadline, |_, _| {});
            let _ = self.conn.notify("exit", Value::Null);
        }
        self.conn.close(Duration::from_secs(2));
    }
}

/// The predicate without the default allocator argument (`Vec<u8, Global>` -> `Vec<u8>`), or
/// `None` when it has none.
fn strip_global(text: &str) -> Option<String> {
    text.contains(", Global>")
        .then(|| text.replace(", Global>", ">"))
}

fn hash_text(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// The type from a ranged hover in plain text: either the first line, or the `Type:` line
/// when the expression is coerced (`Type: X` / `Coerced to: Y`).
fn hover_type(v: &Value) -> Option<String> {
    let contents = v.get("contents")?;
    let text = match contents {
        Value::String(s) => s.as_str(),
        Value::Object(_) => contents.get("value")?.as_str()?,
        Value::Array(items) => items
            .first()?
            .as_str()
            .or_else(|| items.first()?.get("value")?.as_str())?,
        _ => return None,
    };
    let first = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let ty = first.strip_prefix("Type:").map_or(first, str::trim);
    (!ty.is_empty()).then(|| ty.to_string())
}
