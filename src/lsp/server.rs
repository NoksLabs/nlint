//! `nlint lsp`: a language server over stdio with live diagnostics and quick fixes.
//!
//! [`Server::handle`] takes one client message and returns the messages to send back, so the
//! whole protocol is driven in-process by `nlint dev lsp --golden` ([`super::dev`]); [`main`]
//! only moves framed messages between stdin, the server and stdout.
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
//! Type-aware rules do not run in the server: the editor already runs rust-analyzer, and a
//! second one would double its memory. They count as not run, so their suppression comments
//! are never reported as unused.

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{read_message, write_message};
use crate::cli::check;
use crate::config::{self, Config};
use crate::engine::plugins::{self, FileRef, Plugins};
use crate::engine::syntax_api::Editions;
use crate::engine::{Fix, Registry, Reported, Severity, Span};
use crate::host;
use crate::json::{self, Value};
use crate::types::text::{self, Encoding, LineIndex};

pub const USAGE: &str = "\
Usage: nlint lsp [--stdio]

Runs the language server on stdin and stdout (`--stdio` is accepted and is the default).
";

/// How long one plugin call may take in the editor before the host counts as hung.
pub const PLUGIN_TIMEOUT: Duration = Duration::from_secs(10);

/// Why type-aware rules do not run in the server.
const TYPES_OFF: &str = "type-aware rules do not run in the language server";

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
}

impl Server {
    /// A server that starts plugin hosts with `host`.
    pub fn new(host: host::Options) -> Server {
        Server {
            state: State::Uninitialized,
            encoding: Encoding::Utf16,
            docs: HashMap::new(),
            projects: HashMap::new(),
            host,
            exit: None,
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
            ("textDocument/didClose", Some(uri)) if self.docs.remove(uri).is_some() => {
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

    fn lint_with(&mut self, uri: &str, key: &Path, out: &mut Vec<Value>) {
        let (Some(doc), Some(project)) = (self.docs.get_mut(uri), self.projects.get_mut(key))
        else {
            return;
        };
        doc.project = Some(key.to_path_buf());
        doc.diagnostics = match (&mut project.setup, &doc.path) {
            (Ok(setup), Some(path)) => lint_doc(setup, path, &doc.text, out),
            _ => Vec::new(),
        };
        let diagnostics = doc
            .diagnostics
            .iter()
            .filter(|(_, s)| *s != Severity::Off)
            .map(|r| self::diagnostic(r, doc, self.encoding))
            .collect();
        out.push(publish(uri, doc.version, diagnostics));
    }

    /// The project of `path`, loaded or reloaded as needed. Returns its key and whether it
    /// replaced one that was loaded before.
    fn project_for(&mut self, path: &Path, out: &mut Vec<Value>) -> (PathBuf, bool) {
        let dir = path.parent().unwrap_or(Path::new("/"));
        let config_path = check::discover_config(dir);
        let key = config_path.clone().unwrap_or_else(|| default_base(dir));
        let mut crashes = 0;
        let reloaded = match self.projects.get(&key) {
            None => false,
            Some(p) => {
                let changed = p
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
        self.projects.insert(key.clone(), project);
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

/// Lints `text` (the file at `path`) under `setup` and reports plugin host failures.
fn lint_doc(setup: &mut Setup, path: &Path, text: &str, out: &mut Vec<Value>) -> Vec<Reported> {
    let rel = check::relative(path, &setup.base);
    if setup.config.is_ignored(&rel, false) {
        return Vec::new();
    }
    let settings = setup.config.settings_for(&rel);
    let target = FileRef {
        path: &rel,
        file: path,
        edition: setup.editions.for_file(path),
    };
    let mut types = plugins::Types::off(TYPES_OFF);
    let diagnostics = plugins::lint(
        setup.plugins.as_mut(),
        target,
        text,
        &setup.registry,
        &settings,
        &mut types,
    );
    let Some(p) = &setup.plugins else {
        return diagnostics;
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
    diagnostics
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
    let mut server = Server::new(host::Options {
        timeout: Some(PLUGIN_TIMEOUT),
        ..host::Options::default()
    });
    serve(
        &mut server,
        &mut io::stdin().lock(),
        &mut io::stdout().lock(),
    )
}

/// Runs `server` over framed messages from `input` until `exit` or the end of `input`, and
/// returns the exit code.
pub fn serve(server: &mut Server, input: &mut impl BufRead, output: &mut impl Write) -> u8 {
    loop {
        let body = match read_message(input) {
            Ok(Some(body)) => body,
            Ok(None) => return server.exit_code_on_close(),
            Err(e) => {
                eprintln!("nlint lsp: cannot read a message: {e}");
                return 1;
            }
        };
        let replies = match json::parse_bytes(&body) {
            Ok(message) => server.handle(&message),
            Err(e) => vec![response(
                &Value::Null,
                Err((code::PARSE_ERROR, format!("invalid JSON: {e}"))),
            )],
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
