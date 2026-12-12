//! `nlint dev plugins --golden <dir> [--bless]`: plugin host goldens.
//!
//! Every subdirectory of `<dir>` is a case, run in a temporary copy; the expected output is
//! `<case>.out`. The case's `args` file picks what runs (default `lint`):
//!
//! ```text
//! lint [--fix] [--types none|fake|unavailable] [--no-prefetch] [--timeout-ms N]   (the timeout applies after startup)
//!      [--fake-exit-after N] [--fake-timeouts-after N] [--max-bytes N]
//!     Loads nlint.json and its plugins, prints the plugin rules, lints every `*.rs` file
//!     (sorted) and prints the report, host failures, notes, the type queries the host made,
//!     and whether the host process is gone afterwards. With `--fix`, also prints rewritten
//!     files. `--max-bytes` changes the plugin file size limit.
//! check|fix [ARGS...]
//!     Runs `nlint check` / `nlint fix` (the real command, plugin stderr not forwarded unless
//!     the case sets it) and prints its output, stderr lines, exit code and rewritten files.
//! init
//!     Runs `nlint init` twice and prints the messages and the files it wrote.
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
//! `--types fake` answers `typeOf` with ``Fake<`text`>`` (read from the file on disk) and
//! `implements` with `holds` for traits ending in `Clone`, `Invalid` for traits ending in
//! `Invalid` and `notProven` otherwise, logging every prefetch and query. With
//! `--fake-exit-after N` it behaves like a server that exits after answering N queries (later
//! queries are unknown and it reports itself unavailable); with `--fake-timeouts-after N`,
//! queries after the first N time out. `--types unavailable` is a backend that reports itself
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
                println!("FAIL {}: {e}", case.display());
                failed += 1;
                continue;
            }
        };
        if bless {
            if let Err(e) = fs::write(&expected_path, &actual) {
                println!("FAIL {}: cannot write: {e}", expected_path.display());
                failed += 1;
            }
            continue;
        }
        let expected = fs::read_to_string(&expected_path)
            .map(|s| s.replace("\r\n", "\n"))
            .unwrap_or_default();
        if expected != actual {
            failed += 1;
            println!(
                "FAIL {}\n--- expected\n{expected}--- actual\n{actual}---",
                case.display()
            );
        }
    }
    let verb = if bless { "blessed" } else { "passed" };
    println!(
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
        Some((&"versions", _)) => versions_case(&tmp),
        _ => Err(format!("args: unknown command `{}`", args_text.trim())),
    };
    let _ = fs::remove_dir_all(&tmp);
    result
}

fn check_case(case: &Path, dir: &Path, cmd: &str, rest: &[&str]) -> Result<String, String> {
    let args: Vec<String> = rest.iter().map(|s| s.to_string()).collect();
    let mut result = format!(
        "$ nlint {}\n",
        [cmd.to_string(), args.join(" ")].join(" ").trim_end()
    );
    match crate::cli::check::parse_args(&args, cmd == "fix") {
        Err(e) => result.push_str(&format!("usage error: {e}\nexit: 2\n")),
        Ok(opts) => {
            let (mut out, mut err) = (String::new(), String::new());
            let code = crate::cli::check::run(&opts, dir, &mut out, &mut err);
            result.push_str(&out);
            for line in err.lines() {
                result.push_str(&format!("stderr: {}\n", stable(line, dir)));
            }
            result.push_str(&format!("exit: {code}\n"));
        }
    }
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
type Log = Rc<RefCell<Vec<String>>>;

fn rel_of(dir: &Path, file: &Path) -> String {
    file.strip_prefix(dir)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}

fn show(q: &Query) -> String {
    match q {
        Query::TypeOf(s) => format!("typeOf {}..{}", s.start, s.end),
        Query::Implements { span, trait_path } => {
            format!("implements {}..{} {trait_path}", span.start, span.end)
        }
        other => format!("{other:?}"),
    }
}

/// Answers from the file's text on disk (as rust-analyzer would read it) and logs every
/// prefetch and query.
#[derive(Default)]
struct FakeTypes {
    dir: PathBuf,
    log: Log,
    exit_after: Option<usize>,
    timeouts_after: Option<usize>,
    answered: usize,
    timed_out: usize,
}

impl FakeTypes {
    fn exited(&self) -> bool {
        self.exit_after.is_some_and(|n| self.answered >= n)
    }
}

impl TypeBackend for FakeTypes {
    fn readiness(&mut self) -> Readiness {
        match self.exit_after {
            Some(n) if self.exited() => {
                Readiness::Unavailable(format!("the dev backend exited after {n} queries"))
            }
            _ => Readiness::Ready,
        }
    }

    fn timed_out(&self) -> usize {
        self.timed_out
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
        if let Some(why) = lost {
            self.log.borrow_mut().push(format!(
                "{}: {} -> Unknown ({why})",
                rel_of(&self.dir, file),
                show(query)
            ));
            return Answer::Unknown;
        }
        let source = fs::read_to_string(file).unwrap_or_default();
        let text = |s: Span| {
            source
                .get(s.start as usize..s.end as usize)
                .unwrap_or("")
                .to_string()
        };
        let answer = match query {
            Query::TypeOf(s) => Answer::Type(format!("Fake<`{}`>", text(*s))),
            Query::Implements { trait_path, .. } if trait_path.ends_with("Clone") => Answer::Holds,
            Query::Implements { trait_path, .. } if trait_path.ends_with("Invalid") => {
                Answer::Invalid
            }
            Query::Implements { .. } => Answer::NotProven,
            _ => Answer::Unknown,
        };
        self.log.borrow_mut().push(format!(
            "{}: {} -> {answer:?}",
            rel_of(&self.dir, file),
            show(query)
        ));
        answer
    }
}

/// A backend that reports itself unavailable, like a missing rust-analyzer.
struct Unavailable;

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
            "--fake-exit-after" | "--fake-timeouts-after" | "--max-bytes" => {
                let n: usize = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or(format!("{a} needs a number"))?;
                match a {
                    "--fake-exit-after" => fake.exit_after = Some(n),
                    "--fake-timeouts-after" => fake.timeouts_after = Some(n),
                    _ => max_bytes = Some(n),
                }
            }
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
            if r.source != source {
                changed.push((rel.clone(), r.source.clone()));
            }
            (r.source, r.diagnostics)
        } else {
            let parse = match hand {
                Some(tree) => syntax_api::without_overlay(tree),
                None => syntax_api::parse_full(&source, Edition::LATEST),
            };
            let d = plugins::lint_tree(p, target, &parse, reg, &settings, types);
            (source, d)
        };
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
    if !log.borrow().is_empty() {
        out.push_str("types:\n");
        for l in log.borrow().iter() {
            out.push_str(&format!("  {l}\n"));
        }
    }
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
