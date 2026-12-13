//! `nlint dev lsp --golden <dir> [--bless]`: language server goldens.
//!
//! Every subdirectory of `<dir>` is a case: a project, copied to a temporary directory, with a
//! `session` file that drives a [`Server`] in-process. The expected output is `<case>.out`.
//! Each session line is a step; the output shows the step after `>>>` and every message the
//! server sends back after `<<<`. In messages and steps, `${ROOT}` stands for the `file://` URI
//! of the copy, and the copy's path is shown as `<dir>`; the server's version is shown as
//! `<version>`. Comment lines are copied to the output.
//!
//! ```text
//! # comment
//! initialize utf-8|utf-16             `initialize` offering that position encoding, then
//!                                     `initialized`
//! open FILE                           `didOpen` with the file's text from disk
//! change FILE FROM                    `didChange` with the text of the file FROM
//! save FILE                           `didSave`
//! close FILE                          `didClose`
//! actions FILE [L:C L:C]              `codeAction` over the range (default: the whole file)
//! apply N                             applies action N (from 0) of the last `actions` to its
//!                                     file, prints the new text and sends it with `didChange`
//! copy FROM TO                        copies a file of the project (a config or plugin change)
//! send JSON                           any message, as written
//! shutdown                            the `shutdown` request
//! exit                                the `exit` notification
//! backend ready|unavailable           the fake type backend for later starts: ready at once,
//! backend loading|exit-after|interrupt-at N
//!                                     or unavailable; `loading N`: its first N readiness
//!                                     checks answer `Loading`; `exit-after N`: it exits after
//!                                     N answers; `interrupt-at N`: a client message arrives
//!                                     at its Nth answer
//! idle                                one `Server::poll()`; when a client message arrived
//!                                     meanwhile, prints `(interrupted: …)` and takes it
//! wait-types [SECS]                   polls every 50 ms until no backend is loading and no
//!                                     typed pass is due (default 180 s); fails on timeout
//! ```
//!
//! Without a `backend` step, type backends are the real rust-analyzer, as in `nlint lsp`.
//! Typed passes are due at once (no debounce). The fake backend's log (its queries, and the
//! texts it was given and handed back) is printed after `types:` at the end.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::server::{Options, PLUGIN_TIMEOUT, Server};
use crate::host;
use crate::host::dev::{FakeTypes, Log, Unavailable, push_log};
use crate::json::{self, Value};
use crate::types::text::{self, LineIndex};
use crate::types::{Interrupt, RustAnalyzer, TypeBackend};

/// The fake type backend that later starts get.
#[derive(Clone)]
enum Fake {
    Types(Box<FakeTypes>),
    Unavailable,
}

pub fn run(args: &[String]) -> u8 {
    let mut dir = None;
    let mut bless = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bless" => bless = true,
            "--golden" => dir = it.next().map(PathBuf::from),
            _ => return usage(),
        }
    }
    let Some(dir) = dir else { return usage() };
    let mut cases: Vec<PathBuf> = match fs::read_dir(&dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_dir())
            .collect(),
        Err(e) => {
            eprintln!("nlint: cannot read {}: {e}", dir.display());
            return 2;
        }
    };
    cases.sort();
    let mut failed = 0;
    for case in &cases {
        let expected_path = case.with_extension("out");
        let actual = match run_case(case) {
            Ok(s) => s,
            Err(e) => {
                outln!("FAIL {}: {e}", case.display());
                failed += 1;
                continue;
            }
        };
        if bless {
            if let Err(e) = fs::write(&expected_path, &actual) {
                outln!("FAIL {}: cannot write: {e}", expected_path.display());
                failed += 1;
            }
            continue;
        }
        let expected = fs::read_to_string(&expected_path)
            .map(|s| s.replace("\r\n", "\n"))
            .unwrap_or_default();
        if expected != actual {
            failed += 1;
            outln!(
                "FAIL {}\n--- expected\n{expected}--- actual\n{actual}---",
                case.display()
            );
        }
    }
    let verb = if bless { "blessed" } else { "passed" };
    outln!(
        "{} {verb}, {failed} failed ({})",
        cases.len() - failed,
        dir.display()
    );
    u8::from(failed > 0 || cases.is_empty())
}

fn usage() -> u8 {
    eprintln!("usage: nlint dev lsp --golden <dir> [--bless]");
    2
}

fn run_case(case: &Path) -> Result<String, String> {
    let name = case
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = std::env::temp_dir().join(format!("nlint-lsp-{}-{name}", std::process::id()));
    if tmp.exists() {
        fs::remove_dir_all(&tmp).map_err(|e| e.to_string())?;
    }
    copy_dir(case, &tmp).map_err(|e| format!("copy: {e}"))?;
    let result = Session::new(&tmp).run();
    let _ = fs::remove_dir_all(&tmp);
    result
}

struct Session {
    dir: PathBuf,
    /// The `file://` URI of `dir`.
    root: String,
    server: Server,
    next_id: i64,
    /// Text and version of each open file, as the client holds them.
    docs: HashMap<String, (String, i64)>,
    /// The file and the actions of the last `actions` step.
    last_actions: Option<(String, Vec<Value>)>,
    out: String,
    /// What the server's backend factory starts; `None`: rust-analyzer.
    fake: Rc<RefCell<Option<Fake>>>,
    log: Log,
    interrupt: Interrupt,
}

impl Session {
    fn new(dir: &Path) -> Session {
        let fake: Rc<RefCell<Option<Fake>>> = Rc::default();
        let interrupt = Interrupt::default();
        let (spec, for_backends) = (Rc::clone(&fake), interrupt.clone());
        let types = move |root: &Path| -> Box<dyn TypeBackend> {
            match spec.borrow().clone() {
                Some(Fake::Types(f)) => f,
                Some(Fake::Unavailable) => Box::new(Unavailable),
                None => Box::new(RustAnalyzer::start(
                    root,
                    &crate::types::Options {
                        ready_timeout: Duration::ZERO,
                        interrupt: Some(for_backends.clone()),
                        ..crate::types::Options::default()
                    },
                )),
            }
        };
        Session {
            dir: dir.to_path_buf(),
            root: text::path_to_uri(dir),
            server: Server::new(Options {
                host: host::Options {
                    timeout: Some(PLUGIN_TIMEOUT),
                    forward_stderr: Some(false),
                    ..host::Options::default()
                },
                types: Box::new(types),
                interrupt: interrupt.clone(),
                debounce: Duration::ZERO,
            }),
            next_id: 1,
            docs: HashMap::new(),
            last_actions: None,
            out: String::new(),
            fake,
            log: Log::default(),
            interrupt,
        }
    }

    fn run(mut self) -> Result<String, String> {
        let script = fs::read_to_string(self.dir.join("session"))
            .map_err(|e| format!("cannot read session: {e}"))?;
        for line in script.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('#') {
                self.out.push_str(&format!("{line}\n"));
                continue;
            }
            self.out.push_str(&format!(">>> {line}\n"));
            self.step(line)?;
            if let Some(code) = self.server.exit_code() {
                self.out.push_str(&format!("exit code: {code}\n"));
                return Ok(self.finish());
            }
        }
        self.out
            .push_str("server still running at the end of the session\n");
        Ok(self.finish())
    }

    /// The output with the fake backend's log. The server is dropped first, so that what
    /// its backends do when they stop is logged too.
    fn finish(self) -> String {
        let Session {
            server,
            mut out,
            log,
            ..
        } = self;
        drop(server);
        push_log(&mut out, &log);
        out
    }

    /// Prints the messages `poll` sent.
    fn poll(&mut self) {
        let replies = self.server.poll();
        self.print(&replies);
    }

    fn uri(&self, file: &str) -> String {
        format!("{}/{file}", self.root)
    }

    fn step(&mut self, line: &str) -> Result<(), String> {
        let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
        let args: Vec<&str> = rest.split_whitespace().collect();
        match (verb, args.as_slice()) {
            ("initialize", [encoding]) => {
                let id = self.id();
                let caps = Value::object([(
                    "general",
                    Value::object([(
                        "positionEncodings",
                        Value::Array(vec![Value::from(*encoding)]),
                    )]),
                )]);
                let params = Value::object([
                    ("processId", Value::Null),
                    ("rootUri", Value::from(self.root.as_str())),
                    ("capabilities", caps),
                ]);
                self.send(&request(id, "initialize", params));
                self.send(&notification("initialized", Value::object::<&str>([])));
            }
            ("open", [file]) => {
                let text = self.read(file)?;
                self.docs.insert(file.to_string(), (text.clone(), 1));
                let item = Value::object([
                    ("uri", Value::from(self.uri(file))),
                    ("languageId", Value::from("rust")),
                    ("version", Value::Int(1)),
                    ("text", Value::from(text)),
                ]);
                self.send(&notification(
                    "textDocument/didOpen",
                    Value::object([("textDocument", item)]),
                ));
            }
            ("change", [file, from]) => {
                let text = self.read(from)?;
                self.change(file, text)?;
            }
            ("save", [file]) => {
                let params = Value::object([("textDocument", self.doc_id(file))]);
                self.send(&notification("textDocument/didSave", params));
            }
            ("close", [file]) => {
                self.docs.remove(*file);
                let params = Value::object([("textDocument", self.doc_id(file))]);
                self.send(&notification("textDocument/didClose", params));
            }
            ("actions", [file, range @ ..]) => {
                let (start, end) = match range {
                    [] => {
                        let text = self.docs.get(*file).map_or("", |(t, _)| t.as_str());
                        let lines = text.split('\n').count() as i64;
                        ((0, 0), (lines, 0))
                    }
                    [s, e] => (parse_pos(s)?, parse_pos(e)?),
                    _ => return Err(format!("bad step: {line}")),
                };
                let pos = |(l, c): (i64, i64)| {
                    Value::object([("line", Value::Int(l)), ("character", Value::Int(c))])
                };
                let id = self.id();
                let params = Value::object([
                    ("textDocument", self.doc_id(file)),
                    (
                        "range",
                        Value::object([("start", pos(start)), ("end", pos(end))]),
                    ),
                    (
                        "context",
                        Value::object([("diagnostics", Value::Array(Vec::new()))]),
                    ),
                ]);
                let replies = self.send(&request(id, "textDocument/codeAction", params));
                let actions = replies
                    .iter()
                    .find(|r| r.get("id").and_then(Value::as_i64) == Some(id))
                    .and_then(|r| r.get("result"))
                    .and_then(Value::as_array)
                    .map(<[Value]>::to_vec)
                    .unwrap_or_default();
                self.last_actions = Some((file.to_string(), actions));
            }
            ("apply", [n]) => {
                let n: usize = n.parse().map_err(|_| format!("bad step: {line}"))?;
                let Some((file, actions)) = self.last_actions.clone() else {
                    return Err("apply: no `actions` step before".to_string());
                };
                let action = actions
                    .get(n)
                    .ok_or_else(|| format!("apply: there is no action {n}"))?;
                let edits = action
                    .get_path(&["edit", "changes", &self.uri(&file)])
                    .and_then(Value::as_array)
                    .ok_or("apply: the action has no edits for its file")?;
                let text = self.docs.get(&file).map_or("", |(t, _)| t.as_str());
                let fixed = apply_edits(text, edits, self.server.encoding())?;
                self.out
                    .push_str(&format!("--- {file} after the edit\n{fixed}---\n"));
                self.change(&file, fixed)?;
            }
            ("copy", [from, to]) => {
                let text = self.read(from)?;
                fs::write(self.dir.join(to), text).map_err(|e| e.to_string())?;
            }
            ("send", _) => {
                let raw = rest.replace("${ROOT}", &self.root);
                let message = json::parse(&raw).map_err(|e| format!("send: {e}"))?;
                self.send(&message);
            }
            ("shutdown", []) => {
                let id = self.id();
                self.send(&request(id, "shutdown", Value::Null));
            }
            ("exit", []) => {
                self.send(&notification("exit", Value::Null));
            }
            ("backend", [kind, n @ ..]) => {
                let number = || -> Result<usize, String> {
                    match n {
                        [n] => n.parse().map_err(|_| format!("bad step: {line}")),
                        _ => Err(format!("bad step: {line}")),
                    }
                };
                let mut fake = FakeTypes::default();
                fake.dir = self.dir.clone();
                fake.log = Rc::clone(&self.log);
                fake.log_sync = true;
                match *kind {
                    "ready" if n.is_empty() => {}
                    "unavailable" if n.is_empty() => {
                        *self.fake.borrow_mut() = Some(Fake::Unavailable);
                        return Ok(());
                    }
                    "loading" => fake.loading = number()?,
                    "exit-after" => fake.exit_after = Some(number()?),
                    "interrupt-at" => {
                        fake.interrupt_at = Some((number()?, self.interrupt.clone()));
                    }
                    _ => return Err(format!("bad step: {line}")),
                }
                *self.fake.borrow_mut() = Some(Fake::Types(Box::new(fake)));
            }
            ("idle", []) => {
                self.poll();
                if self.interrupt.is_set() {
                    self.out.push_str("(interrupted: the result was dropped)\n");
                    self.interrupt.take();
                }
            }
            ("wait-types", secs) => {
                let secs: u64 = match secs {
                    [] => 180,
                    [s] => s.parse().map_err(|_| format!("bad step: {line}"))?,
                    _ => return Err(format!("bad step: {line}")),
                };
                let deadline = Instant::now() + Duration::from_secs(secs);
                loop {
                    self.poll();
                    if self.server.types_settled() {
                        break;
                    }
                    if Instant::now() >= deadline {
                        return Err(format!("wait-types: not settled after {secs}s"));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            _ => return Err(format!("bad step: {line}")),
        }
        Ok(())
    }

    fn id(&mut self) -> i64 {
        self.next_id += 1;
        self.next_id - 1
    }

    fn read(&self, file: &str) -> Result<String, String> {
        fs::read_to_string(self.dir.join(file)).map_err(|e| format!("cannot read {file}: {e}"))
    }

    fn doc_id(&self, file: &str) -> Value {
        Value::object([("uri", Value::from(self.uri(file)))])
    }

    fn change(&mut self, file: &str, text: String) -> Result<(), String> {
        let version = self.docs.get(file).map_or(1, |(_, v)| v + 1);
        self.docs.insert(file.to_string(), (text.clone(), version));
        let params = Value::object([
            (
                "textDocument",
                Value::object([
                    ("uri", Value::from(self.uri(file))),
                    ("version", Value::Int(version)),
                ]),
            ),
            (
                "contentChanges",
                Value::Array(vec![Value::object([("text", Value::from(text))])]),
            ),
        ]);
        self.send(&notification("textDocument/didChange", params));
        Ok(())
    }

    /// Sends `message` and prints the replies.
    fn send(&mut self, message: &Value) -> Vec<Value> {
        let replies = self.server.handle(message);
        self.print(&replies);
        replies
    }

    fn print(&mut self, replies: &[Value]) {
        for r in replies {
            // Normalize first, then lay out: the line breaks must not depend on the length of
            // the temporary path.
            let mut shown = String::new();
            pretty(&self.normalize(r), 0, &mut shown);
            self.out.push_str(&format!("<<< {shown}\n"));
        }
    }
}

impl Session {
    /// `r` with the machine-specific parts of strings and keys replaced: the root URI by
    /// `${ROOT}`, the copy's path by `<dir>` (with the platform's separators or, as the config
    /// loader shows it, `/`) and the server's version by `<version>`.
    fn normalize(&self, v: &Value) -> Value {
        let dir = self.dir.to_string_lossy().into_owned();
        let text = |s: &str| {
            s.replace(&self.root, "${ROOT}")
                .replace(&dir, "<dir>")
                .replace(&dir.replace('\\', "/"), "<dir>")
        };
        match v {
            Value::String(s) => Value::String(text(s)),
            Value::Array(items) => Value::Array(items.iter().map(|i| self.normalize(i)).collect()),
            Value::Object(members) => Value::Object(
                members
                    .iter()
                    .map(|(k, v)| {
                        let v = match v {
                            // The release changes with every version.
                            Value::String(s)
                                if k == "version" && s == env!("CARGO_PKG_VERSION") =>
                            {
                                Value::from("<version>")
                            }
                            _ => self.normalize(v),
                        };
                        (text(k), v)
                    })
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

fn request(id: i64, method: &str, params: Value) -> Value {
    Value::object([
        ("jsonrpc", Value::from("2.0")),
        ("id", Value::Int(id)),
        ("method", Value::from(method)),
        ("params", params),
    ])
}

fn notification(method: &str, params: Value) -> Value {
    Value::object([
        ("jsonrpc", Value::from("2.0")),
        ("method", Value::from(method)),
        ("params", params),
    ])
}

/// `L:C` as a line and a character.
fn parse_pos(s: &str) -> Result<(i64, i64), String> {
    let (l, c) = s.split_once(':').ok_or(format!("bad position `{s}`"))?;
    let n = |t: &str| t.parse::<i64>().map_err(|_| format!("bad position `{s}`"));
    Ok((n(l)?, n(c)?))
}

/// Applies LSP text edits (positions in `enc`) to `text`, as a client does.
fn apply_edits(text: &str, edits: &[Value], enc: text::Encoding) -> Result<String, String> {
    let lines = LineIndex::new(text);
    let offset = |p: Option<&Value>| -> Result<usize, String> {
        let p = p.ok_or("edit without a range")?;
        let line = p.get("line").and_then(Value::as_i64).unwrap_or(-1);
        let character = p.get("character").and_then(Value::as_i64).unwrap_or(-1);
        let (Ok(line), Ok(character)) = (u32::try_from(line), u32::try_from(character)) else {
            return Err("bad position in an edit".to_string());
        };
        lines
            .offset(text, line, character, enc)
            .map(|o| o as usize)
            .ok_or_else(|| format!("edit position {line}:{character} is outside the text"))
    };
    let mut spans = Vec::new();
    for e in edits {
        let start = offset(e.get_path(&["range", "start"]))?;
        let end = offset(e.get_path(&["range", "end"]))?;
        let new = e.get("newText").and_then(Value::as_str).unwrap_or("");
        spans.push((start, end, new));
    }
    spans.sort_by_key(|s| std::cmp::Reverse(s.0));
    let mut out = text.to_string();
    for (start, end, new) in spans {
        out.replace_range(start..end, new);
    }
    Ok(out)
}

/// JSON with every object or array that fits on one line of 100 columns written on one line.
fn pretty(v: &Value, indent: usize, out: &mut String) {
    let compact = v.to_json();
    let items: Vec<(Option<&str>, &Value)> = match v {
        Value::Object(m) => m.iter().map(|(k, v)| (Some(k.as_str()), v)).collect(),
        Value::Array(a) => a.iter().map(|v| (None, v)).collect(),
        _ => Vec::new(),
    };
    if indent + compact.len() <= 100 || items.is_empty() {
        out.push_str(&compact);
        return;
    }
    let (open, close) = if matches!(v, Value::Object(_)) {
        ('{', '}')
    } else {
        ('[', ']')
    };
    out.push(open);
    for (i, (key, item)) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('\n');
        out.push_str(&" ".repeat(indent + 2));
        if let Some(k) = key {
            json::write_string(k, out);
            out.push_str(": ");
        }
        pretty(item, indent + 2, out);
    }
    out.push('\n');
    out.push_str(&" ".repeat(indent));
    out.push(close);
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            let text = fs::read_to_string(entry.path())?;
            fs::write(target, text.replace("\r\n", "\n"))?;
        }
    }
    Ok(())
}
