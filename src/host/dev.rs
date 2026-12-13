//! `nlint dev plugins --golden <dir> [--bless]`: plugin host goldens.
//!
//! Every subdirectory of `<dir>` is a case, run in a temporary copy; the expected output is
//! `<case>.out`. The case's `args` file picks what runs (default `lint`):
//!
//! ```text
//! lint [--fix] [--types none|fake|unavailable] [--no-prefetch] [--timeout-ms N]   (the timeout applies after startup)
//!      [--fake-exit-after N] [--fake-timeouts-after N] [--fake-reload-after N] [--max-bytes N]
//!     Loads nlint.json and its plugins, prints the plugin rules, lints every `*.rs` file
//!     (sorted) and prints the report, host failures, notes, the type queries the host made,
//!     and whether the host process is gone afterwards. With `--fix`, also prints rewritten
//!     files. `--max-bytes` changes the plugin file size limit.
//! check|fix [ARGS...] [--fake-types] [--fake-exit-after N] [--fake-timeouts-after N]
//!           [--fake-reload-after N]
//!     Runs `nlint check` / `nlint fix` (the real command, plugin stderr not forwarded unless
//!     the case sets it) and prints its output, stderr lines, exit code and rewritten files.
//!     `--fake-types` runs it with the fake type backend of `--types fake` (the other
//!     `--fake-*` options as for `lint`) and prints its log after the exit code; these options
//!     are not passed to the command and not shown in the `$ nlint` line.
//! init
//!     Runs `nlint init` twice and prints the messages and the files it wrote.
//! dts
//!     Checks that the `NodeKind` and `TokenKind` unions in the embedded `nlint.d.ts` match the
//!     kind table (`nlint dev dts --write <file>` regenerates them).
//! versions
//!     Checks each line of the file `versions` as `node --version` output against MIN_NODE.
//! ```
//!
//! A file `x.rs` may come with `x.rs.tree`, a hand-built tree used instead of the parser (the
//! parser lands separately). One node per line, nested by two-space indentation:
//!
//! ```text
//! SourceFile
//!   MethodCallExpr "a.b()"      the first match of the text inside the parent, after the
//!     NameRef "b"               previous sibling
//!   MacroCall 40..52            or a byte range
//! ```
//!
//! Node boundaries must fall on token boundaries of the lexer. Without a `.tree` file the real
//! parser is used.
//! `--types fake` answers `typeOf` with ``Fake<`text`>`` (read from the text the engine opened
//! for the current lint pass, which during a fix is not the text on disk),
//! `typeDefinition` with `fake::<name>` at the span itself (`<name>` is the last segment of the
//! text before its first `(`, as `spawn` in `exec::spawn(1)`) and
//! `implements` with `holds` for traits ending in `Clone`, `Invalid` for traits ending in
//! `Invalid` and `notProven` otherwise, logging every prefetch and query. With
//! `--fake-exit-after N` it behaves like a server that exits after answering N queries (later
//! queries are unknown and it reports itself unavailable); with `--fake-timeouts-after N`,
//! queries after the first N time out, after which it reports itself unavailable (as
//! rust-analyzer does after a batch times out); with `--fake-reload-after N`, the first
//! readiness check after N answers reports `Loading` (a workspace reload) and the next one
//! `Ready`. `--types unavailable` is a backend that reports itself
//! unavailable; the default `none` means types are off. `--no-prefetch` turns off the
//! recording pass.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use super::{Options, check_version};
use crate::config;
use crate::engine::output::{self, FileReport, Summary};
use crate::engine::plugins::{self, FileRef, kind_names};
use crate::engine::rules::Check;
use crate::engine::syntax_api::{self, Edition, NO_PARENT, Tree};
use crate::engine::{FixKind, Reported, Span};
use crate::types::{Answer, NoTypes, Query, Readiness, TypeBackend};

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
    eprintln!("usage: nlint dev plugins --golden <dir> [--bless]");
    2
}

fn run_case(case: &Path) -> Result<String, String> {
    let name = case
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = std::env::temp_dir().join(format!("nlint-plugins-{}-{name}", std::process::id()));
    if tmp.exists() {
        fs::remove_dir_all(&tmp).map_err(|e| e.to_string())?;
    }
    copy_dir(case, &tmp).map_err(|e| format!("copy: {e}"))?;
    let args_text = fs::read_to_string(case.join("args")).unwrap_or_else(|_| "lint".to_string());
    let args: Vec<&str> = args_text.split_whitespace().collect();
    let result = match args.split_first() {
        Some((&"lint", rest)) => lint_case(&tmp, rest),
        Some((&cmd @ ("check" | "fix"), rest)) => check_case(case, &tmp, cmd, rest),
        Some((&"init", _)) => init_case(&tmp),
        Some((&"dts", _)) => Ok(dts_check(super::DTS).1),
        Some((&"versions", _)) => versions_case(&tmp),
        _ => Err(format!("args: unknown command `{}`", args_text.trim())),
    };
    let _ = fs::remove_dir_all(&tmp);
    result
}

fn check_case(case: &Path, dir: &Path, cmd: &str, rest: &[&str]) -> Result<String, String> {
    let mut args: Vec<String> = Vec::new();
    let mut fake = FakeTypes::default();
    let mut use_fake = false;
    let mut it = rest.iter();
    while let Some(&a) = it.next() {
        if a == "--fake-types" {
            use_fake = true;
        } else if !fake.option(a, &mut it)? {
            args.push(a.to_string());
        }
    }
    let log: Log = Rc::default();
    let types = use_fake.then(|| {
        fake.dir = dir.to_path_buf();
        fake.log = Rc::clone(&log);
        plugins::Types::lazy(move || Box::new(fake))
    });
    let mut result = format!(
        "$ nlint {}\n",
        [cmd.to_string(), args.join(" ")].join(" ").trim_end()
    );
    match crate::cli::check::parse_args(&args, cmd == "fix") {
        Err(e) => result.push_str(&format!("usage error: {e}\nexit: 2\n")),
        Ok(opts) => {
            let (mut out, mut err) = (String::new(), String::new());
            let code = crate::cli::check::run_with(&opts, dir, &mut out, &mut err, types);
            result.push_str(&out);
            for line in err.lines() {
                result.push_str(&format!("stderr: {}\n", stable(line, dir)));
            }
            result.push_str(&format!("exit: {code}\n"));
        }
    }
    push_log(&mut result, &log);
    let mut files = Vec::new();
    collect_rs(dir, dir, &mut files).map_err(|e| e.to_string())?;
    files.sort();
    for rel in files {
        let new = fs::read_to_string(dir.join(&rel)).map_err(|e| e.to_string())?;
        let old = fs::read_to_string(case.join(&rel))
            .unwrap_or_default()
            .replace("\r\n", "\n");
        if new != old {
            result.push_str(&format!("=== {rel} after fix\n{new}"));
        }
    }
    Ok(result)
}

/// Makes a stderr line the same on every machine: the case directory becomes `<dir>`,
/// separators become `/`, and the OS text of `cannot run: … (os error N)` becomes `<os error>`.
fn stable(line: &str, dir: &Path) -> String {
    let abs = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut s = line.replace(&abs.to_string_lossy().into_owned(), "<dir>");
    s = s.replace(&dir.to_string_lossy().into_owned(), "<dir>");
    s = s.replace('\\', "/");
    if let Some(i) = s.find("cannot run: ")
        && let Some(j) = s[i..].find("(os error ")
        && let Some(k) = s[i + j..].find(')')
    {
        s.replace_range(i + "cannot run: ".len()..i + j + k + 1, "<os error>");
    }
    s
}

const KINDS_BEGIN: &str = "  // BEGIN GENERATED KINDS\n";
const KINDS_END: &str = "  // END GENERATED KINDS\n";

/// The generated part of `nlint.d.ts`: the `NodeKind` and `TokenKind` unions, from the kind
/// table (PascalCase names, as sent to the host).
pub fn kinds_block() -> String {
    let names = kind_names();
    let mut nodes = Vec::new();
    let mut tokens = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let Some(kind) = u16::try_from(i)
            .ok()
            .and_then(crate::syntax::SyntaxKind::from_raw)
        else {
            continue;
        };
        if kind.is_token() {
            if !matches!(
                kind,
                crate::syntax::SyntaxKind::TOMBSTONE | crate::syntax::SyntaxKind::EOF
            ) {
                tokens.push(name.as_str());
            }
        } else {
            nodes.push(name.as_str());
        }
    }
    let union = |names: &[&str]| {
        let mut out = String::new();
        for n in names {
            out.push_str(&format!("\n    | \"{n}\""));
        }
        out.push_str(";\n");
        out
    };
    format!(
        "{KINDS_BEGIN}  // Generated from the kind table by `nlint dev dts --write`; do not edit.\n  \
         /** Node kinds: `SyntaxNode.kind`, visitor keys, `ofKind` and `closest`. */\n  \
         export type NodeKind ={}  /** Token kinds: `Token.kind`. */\n  export type TokenKind ={}{KINDS_END}",
        union(&nodes),
        union(&tokens),
    )
}

/// `dts` with its generated block replaced by [`kinds_block`], or `None` without the markers.
fn with_kinds(dts: &str) -> Option<String> {
    let begin = dts.find(KINDS_BEGIN)?;
    let end = dts[begin..].find(KINDS_END)? + begin + KINDS_END.len();
    Some(format!("{}{}{}", &dts[..begin], kinds_block(), &dts[end..]))
}

/// Whether `dts` holds the current kind unions, and a message saying so.
fn dts_check(dts: &str) -> (bool, String) {
    match with_kinds(dts) {
        None => (
            false,
            "nlint.d.ts: the generated kinds markers are missing\n".to_string(),
        ),
        Some(new) if new == dts => {
            let count = |what: &str| {
                let block = kinds_block();
                let start = block.find(what).unwrap_or(0);
                let end = block[start..].find(';').map_or(block.len(), |e| start + e);
                block[start..end].matches("\n    | ").count()
            };
            (
                true,
                format!(
                    "nlint.d.ts: NodeKind ({} kinds) and TokenKind ({} kinds) match the kind table\n",
                    count("NodeKind ="),
                    count("TokenKind =")
                ),
            )
        }
        Some(_) => (
            false,
            "nlint.d.ts: NodeKind / TokenKind differ from the kind table; run \
             `cargo run -- dev dts --write src/host/nlint.d.ts`\n"
                .to_string(),
        ),
    }
}

/// `nlint dev dts [--write <file>]`: checks the embedded `nlint.d.ts`, or rewrites the
/// generated block of `<file>`.
pub fn dts(args: &[String]) -> u8 {
    match args {
        [] => {
            let (ok, message) = dts_check(super::DTS);
            out!("{message}");
            u8::from(!ok)
        }
        [flag, file] if flag == "--write" => {
            let text = match fs::read_to_string(file) {
                Ok(t) => t.replace("\r\n", "\n"),
                Err(e) => {
                    eprintln!("nlint: cannot read {file}: {e}");
                    return 2;
                }
            };
            let Some(new) = with_kinds(&text) else {
                eprintln!("nlint: {file}: the generated kinds markers are missing");
                return 2;
            };
            if new == text {
                outln!("{file} is up to date");
                return 0;
            }
            if let Err(e) = fs::write(file, new) {
                eprintln!("nlint: cannot write {file}: {e}");
                return 2;
            }
            outln!("updated {file}");
            0
        }
        _ => {
            eprintln!("usage: nlint dev dts [--write <nlint.d.ts>]");
            2
        }
    }
}

fn versions_case(dir: &Path) -> Result<String, String> {
    let text = fs::read_to_string(dir.join("versions")).map_err(|e| e.to_string())?;
    let mut out = String::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match check_version(line, Path::new("node")) {
            Ok(()) => out.push_str(&format!("{line}: ok\n")),
            Err(e) => out.push_str(&format!("{line}: {e}\n")),
        }
    }
    Ok(out)
}

fn init_case(dir: &Path) -> Result<String, String> {
    let mut out = String::new();
    for round in 1..=2 {
        out.push_str(&format!("$ nlint init  (run {round})\n"));
        let mut msg = String::new();
        let r = super::init(dir, &mut msg);
        out.push_str(&msg);
        if let Err(e) = r {
            out.push_str(&format!("error: {e}\n"));
        }
    }
    let config = fs::read_to_string(dir.join(config::FILE_NAME)).unwrap_or_default();
    out.push_str(&format!("=== nlint.json\n{config}"));
    let dts =
        fs::read_to_string(dir.join(super::TOOLING_DIR).join("nlint.d.ts")).unwrap_or_default();
    let same = if dts == super::DTS {
        "same as the embedded copy"
    } else {
        "DIFFERENT from the embedded copy"
    };
    out.push_str(&format!("=== {}/nlint.d.ts: {same}\n", super::TOOLING_DIR));
    let plugins = dir.join(super::TOOLING_DIR).join("plugins").is_dir();
    out.push_str(&format!(
        "=== {}/plugins/ is a directory: {plugins}\n",
        super::TOOLING_DIR
    ));
    match config::parse(&config) {
        Ok(_) => out.push_str("nlint.json parses\n"),
        Err(e) => out.push_str(&format!("nlint.json does not parse: {e}\n")),
    }
    Ok(out)
}

/// The log shared by the dev type backends and the case runner.
pub(crate) type Log = Rc<RefCell<Vec<String>>>;

fn rel_of(dir: &Path, file: &Path) -> String {
    file.strip_prefix(dir)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}

fn show(q: &Query) -> String {
    match q {
        Query::TypeOf(s) => format!("typeOf {}..{}", s.start, s.end),
        Query::TypeDefinition(s) => format!("typeDefinition {}..{}", s.start, s.end),
        Query::Implements { span, trait_path } => {
            format!("implements {}..{} {trait_path}", span.start, span.end)
        }
        other => format!("{other:?}"),
    }
}

/// Answers from the text the engine opened (as rust-analyzer does) and logs every prefetch
/// and query. `nlint dev lsp` uses it too (`loading`, `log_sync` and `interrupt_at` are for
/// the language server goldens).
#[derive(Clone, Default)]
pub(crate) struct FakeTypes {
    pub(crate) dir: PathBuf,
    pub(crate) log: Log,
    /// The text given to `open`, per file, until `done`.
    texts: std::collections::HashMap<PathBuf, String>,
    pub(crate) exit_after: Option<usize>,
    timeouts_after: Option<usize>,
    reload_after: Option<usize>,
    /// The first N `readiness` calls answer `Loading` (a workspace that is still loading).
    pub(crate) loading: usize,
    /// Log `open` (when the text changed) and `done`.
    pub(crate) log_sync: bool,
    /// Sets the interrupt at the Nth query (from 1), once.
    pub(crate) interrupt_at: Option<(usize, crate::types::Interrupt)>,
    /// The reload of `--fake-reload-after` was reported.
    reloaded: bool,
    answered: usize,
    timed_out: usize,
}

impl FakeTypes {
    fn exited(&self) -> bool {
        self.exit_after.is_some_and(|n| self.answered >= n)
    }

    /// Takes a `--fake-exit-after N`, `--fake-timeouts-after N` or `--fake-reload-after N`
    /// option; false when `a` is none of them.
    fn option<'a>(
        &mut self,
        a: &str,
        it: &mut impl Iterator<Item = &'a &'a str>,
    ) -> Result<bool, String> {
        let slot = match a {
            "--fake-exit-after" => &mut self.exit_after,
            "--fake-timeouts-after" => &mut self.timeouts_after,
            "--fake-reload-after" => &mut self.reload_after,
            _ => return Ok(false),
        };
        let n: usize = it
            .next()
            .and_then(|v| v.parse().ok())
            .ok_or(format!("{a} needs a number"))?;
        *slot = Some(n);
        Ok(true)
    }
}

/// Appends the `types:` log, if anything was logged.
pub(crate) fn push_log(out: &mut String, log: &Log) {
    if !log.borrow().is_empty() {
        out.push_str("types:\n");
        for l in log.borrow().iter() {
            out.push_str(&format!("  {l}\n"));
        }
    }
}

impl TypeBackend for FakeTypes {
    fn readiness(&mut self) -> Readiness {
        if self.loading > 0 {
            self.loading -= 1;
            self.log
                .borrow_mut()
                .push("readiness -> Loading".to_string());
            return Readiness::Loading;
        }
        match self.exit_after {
            Some(n) if self.exited() => {
                Readiness::Unavailable(format!("the dev backend exited after {n} queries"))
            }
            // As rust-analyzer: a query that timed out makes the backend unavailable.
            _ if self.timed_out > 0 => {
                Readiness::Unavailable("the dev backend did not answer in time".to_string())
            }
            _ if !self.reloaded && self.reload_after.is_some_and(|n| self.answered >= n) => {
                self.reloaded = true;
                self.log
                    .borrow_mut()
                    .push("readiness -> Loading (reloading the workspace)".to_string());
                Readiness::Loading
            }
            _ => Readiness::Ready,
        }
    }

    fn timed_out(&self) -> usize {
        self.timed_out
    }

    fn open(&mut self, file: &Path, text: &str) {
        let old = self.texts.insert(file.to_path_buf(), text.to_string());
        if self.log_sync && old.as_deref() != Some(text) {
            self.log.borrow_mut().push(format!(
                "{}: open ({} bytes)",
                rel_of(&self.dir, file),
                text.len()
            ));
        }
    }

    fn done(&mut self, file: &Path) {
        if self.texts.remove(file).is_some() && self.log_sync {
            self.log
                .borrow_mut()
                .push(format!("{}: done", rel_of(&self.dir, file)));
        }
    }

    fn prefetch(&mut self, file: &Path, queries: &[Query]) {
        let shown: Vec<String> = queries.iter().map(show).collect();
        self.log.borrow_mut().push(format!(
            "{}: prefetch [{}]",
            rel_of(&self.dir, file),
            shown.join(", ")
        ));
    }

    fn query(&mut self, file: &Path, query: &Query) -> Answer {
        let lost = if self.exited() {
            Some("exited")
        } else if self.timeouts_after.is_some_and(|n| self.answered >= n) {
            self.timed_out += 1;
            Some("timed out")
        } else {
            self.answered += 1;
            None
        };
        if let Some((n, interrupt)) = &self.interrupt_at
            && *n == self.answered
            && lost.is_none()
        {
            interrupt.arrive();
            self.log
                .borrow_mut()
                .push(format!("(a client message arrives at query {n})"));
            self.interrupt_at = None;
        }
        if let Some(why) = lost {
            self.log.borrow_mut().push(format!(
                "{}: {} -> Unknown ({why})",
                rel_of(&self.dir, file),
                show(query)
            ));
            return Answer::Unknown;
        }
        let source = match self.texts.get(file) {
            Some(t) => t.clone(),
            None => fs::read_to_string(file).unwrap_or_default(),
        };
        let text = |s: Span| {
            source
                .get(s.start as usize..s.end as usize)
                .unwrap_or("")
                .to_string()
        };
        let answer = match query {
            Query::TypeOf(s) => Answer::Type(format!("Fake<`{}`>", text(*s))),
            // `fake::<name>`, where `<name>` is the callee's last segment (`spawn` for
            // `exec::spawn(1)`), defined at the span itself.
            Query::TypeDefinition(s) => {
                let t = text(*s);
                let callee = t.split('(').next().unwrap_or("");
                let name = callee.rsplit(['.', ':']).next().unwrap_or("").trim();
                Answer::TypeDefinition {
                    path: format!("fake::{}", if name.is_empty() { "Fake" } else { name }),
                    location: crate::types::Location {
                        file: file.to_path_buf(),
                        span: *s,
                    },
                }
            }
            Query::Implements { trait_path, .. } if trait_path.ends_with("Clone") => Answer::Holds,
            Query::Implements { trait_path, .. } if trait_path.ends_with("Invalid") => {
                Answer::Invalid
            }
            Query::Implements { .. } => Answer::NotProven,
            _ => Answer::Unknown,
        };
        let shown = match &answer {
            Answer::TypeDefinition { path, location } => format!(
                "{path} at {}:{}..{}",
                rel_of(&self.dir, &location.file),
                location.span.start,
                location.span.end
            ),
            other => format!("{other:?}"),
        };
        self.log.borrow_mut().push(format!(
            "{}: {} -> {shown}",
            rel_of(&self.dir, file),
            show(query)
        ));
        answer
    }
}

/// A backend that reports itself unavailable, like a missing rust-analyzer.
pub(crate) struct Unavailable;

impl TypeBackend for Unavailable {
    fn readiness(&mut self) -> Readiness {
        Readiness::Unavailable("the dev backend is unavailable on purpose".to_string())
    }

    fn prefetch(&mut self, file: &Path, queries: &[Query]) {
        NoTypes.prefetch(file, queries);
    }

    fn query(&mut self, file: &Path, query: &Query) -> Answer {
        NoTypes.query(file, query)
    }
}

fn lint_case(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut fix = false;
    let mut backend = "none";
    let mut prefetch = true;
    let mut timeout = None;
    let mut fake = FakeTypes::default();
    let mut max_bytes = None;
    // Plugin output stays out of the test log; crash messages still quote it.
    let opts = Options {
        forward_stderr: Some(false),
        ..Options::default()
    };
    let mut it = args.iter();
    while let Some(&a) = it.next() {
        match a {
            "--fix" => fix = true,
            "--types" => backend = it.next().copied().unwrap_or("none"),
            "--no-prefetch" => prefetch = false,
            "--timeout-ms" => {
                let ms: u64 = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("--timeout-ms needs a number")?;
                timeout = Some(Duration::from_millis(ms));
            }
            "--max-bytes" => {
                let n: usize = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or(format!("{a} needs a number"))?;
                max_bytes = Some(n);
            }
            other if fake.option(other, &mut it)? => {}
            other => return Err(format!("args: unknown option `{other}`")),
        }
    }
    let config = config::load(&dir.join(config::FILE_NAME))?;
    let registry = crate::engine::Registry::builtin();
    let mut out = String::new();
    let mut loaded = match plugins::load(&config, dir, registry, &opts) {
        Ok(l) => l,
        Err(e) => return Ok(e.lines().map(|l| format!("error: {l}\n")).collect()),
    };
    // Startup keeps the default timeout so that a slow machine does not fail `init`.
    if let (Some(p), Some(t)) = (loaded.plugins.as_mut(), timeout) {
        p.set_timeout(t);
    }
    if let (Some(p), Some(n)) = (loaded.plugins.as_mut(), max_bytes) {
        p.set_max_file_bytes(n);
    }
    out.push_str("rules:\n");
    for r in &loaded.registry.rules {
        if !matches!(r.check, Check::Plugin) {
            continue;
        }
        let m = &r.meta;
        let fixable = match m.fix {
            FixKind::None => "-",
            FixKind::Fix => "fix",
            FixKind::Suggestion => "suggestion",
            FixKind::Dangerous => "dangerous",
        };
        out.push_str(&format!(
            "  {} group={} fixable={fixable} types={} default={}\n",
            m.name,
            m.group,
            m.needs.types,
            m.default_severity.as_str()
        ));
    }

    let mut results: Vec<(String, String, Vec<Reported>)> = Vec::new();
    let config_diags = config.check_rule_names(&loaded.registry);
    if !config_diags.is_empty() {
        results.push((
            "nlint.json".to_string(),
            config.source.clone(),
            config_diags,
        ));
    }
    let mut files = Vec::new();
    collect_rs(dir, dir, &mut files).map_err(|e| e.to_string())?;
    files.sort();
    let log: Log = Rc::default();
    let mut types = match backend {
        "none" => plugins::Types::off("types are off"),
        "fake" => {
            fake.dir = dir.to_path_buf();
            fake.log = Rc::clone(&log);
            plugins::Types::lazy(move || Box::new(fake))
        }
        "unavailable" => plugins::Types::lazy(|| Box::new(Unavailable)),
        other => return Err(format!("args: unknown types backend `{other}`")),
    };
    types.prefetch = prefetch;
    let types = &mut types;
    let mut fixed_total = 0;
    let mut changed = Vec::new();
    for rel in &files {
        let full = dir.join(rel);
        let source = fs::read_to_string(&full).map_err(|e| e.to_string())?;
        let tree_file = dir.join(format!("{rel}.tree"));
        let hand = match fs::read_to_string(&tree_file) {
            Ok(spec) => Some(build_tree(&source, &spec).map_err(|e| format!("{rel}.tree: {e}"))?),
            Err(_) => None,
        };
        let settings = config.settings_for(rel);
        let reg = &loaded.registry;
        let target = FileRef {
            path: rel,
            file: &full,
            edition: Edition::LATEST,
        };
        let p = loaded.plugins.as_mut();
        let (text, diags) = if fix {
            let r = plugins::lint_and_fix(p, target, &source, reg, &settings, types);
            fixed_total += r.fixes_applied;
            if let Some(why) = &r.rejected {
                out.push_str(&format!("{rel}: {why}\n"));
            }
            if r.source != source {
                changed.push((rel.clone(), r.source.clone()));
            }
            (r.source, r.diagnostics)
        } else {
            let parse = match hand {
                Some(tree) => syntax_api::without_overlay(tree),
                None => syntax_api::parse_with(&source, Edition::LATEST, &settings.macros),
            };
            let d = plugins::lint_tree(p, target, &parse, reg, &settings, types);
            (source, d)
        };
        types.done(&full);
        if !diags.is_empty() {
            results.push((rel.clone(), text, diags));
        }
    }
    let reports: Vec<FileReport<'_>> = results
        .iter()
        .map(|(path, source, diagnostics)| FileReport {
            path,
            source,
            diagnostics,
        })
        .collect();
    out.push_str("report:\n");
    out.push_str(&output::text(&reports, Summary::of(&reports, fixed_total)));
    if let Some(p) = loaded.plugins.as_ref() {
        for f in p.failures() {
            out.push_str(&format!("error: {f}\n"));
        }
        if let Some(note) = p.note() {
            out.push_str(&format!("note: {note}\n"));
        }
    }
    if let Some(note) = types.note() {
        out.push_str(&format!("note: {note}\n"));
    }
    push_log(&mut out, &log);
    for (rel, text) in changed {
        out.push_str(&format!("=== {rel} after fix\n{text}"));
    }
    if let Some(p) = loaded.plugins.as_mut() {
        p.shutdown();
        let gone = p.exited();
        out.push_str(&format!(
            "host process: {}\n",
            if gone { "exited" } else { "STILL RUNNING" }
        ));
    }
    Ok(out)
}

fn collect_rs(base: &Path, dir: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_rs(base, &path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            let rel = path.strip_prefix(base).unwrap_or(&path);
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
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

/// Builds a tree over the lexer tokens of `source` from the indented spec described in
/// the module docs.
pub fn build_tree(source: &str, spec: &str) -> Result<Tree, String> {
    let names = kind_names();
    let tokens = syntax_api::parse(source, Edition::LATEST);
    let len = source.len() as u32;
    let tok_end = |i: usize| tokens.tok_start.get(i + 1).copied().unwrap_or(len);
    let mut tree = Tree {
        source: source.to_string(),
        tok_kind: tokens.tok_kind.clone(),
        tok_start: tokens.tok_start.clone(),
        ..Tree::default()
    };
    // Open ancestors: (depth, node id, span, cursor for the next child's text search).
    let mut stack: Vec<(usize, u32, Span, u32)> = Vec::new();
    for (lineno, line) in spec.lines().enumerate() {
        let at = |m: String| format!("line {}: {m}", lineno + 1);
        let body = line.trim_start();
        if body.is_empty() || body.starts_with('#') {
            continue;
        }
        let indent = line.len() - body.len();
        if indent % 2 != 0 {
            return Err(at("indent by two spaces".to_string()));
        }
        let depth = indent / 2;
        while let Some(&(d, id, ..)) = stack.last()
            && d >= depth
        {
            stack.pop();
            tree.node_subtree_end[id as usize] = tree.node_kind.len() as u32;
        }
        if stack.len() != depth {
            return Err(at("nested too deep".to_string()));
        }
        let (kind_name, rest) = body.split_once(' ').unwrap_or((body, ""));
        let kind = names
            .iter()
            .position(|n| n == kind_name)
            .ok_or_else(|| at(format!("unknown kind `{kind_name}`")))?;
        let rest = rest.trim();
        let span = if rest.is_empty() {
            match stack.last() {
                None => Span { start: 0, end: len },
                Some(_) => return Err(at("a child needs \"text\" or a range".to_string())),
            }
        } else if let Some((a, b)) = rest.split_once("..").filter(|_| !rest.starts_with('"')) {
            let p = |s: &str| {
                s.trim()
                    .parse::<u32>()
                    .map_err(|_| at("bad range".to_string()))
            };
            Span {
                start: p(a)?,
                end: p(b)?,
            }
        } else {
            let text = crate::json::parse(rest)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .ok_or_else(|| at("expected a JSON string or a range".to_string()))?;
            let (from, limit) = stack.last().map_or((0, len), |&(_, _, s, c)| (c, s.end));
            let hay = &source[from as usize..limit as usize];
            let i = hay
                .find(&text)
                .ok_or_else(|| at(format!("text {rest} not found")))?;
            Span {
                start: from + i as u32,
                end: from + (i + text.len()) as u32,
            }
        };
        let first = (0..tree.tok_start.len()).find(|&t| tree.tok_start[t] == span.start);
        let last = (0..tree.tok_start.len()).find(|&t| tok_end(t) == span.end);
        let (Some(first), Some(last)) = (first, last) else {
            return Err(at(format!(
                "{}..{} is not on token boundaries",
                span.start, span.end
            )));
        };
        if let Some(parent) = stack.last_mut() {
            parent.3 = span.end;
        }
        let id = tree.node_kind.len() as u32;
        tree.node_kind.push(kind as u16);
        tree.node_parent
            .push(stack.last().map_or(NO_PARENT, |&(_, p, ..)| p));
        tree.node_first_tok.push(first as u32);
        tree.node_last_tok.push(last as u32);
        tree.node_subtree_end.push(id + 1);
        stack.push((depth, id, span, span.start));
    }
    while let Some((_, id, ..)) = stack.pop() {
        tree.node_subtree_end[id as usize] = tree.node_kind.len() as u32;
    }
    if tree.node_kind.is_empty() {
        return Err("empty tree".to_string());
    }
    Ok(tree)
}
