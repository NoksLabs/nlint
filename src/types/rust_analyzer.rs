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
//!   No request is sent before that, so no early `null` is ever taken as an answer. A status
//!   with `quiescent: false` after that (a workspace reload) is waited for again, with a fresh
//!   timeout, before the next request.
//!   `health: "error"` at that first quiescent status means degraded. Health is not read
//!   again: a reload that fails (a manifest broken during the run) keeps the workspace loaded
//!   before (`reload.rs`, `switch_workspaces`), rust-analyzer keeps answering from it, and so
//!   nlint keeps using it.
//! - Queries: `TypeOf` is a hover over a range, accepted only when the hover's range is the
//!   requested range (otherwise it describes an enclosing expression). `TypeDefinition` is the
//!   first "go to type" hover action of the same hover (rust-analyzer's `HoverAction::GoToType`,
//!   whose tooltip is the type's module path and name), with the same range check, so one
//!   request answers both; it is kept only when the hover's type is that type itself (not a
//!   tuple, array, slice or closure that contains it).
//!   Inside macro arguments a ranged hover describes the whole macro call (`hover_ranged` walks
//!   up from `covering_element` of the unexpanded file, `crates/ide/src/hover.rs:408-456`), so
//!   when the range differs nlint asks again by position, which rust-analyzer maps into the
//!   expansion (`hover.rs:242`): for a path, over its last token, read as a binding's
//!   declaration; for a call that ends with its argument list (no `::` before it), over a
//!   parenthesis of that list, which hovers as the type of the call (`hover.rs:353-366`). The
//!   position is chosen with rust-analyzer's token ranks (`hover.rs:167-182`; on a tie the right
//!   token wins, `crates/ide-db/src/helpers.rs:28-33`), and the call's answer is kept only when
//!   the hover's range is that parenthesis, the hover names one type, and
//!   `textDocument/selectionRange` at the same position grows from the argument list straight to
//!   the node (`extend_tokens_from_range`, `crates/ide/src/extend_selection.rs:118-182`), so the
//!   call in the expansion covers exactly the node's tokens. Path-qualified callees and turbofish
//!   fail that check (`::` is two tokens in a token tree) and stay unknown. `Definition` and
//!   `Implementations` are the standard requests; `Implements` asks
//!   `rust-analyzer/evaluatePredicate` for `<TypeOf>: <trait path>` at the start of the span,
//!   with every elided lifetime bound by a `for<...>` binder (`&str` becomes
//!   `for<'n0> &'n0 str`, which rust-analyzer accepts where `&str` is invalid), and asks once
//!   more without the default type arguments (`, Global` and `, RandomState`, which are not in
//!   scope) when the first answer is `invalid`. Requests are pipelined, retried up to three times on
//!   content-modified or cancelled errors, and cached per run by `(file, content hash, query)`.
//! - Files are opened with `didOpen` with the engine's text ([`TypeBackend::open`], before every
//!   lint pass), changed with `didChange` when a fix pass changed the text, and closed with
//!   `didClose` when the engine is done with them (after `nlint fix` wrote them), so answers
//!   are about the text being linted and the server does not keep every buffer of the run.
//! - A server that exits during the run (its output closes or a write fails) reports itself
//!   [`Readiness::Unavailable`] from then on. Requests that get no answer within the request
//!   timeout are answered as unknown and counted ([`TypeBackend::timed_out`]); a batch that
//!   times out also makes the server unavailable ("did not answer within Ns"), so a stalled
//!   server costs one timeout per run, not one per file.
//! - `nlint lsp` passes an [`Interrupt`] ([`Options::interrupt`]) and a zero ready timeout: a
//!   batch is given up, its requests cancelled with `$/cancelRequest` and nothing cached for
//!   them, as soon as the editor sends a message; readiness never waits.
//!
//! Protocol details follow rust-analyzer's `crates/rust-analyzer/src/lsp/ext.rs`,
//! `handlers/request.rs` (`handle_hover`, `handle_evaluate_predicate`, `handle_selection_range`),
//! `lsp/capabilities.rs` (`negotiated_encoding`) and `reload.rs` (`current_status`).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::text::{Encoding, LineIndex, normalize, path_to_uri, uri_to_path};
use super::{Answer, Interrupt, Location, Query, Readiness, TypeBackend};
use crate::engine::Span;
use crate::json::Value;
use crate::lsp::{Connection, Incoming, RecvError, RpcError, code};
use crate::syntax::SyntaxKind;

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
    /// Give up a batch of answers when this is set (`nlint lsp`: a client message is waiting).
    /// Answers given up on are not cached, so they are asked again next time.
    pub interrupt: Option<Interrupt>,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            binary: None,
            ready_timeout: Duration::from_secs(120),
            request_timeout: Duration::from_secs(30),
            offer_utf8: true,
            interrupt: None,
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
    /// Until when to wait for the server to become quiescent: set at startup, and again
    /// when the server starts loading the workspace again during the run.
    ready_deadline: Instant,
    ready_timeout: Duration,
    request_timeout: Duration,
    /// `Some` once the server was quiescent.
    ready: Option<Readiness>,
    /// The `quiescent` flag of the last status. False again while a workspace reload runs.
    quiescent: bool,
    /// Why the server stopped working during the run, once it has (the full reason, as
    /// [`Readiness::Unavailable`] shows it).
    lost: Option<String>,
    /// Requests given up on after the request timeout.
    timed_out: usize,
    ready_after: Option<Duration>,
    health: String,
    status_message: String,
    files: HashMap<PathBuf, FileState>,
    cache: HashMap<CacheKey, Answer>,
    predicate_supported: bool,
    interrupt: Option<Interrupt>,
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
    /// The predicate was re-sent without `, Global` and `, RandomState`.
    stripped: bool,
    /// Where a type hover is (see [`Stage`]).
    stage: Stage,
}

/// The steps of a `TypeOf` / `TypeDefinition` question. rust-analyzer does not map a ranged
/// hover inside macro arguments into the expansion (it describes the whole macro call), but it
/// maps a position hover, so a node inside a macro call is asked again by position.
enum Stage {
    /// The ranged hover over the node.
    Ranged,
    /// A position hover over the last token of a path (a variable, parameter, `const` or
    /// `static`).
    Name,
    /// A position hover over a parenthesis of a call's argument list.
    CallHover(CallProbe),
    /// The selection ranges at the same position, to confirm that the call is the node.
    CallSelection {
        probe: CallProbe,
        ty: String,
        def: Answer,
    },
}

/// Where to ask about a call whose node ends with its argument list: a position where
/// rust-analyzer's hover picks the `(` or `)` token of that list.
#[derive(Clone, Copy, Debug)]
struct CallProbe {
    offset: u32,
    open: Span,
    close: Span,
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
        if let Some(reason) = server.lost.clone() {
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

    fn open(&mut self, file: &Path, text: &str) {
        if let Some(server) = self.usable() {
            server.open(file, text);
        }
    }

    fn prefetch(&mut self, file: &Path, queries: &[Query]) {
        if let Some(server) = self.usable() {
            server.prefetch(file, queries);
        }
    }

    fn query(&mut self, file: &Path, query: &Query) -> Answer {
        let Some(server) = self.usable() else {
            return Answer::Unknown;
        };
        server.prefetch(file, std::slice::from_ref(query));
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
            ready_timeout: options.ready_timeout,
            request_timeout: options.request_timeout,
            ready: None,
            quiescent: false,
            lost: None,
            timed_out: 0,
            ready_after: None,
            health: "ok".to_string(),
            status_message: String::new(),
            files: HashMap::new(),
            cache: HashMap::new(),
            predicate_supported: true,
            interrupt: options.interrupt.clone(),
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
        if self.ready.is_some() && self.quiescent && !quiescent {
            // A workspace reload (a manifest changed, for example): wait for it again, with a
            // fresh ready timeout, before trusting answers.
            self.ready_deadline = Instant::now() + self.ready_timeout;
        }
        self.quiescent = quiescent;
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
    /// server is gone. A server that starts loading the workspace again after it was ready is
    /// waited for in the same way, with a fresh ready timeout.
    fn wait_ready(&mut self) -> Result<Readiness, String> {
        if self.conn.is_closed() {
            return Err("rust-analyzer exited".to_string());
        }
        // Read the statuses that arrived since the last request (a reload may have started).
        loop {
            match self.conn.recv(Instant::now()) {
                Ok(Incoming::Notification { method, params }) => {
                    self.on_notification(&method, &params);
                }
                Ok(Incoming::Response { .. }) => {}
                Err(RecvError::Timeout) => break,
                Err(RecvError::Closed(why)) => return Err(format!("rust-analyzer exited: {why}")),
            }
        }
        let what = if self.ready.is_some() {
            "reload"
        } else {
            "load"
        };
        // Say on stderr why nothing happens when loading takes a while.
        let mut notice = (!self.quiescent).then(|| Instant::now() + READY_NOTICE_AFTER);
        while self.ready.is_none() || !self.quiescent {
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
                        "nlint: waiting for rust-analyzer to {what} the workspace (up to {}s more)",
                        left.as_secs()
                    );
                }
                Err(RecvError::Timeout) => return Ok(Readiness::Loading),
                Err(RecvError::Closed(why)) => return Err(format!("rust-analyzer exited: {why}")),
            }
        }
        Ok(self.ready.clone().unwrap_or(Readiness::Loading))
    }

    /// Makes `text` the contents of `file` for the following requests: `didOpen` the first
    /// time, `didChange` when the text differs from what was sent last, nothing otherwise.
    /// rust-analyzer then answers about this text, not the file on disk
    /// (`handlers/notification.rs`, `handle_did_open_text_document` and
    /// `handle_did_change_text_document`).
    fn open(&mut self, file: &Path, text: &str) {
        let path = normalize(file);
        let hash = hash_text(text);
        let uri = path_to_uri(&path);
        let previous = self
            .files
            .get(&path)
            .and_then(|f| f.version.map(|v| (v, f.hash)));
        let version = match previous {
            Some((_, h)) if h == hash => return,
            Some((v, _)) => v + 1,
            None => 1,
        };
        let sent = match previous {
            Some(_) => {
                let params = Value::object([
                    (
                        "textDocument",
                        Value::object([
                            ("uri", Value::from(uri.as_str())),
                            ("version", Value::Int(version)),
                        ]),
                    ),
                    (
                        "contentChanges",
                        Value::Array(vec![Value::object([("text", Value::from(text))])]),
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
                        ("text", Value::from(text)),
                    ]),
                )]);
                self.conn.notify("textDocument/didOpen", params)
            }
        };
        if let Err(e) = sent {
            self.lose(format!("the connection closed ({e})"));
            return;
        }
        let index = LineIndex::new(text);
        self.files.insert(
            path,
            FileState {
                text: text.to_string(),
                hash,
                index,
                version: Some(version),
            },
        );
    }

    /// Sends `didClose` for `file` if it is open, and forgets its text: rust-analyzer reads the
    /// file from disk again (`handle_did_close_text_document`), which matters after `nlint fix`
    /// wrote it, and so does nlint when a later answer points into it. Cached answers stay,
    /// keyed by the text's hash.
    fn close_file(&mut self, file: &Path) {
        let path = normalize(file);
        let Some(state) = self.files.remove(&path) else {
            return;
        };
        if state.version.is_none() || self.lost.is_some() {
            return;
        }
        let params = Value::object([(
            "textDocument",
            Value::object([("uri", Value::from(path_to_uri(&path)))]),
        )]);
        if let Err(e) = self.conn.notify("textDocument/didClose", params) {
            self.lose(format!("the connection closed ({e})"));
        }
    }

    /// Records that the server stopped during the run (the first reason wins).
    fn lose(&mut self, why: String) {
        self.lost
            .get_or_insert_with(|| format!("rust-analyzer stopped: {why}"));
    }

    fn cached(&self, file: &Path, query: &Query) -> Option<Answer> {
        let path = normalize(file);
        let hash = self.files.get(&path)?.hash;
        self.cache.get(&(path, hash, query.clone())).cloned()
    }

    /// Asks `queries` about the text given to [`Server::open`]; nothing when `file` is not
    /// open.
    fn prefetch(&mut self, file: &Path, queries: &[Query]) {
        let path = normalize(file);
        let Some(state) = self.files.get(&path).filter(|f| f.version.is_some()) else {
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
        // An interrupted phase 1 left types out: phase 2 would cache `Unknown` for their
        // predicates, and that would stick for this text.
        if self.interrupted() {
            return;
        }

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
                        let text = format!("{}: {trait_path}", bind_lifetimes(ty));
                        members.push(("text".to_string(), text.into()));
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

    /// The LSP position of byte `offset` in the loaded file `path`.
    fn position(&self, path: &Path, offset: u32) -> Value {
        let state = &self.files[path];
        let (line, character) = state.index.position(&state.text, offset, self.encoding);
        Value::object([
            ("line", Value::from(line)),
            ("character", Value::from(character)),
        ])
    }

    /// When the text at `span` is a path (`x`, `LIMIT`, `config::LIMIT`), the span and text of
    /// its last segment.
    fn last_token(&self, path: &Path, span: Span) -> Option<(Span, String)> {
        let text = self
            .files
            .get(path)?
            .text
            .get(span.start as usize..span.end as usize)?;
        let text = text.strip_prefix("::").unwrap_or(text);
        let ident = |s: &str| {
            s.chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
                && s.chars().all(|c| c.is_alphanumeric() || c == '_')
        };
        if !text.split("::").all(ident) {
            return None;
        }
        let name = text.rsplit("::").next()?;
        let start = span.end - u32::try_from(name.len()).ok()?;
        Some((
            Span {
                start,
                end: span.end,
            },
            name.to_string(),
        ))
    }

    /// Where to ask about the call at `span` by position, when the node's text is a call that
    /// ends with its argument list (`f(x)`, `a.b(c)`, `Some(x.len())`).
    ///
    /// The text is lexed; its last token must be `)`, and the matching `(` must not be the
    /// first token (a parenthesised expression or tuple) or follow `!` (a macro call). The
    /// position is one where rust-analyzer's hover picks that `(` or `)` over its neighbour
    /// ([`rank`]; on equal rank the right token wins): just after `(`, just before `)`, or
    /// just after `)`. The ranks only choose where to ask: the answer is kept only when the
    /// hover's range is the parenthesis (see [`Stage::CallHover`]).
    fn call_probe(&self, path: &Path, span: Span) -> Option<CallProbe> {
        let state = self.files.get(path)?;
        let text = state.text.get(span.start as usize..span.end as usize)?;
        let lexed = crate::syntax::lexer::lex(text, crate::syntax::Edition::LATEST);
        if !lexed.errors.is_empty() {
            return None;
        }
        let significant: Vec<usize> = (0..lexed.len())
            .filter(|&i| !lexed.kind[i].is_trivia())
            .collect();
        let &close = significant.last()?;
        if lexed.kind[close] != SyntaxKind::R_PAREN {
            return None;
        }
        let mut depth = 0u32;
        let mut open_at = None;
        for (at, &i) in significant.iter().enumerate().rev() {
            match lexed.kind[i] {
                SyntaxKind::R_PAREN => depth += 1,
                SyntaxKind::L_PAREN => {
                    depth -= 1;
                    if depth == 0 {
                        open_at = Some(at);
                        break;
                    }
                }
                _ => {}
            }
        }
        let open_at = open_at.filter(|&at| at > 0)?;
        if lexed.kind[significant[open_at - 1]] == SyntaxKind::BANG {
            return None;
        }
        let open = significant[open_at];
        let token = |i: usize| {
            let r = lexed.range(i);
            Span {
                start: span.start + r.start as u32,
                end: span.start + r.end as u32,
            }
        };
        let (open_span, close_span) = (token(open), token(close));
        // The tokens next to the parentheses, trivia included (`open + 1` exists: `)` follows).
        let after_open = lexed.kind[open + 1];
        let before_close = lexed.kind[close - 1];
        let offset = if open + 1 == close || rank(after_open) < 2 {
            open_span.end
        } else if rank(before_close) <= 2 {
            close_span.start
        } else {
            let next = state.text[span.end as usize..].chars().next();
            let free = next.is_none_or(|c| {
                c.is_whitespace()
                    || !(c.is_alphanumeric() || matches!(c, '_' | '\'' | '(' | ')' | '[' | ']'))
                        && !matches!(c, '?' | '*' | '-' | '!' | '|')
            });
            if !free {
                return None;
            }
            span.end
        };
        Some(CallProbe {
            offset,
            open: open_span,
            close: close_span,
        })
    }

    /// The spans of a `textDocument/selectionRange` answer for one position, innermost first.
    fn selection_chain(&mut self, path: &Path, v: &Value) -> Vec<Span> {
        let mut out = Vec::new();
        let mut next = v.as_array().and_then(|a| a.first());
        while let Some(range) = next {
            match range.get("range").and_then(|r| self.span_of(path, r)) {
                Some(span) => out.push(span),
                None => break,
            }
            next = range.get("parent");
        }
        out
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
            stage: Stage::Ranged,
        }
    }

    /// Whether the caller wants the current batch given up ([`Options::interrupt`]).
    fn interrupted(&self) -> bool {
        self.interrupt.as_ref().is_some_and(Interrupt::is_set)
    }

    /// Sends every request at once, then collects the answers into the cache. With an
    /// [`Options::interrupt`], it is checked before sending and every 20 ms while waiting;
    /// when it is set, the requests left are cancelled and not cached.
    fn run(&mut self, batch: Vec<Pending>) {
        /// How often the interrupt is checked while waiting for answers.
        const SLICE: Duration = Duration::from_millis(20);
        if batch.is_empty() || self.interrupted() {
            return;
        }
        let mut pending: HashMap<i64, Pending> = HashMap::new();
        for p in batch {
            self.send(p, &mut pending);
        }
        let mut deadline = Instant::now() + self.request_timeout;
        let mut timed_out = false;
        let mut interrupted = false;
        while !pending.is_empty() {
            if self.interrupted() {
                interrupted = true;
                break;
            }
            let until = match self.interrupt {
                Some(_) => deadline.min(Instant::now() + SLICE),
                None => deadline,
            };
            match self.conn.recv(until) {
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
                Err(RecvError::Timeout) if Instant::now() < deadline => {}
                Err(RecvError::Timeout) => {
                    timed_out = true;
                    break;
                }
                Err(RecvError::Closed(why)) => {
                    self.lose(why);
                    break;
                }
            }
        }
        if interrupted {
            // rust-analyzer answers a cancelled request at once and drops the late result
            // (`lib/lsp-server/src/req_queue.rs`, `cancel`); those answers arrive with ids that
            // are no longer pending and are ignored.
            for id in pending.into_keys() {
                let _ = self.conn.cancel(id);
            }
            return;
        }
        if timed_out {
            // A batch gets no answer at all for a full request timeout only when the server
            // stalls; rust-analyzer answers hovers in milliseconds. Waiting again for every
            // later file would turn a stall into an hour-long run, so one silent batch ends
            // the server for this run: type-aware rules are skipped from the next file on.
            self.timed_out += pending.len();
            self.lost.get_or_insert_with(|| {
                format!(
                    "rust-analyzer did not answer within {}s",
                    self.request_timeout.as_secs()
                )
            });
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
                self.lose(format!("the connection closed ({e})"));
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
                // `Vec<u8, Global>: Clone` is invalid because `Global` is not in scope (and
                // `RandomState` for a `HashMap`); the type without the default arguments
                // means the same.
                let text = p.params.get("text").and_then(Value::as_str);
                match text.and_then(strip_defaults) {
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
                    let s = *s;
                    let (path, hash) = (p.key.0.clone(), p.key.1);
                    // A selection-range result is an array without a `range`: dispatch on the
                    // stage first.
                    let (ty, def) = match std::mem::replace(&mut p.stage, Stage::Ranged) {
                        Stage::Ranged => {
                            let range = v.get("range").and_then(|r| self.span_of(&path, r));
                            if range == Some(s) {
                                let text = hover_type(&v);
                                let def = text
                                    .as_deref()
                                    .and_then(|t| self.type_definition(&v, t, false));
                                (
                                    text.map_or(Answer::Unknown, Answer::Type),
                                    def.unwrap_or(Answer::Unknown),
                                )
                            } else if let Some((token, _)) = self.last_token(&path, s) {
                                // Inside macro arguments: ask again over the last token of
                                // the path, by position.
                                let pos = self.position(&path, token.start);
                                set_member(&mut p.params, "position", pos);
                                p.stage = Stage::Name;
                                self.send(p, pending);
                                return;
                            } else if let Some(probe) = self.call_probe(&path, s) {
                                // Inside macro arguments: a call is asked by position over a
                                // parenthesis of its argument list.
                                let pos = self.position(&path, probe.offset);
                                set_member(&mut p.params, "position", pos);
                                p.stage = Stage::CallHover(probe);
                                self.send(p, pending);
                                return;
                            } else {
                                (Answer::Unknown, Answer::Unknown)
                            }
                        }
                        Stage::Name => {
                            // A position hover over the last token: a variable, parameter,
                            // const or static, read from its declaration.
                            let range = v.get("range").and_then(|r| self.span_of(&path, r));
                            let text = self
                                .last_token(&path, s)
                                .filter(|&(span, _)| range == Some(span))
                                .and_then(|(_, name)| binding_type(&v, &name));
                            let def = text
                                .as_deref()
                                .and_then(|t| self.type_definition(&v, t, true));
                            (
                                text.map_or(Answer::Unknown, Answer::Type),
                                def.unwrap_or(Answer::Unknown),
                            )
                        }
                        Stage::CallHover(probe) => {
                            // The hover must be about the parenthesis (the type of the call
                            // whose argument list it is) and name one type.
                            let range = v.get("range").and_then(|r| self.span_of(&path, r));
                            let ty = (range == Some(probe.open) || range == Some(probe.close))
                                .then(|| single_type(&v))
                                .flatten();
                            match ty {
                                None => (Answer::Unknown, Answer::Unknown),
                                Some(ty) => {
                                    let def = self
                                        .type_definition(&v, &ty, true)
                                        .unwrap_or(Answer::Unknown);
                                    let pos = self.position(&path, probe.offset);
                                    let doc =
                                        Value::object([("uri", Value::from(path_to_uri(&path)))]);
                                    p.method = "textDocument/selectionRange";
                                    p.params = Value::object([
                                        ("textDocument", doc),
                                        ("positions", Value::Array(vec![pos])),
                                    ]);
                                    p.stage = Stage::CallSelection { probe, ty, def };
                                    self.send(p, pending);
                                    return;
                                }
                            }
                        }
                        Stage::CallSelection { probe, ty, def } => {
                            // The selection grows from the argument list straight to the
                            // node: the call in the expansion covers exactly the node's
                            // tokens.
                            let args = Span {
                                start: probe.open.start,
                                end: probe.close.end,
                            };
                            let chain = self.selection_chain(&path, &v);
                            if chain.windows(2).any(|w| w[0] == args && w[1] == s) {
                                (Answer::Type(ty), def)
                            } else {
                                (Answer::Unknown, Answer::Unknown)
                            }
                        }
                    };
                    let (this, other) = match &p.key.2 {
                        Query::TypeOf(_) => (ty, (Query::TypeDefinition(s), def)),
                        _ => (def, (Query::TypeOf(s), ty)),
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

    /// The `rust-analyzer.gotoLocation` command of a hover's actions for the type `ty` itself.
    /// Its tooltip is the path (`alloc::vec::Vec`); the title is the bare name.
    ///
    /// rust-analyzer lists every named type that occurs in the type (`walk_and_push_ty`,
    /// `crates/ide/src/hover.rs:695`), so `(Task, u8)`, `[Task; 1]` and a closure returning `Task`
    /// all list `Task`. A target is kept only when `ty`, after leading references, pointers and
    /// lifetimes, is a path whose last segment is the target's name (`Vec<u8>` for
    /// `alloc::vec::Vec`); otherwise there is none. A ranged hover lists the targets in
    /// pre-order (`crates/hir/src/lib.rs:5725`), so the first one with that name is the outer
    /// type. A position hover (`sorted`) lists them by path (`crates/ide/src/hover.rs:754`), so
    /// two targets with the same name are ambiguous there and give none.
    fn type_definition(&mut self, hover: &Value, ty: &str, sorted: bool) -> Option<Answer> {
        let name = leading_name(ty)?;
        fn title(c: &Value) -> Option<&str> {
            c.get("title").and_then(Value::as_str)
        }
        let mut named = hover
            .get("actions")?
            .as_array()?
            .iter()
            .filter_map(|group| group.get("commands")?.as_array())
            .flatten()
            .filter(|c| {
                c.get("command").and_then(Value::as_str) == Some("rust-analyzer.gotoLocation")
            })
            .filter(|c| {
                title(c) == Some(name)
                    || c.get("tooltip")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.rsplit("::").next() == Some(name))
            });
        let command = named.next()?;
        if sorted && named.next().is_some() {
            return None;
        }
        let path = command
            .get("tooltip")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .or_else(|| title(command))?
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

/// Replaces (or adds) member `key` of the object `params`.
fn set_member(params: &mut Value, key: &str, value: Value) {
    if let Value::Object(members) = params {
        members.retain(|(k, _)| k != key);
        members.push((key.to_string(), value));
    }
}

/// The priority of a token in rust-analyzer's pick for a position hover
/// (`hover_offset`, `crates/ide/src/hover.rs:167-182`), for the kinds of nlint's lexer.
/// Contextual keywords count as identifiers: rust-analyzer's tree has them as `IDENT` tokens
/// inside a token tree.
fn rank(kind: SyntaxKind) -> u8 {
    use SyntaxKind::*;
    match kind {
        IDENT | INT_NUMBER | LIFETIME_IDENT | SELF_KW | SUPER_KW | CRATE_KW | SELF_TYPE_KW
        | UNDERSCORE => 4,
        L_BRACK | R_BRACK | QUESTION | STAR | MINUS | BANG | PIPE => 3,
        k if k.is_strict_keyword(crate::syntax::Edition::LATEST) => 2,
        L_PAREN | R_PAREN => 2,
        k if k.is_keyword(crate::syntax::Edition::LATEST) => 4,
        k if k.is_trivia() => 0,
        _ => 1,
    }
}

/// The type of a position hover over a call's parenthesis (`render::type_info`,
/// `crates/ide/src/hover/render.rs:976-1033`), when it names exactly one type: the non-empty
/// lines without `Coerced to:` and `Implements notable traits:` must be one, with an optional
/// `Type:` prefix. Several expansions of the call give several types (joined,
/// `crates/ide/src/hover.rs:395-405`) and no answer.
fn single_type(v: &Value) -> Option<String> {
    let text = hover_text(v)?;
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter(|l| !l.starts_with("Coerced to:") && !l.starts_with("Implements notable traits:"));
    let line = lines.next()?;
    if lines.next().is_some() {
        return None;
    }
    let ty = line.strip_prefix("Type:").map_or(line, str::trim);
    (!ty.is_empty()).then(|| ty.to_string())
}

/// The predicate without the default allocator and hasher arguments (`Vec<u8, Global>` ->
/// `Vec<u8>`, `HashMap<K, V, RandomState, Global>` -> `HashMap<K, V>`), or `None` when it has
/// none. rust-analyzer displays them, but they are not in scope where the predicate is
/// resolved.
fn strip_defaults(text: &str) -> Option<String> {
    let mut out = text.to_string();
    loop {
        let next = out.replace(", Global>", ">").replace(", RandomState>", ">");
        if next == out {
            break;
        }
        out = next;
    }
    (out != text).then_some(out)
}

/// `ty` with every elided lifetime named and bound: `&str` -> `for<'n0> &'n0 str`,
/// `Iter<'_, u8>` -> `for<'n0> Iter<'n0, u8>`. rust-analyzer displays lifetimes elided (even
/// named ones), but rejects an elided lifetime in a where-clause predicate as invalid type
/// syntax, while a higher-ranked one holds. Trait solving ignores lifetimes, so the answer
/// is the same (`where_predicate_must_hold`, `crates/hir-ty/src/traits.rs:175-248`, holds
/// modulo regions).
fn bind_lifetimes(ty: &str) -> String {
    let mut body = String::with_capacity(ty.len() + 8);
    let mut k = 0usize;
    let mut chars = ty.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '&' if chars.peek() != Some(&'\'') => {
                body.push_str(&format!("&'n{k} "));
                k += 1;
            }
            '\'' if chars.peek() == Some(&'_') => {
                let mut ahead = chars.clone();
                ahead.next();
                if ahead
                    .peek()
                    .is_some_and(|&n| n.is_alphanumeric() || n == '_')
                {
                    body.push(c);
                } else {
                    chars.next();
                    body.push_str(&format!("'n{k}"));
                    k += 1;
                }
            }
            _ => body.push(c),
        }
    }
    if k == 0 {
        return body;
    }
    let names: Vec<String> = (0..k).map(|i| format!("'n{i}")).collect();
    format!("for<{}> {body}", names.join(", "))
}

/// The type of `name` from a position hover over a binding: the first line `let x: T`,
/// `let mut x: T`, `x: T` or `mut x: T` (a parameter; `Definition::label`,
/// `crates/ide-db/src/defs.rs:330-343`, with the inferred type, not truncated), or a line
/// `const NAME: T` / `static [mut] NAME: T` after the module line, with any visibility and the
/// value appended (`crates/hir/src/display.rs:860-892`; the type is the declared one, as
/// written). A field, function or other item gives `None`.
fn binding_type(v: &Value, name: &str) -> Option<String> {
    let text = hover_text(v)?;
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next()?;
    let local = first.strip_prefix("let ").unwrap_or(first);
    let local = local.strip_prefix("mut ").unwrap_or(local);
    if let Some(ty) = local.strip_prefix(name).and_then(|r| r.strip_prefix(": ")) {
        return Some(ty.trim().to_string()).filter(|t| !t.is_empty());
    }
    // The label follows the module line (`markup`, `crates/ide/src/hover/render.rs:1132-1137`);
    // later lines are docs, which must not be read as a declaration.
    std::iter::once(first).chain(lines.next()).find_map(|line| {
        let mut rest = line;
        if let Some(r) = rest.strip_prefix("pub") {
            rest = match r.strip_prefix('(') {
                Some(r) => r.split_once(") ")?.1,
                None => r.strip_prefix(' ')?,
            };
        }
        let rest = rest
            .strip_prefix("const ")
            .or_else(|| rest.strip_prefix("static mut "))
            .or_else(|| rest.strip_prefix("static "))?;
        let ty = rest.strip_prefix(name)?.strip_prefix(": ")?;
        let ty = top_level_split(ty, " = ").map_or(ty, |(t, _)| t).trim();
        (!ty.is_empty()).then(|| ty.to_string())
    })
}

/// Splits `s` at the first `sep` outside brackets.
fn top_level_split<'a>(s: &'a str, sep: &str) -> Option<(&'a str, &'a str)> {
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' | ')' | ']' | '}' => depth -= 1,
            _ if depth == 0 && s[i..].starts_with(sep) => {
                return Some((&s[..i], &s[i + sep.len()..]));
            }
            _ => {}
        }
    }
    None
}

/// The last segment of the path that `ty` starts with, after leading `&`, `&mut`, `*const`,
/// `*mut` and lifetimes: `Option` for `&'a mut core::option::Option<u8>`. `None` when the type
/// is not a path (a tuple, array, slice, `impl Trait`, `dyn Trait`, `fn` pointer).
fn leading_name(ty: &str) -> Option<&str> {
    let mut rest = ty.trim_start();
    loop {
        let before = rest;
        if let Some(r) = rest.strip_prefix('&') {
            rest = r.trim_start();
        }
        if let Some(r) = rest.strip_prefix('\'') {
            // A lifetime: `'a `.
            let end = r
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(r.len());
            rest = r[end..].trim_start();
        }
        for kw in ["mut ", "*const ", "*mut "] {
            if let Some(r) = rest.strip_prefix(kw) {
                rest = r.trim_start();
            }
        }
        if rest == before {
            break;
        }
    }
    let path_end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
        .unwrap_or(rest.len());
    let name = rest[..path_end].rsplit("::").next()?;
    let keyword = matches!(name, "impl" | "dyn" | "fn" | "unsafe" | "extern");
    let first = name.chars().next()?;
    (!keyword && (first.is_alphabetic() || first == '_')).then_some(name)
}

fn hash_text(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// The type from a ranged hover in plain text: either the first line, or the `Type:` line
/// when the expression is coerced (`Type: X` / `Coerced to: Y`).
fn hover_type(v: &Value) -> Option<String> {
    let text = hover_text(v)?;
    let first = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let ty = first.strip_prefix("Type:").map_or(first, str::trim);
    (!ty.is_empty()).then(|| ty.to_string())
}

/// The plain text of a hover.
fn hover_text(v: &Value) -> Option<&str> {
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
    Some(text)
}
