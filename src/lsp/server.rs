//! `nlint lsp`: a language server over stdio with live diagnostics and quick fixes.
//!
//! [`Server::handle`] takes one client message and returns the messages to send back, and
//! [`Server::poll`] does deferred work (typed passes), so the whole protocol is driven
//! in-process by `nlint dev lsp --golden` ([`super::dev`]); [`serve`] only moves framed
//! messages between stdin, the server and stdout, and polls while no message is waiting.
//!
//! Protocol (LSP 3.17):
//!
//! - Lifecycle: `initialize`, `initialized`, `shutdown`, `exit`. A request before `initialize`
//!   gets error -32002 and notifications are dropped, except `exit`. After `shutdown`, requests
//!   get `InvalidRequest` (-32600). `exit` ends the process with 0 after `shutdown`, else 1.
//! - Positions are UTF-8 when the client lists `utf-8` in `general.positionEncodings`, else
//!   UTF-16 (the mandatory default), converted by [`crate::types::text::LineIndex`].
//! - Documents: `didOpen`, `didChange` (full sync, kind 1; a ranged change is applied too),
//!   `didSave`, `didClose`. Each of the first three lints the editor's text and publishes
//!   `textDocument/publishDiagnostics`; `didClose` publishes an empty list.
//! - `textDocument/codeAction` returns `quickfix` actions for the diagnostics that overlap the
//!   range: the rule's fix (preferred) and its suggestions, as a `WorkspaceEdit.changes` map.
//!
//! Config: the nearest `nlint.json` at or above the file's directory, as for `nlint check`
//! (the search stops at a directory with `.git`). Without one, the defaults apply with that
//! directory (the one with `.git`, else the file's own) as the base. Before every lint the
//! server reads `nlint.json` and the plugin files it lists and compares them with what it
//! loaded: when one changed, the config is loaded again, the plugin host is restarted and
//! every open file under that config is linted again. A config or plugin that does not load is
//! shown once with `window/showMessage`, and files under it get no diagnostics until it is
//! fixed.
//!
//! Plugins: one long-lived host per config. A host that crashes is reported once with
//! `window/showMessage` (no diagnostic), plugin rules are skipped on that lint (built-in,
//! syntax and pattern rules still report) and the host is started again at the next lint.
//! If it crashes again before a lint succeeds, plugin rules stay off until `nlint.json` or a
//! plugin file changes.
//!
//! Type-aware rules: under a config with `"types": "rust-analyzer"`, every lint is two passes.
//! The fast pass runs at once with types off (type-aware rules count as not run, so their
//! suppression comments are not reported as unused) and publishes. The typed pass runs later
//! from [`Server::poll`], [`Options::debounce`] after the document's last fast pass, with a
//! long-lived backend per workspace root (as `nlint check` picks it), and publishes the full
//! set again. Before it, every open Rust document of that root is given to the backend, so
//! answers follow unsaved text; `didClose` hands the file back to the disk. Polling never
//! blocks on loading, and a typed pass waiting for answers gives up as soon as a client
//! message is waiting ([`Interrupt`]); its result is dropped and it runs again later.
//!
//! Until the next typed pass, a fast pass keeps what the last typed pass found beyond its own
//! fast pass (type-aware diagnostics, and directives that name them reported as unused),
//! shifted over the text that did not change (the common prefix and suffix of the two
//! texts); those that touch the edited region are dropped. They are published only: quick
//! fixes come from the latest typed pass alone.
//!
//! Failures are shown once each with `window/showMessage`: a backend that cannot start, or
//! whose workspace does not load, turns type-aware rules off until `nlint.json` or a plugin
//! file changes; one that stops or stalls is started again at the next lint, and turned off
//! when that happens twice before a typed pass completes.

use std::collections::{BTreeSet, HashMap};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use super::{read_message, write_message};
use crate::cli::check;
use crate::config::{self, Config};
use crate::engine::plugins::{self, FileRef, Plugins};
use crate::engine::syntax_api::Editions;
use crate::engine::{Fix, Registry, Reported, Severity, Span};
use crate::host;
use crate::json::{self, Value};
use crate::types::text::{self, Encoding, LineIndex};
use crate::types::{Interrupt, Readiness, RustAnalyzer, TypeBackend};

pub const USAGE: &str = "\
Usage: nlint lsp [--stdio]

Runs the language server on stdin and stdout (`--stdio` is accepted and is the default).
";

/// How long one plugin call may take in the editor before the host counts as hung.
pub const PLUGIN_TIMEOUT: Duration = Duration::from_secs(10);

/// How long after the last fast pass of a document its typed pass is due, in `nlint lsp`.
pub const TYPES_DEBOUNCE: Duration = Duration::from_millis(200);

/// How often a loading backend is asked whether it is ready.
const LOADING_POLL: Duration = Duration::from_millis(200);

/// Why type-aware rules do not run in a fast pass.
const TYPES_PENDING: &str = "type answers are not in yet";

/// What a failed backend waits for.
const TYPES_OFF_UNTIL: &str = "type-aware rules are off until nlint.json or a plugin file changes";

/// The end of the CLI's crash message, replaced by what the server does next.
const CLI_CRASH_SUFFIX: &str = "; plugin rules were skipped for the rest of the run";

mod code {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const SERVER_NOT_INITIALIZED: i64 = -32002;
}

/// `window/showMessage` types.
const MESSAGE_ERROR: i64 = 1;
const MESSAGE_WARNING: i64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Uninitialized,
    Running,
    ShutDown,
}

/// An open document.
struct Doc {
    /// `None` for a URI that is not a `file://` path (such as an unsaved buffer).
    path: Option<PathBuf>,
    /// Linted: a `file://` URI of a `.rs` file or with language id `rust`.
    rust: bool,
    version: Option<i64>,
    text: String,
    lines: LineIndex,
    /// The diagnostics of `text`, for code actions.
    diagnostics: Vec<Reported>,
    /// The key of the project it was last linted with.
    project: Option<PathBuf>,
    /// When its typed pass is due.
    typed_due: Option<Instant>,
    /// The last fast pass found an enabled type-aware rule and a config with types.
    wants_types: bool,
    /// The diagnostics of the last fast pass.
    fast: Vec<Reported>,
    /// The text of the last complete typed pass and what it found that the fast pass of the
    /// same text did not (type-aware diagnostics, and unused directives that name them).
    typed: Option<(String, Vec<Reported>)>,
    /// Those diagnostics, shifted to `text`: published with `diagnostics`, never offered as
    /// code actions.
    carried: Vec<Reported>,
}

impl Doc {
    fn set_text(&mut self, text: String) {
        self.lines = LineIndex::new(&text);
        self.text = text;
        self.diagnostics.clear();
    }
}

/// What a config needs to lint: loaded once and kept until one of its files changes.
struct Project {
    /// The config file and the plugin files with their contents when loaded (`None`: missing).
    stamps: Vec<(PathBuf, Option<Vec<u8>>)>,
    setup: Result<Setup, String>,
}

struct Setup {
    config: Config,
    base: PathBuf,
    registry: Registry,
    plugins: Option<Plugins>,
    editions: Editions,
    /// Entries of [`Plugins::failures`] already shown.
    failures_seen: usize,
    /// Host crashes since the last lint that the host finished.
    crashes: u32,
    /// The host crashed and is started again at the next lint.
    restart: bool,
    /// The workspace root of the type backend, when the config has `"types": "rust-analyzer"`.
    types_root: Option<PathBuf>,
}

/// Starts a type backend for a workspace root.
pub type StartTypes = Box<dyn FnMut(&Path) -> Box<dyn TypeBackend>>;

/// How [`Server`] is set up.
pub struct Options {
    /// For the plugin hosts.
    pub host: host::Options,
    /// Starts a type backend for a workspace root.
    pub types: StartTypes,
    /// Set while a client message is waiting; given to the backends by `types`.
    pub interrupt: Interrupt,
    /// How long after a document's fast pass its typed pass is due.
    pub debounce: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TypesState {
    /// Started, not ready yet (or loading the workspace again).
    Loading,
    Ready,
    /// Stopped once; started again at the next typed pass.
    Restart,
    /// Off until `nlint.json` or a plugin file changes.
    Failed,
}

/// The type backend of one workspace root.
struct Backend {
    backend: Option<Box<dyn TypeBackend>>,
    state: TypesState,
    /// Stops since the last complete typed pass.
    crashes: u32,
}

/// The language server. Feed it messages with [`Server::handle`].
pub struct Server {
    state: State,
    encoding: Encoding,
    docs: HashMap<String, Doc>,
    /// By config path, or by base directory when there is no config.
    projects: HashMap<PathBuf, Project>,
    host: host::Options,
    exit: Option<u8>,
    /// By workspace root.
    backends: HashMap<PathBuf, Backend>,
    start_types: StartTypes,
    interrupt: Interrupt,
    debounce: Duration,
}

impl Server {
    pub fn new(options: Options) -> Server {
        Server {
            state: State::Uninitialized,
            encoding: Encoding::Utf16,
            docs: HashMap::new(),
            projects: HashMap::new(),
            host: options.host,
            exit: None,
            backends: HashMap::new(),
            start_types: options.types,
            interrupt: options.interrupt,
            debounce: options.debounce,
        }
    }

    /// The process exit code, once `exit` was received.
    pub fn exit_code(&self) -> Option<u8> {
        self.exit
    }

    /// The exit code when the client closes the connection without `exit`.
    pub fn exit_code_on_close(&self) -> u8 {
        u8::from(self.state != State::ShutDown)
    }

    /// The negotiated position encoding.
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Handles one message from the client and returns the messages to send back, in order.
    pub fn handle(&mut self, message: &Value) -> Vec<Value> {
        let mut out = Vec::new();
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id");
        let params = message.get("params").unwrap_or(&Value::Null);
        match (method, id) {
            (Some(method), Some(id)) => {
                let result = self.request(method, params);
                out.push(response(id, result));
            }
            (Some(method), None) => self.notification(method, params, &mut out),
            // A response to a request of ours: the server sends none.
            (None, Some(_)) => {}
            (None, None) => out.push(response(
                &Value::Null,
                Err((code::INVALID_REQUEST, "not a JSON-RPC message".to_string())),
            )),
        }
        out
    }

    fn request(&mut self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        match self.state {
            State::Uninitialized if method != "initialize" => {
                return Err((
                    code::SERVER_NOT_INITIALIZED,
                    format!("`{method}` before `initialize`"),
                ));
            }
            State::ShutDown => {
                return Err((
                    code::INVALID_REQUEST,
                    format!("`{method}` after `shutdown`"),
                ));
            }
            _ => {}
        }
        match method {
            "initialize" if self.state == State::Running => Err((
                code::INVALID_REQUEST,
                "`initialize` was already received".to_string(),
            )),
            "initialize" => Ok(self.initialize(params)),
            "shutdown" => {
                self.state = State::ShutDown;
                for project in self.projects.values_mut() {
                    if let Ok(Setup {
                        plugins: Some(p), ..
                    }) = &mut project.setup
                    {
                        p.shutdown();
                    }
                }
                self.projects.clear();
                self.backends.clear();
                Ok(Value::Null)
            }
            "textDocument/codeAction" => {
                let Some(uri) = params
                    .get_path(&["textDocument", "uri"])
                    .and_then(Value::as_str)
                else {
                    return Err((code::INVALID_PARAMS, "missing textDocument.uri".to_string()));
                };
                // The stored diagnostics are those of the current text: every change lints.
                Ok(self.code_actions(uri, params))
            }
            other => Err((
                code::METHOD_NOT_FOUND,
                format!("method `{other}` is not supported"),
            )),
        }
    }

    fn initialize(&mut self, params: &Value) -> Value {
        let offered = params
            .get_path(&["capabilities", "general", "positionEncodings"])
            .and_then(Value::as_array)
            .unwrap_or(&[]);
        self.encoding = if offered.iter().any(|e| e.as_str() == Some("utf-8")) {
            Encoding::Utf8
        } else {
            Encoding::Utf16
        };
        self.state = State::Running;
        Value::object([
            (
                "capabilities",
                Value::object([
                    ("positionEncoding", Value::from(self.encoding.name())),
                    (
                        "textDocumentSync",
                        Value::object([
                            ("openClose", Value::Bool(true)),
                            ("change", Value::Int(1)),
                            ("save", Value::object([("includeText", Value::Bool(false))])),
                        ]),
                    ),
                    (
                        "codeActionProvider",
                        Value::object([(
                            "codeActionKinds",
                            Value::Array(vec![Value::from("quickfix")]),
                        )]),
                    ),
                ]),
            ),
            (
                "serverInfo",
                Value::object([
                    ("name", Value::from("nlint")),
                    ("version", Value::from(env!("CARGO_PKG_VERSION"))),
                ]),
            ),
        ])
    }

    fn notification(&mut self, method: &str, params: &Value, out: &mut Vec<Value>) {
        if method == "exit" {
            self.exit = Some(self.exit_code_on_close());
            return;
        }
        if self.state != State::Running {
            return;
        }
        let uri = params
            .get_path(&["textDocument", "uri"])
            .and_then(Value::as_str);
        match (method, uri) {
            ("textDocument/didOpen", Some(uri)) => {
                let item = params.get("textDocument").unwrap_or(&Value::Null);
                let text = item.get("text").and_then(Value::as_str).unwrap_or("");
                let path = text::uri_to_path(uri);
                let rust = path.is_some()
                    && (item.get("languageId").and_then(Value::as_str) == Some("rust")
                        || path
                            .as_deref()
                            .is_some_and(|p| p.extension().is_some_and(|e| e == "rs")));
                self.docs.insert(
                    uri.to_string(),
                    Doc {
                        path,
                        rust,
                        version: item.get("version").and_then(Value::as_i64),
                        text: text.to_string(),
                        lines: LineIndex::new(text),
                        diagnostics: Vec::new(),
                        project: None,
                        typed_due: None,
                        wants_types: false,
                        fast: Vec::new(),
                        typed: None,
                        carried: Vec::new(),
                    },
                );
                self.lint(uri, out);
            }
            ("textDocument/didChange", Some(uri)) => {
                let encoding = self.encoding;
                let Some(doc) = self.docs.get_mut(uri) else {
                    return;
                };
                for change in params
                    .get("contentChanges")
                    .and_then(Value::as_array)
                    .unwrap_or(&[])
                {
                    let Some(new) = change.get("text").and_then(Value::as_str) else {
                        continue;
                    };
                    let text = match change
                        .get("range")
                        .and_then(|r| range_offsets(r, &doc.text, &doc.lines, encoding))
                    {
                        Some((start, end)) => {
                            let mut t = doc.text.clone();
                            t.replace_range(start as usize..end as usize, new);
                            t
                        }
                        None => new.to_string(),
                    };
                    doc.set_text(text);
                }
                doc.version = params
                    .get_path(&["textDocument", "version"])
                    .and_then(Value::as_i64)
                    .or(doc.version);
                self.lint(uri, out);
            }
            ("textDocument/didSave", Some(uri)) => {
                let Some(doc) = self.docs.get_mut(uri) else {
                    return;
                };
                if let Some(t) = params.get("text").and_then(Value::as_str) {
                    doc.set_text(t.to_string());
                }
                self.lint(uri, out);
            }
            ("textDocument/didClose", Some(uri)) if self.docs.contains_key(uri) => {
                // The backend reads the file from disk again.
                if let Some(doc) = self.docs.get(uri)
                    && let (Some(root), Some(path)) = (self.doc_root(doc), &doc.path)
                    && let Some(Backend {
                        backend: Some(b), ..
                    }) = self.backends.get_mut(&root)
                {
                    b.done(path);
                }
                self.docs.remove(uri);
                out.push(publish(uri, None, Vec::new()));
            }
            _ => {}
        }
    }

    /// Lints the document `uri` and pushes its diagnostics; when its config had to be loaded
    /// again, also lints the other open documents under that config.
    fn lint(&mut self, uri: &str, out: &mut Vec<Value>) {
        let Some(doc) = self.docs.get(uri) else {
            return;
        };
        let (Some(path), true) = (doc.path.clone(), doc.rust) else {
            return;
        };
        let (key, reloaded) = self.project_for(&path, out);
        if reloaded {
            // The rules or their settings may have changed: carry nothing over.
            for d in self.docs.values_mut() {
                if d.project.as_ref() == Some(&key) || d.path.as_deref() == Some(&path) {
                    d.typed = None;
                }
            }
        }
        self.lint_with(uri, &key, out);
        if reloaded {
            let mut others: Vec<String> = self
                .docs
                .iter()
                .filter(|(u, d)| *u != uri && d.project.as_ref() == Some(&key))
                .map(|(u, _)| u.clone())
                .collect();
            others.sort();
            for other in others {
                self.lint_with(&other, &key, out);
            }
        }
    }

    /// The fast pass: lints with types off, publishes, and schedules the typed pass.
    fn lint_with(&mut self, uri: &str, key: &Path, out: &mut Vec<Value>) {
        let (Some(doc), Some(project)) = (self.docs.get_mut(uri), self.projects.get_mut(key))
        else {
            return;
        };
        doc.project = Some(key.to_path_buf());
        let mut types = plugins::Types::off(TYPES_PENDING);
        let (diagnostics, wants_types) = match (&mut project.setup, &doc.path) {
            (Ok(setup), Some(path)) => lint_doc(setup, path, &doc.text, &mut types, out),
            _ => (Vec::new(), false),
        };
        doc.fast = diagnostics.clone();
        doc.diagnostics = diagnostics;
        let root = match &project.setup {
            Ok(setup) if wants_types => setup.types_root.clone(),
            _ => None,
        };
        let failed = root.as_ref().is_some_and(|r| {
            self.backends
                .get(r)
                .is_some_and(|b| b.state == TypesState::Failed)
        });
        doc.wants_types = root.is_some();
        if root.is_some() && !failed {
            doc.typed_due = Some(Instant::now() + self.debounce);
            let mut carried = match &doc.typed {
                Some((old, diagnostics)) => carry(old, &doc.text, diagnostics),
                None => Vec::new(),
            };
            carried.retain(|(c, _)| {
                !doc.diagnostics
                    .iter()
                    .any(|(d, _)| d.rule == c.rule && d.span == c.span)
            });
            doc.carried = carried;
        } else {
            doc.typed_due = None;
            doc.typed = None;
            doc.carried.clear();
        }
        out.push(publish_doc(uri, doc, self.encoding));
    }

    /// The workspace root of the type backend for `doc`, from its project.
    fn doc_root(&self, doc: &Doc) -> Option<PathBuf> {
        match &self.projects.get(doc.project.as_ref()?)?.setup {
            Ok(setup) => setup.types_root.clone(),
            Err(_) => None,
        }
    }

    /// Deferred work: asks loading type backends whether they are ready, then runs at most one
    /// due typed pass (or starts the backend it needs). Returns the messages to send.
    pub fn poll(&mut self) -> Vec<Value> {
        let mut out = Vec::new();
        if self.state != State::Running {
            return out;
        }
        let mut loading: Vec<PathBuf> = self
            .backends
            .iter()
            .filter(|(_, b)| b.state == TypesState::Loading)
            .map(|(r, _)| r.clone())
            .collect();
        loading.sort();
        for root in loading {
            let readiness = self.readiness(&root);
            self.on_readiness(&root, readiness, false, &mut out);
        }
        let now = Instant::now();
        let mut due: Vec<(Instant, String, Option<PathBuf>)> = self
            .docs
            .iter()
            .filter_map(|(u, d)| Some((d.typed_due?, u.clone(), self.doc_root(d))))
            .filter(|(at, _, _)| *at <= now)
            .collect();
        due.sort();
        let next = due.into_iter().find(|(_, _, root)| {
            root.as_ref()
                .and_then(|r| self.backends.get(r))
                .is_none_or(|b| b.state != TypesState::Loading)
        });
        let Some((_, uri, root)) = next else {
            return out;
        };
        let Some(root) = root else {
            if let Some(d) = self.docs.get_mut(&uri) {
                d.typed_due = None;
            }
            return out;
        };
        let state = self.backends.get(&root).map(|b| b.state);
        match state {
            None | Some(TypesState::Restart) => {
                let backend = (self.start_types)(&root);
                let crashes = self.backends.get(&root).map_or(0, |b| b.crashes);
                self.backends.insert(
                    root.clone(),
                    Backend {
                        backend: Some(backend),
                        state: TypesState::Loading,
                        crashes,
                    },
                );
                let readiness = self.readiness(&root);
                self.on_readiness(&root, readiness, true, &mut out);
                if self.backends.get(&root).map(|b| b.state) == Some(TypesState::Ready) {
                    self.typed_pass(&uri, &root, &mut out);
                }
            }
            Some(TypesState::Ready) => self.typed_pass(&uri, &root, &mut out),
            Some(TypesState::Failed | TypesState::Loading) => {
                if let Some(d) = self.docs.get_mut(&uri) {
                    d.typed_due = None;
                }
            }
        }
        out
    }

    /// When [`Server::poll`] has work next, if ever: the earliest due typed pass, or soon
    /// while a backend is loading.
    pub fn next_wake(&self) -> Option<Instant> {
        if self.state != State::Running {
            return None;
        }
        let loading = self
            .backends
            .values()
            .any(|b| b.state == TypesState::Loading)
            .then(|| Instant::now() + LOADING_POLL);
        let due = self
            .docs
            .values()
            .filter(|d| {
                self.doc_root(d)
                    .and_then(|r| self.backends.get(&r))
                    .is_none_or(|b| b.state != TypesState::Loading)
            })
            .filter_map(|d| d.typed_due)
            .min();
        match (loading, due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// No backend is loading and no typed pass is due.
    pub fn types_settled(&self) -> bool {
        self.next_wake().is_none()
    }

    fn readiness(&mut self, root: &Path) -> Readiness {
        match self.backends.get_mut(root).and_then(|b| b.backend.as_mut()) {
            Some(b) => b.readiness(),
            None => Readiness::Unavailable("rust-analyzer is not running".to_string()),
        }
    }

    /// Applies `readiness` of the backend at `root`, asked while it was loading (`started`:
    /// right after it was started).
    fn on_readiness(
        &mut self,
        root: &Path,
        readiness: Readiness,
        started: bool,
        out: &mut Vec<Value>,
    ) {
        match readiness {
            Readiness::Loading => {
                if let Some(b) = self.backends.get_mut(root) {
                    b.state = TypesState::Loading;
                }
            }
            Readiness::Ready => {
                if let Some(b) = self.backends.get_mut(root) {
                    b.state = TypesState::Ready;
                }
                // Every document waiting for this backend is due now.
                let now = Instant::now();
                let uris: Vec<String> = self
                    .docs
                    .iter()
                    .filter(|(_, d)| d.wants_types && self.doc_root(d).as_deref() == Some(root))
                    .map(|(u, _)| u.clone())
                    .collect();
                for u in uris {
                    if let Some(d) = self.docs.get_mut(&u) {
                        d.typed_due = Some(d.typed_due.map_or(now, |t| t.min(now)));
                    }
                }
            }
            Readiness::Degraded(why) => {
                let why = if why == "rust-analyzer reported an error" {
                    why
                } else {
                    format!("rust-analyzer reported an error: {why}")
                };
                self.types_failed(root, &format!("{TYPES_OFF_UNTIL}: {why}"), out);
            }
            Readiness::Unavailable(why) if started => {
                self.types_failed(root, &format!("{TYPES_OFF_UNTIL}: {why}"), out);
            }
            Readiness::Unavailable(why) => self.types_stopped(root, &why, out),
        }
    }

    /// Turns types off for `root` until a config or plugin file changes.
    fn types_failed(&mut self, root: &Path, message: &str, out: &mut Vec<Value>) {
        if let Some(b) = self.backends.get_mut(root) {
            b.state = TypesState::Failed;
            b.backend = None;
        }
        out.push(show_message(MESSAGE_WARNING, &format!("nlint: {message}")));
        self.forget_types(root);
    }

    /// The backend at `root` stopped or stalled: started again once, then off.
    fn types_stopped(&mut self, root: &Path, why: &str, out: &mut Vec<Value>) {
        let Some(b) = self.backends.get_mut(root) else {
            return;
        };
        b.crashes += 1;
        b.backend = None;
        if b.crashes == 1 {
            b.state = TypesState::Restart;
            out.push(show_message(
                MESSAGE_WARNING,
                &format!(
                    "nlint: {why}; type-aware rules were skipped and rust-analyzer restarts at \
                     the next lint"
                ),
            ));
        } else {
            self.types_failed(root, &format!("{why}; {TYPES_OFF_UNTIL}"), out);
        }
    }

    /// Documents of `root` wait for no typed pass and carry nothing over.
    fn forget_types(&mut self, root: &Path) {
        let uris: Vec<String> = self
            .docs
            .iter()
            .filter(|(_, d)| self.doc_root(d).as_deref() == Some(root))
            .map(|(u, _)| u.clone())
            .collect();
        for u in uris {
            if let Some(d) = self.docs.get_mut(&u) {
                d.typed_due = None;
                d.typed = None;
                d.carried.clear();
            }
        }
    }

    /// Lints `uri` with the backend at `root` (state `Ready`) and publishes the result, unless
    /// a client message arrived meanwhile.
    fn typed_pass(&mut self, uri: &str, root: &Path, out: &mut Vec<Value>) {
        let Some(doc) = self.docs.get(uri) else {
            return;
        };
        let (Some(path), Some(key)) = (doc.path.clone(), doc.project.clone()) else {
            return;
        };
        if !matches!(&self.projects.get(&key).map(|p| &p.setup), Some(Ok(s)) if !s.restart) {
            // The plugin host crashed (the next fast pass reloads it) or the config is broken.
            if let Some(d) = self.docs.get_mut(uri) {
                d.typed_due = None;
            }
            return;
        }
        let Some(mut backend) = self.backends.get_mut(root).and_then(|b| b.backend.take()) else {
            if let Some(d) = self.docs.get_mut(uri) {
                d.typed_due = None;
            }
            return;
        };
        // Every open Rust document of this root, so that answers follow unsaved text.
        let mut open: Vec<(&String, &Doc)> = self
            .docs
            .iter()
            .filter(|(_, d)| d.rust && self.doc_root(d).as_deref() == Some(root))
            .collect();
        open.sort_by(|a, b| a.0.cmp(b.0));
        for (_, d) in open {
            if let Some(p) = &d.path {
                backend.open(p, &d.text);
            }
        }
        let (Some(doc), Some(project)) = (self.docs.get_mut(uri), self.projects.get_mut(&key))
        else {
            return;
        };
        let Ok(setup) = &mut project.setup else {
            return;
        };
        let mut types = plugins::Types::lazy(move || backend);
        let (diagnostics, _) = lint_doc(setup, &path, &doc.text, &mut types, out);
        let complete = types.skipped() == 0;
        let mut backend = types.into_backend();
        if self.interrupt.is_set() {
            // A newer message may change the text: drop this result and run again later.
            if let Some(b) = self.backends.get_mut(root) {
                b.backend = backend;
            }
            return;
        }
        let readiness = backend.as_mut().map_or(
            Readiness::Unavailable("rust-analyzer is not running".to_string()),
            |b| b.readiness(),
        );
        if let Some(b) = self.backends.get_mut(root) {
            b.backend = backend;
        }
        match readiness {
            Readiness::Ready | Readiness::Degraded(_) if complete => {
                if let Some(b) = self.backends.get_mut(root) {
                    b.crashes = 0;
                }
                let typed_only: Vec<Reported> = diagnostics
                    .iter()
                    .filter(|r| !doc.fast.contains(r))
                    .cloned()
                    .collect();
                doc.diagnostics = diagnostics;
                doc.typed = Some((doc.text.clone(), typed_only));
                doc.carried.clear();
                doc.typed_due = None;
                out.push(publish_doc(uri, doc, self.encoding));
            }
            Readiness::Ready | Readiness::Degraded(_) | Readiness::Loading => {
                // Loading the workspace again: every document of this root is due when it is
                // ready.
                doc.typed_due = None;
                if let Some(b) = self.backends.get_mut(root) {
                    b.state = TypesState::Loading;
                }
            }
            Readiness::Unavailable(why) => {
                doc.diagnostics = diagnostics;
                doc.typed = None;
                doc.carried.clear();
                doc.typed_due = None;
                out.push(publish_doc(uri, doc, self.encoding));
                self.types_stopped(root, &why, out);
            }
        }
    }

    /// The project of `path`, loaded or reloaded as needed. Returns its key and whether it
    /// replaced one that was loaded before.
    fn project_for(&mut self, path: &Path, out: &mut Vec<Value>) -> (PathBuf, bool) {
        let dir = path.parent().unwrap_or(Path::new("/"));
        let config_path = check::discover_config(dir);
        let key = config_path.clone().unwrap_or_else(|| default_base(dir));
        let mut crashes = 0;
        let mut changed = false;
        let reloaded = match self.projects.get(&key) {
            None => false,
            Some(p) => {
                changed = p
                    .stamps
                    .iter()
                    .any(|(file, content)| std::fs::read(file).ok() != *content);
                let restart = matches!(&p.setup, Ok(s) if s.restart);
                if !changed && !restart {
                    return (key, false);
                }
                if !changed && let Ok(s) = &p.setup {
                    crashes = s.crashes;
                }
                true
            }
        };
        if let Some(Project {
            setup: Ok(Setup {
                plugins: Some(p), ..
            }),
            ..
        }) = self.projects.get_mut(&key)
        {
            p.shutdown();
        }
        let mut project = self.load(config_path.as_deref(), &key);
        match &mut project.setup {
            Ok(setup) => setup.crashes = crashes,
            Err(e) => out.push(show_message(MESSAGE_ERROR, &format!("nlint: {e}"))),
        }
        let types_root = match &project.setup {
            Ok(setup) => setup.types_root.clone(),
            Err(_) => None,
        };
        self.projects.insert(key.clone(), project);
        if changed {
            // The user's retry lever: a failed backend of this root starts again. Backends
            // that no config uses any more are stopped; a healthy one is kept (it holds no
            // nlint config, and loading the workspace again takes long).
            if let Some(root) = &types_root
                && self
                    .backends
                    .get(root)
                    .is_some_and(|b| b.state == TypesState::Failed)
            {
                self.backends.remove(root);
            }
            let used: BTreeSet<PathBuf> = self
                .projects
                .values()
                .filter_map(|p| p.setup.as_ref().ok()?.types_root.clone())
                .collect();
            self.backends.retain(|root, _| used.contains(root));
        }
        (key, reloaded)
    }

    /// Loads the config at `config_path` (the defaults at `base` when `None`) and starts its
    /// plugins.
    fn load(&self, config_path: Option<&Path>, base: &Path) -> Project {
        let mut stamps = Vec::new();
        let (config, base) = match config_path {
            None => (Config::default(), base.to_path_buf()),
            Some(path) => {
                stamps.push((path.to_path_buf(), std::fs::read(path).ok()));
                match config::load(path) {
                    Ok(c) => (c, path.parent().unwrap_or(Path::new("/")).to_path_buf()),
                    Err(e) => {
                        return Project {
                            stamps,
                            setup: Err(e),
                        };
                    }
                }
            }
        };
        for p in &config.plugins {
            let file = base.join(p);
            let content = std::fs::read(&file).ok();
            stamps.push((file, content));
        }
        let mut registry = Registry::builtin();
        registry.add_patterns(&config.patterns);
        let types_root = (config.types.as_ref().and_then(Value::as_str) == Some("rust-analyzer"))
            .then(|| check::workspace_root(&base));
        let setup = match plugins::load(&config, &base, registry, &self.host) {
            Ok(loaded) => Ok(Setup {
                config,
                base,
                registry: loaded.registry,
                plugins: loaded.plugins,
                editions: Editions::default(),
                failures_seen: 0,
                crashes: 0,
                restart: false,
                types_root,
            }),
            Err(e) => {
                let shown = config_path.map_or(String::new(), |p| {
                    // As `config::load` shows it.
                    format!("{}: ", p.display().to_string().replace('\\', "/"))
                });
                Err(e
                    .lines()
                    .map(|l| format!("{shown}{l}"))
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
        };
        Project { stamps, setup }
    }

    fn code_actions(&self, uri: &str, params: &Value) -> Value {
        let wants_quickfix = match params
            .get_path(&["context", "only"])
            .and_then(Value::as_array)
        {
            None => true,
            Some(only) => only
                .iter()
                .filter_map(Value::as_str)
                .any(|k| k.is_empty() || k == "quickfix"),
        };
        let Some(doc) = self.docs.get(uri) else {
            return Value::Array(Vec::new());
        };
        let range = params
            .get("range")
            .and_then(|r| range_offsets(r, &doc.text, &doc.lines, self.encoding));
        let Some((start, end)) = range.filter(|_| wants_quickfix) else {
            return Value::Array(Vec::new());
        };
        let mut actions = Vec::new();
        for r in &doc.diagnostics {
            let (d, severity) = r;
            if *severity == Severity::Off || d.span.start > end || d.span.end < start {
                continue;
            }
            let lsp = diagnostic(r, doc, self.encoding);
            let fixes = d.fix.iter().map(|f| (f, true));
            for (fix, preferred) in fixes.chain(d.suggestions.iter().map(|f| (f, false))) {
                actions.push(code_action(fix, preferred, &lsp, uri, doc, self.encoding));
            }
        }
        Value::Array(actions)
    }
}

/// Lints `text` (the file at `path`) under `setup` with `types` and reports plugin host
/// failures. Also returns whether a typed pass would add something: the config has types, the
/// file is not ignored and an enabled plugin rule needs types.
fn lint_doc(
    setup: &mut Setup,
    path: &Path,
    text: &str,
    types: &mut plugins::Types,
    out: &mut Vec<Value>,
) -> (Vec<Reported>, bool) {
    let rel = check::relative(path, &setup.base);
    if setup.config.is_ignored(&rel, false) {
        return (Vec::new(), false);
    }
    let settings = setup.config.settings_for(&rel);
    let target = FileRef {
        path: &rel,
        file: path,
        edition: setup.editions.for_file(path),
    };
    let diagnostics = plugins::lint(
        setup.plugins.as_mut(),
        target,
        text,
        &setup.registry,
        &settings,
        types,
    );
    let wants_types = setup.types_root.is_some()
        && setup.plugins.is_some()
        && plugins::needs_types(&setup.registry, &settings);
    let Some(p) = &setup.plugins else {
        return (diagnostics, wants_types);
    };
    let failures = &p.failures()[setup.failures_seen..];
    if failures.is_empty() {
        setup.crashes = 0;
    }
    for f in failures {
        let message = match f.strip_suffix(CLI_CRASH_SUFFIX) {
            Some(crash) => {
                setup.crashes += 1;
                if setup.crashes == 1 {
                    setup.restart = true;
                    format!(
                        "{crash}; plugin rules were skipped and the host restarts at the next lint"
                    )
                } else {
                    format!(
                        "{crash}; plugin rules are off until nlint.json or a plugin file changes"
                    )
                }
            }
            None => f.clone(),
        };
        out.push(show_message(MESSAGE_WARNING, &format!("nlint: {message}")));
    }
    setup.failures_seen = p.failures().len();
    (diagnostics, wants_types)
}

/// `diagnostics` of `old` moved to `new`: the common prefix and suffix of the two texts did
/// not change; a diagnostic after the edited region is shifted by the change in length, one
/// that touches it is dropped. Fixes are dropped: carried diagnostics are never offered as
/// code actions.
fn carry(old: &str, new: &str, diagnostics: &[Reported]) -> Vec<Reported> {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let mut prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let room = a.len().min(b.len()) - prefix;
    let mut suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(room)
        .take_while(|(x, y)| x == y)
        .count();
    while !old.is_char_boundary(a.len() - suffix) || !new.is_char_boundary(b.len() - suffix) {
        suffix -= 1;
    }
    let (Ok(start), Ok(old_end), Ok(new_end)) = (
        u32::try_from(prefix),
        u32::try_from(a.len() - suffix),
        u32::try_from(b.len() - suffix),
    ) else {
        return Vec::new();
    };
    if old == new {
        return diagnostics.iter().map(without_fixes).collect();
    }
    diagnostics
        .iter()
        .filter_map(|r| {
            let span = r.0.span;
            let moved = if span.end < start {
                span
            } else if span.start > old_end {
                Span {
                    start: span.start - old_end + new_end,
                    end: span.end - old_end + new_end,
                }
            } else {
                return None;
            };
            let mut r = without_fixes(r);
            r.0.span = moved;
            Some(r)
        })
        .collect()
}

fn without_fixes(r: &Reported) -> Reported {
    let (d, severity) = r;
    let mut d = d.clone();
    d.fix = None;
    d.suggestions.clear();
    d.labels.clear();
    (d, *severity)
}

/// The publish of `doc`: its diagnostics and the carried ones, by position.
fn publish_doc(uri: &str, doc: &Doc, enc: Encoding) -> Value {
    let mut all: Vec<&Reported> = doc.diagnostics.iter().chain(&doc.carried).collect();
    if !doc.carried.is_empty() {
        all.sort_by_key(|(d, _)| (d.span.start, d.span.end));
    }
    let diagnostics = all
        .into_iter()
        .filter(|(_, s)| *s != Severity::Off)
        .map(|r| diagnostic(r, doc, enc))
        .collect();
    publish(uri, doc.version, diagnostics)
}

/// The base directory for files without a config: the nearest directory at or above `dir`
/// with `.git`, else `dir`.
fn default_base(dir: &Path) -> PathBuf {
    dir.ancestors()
        .find(|d| d.join(".git").exists())
        .unwrap_or(dir)
        .to_path_buf()
}

fn response(id: &Value, result: Result<Value, (i64, String)>) -> Value {
    let body = match result {
        Ok(v) => ("result", v),
        Err((code, message)) => (
            "error",
            Value::object([
                ("code", Value::Int(code)),
                ("message", Value::from(message)),
            ]),
        ),
    };
    Value::object([("jsonrpc", Value::from("2.0")), ("id", id.clone()), body])
}

fn notification(method: &str, params: Value) -> Value {
    Value::object([
        ("jsonrpc", Value::from("2.0")),
        ("method", Value::from(method)),
        ("params", params),
    ])
}

fn show_message(kind: i64, message: &str) -> Value {
    notification(
        "window/showMessage",
        Value::object([
            ("type", Value::Int(kind)),
            ("message", Value::from(message)),
        ]),
    )
}

fn publish(uri: &str, version: Option<i64>, diagnostics: Vec<Value>) -> Value {
    let mut params = vec![("uri", Value::from(uri))];
    if let Some(v) = version {
        params.push(("version", Value::Int(v)));
    }
    params.push(("diagnostics", Value::Array(diagnostics)));
    notification("textDocument/publishDiagnostics", Value::object(params))
}

fn position(doc: &Doc, offset: u32, enc: Encoding) -> Value {
    let (line, character) = doc.lines.position(&doc.text, offset, enc);
    Value::object([
        ("line", Value::from(line)),
        ("character", Value::from(character)),
    ])
}

fn range(doc: &Doc, span: Span, enc: Encoding) -> Value {
    Value::object([
        ("start", position(doc, span.start, enc)),
        ("end", position(doc, span.end, enc)),
    ])
}

/// The byte offsets of an LSP range in `text`, or `None` when it is malformed or a line does
/// not exist. A position past the last line clamps to the end of the text.
fn range_offsets(
    range: &Value,
    text: &str,
    lines: &LineIndex,
    enc: Encoding,
) -> Option<(u32, u32)> {
    let offset = |key: &str| {
        let p = range.get(key)?;
        let line = u32::try_from(p.get("line")?.as_i64()?).ok()?;
        let character = u32::try_from(p.get("character")?.as_i64()?).ok()?;
        Some(
            lines
                .offset(text, line, character, enc)
                .unwrap_or(text.len() as u32),
        )
    };
    let (start, end) = (offset("start")?, offset("end")?);
    (start <= end).then_some((start, end))
}

/// An LSP diagnostic. Labels are not sent: no rule reports them yet.
fn diagnostic(r: &Reported, doc: &Doc, enc: Encoding) -> Value {
    let (d, severity) = r;
    Value::object([
        ("range", range(doc, d.span, enc)),
        (
            "severity",
            Value::Int(if *severity == Severity::Error { 1 } else { 2 }),
        ),
        ("code", Value::from(d.rule.as_str())),
        ("source", Value::from("nlint")),
        ("message", Value::from(d.message.as_str())),
    ])
}

fn code_action(
    fix: &Fix,
    preferred: bool,
    diagnostic: &Value,
    uri: &str,
    doc: &Doc,
    enc: Encoding,
) -> Value {
    let edits = fix
        .edits
        .iter()
        .map(|e| {
            Value::object([
                ("range", range(doc, e.span, enc)),
                ("newText", Value::from(e.text.as_str())),
            ])
        })
        .collect();
    Value::object([
        ("title", Value::from(fix.message.as_str())),
        ("kind", Value::from("quickfix")),
        ("diagnostics", Value::Array(vec![diagnostic.clone()])),
        ("isPreferred", Value::Bool(preferred)),
        (
            "edit",
            Value::object([(
                "changes",
                Value::Object(vec![(uri.to_string(), Value::Array(edits))]),
            )]),
        ),
    ])
}

/// `nlint lsp`: serves stdin and stdout until `exit` or the end of stdin.
pub fn main(args: &[String]) -> u8 {
    for a in args {
        match a.as_str() {
            "--stdio" => {}
            "-h" | "--help" => {
                out!("{USAGE}");
                return 0;
            }
            other => {
                eprint!("nlint: unknown option `{other}`\n\n{USAGE}");
                return 2;
            }
        }
    }
    let interrupt = Interrupt::default();
    let for_backends = interrupt.clone();
    let mut server = Server::new(Options {
        host: host::Options {
            timeout: Some(PLUGIN_TIMEOUT),
            ..host::Options::default()
        },
        types: Box::new(move |root| {
            Box::new(RustAnalyzer::start(
                root,
                &crate::types::Options {
                    // Never wait for loading: `poll` asks again later.
                    ready_timeout: Duration::ZERO,
                    interrupt: Some(for_backends.clone()),
                    ..crate::types::Options::default()
                },
            ))
        }),
        interrupt,
        debounce: TYPES_DEBOUNCE,
    });
    serve(
        &mut server,
        io::BufReader::new(io::stdin()),
        &mut io::stdout().lock(),
    )
}

/// Runs `server` over framed messages from `input` until `exit` or the end of `input`, and
/// returns the exit code.
///
/// A reader thread moves messages from `input` into a channel; this thread handles them and,
/// while none is waiting, runs [`Server::poll`] when [`Server::next_wake`] says. Queued
/// messages always come first.
pub fn serve(
    server: &mut Server,
    input: impl BufRead + Send + 'static,
    output: &mut impl Write,
) -> u8 {
    let (tx, rx) = mpsc::channel::<io::Result<Option<Vec<u8>>>>();
    let interrupt = server.interrupt.clone();
    let reader = std::thread::Builder::new()
        .name("nlint-lsp-reader".to_string())
        .spawn(move || {
            let mut input = input;
            loop {
                let item = read_message(&mut input);
                let last = !matches!(item, Ok(Some(_)));
                interrupt.arrive();
                if tx.send(item).is_err() || last {
                    return;
                }
            }
        });
    if let Err(e) = reader {
        eprintln!("nlint lsp: cannot start the reader thread: {e}");
        return 1;
    }
    loop {
        let item = match server.next_wake() {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
        };
        let replies = match item {
            Ok(item) => {
                server.interrupt.take();
                let body = match item {
                    Ok(Some(body)) => body,
                    Ok(None) => return server.exit_code_on_close(),
                    Err(e) => {
                        eprintln!("nlint lsp: cannot read a message: {e}");
                        return 1;
                    }
                };
                match json::parse_bytes(&body) {
                    Ok(message) => server.handle(&message),
                    Err(e) => vec![response(
                        &Value::Null,
                        Err((code::PARSE_ERROR, format!("invalid JSON: {e}"))),
                    )],
                }
            }
            Err(RecvTimeoutError::Timeout) => server.poll(),
            Err(RecvTimeoutError::Disconnected) => return server.exit_code_on_close(),
        };
        for reply in replies {
            if let Err(e) = write_message(output, reply.to_json().as_bytes()) {
                eprintln!("nlint lsp: cannot write a message: {e}");
                return 1;
            }
        }
        if let Some(code) = server.exit_code() {
            return code;
        }
    }
}
