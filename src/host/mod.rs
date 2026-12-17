//! The embedded Node plugin host and its protocol.
//!
//! `host.mjs` and `nlint.d.ts` are compiled into the binary. [`Host::start`] writes `host.mjs`
//! to a cache directory keyed by its hash, finds Node ([`find_node`]: `--node`, then
//! `NLINT_NODE`, then `PATH`), refuses Node older than [`MIN_NODE`], and speaks JSON-RPC over
//! the child's stdio with [`crate::lsp`]'s `Content-Length` framing.
//!
//! Requests from nlint to the host:
//!
//! | method | params | result |
//! |---|---|---|
//! | `init` | `{version, plugins: [absolute path], kinds: [PascalCase name by kind value]}` | `{host, rules: [{name, meta}], errors: [{plugin, message}]}` |
//! | `configure` | `{rules: {name: options}}` | `null` |
//! | `lintFile` | `{path, source, rules: [name], options: {name: options}, tree: Tree?, flows: [Flow]?, recordTypes?}` | `{diagnostics, errors, usesNodes, typeQueries}` |
//! | `shutdown` | `null` | `null`, then the host exits |
//!
//! `lintFile.options` holds the options of the file's settings (top-level `rules`, then the
//! matching `overrides`) and takes precedence over `configure`.
//!
//! Requests from the host to nlint while a call is in flight, answered by the caller's
//! callback: `types/typeOf {span}` (a string or `null`), `types/implements {span, trait}`
//! (`"holds"`, `"notProven"`, `"invalid"` or `"unknown"`), `types/definition {span}`
//! (`{path, file, start, end}` or `null`), `file/tree {}` (a `Tree`, used when `lintFile`
//! was sent without one) and `pattern/matches {pattern}`.
//!
//! `pattern/matches` serves `ctx.matches`: the host asks once per pattern and file and answers
//! later calls from the result. The pattern is matched as a rule of `patterns` in `nlint.json`
//! (main tree and macro overlay, the file's `macros`). The result is `{vars: [[name, multi]],
//! matches: [[node, [[code, ...] per var]]]}`, with node ids of the `Tree` the host walks; a
//! code `>= 0` is a node id, a negative code is token `-(code + 1)`. A pattern that does not
//! compile gives `{error, offset}` (a byte offset into the pattern).
//!
//! A `Tree` is the [`crate::syntax::Tree`] columns as base64 of little-endian arrays:
//! `{kind (u16), parent, firstTok, lastTok, subtreeEnd, tokStart (u32), tokKind (u16), sigTok
//! (u32), sourceLen}`. `sigTok` is each node's first significant token
//! ([`crate::syntax::Tree::significant_first_tokens`]); the host reports a node from there. The
//! tree is the main tree with the macro overlay spliced in ([`crate::syntax::Overlay::merged`]).
//! `flows` is sent only when an enabled rule declares `meta.needs.flows`, as base64 of
//! little-endian `u32`s, flow after flow: `root, subject, stepCount`, then `kind, node` per step,
//! with node ids of that tree and kind codes 0 method, 1 path, 2 call, 3 try, 4 await. The host
//! reads names, callees, arguments and spans from the tree, as [`crate::flow`] defines them.
//!
//! The host exits when its stdin closes, so it never outlives nlint, and [`Host`]'s `Drop`
//! closes stdin and kills the child if it does not exit promptly.

pub mod dev;

use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::json::{self, Value};
use crate::lsp;
use crate::syntax::Tree;

/// The oldest Node the host runs on: the newest patched Node 24. Raised on each Node 24 security
/// release. This is the only place the minimum is written down.
pub const MIN_NODE: (u32, u32, u32) = (24, 24, 0);

/// The host script, run with `node`.
pub const HOST_JS: &str = include_str!("host.mjs");

/// Plugin API types, written into projects by `nlint init`.
pub const DTS: &str = include_str!("nlint.d.ts");

/// How long one call may take before the host is considered hung and killed.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// How much of the host's stderr is kept for error messages.
const STDERR_TAIL: usize = 8 * 1024;

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// `--node`: takes precedence over `NLINT_NODE` and `PATH`.
    pub node: Option<PathBuf>,
    /// Per-call timeout; [`DEFAULT_TIMEOUT`] when `None`.
    pub timeout: Option<Duration>,
    /// Copy the host's stderr (plugin `console.*` output) to ours. `None`: yes, unless
    /// `NLINT_PLUGIN_STDERR=0`.
    pub forward_stderr: Option<bool>,
}

/// Formats [`MIN_NODE`].
pub fn min_node_string() -> String {
    let (a, b, c) = MIN_NODE;
    format!("{a}.{b}.{c}")
}

/// Finds the `node` executable: `flag`, then `NLINT_NODE`, then `PATH`.
pub fn find_node(flag: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = flag {
        return Ok(p.to_path_buf());
    }
    if let Some(p) = std::env::var_os("NLINT_NODE").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let names: &[&str] = if cfg!(windows) {
        &["node.exe"]
    } else {
        &["node"]
    };
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }
    Err(format!(
        "plugins need Node.js {} or later, and no `node` was found; install Node or pass \
         --node <path> or set NLINT_NODE",
        min_node_string()
    ))
}

/// Parses `v24.24.0` (as printed by `node --version`).
pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let t = text.trim();
    let t = t.strip_prefix('v').unwrap_or(t);
    let core = t.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u32>().ok());
    let v = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(v)
}

/// Whether `text` names a pre-release (`v24.24.0-rc.1`), which comes before its version.
fn is_prerelease(text: &str) -> bool {
    text.trim()
        .split('+')
        .next()
        .is_some_and(|t| t.contains('-'))
}

/// Checks the output of `node --version` against [`MIN_NODE`].
pub fn check_version(text: &str, node: &Path) -> Result<(), String> {
    let shown = node.display();
    let Some(v) = parse_version(text) else {
        return Err(format!(
            "cannot read the Node.js version of {shown} (got `{}`); plugins need Node.js {} or \
             later",
            text.trim(),
            min_node_string()
        ));
    };
    if v < MIN_NODE || (v == MIN_NODE && is_prerelease(text)) {
        return Err(format!(
            "plugins need Node.js {} or later, but {shown} is {}; install a newer Node or \
             pass --node <path> or set NLINT_NODE",
            min_node_string(),
            text.trim().trim_start_matches('v'),
        ));
    }
    Ok(())
}

/// Runs `node --version` and checks it.
pub fn check_node(node: &Path) -> Result<(), String> {
    let out = Command::new(node)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {}: {e}", node.display()))?;
    check_version(&String::from_utf8_lossy(&out.stdout), node)
}

/// 64-bit FNV-1a, used to name the cached host script.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The per-user cache directory, or `None` when the environment names none.
fn cache_dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = if let Some(d) = env("NLINT_CACHE_DIR") {
        return Some(d);
    } else if cfg!(windows) {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library").join("Caches"))
    } else {
        env("XDG_CACHE_HOME").or_else(|| env("HOME").map(|h| h.join(".cache")))
    };
    base.map(|b| b.join("nlint"))
}

/// Where the host script lives.
pub struct Script {
    pub path: PathBuf,
    /// A private directory created for this run, removed when the host is dropped.
    private_dir: Option<PathBuf>,
}

/// Writes [`HOST_JS`] to the per-user cache (once per content hash) and returns its path.
/// Without a per-user cache directory, the script goes into a new directory that only this
/// run created (never a shared temp path that another user could create first).
pub fn install_script() -> Result<Script, String> {
    match cache_dir() {
        Some(dir) => cached_script(&dir).map(|path| Script {
            path,
            private_dir: None,
        }),
        None => private_script(),
    }
}

/// Creates a fresh directory in the temp directory, failing if the name exists, readable only
/// by the current user, and writes the script into it.
fn private_script() -> Result<Script, String> {
    let tmp = std::env::temp_dir();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    for attempt in 0..16u32 {
        let dir = tmp.join(format!(
            "nlint-host-{}-{nanos:08x}-{attempt}",
            std::process::id()
        ));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
        }
        let path = dir.join("host.mjs");
        let written =
            std::fs::File::create_new(&path).and_then(|mut f| f.write_all(HOST_JS.as_bytes()));
        if let Err(e) = written {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("cannot write {}: {e}", path.display()));
        }
        return Ok(Script {
            path,
            private_dir: Some(dir),
        });
    }
    Err(format!(
        "cannot create a private directory in {}",
        tmp.display()
    ))
}

fn cached_script(dir: &Path) -> Result<PathBuf, String> {
    let path = dir.join(format!("host-{:016x}.mjs", fnv1a(HOST_JS.as_bytes())));
    if std::fs::read(&path).is_ok_and(|b| b == HOST_JS.as_bytes()) {
        return Ok(path);
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    // Write to a unique name, then rename, so concurrent runs never see a partial file.
    let tmp = dir.join(format!("host-{}.tmp", std::process::id()));
    std::fs::write(&tmp, HOST_JS).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        if !path.is_file() {
            return Err(format!("cannot write {}: {e}", path.display()));
        }
    }
    Ok(path)
}

/// The wire form of the maximal flows of `tree` (see the module docs).
pub fn encode_flows(tree: &Tree) -> Value {
    use crate::flow::StepKind;
    let mut out = Vec::new();
    for f in crate::flow::flows(tree) {
        out.extend([f.root.0, f.subject.0, f.steps.len() as u32]);
        for s in &f.steps {
            let kind = match s.kind {
                StepKind::Method => 0,
                StepKind::Path => 1,
                StepKind::Call => 2,
                StepKind::Try => 3,
                StepKind::Await => 4,
            };
            out.extend([kind, s.node.0]);
        }
    }
    Value::from(le_u32(&out))
}

/// Standard base64 with padding.
pub fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(A[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn le_u16(v: &[u16]) -> String {
    base64(&v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>())
}

fn le_u32(v: &[u32]) -> String {
    base64(&v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>())
}

/// The wire form of a tree's columns.
pub fn encode_tree(tree: &Tree) -> Value {
    Value::object([
        ("kind", Value::from(le_u16(&tree.node_kind))),
        ("parent", Value::from(le_u32(&tree.node_parent))),
        ("firstTok", Value::from(le_u32(&tree.node_first_tok))),
        ("lastTok", Value::from(le_u32(&tree.node_last_tok))),
        ("subtreeEnd", Value::from(le_u32(&tree.node_subtree_end))),
        ("tokStart", Value::from(le_u32(&tree.tok_start))),
        ("tokKind", Value::from(le_u16(&tree.tok_kind))),
        (
            "sigTok",
            Value::from(le_u32(&tree.significant_first_tokens())),
        ),
        ("sourceLen", Value::Int(tree.source.len() as i64)),
    ])
}

enum Event {
    Message(Value),
    Closed(String),
}

/// A running plugin host.
pub struct Host {
    child: Child,
    /// Message bodies for the writer thread, which owns the child's stdin. Writing on a
    /// separate thread keeps a host that stops reading from blocking nlint past the deadline.
    stdin: Option<Sender<Vec<u8>>>,
    rx: Receiver<Event>,
    next_id: i64,
    timeout: Duration,
    stderr: Arc<Mutex<Vec<u8>>>,
    /// Why the host is unusable, once it is.
    dead: Option<String>,
    /// Include the exit status in the crash message (not after a timeout, where we stop it).
    status_shown: bool,
    /// The private script directory of this run, if one was needed.
    private_dir: Option<PathBuf>,
}

/// Handles a request from the host: `(method, params) -> result`.
pub type OnRequest<'a> = dyn FnMut(&str, &Value) -> Result<Value, String> + 'a;

impl Host {
    /// Finds and checks Node, writes the script and spawns the host. No plugin is loaded yet.
    pub fn start(opts: &Options) -> Result<Host, String> {
        let node = find_node(opts.node.as_deref())?;
        check_node(&node)?;
        Host::spawn(&node, opts)
    }

    /// [`Host::start`] for another host of the same run: the Node version is not checked again.
    pub fn start_another(opts: &Options) -> Result<Host, String> {
        Host::spawn(&find_node(opts.node.as_deref())?, opts)
    }

    fn spawn(node: &Path, opts: &Options) -> Result<Host, String> {
        let script = install_script()?;
        let remove_private = |script: &Script| {
            if let Some(d) = &script.private_dir {
                let _ = std::fs::remove_dir_all(d);
            }
        };
        let spawned = Command::new(node)
            .arg("--disable-warning=ExperimentalWarning")
            .arg(&script.path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                remove_private(&script);
                return Err(format!("cannot run {}: {e}", node.display()));
            }
        };
        let (Some(mut stdin), Some(stdout), Some(mut stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            let _ = child.wait();
            remove_private(&script);
            return Err("cannot connect to the plugin host".to_string());
        };
        let (to_host, outgoing) = mpsc::channel::<Vec<u8>>();
        let writer = thread::Builder::new()
            .name("nlint-host-writer".to_string())
            .spawn(move || {
                // Ends when the sender is dropped or the host stops reading; dropping
                // `stdin` then closes the pipe.
                while let Ok(body) = outgoing.recv() {
                    if lsp::write_message(&mut stdin, &body).is_err() {
                        return;
                    }
                }
            });
        let (tx, rx) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("nlint-host-reader".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    let event = match lsp::read_message(&mut reader) {
                        Ok(Some(body)) => match json::parse_bytes(&body) {
                            Ok(v) => Event::Message(v),
                            Err(e) => Event::Closed(format!("invalid JSON from the host: {e}")),
                        },
                        Ok(None) => Event::Closed("the plugin host exited".to_string()),
                        Err(e) => Event::Closed(format!("cannot read from the plugin host: {e}")),
                    };
                    let stop = matches!(event, Event::Closed(_));
                    if tx.send(event).is_err() || stop {
                        return;
                    }
                }
            });
        let tail = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&tail);
        let forward_stderr = opts
            .forward_stderr
            .unwrap_or_else(|| std::env::var_os("NLINT_PLUGIN_STDERR").is_none_or(|v| v != "0"));
        let spawned = spawned.and(writer).and_then(|_| {
            thread::Builder::new()
                .name("nlint-host-stderr".to_string())
                .spawn(move || {
                    let mut buf = [0u8; 4096];
                    while let Ok(n @ 1..) = stderr.read(&mut buf) {
                        if forward_stderr {
                            let _ = io::stderr().write_all(&buf[..n]);
                        }
                        let Ok(mut t) = sink.lock() else { return };
                        t.extend_from_slice(&buf[..n]);
                        if t.len() > STDERR_TAIL {
                            let cut = t.len() - STDERR_TAIL;
                            t.drain(..cut);
                        }
                    }
                })
        });
        if let Err(e) = spawned {
            let _ = child.kill();
            let _ = child.wait();
            remove_private(&script);
            return Err(format!("cannot start a thread: {e}"));
        }
        Ok(Host {
            child,
            stdin: Some(to_host),
            rx,
            next_id: 1,
            timeout: opts.timeout.unwrap_or(DEFAULT_TIMEOUT),
            stderr: tail,
            dead: None,
            status_shown: true,
            private_dir: script.private_dir,
        })
    }

    /// Changes the per-call timeout.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// Why the host stopped, if it did.
    pub fn dead(&self) -> Option<&str> {
        self.dead.as_deref()
    }

    /// Queues `message` for the writer thread. `Err` once the writer has stopped.
    fn send(&mut self, message: Value) -> Result<(), ()> {
        let Some(stdin) = self.stdin.as_ref() else {
            return Err(());
        };
        stdin.send(message.to_json().into_bytes()).map_err(|_| ())
    }

    /// Sends a request and serves the host's requests with `on_request` until the response
    /// arrives. `Err` means the host failed (crashed, hung, or answered with an error); after
    /// a crash or hang, [`Host::dead`] is set and every later call fails at once.
    ///
    /// The timeout starts before the request is sent (so a host that stops reading its input
    /// is caught too) and is paused while `on_request` runs, since that time is spent in
    /// nlint (for example waiting for rust-analyzer), not in the host.
    pub fn call(
        &mut self,
        method: &str,
        params: Value,
        on_request: &mut OnRequest<'_>,
    ) -> Result<Value, String> {
        if let Some(why) = &self.dead {
            return Err(why.clone());
        }
        let id = self.next_id;
        self.next_id += 1;
        let mut deadline = Instant::now() + self.timeout;
        let sent = self.send(Value::object([
            ("jsonrpc", Value::from("2.0")),
            ("id", Value::Int(id)),
            ("method", Value::from(method)),
            ("params", params),
        ]));
        if sent.is_err() {
            return Err(self.die("the plugin host exited".to_string()));
        }
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let msg = match self.rx.recv_timeout(remaining) {
                Ok(Event::Message(m)) => m,
                Ok(Event::Closed(why)) => return Err(self.die(why)),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(self.die("the plugin host exited".to_string()));
                }
                Err(RecvTimeoutError::Timeout) => {
                    let secs = self.timeout.as_secs_f64();
                    self.status_shown = false;
                    return Err(self.die(format!(
                        "the plugin host did not answer `{method}` within {secs}s and was stopped"
                    )));
                }
            };
            match (msg.get("method").and_then(Value::as_str), msg.get("id")) {
                (Some(m), Some(req)) => {
                    let params = msg.get("params").cloned().unwrap_or(Value::Null);
                    let serving = Instant::now();
                    let answered = on_request(m, &params);
                    deadline += serving.elapsed();
                    let reply = match answered {
                        Ok(result) => ("result", result),
                        Err(e) => (
                            "error",
                            Value::object([
                                ("code", Value::Int(lsp::code::METHOD_NOT_FOUND)),
                                ("message", Value::from(e)),
                            ]),
                        ),
                    };
                    let answer = Value::object([
                        ("jsonrpc", Value::from("2.0")),
                        ("id", req.clone()),
                        (reply.0, reply.1),
                    ]);
                    if self.send(answer).is_err() {
                        return Err(self.die("the plugin host exited".to_string()));
                    }
                }
                (None, Some(got)) if got.as_i64() == Some(id) => {
                    if let Some(err) = msg.get("error") {
                        let text = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("error");
                        return Err(text.to_string());
                    }
                    return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                }
                _ => {} // stale responses and notifications
            }
        }
    }

    /// Stops the child and records `why` with the exit status and the end of its stderr.
    fn die(&mut self, why: String) -> String {
        self.stop(Duration::from_millis(500));
        let status = match self.child.try_wait() {
            Ok(Some(s)) if self.status_shown => match s.code() {
                Some(c) => format!(" (exit code {c})"),
                None => String::new(),
            },
            _ => String::new(),
        };
        // Give the stderr thread a moment to drain what the child wrote last.
        thread::sleep(Duration::from_millis(20));
        let tail = self.stderr_tail();
        let mut msg = format!("{why}{status}");
        if !tail.is_empty() {
            msg.push_str(": ");
            msg.push_str(&tail);
        }
        self.dead = Some(msg.clone());
        msg
    }

    /// The last non-empty lines the host wrote to stderr, joined with ` | `.
    pub fn stderr_tail(&self) -> String {
        let bytes = self.stderr.lock().map(|b| b.clone()).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        lines[lines.len().saturating_sub(3)..].join(" | ")
    }

    /// Closes stdin, waits up to `grace`, then kills the child.
    fn stop(&mut self, grace: Duration) {
        self.stdin = None;
        let deadline = Instant::now() + grace;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                _ => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Asks the host to exit and waits for it.
    pub fn shutdown(&mut self) {
        if self.dead.is_none() {
            let _ = self.call("shutdown", Value::Null, &mut |_, _| Ok(Value::Null));
        }
        self.stop(Duration::from_millis(500));
        self.dead
            .get_or_insert_with(|| "the plugin host was shut down".to_string());
    }

    /// Whether the child process has exited (used to check that none is left behind).
    pub fn exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    /// The child's process id.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop(Duration::from_millis(500));
        if let Some(d) = &self.private_dir {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

/// Where `nlint init` puts `nlint.d.ts` and the `plugins/` folder, relative to the repo root.
pub const TOOLING_DIR: &str = "tooling/nlint";

/// `nlint init`: writes `nlint.json` in `dir` if it does not exist, and `nlint.d.ts` in
/// `tooling/nlint/` (rewritten when it differs from the embedded copy), and creates
/// `tooling/nlint/plugins/`. Messages go to `out`.
pub fn init(dir: &Path, out: &mut String) -> Result<(), String> {
    let config = dir.join(crate::config::FILE_NAME);
    if config.exists() {
        out.push_str("nlint.json exists, left unchanged\n");
    } else {
        write_file(&config, STARTER_CONFIG)?;
        out.push_str("created nlint.json\n");
    }
    let tooling = dir.join(TOOLING_DIR);
    let plugins = tooling.join("plugins");
    if !plugins.is_dir() {
        std::fs::create_dir_all(&plugins)
            .map_err(|e| format!("cannot create {}: {e}", plugins.display()))?;
        out.push_str(&format!("created {TOOLING_DIR}/plugins/\n"));
    }
    let dts = tooling.join("nlint.d.ts");
    match std::fs::read_to_string(&dts) {
        Ok(old) if old.replace("\r\n", "\n") == DTS => {
            out.push_str(&format!("{TOOLING_DIR}/nlint.d.ts is up to date\n"));
        }
        Ok(_) => {
            write_file(&dts, DTS)?;
            out.push_str(&format!("updated {TOOLING_DIR}/nlint.d.ts\n"));
        }
        Err(_) => {
            write_file(&dts, DTS)?;
            out.push_str(&format!("created {TOOLING_DIR}/nlint.d.ts\n"));
        }
    }
    Ok(())
}

/// The `nlint.json` written by `nlint init`.
pub const STARTER_CONFIG: &str = r#"{
  // Plugins: TypeScript files whose default export is definePlugin(...), kept in
  // tooling/nlint/plugins/, e.g. "./tooling/nlint/plugins/local.ts". Types: tooling/nlint/nlint.d.ts.
  "plugins": [],
  // "off", "warn", "error", or ["warn", { ...options }].
  "rules": {
    "nlint/dbg-macro": "warn",
    "nlint/todo-macro": "warn"
  },
  "ignore": []
}
"#;

fn write_file(path: &Path, text: &str) -> Result<(), String> {
    let mut f = std::fs::File::create(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    f.write_all(text.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// `nlint init` from the process: the current directory and stdout.
pub fn init_main(args: &[String]) -> u8 {
    if let Some(a) = args.first() {
        eprintln!("nlint: `init` takes no arguments (got `{a}`)\n\nUsage: nlint init");
        return 2;
    }
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("nlint: cannot read the current directory: {e}");
            return 2;
        }
    };
    let mut out = String::new();
    let r = init(&cwd, &mut out);
    print!("{out}");
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("nlint: {e}");
            2
        }
    }
}
