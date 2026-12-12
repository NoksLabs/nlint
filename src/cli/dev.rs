//! Developer commands for the engine, config and CLI goldens. Each takes either one input file
//! (printing its rendering) or `--golden <dir> [--bless]`, like `nlint dev json`.
//!
//! ```text
//! nlint dev glob <file>         lines of `PATTERN PATH` (a trailing `/` on PATH marks a directory)
//! nlint dev config <file>       nlint.json text, a `---` line, then one path per line
//! nlint dev directives <file>   Rust source; `HIT(rule)` markers stand for diagnostics
//! nlint dev check --golden <dir> [--bless]
//!                               every subdirectory is a project; its `args` file holds the
//!                               command line (default `check`, `cd DIR check ...` runs from a
//!                               subdirectory); expected output in `<case>.out`
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{self, Glob};
use crate::engine::output::{self, FileReport, Summary};
use crate::engine::{self, Registry, Settings, Severity, Span, directives, syntax_api};

/// Parses `[--golden DIR] [--bless] [FILE]` and runs `render` on the file or on every golden
/// case in the directory.
fn file_command(name: &str, args: &[String], render: fn(&str) -> String) -> u8 {
    let mut golden = None;
    let mut bless = false;
    let mut file = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bless" => bless = true,
            "--golden" => match it.next() {
                Some(d) => golden = Some(PathBuf::from(d)),
                None => return usage(name),
            },
            s if !s.starts_with('-') && file.is_none() => file = Some(PathBuf::from(s)),
            _ => return usage(name),
        }
    }
    if let Some(dir) = golden {
        return crate::json::dev::run_golden(&dir, bless, |case| {
            let src = fs::read_to_string(case).map_err(|e| e.to_string())?;
            Ok(render(&src.replace("\r\n", "\n")))
        });
    }
    let Some(file) = file else {
        return usage(name);
    };
    match fs::read_to_string(&file) {
        Ok(src) => {
            print!("{}", render(&src));
            0
        }
        Err(e) => {
            eprintln!("nlint: cannot read {}: {e}", file.display());
            2
        }
    }
}

fn usage(name: &str) -> u8 {
    eprintln!("usage: nlint dev {name} <file>\n       nlint dev {name} --golden <dir> [--bless]");
    2
}

pub fn glob(args: &[String]) -> u8 {
    file_command("glob", args, render_glob)
}

pub fn config(args: &[String]) -> u8 {
    file_command("config", args, render_config)
}

pub fn directives(args: &[String]) -> u8 {
    file_command("directives", args, render_directives)
}

fn render_glob(src: &str) -> String {
    let mut out = String::new();
    for line in src.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(pattern), Some(path)) = (parts.next(), parts.next()) else {
            out.push_str(&format!("bad line: {line}\n"));
            continue;
        };
        let (path_only, is_dir) = match path.strip_suffix('/') {
            Some(p) => (p, true),
            None => (path, false),
        };
        match Glob::new(pattern) {
            Ok(g) => {
                let verdict = if g.matches(path_only, is_dir) {
                    "yes"
                } else {
                    "no "
                };
                out.push_str(&format!("{verdict} {pattern} {path}\n"));
            }
            Err(e) => out.push_str(&format!("err {pattern}: {e}\n")),
        }
    }
    out
}

fn render_config(src: &str) -> String {
    let (json, paths) = match src.split_once("\n---\n") {
        Some((j, p)) => (j, p),
        None => (src, ""),
    };
    let config = match config::parse(json) {
        Ok(c) => c,
        Err(e) => return format!("error: {e}\n"),
    };
    let mut registry = Registry::builtin();
    registry.add_patterns(&config.patterns);
    let mut out = String::new();
    out.push_str(&format!("plugins: {:?}\n", config.plugins));
    if let Some(t) = &config.types {
        out.push_str(&format!("types: {}\n", t.to_json()));
    }
    for r in &config.rules {
        let opts = r.options.as_ref().map(|o| format!(" {}", o.to_json()));
        out.push_str(&format!(
            "rule {} = {}{}\n",
            r.name,
            r.severity.as_str(),
            opts.unwrap_or_default()
        ));
    }
    for (i, o) in config.overrides.iter().enumerate() {
        let files: Vec<&str> = o.files.iter().map(|g| g.source.as_str()).collect();
        out.push_str(&format!(
            "override {i}: files {files:?}, {} rules\n",
            o.rules.len()
        ));
    }
    let ignore: Vec<&str> = config.ignore.iter().map(|g| g.source.as_str()).collect();
    out.push_str(&format!("ignore: {ignore:?}\n"));
    let diags = config.check_rule_names(&registry);
    if !diags.is_empty() {
        let report = [FileReport {
            path: "nlint.json",
            source: json,
            diagnostics: &diags,
        }];
        out.push_str(&output::text(&report, Summary::of(&report, 0)));
    }
    for path in paths.lines().map(str::trim).filter(|p| !p.is_empty()) {
        let (p, is_dir) = match path.strip_suffix('/') {
            Some(p) => (p, true),
            None => (path, false),
        };
        if config.is_ignored(p, is_dir) {
            out.push_str(&format!("{path}: ignored\n"));
            continue;
        }
        let settings = config.settings_for(p);
        let sevs: Vec<String> = registry
            .rules
            .iter()
            .filter(|r| r.meta.replaced_by.is_none())
            .map(|r| {
                let s = settings.severity(&registry, &r.meta.name);
                format!("{}={}", r.meta.name, s.as_str())
            })
            .collect();
        out.push_str(&format!("{path}: {}\n", sevs.join(" ")));
    }
    out
}

/// Prints the parsed directives, then lints with one diagnostic per `HIT(rule)` marker and
/// shows what directives keep, the built-in reports, and the source after `--fix`.
///
/// A case whose first line is `// crlf` is linted with CRLF line endings, and every `\r` of
/// the fixed source is shown as `␍`.
fn render_directives(src: &str) -> String {
    let crlf = src.starts_with("// crlf\n");
    let converted;
    let src = if crlf {
        converted = src.replace('\n', "\r\n");
        converted.as_str()
    } else {
        src
    };
    let registry = Registry::builtin();
    let settings = Settings::default();
    let tree = syntax_api::parse(src, syntax_api::Edition::LATEST);
    let comments = engine::comment_spans(&tree);
    let lines = engine::LineIndex::new(src);
    let at = |o: u32| {
        let (l, c) = lines.line_col(src, o);
        format!("{l}:{c}")
    };
    let mut out = String::from("directives:\n");
    for d in directives::parse(src, &comments) {
        let rules: Vec<String> = d
            .rules
            .iter()
            .map(|r| format!("{}@{}", r.name, at(r.span.start)))
            .collect();
        out.push_str(&format!("  {} {}", at(d.comment.start), d.kind.name()));
        if !rules.is_empty() {
            out.push_str(&format!(" [{}]", rules.join(", ")));
        }
        if let Some(r) = &d.reason {
            out.push_str(&format!(" -- {r}"));
        }
        out.push('\n');
    }
    let lint = |text: &str| {
        let parse = syntax_api::parse_full(text, syntax_api::Edition::LATEST);
        let comments = engine::comment_spans(&parse.tree);
        let diags = engine::finish(
            text,
            &comments,
            hits(text),
            &Default::default(),
            &registry,
            &settings,
        );
        (diags, parse.errors.len())
    };
    let (diags, _) = lint(src);
    out.push_str("report:\n");
    let report = [FileReport {
        path: "input.rs",
        source: src,
        diagnostics: &diags,
    }];
    out.push_str(&output::text(&report, Summary::of(&report, 0)));
    let fixed = engine::fix_loop(src, lint);
    if fixed.fixes_applied > 0 {
        let n = fixed.fixes_applied;
        out.push_str(&format!(
            "fixed ({n} fix{}):\n",
            if n == 1 { "" } else { "es" }
        ));
        if crlf {
            out.push_str(&fixed.source.replace('\r', "␍"));
        } else {
            out.push_str(&fixed.source);
        }
        let report = [FileReport {
            path: "input.rs",
            source: &fixed.source,
            diagnostics: &fixed.diagnostics,
        }];
        out.push_str("report after fix:\n");
        out.push_str(&output::text(&report, Summary::of(&report, 0)));
    }
    out
}

/// One warning per `HIT(rule)` marker, spanning the marker.
fn hits(src: &str) -> Vec<engine::Reported> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = src[from..].find("HIT(").map(|i| from + i) {
        let Some(close) = src[i..].find(')').map(|c| i + c) else {
            break;
        };
        let rule = &src[i + 4..close];
        let span = Span {
            start: i as u32,
            end: close as u32 + 1,
        };
        out.push((
            directives::builtin(rule, span, "hit".to_string()),
            Severity::Warn,
        ));
        from = close + 1;
    }
    out
}

/// `nlint dev check --golden <dir> [--bless]`: runs each project directory through
/// `nlint check` / `nlint fix` in a temporary copy and compares the output, the exit code and
/// any rewritten files with `<case>.out`.
pub fn check(args: &[String]) -> u8 {
    let mut dir = None;
    let mut bless = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bless" => bless = true,
            "--golden" => dir = it.next().map(PathBuf::from),
            _ => {
                eprintln!("usage: nlint dev check --golden <dir> [--bless]");
                return 2;
            }
        }
    }
    let Some(dir) = dir else {
        eprintln!("usage: nlint dev check --golden <dir> [--bless]");
        return 2;
    };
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
        let actual = match run_check_case(case) {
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
    if failed == 0 && !cases.is_empty() {
        0
    } else {
        1
    }
}

fn run_check_case(case: &Path) -> Result<String, String> {
    let name = case
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = std::env::temp_dir().join(format!("nlint-golden-{}-{name}", std::process::id()));
    if tmp.exists() {
        fs::remove_dir_all(&tmp).map_err(|e| e.to_string())?;
    }
    copy_dir(case, &tmp).map_err(|e| format!("copy: {e}"))?;
    let args_text = fs::read_to_string(case.join("args")).unwrap_or_else(|_| "check".to_string());
    let mut args: Vec<String> = args_text.split_whitespace().map(String::from).collect();
    // `cd DIR check ...` runs from a subdirectory of the case.
    let mut cwd = tmp.clone();
    let mut shown = String::new();
    if args.first().is_some_and(|a| a == "cd") && args.len() > 1 {
        cwd = tmp.join(&args[1]);
        shown = format!("(cd {}) ", args[1]);
        args.drain(..2);
    }
    let (cmd, rest) = args.split_first().ok_or("empty args file")?;
    let fix = match cmd.as_str() {
        "check" => false,
        "fix" => true,
        other => return Err(format!("args: unknown command `{other}`")),
    };
    let mut result = format!("$ {shown}nlint {}\n", args.join(" "));
    match super::check::parse_args(rest, fix) {
        Err(e) => result.push_str(&format!("usage error: {e}\nexit: 2\n")),
        Ok(opts) => {
            let (mut out, mut err) = (String::new(), String::new());
            let code = super::check::run(&opts, &cwd, &mut out, &mut err);
            result.push_str(&out);
            for line in err.lines() {
                result.push_str(&format!("stderr: {line}\n"));
            }
            result.push_str(&format!("exit: {code}\n"));
        }
    }
    let mut changed = Vec::new();
    diff_dirs(case, &tmp, "", &mut changed).map_err(|e| e.to_string())?;
    for (rel, text) in changed {
        result.push_str(&format!("=== {rel} after fix\n{text}"));
        if !text.ends_with('\n') {
            result.push('\n');
        }
    }
    fs::remove_dir_all(&tmp).map_err(|e| e.to_string())?;
    Ok(result)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            // Normalise line endings so goldens behave the same on Windows checkouts.
            let text = fs::read_to_string(entry.path())?;
            fs::write(target, text.replace("\r\n", "\n"))?;
        }
    }
    Ok(())
}

/// Files under `copy` whose text differs from `orig` (after line-ending normalisation).
fn diff_dirs(
    orig: &Path,
    copy: &Path,
    prefix: &str,
    out: &mut Vec<(String, String)>,
) -> std::io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(copy)?.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if entry.file_type()?.is_dir() {
            diff_dirs(&orig.join(&name), &entry.path(), &rel, out)?;
        } else {
            let new = fs::read_to_string(entry.path())?;
            let old = fs::read_to_string(orig.join(&name))
                .unwrap_or_default()
                .replace("\r\n", "\n");
            if new != old {
                out.push((rel, new));
            }
        }
    }
    Ok(())
}
