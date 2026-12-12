//! `nlint check [paths] [--fix] [--format text|json] [--config nlint.json]` and `nlint fix`.
//!
//! The config is `--config`, else `nlint.json` in the current directory, else the defaults.
//! Directories are walked in sorted order for `*.rs` files, skipping `ignore` globs and
//! [`config::DEFAULT_IGNORE`]; explicitly named files are linted unless ignored.
//!
//! Exit codes: 0 when no error-level diagnostics remain, 1 when some do, 2 on usage, config or
//! I/O errors.

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::config::{self, Config};
use crate::engine::output::{self, FileReport, Summary};
use crate::engine::plugins;
use crate::engine::syntax_api::Editions;
use crate::engine::{Registry, Reported, Severity};

pub const USAGE: &str = "\
Usage: nlint check [PATHS...] [--fix] [--format text|json] [--config FILE] [--node PATH]
       nlint fix   [PATHS...] [--format text|json] [--config FILE] [--node PATH]
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub paths: Vec<String>,
    pub fix: bool,
    pub format: Format,
    pub config: Option<String>,
    /// `--node`: the Node.js used for plugins.
    pub node: Option<String>,
}

pub fn parse_args(args: &[String], fix: bool) -> Result<Options, String> {
    let mut o = Options {
        paths: Vec::new(),
        fix,
        format: Format::Text,
        config: None,
        node: None,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        let mut value = |name: &str| {
            inline
                .clone()
                .or_else(|| it.next().cloned())
                .ok_or_else(|| format!("`{name}` needs a value"))
        };
        match flag {
            "--fix" => o.fix = true,
            "--format" | "-f" => {
                o.format = match value("--format")?.as_str() {
                    "text" => Format::Text,
                    "json" => Format::Json,
                    other => return Err(format!("unknown format `{other}` (text, json)")),
                }
            }
            "--config" | "-c" => o.config = Some(value("--config")?),
            "--node" => o.node = Some(value("--node")?),
            "--" => o.paths.extend(it.by_ref().cloned()),
            f if f.starts_with('-') && f != "-" => return Err(format!("unknown option `{a}`")),
            _ => o.paths.push(a.clone()),
        }
    }
    if o.paths.is_empty() {
        o.paths.push(".".to_string());
    }
    Ok(o)
}

/// `nlint check` / `nlint fix` from the process: current directory, stdout and stderr.
pub fn main(args: &[String], fix: bool) -> u8 {
    let opts = match parse_args(args, fix) {
        Ok(o) => o,
        Err(e) => {
            eprint!("nlint: {e}\n\n{USAGE}");
            return 2;
        }
    };
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("nlint: cannot read the current directory: {e}");
            return 2;
        }
    };
    let mut out = String::new();
    let mut err = String::new();
    let code = run(&opts, &cwd, &mut out, &mut err);
    print!("{out}");
    eprint!("{err}");
    code
}

/// Runs a check in `cwd`, writing the report to `out` and errors to `err`.
pub fn run(opts: &Options, cwd: &Path, out: &mut String, err: &mut String) -> u8 {
    let (config, base) = match find_config(opts, cwd) {
        Ok(c) => c,
        Err(e) => {
            err.push_str(&format!("nlint: {e}\n"));
            return 2;
        }
    };
    let host = crate::host::Options {
        node: opts.node.as_ref().map(|n| cwd.join(n)),
        ..crate::host::Options::default()
    };
    // A plugin that cannot be loaded is a setup error, like a bad config: nothing is linted.
    // Pattern rules are registered before the plugins, so plugin rule names are checked
    // against them too.
    let mut builtin = Registry::builtin();
    builtin.add_patterns(&config.patterns);
    let loaded = match plugins::load(&config, &base, builtin, &host) {
        Ok(l) => l,
        Err(e) => {
            for line in e.lines() {
                err.push_str(&format!("nlint: {line}\n"));
            }
            return 2;
        }
    };
    let (registry, mut plugin_host) = (loaded.registry, loaded.plugins);
    let mut types = crate::types::NoTypes;
    let mut io_error = false;

    let mut files = Vec::new();
    for p in &opts.paths {
        let full = cwd.join(p);
        let rel = relative(&full, &base);
        match fs::metadata(&full) {
            Ok(m) if m.is_dir() => {
                if rel.is_empty() || !config.is_ignored(&rel, true) {
                    walk(&full, &base, &config, &mut files, err, &mut io_error);
                }
            }
            Ok(_) => {
                if !config.is_ignored(&rel, false) {
                    files.push(full);
                }
            }
            Err(e) => {
                err.push_str(&format!("nlint: {p}: {}\n", io_message(&e)));
                io_error = true;
            }
        }
    }
    files.sort();
    files.dedup();

    // (displayed path, final source, diagnostics)
    let mut results: Vec<(String, String, Vec<Reported>)> = Vec::new();
    if let Some(path) = &config.path {
        let diags = config.check_rule_names(&registry);
        if !diags.is_empty() {
            results.push((display(path, cwd), config.source.clone(), diags));
        }
    }
    let mut fixed = 0;
    let mut editions = Editions::default();
    for file in &files {
        let shown = display(file, cwd);
        let source = match fs::read_to_string(file) {
            Ok(s) => s,
            Err(e) => {
                err.push_str(&format!("nlint: {shown}: {}\n", io_message(&e)));
                io_error = true;
                continue;
            }
        };
        let rel = relative(file, &base);
        let settings = config.settings_for(&rel);
        let target = plugins::FileRef {
            path: &rel,
            file,
            edition: editions.for_file(file),
        };
        let p = plugin_host.as_mut();
        if opts.fix {
            let r = plugins::lint_and_fix(p, target, &source, &registry, &settings, &mut types);
            if r.source != source {
                if let Err(e) = fs::write(file, &r.source) {
                    err.push_str(&format!("nlint: cannot write {shown}: {e}\n"));
                    io_error = true;
                    continue;
                }
                fixed += r.fixes_applied;
            }
            results.push((shown, r.source, r.diagnostics));
        } else {
            let diags = plugins::lint(p, target, &source, &registry, &settings, &mut types);
            results.push((shown, source, diags));
        }
    }

    let reports: Vec<FileReport<'_>> = results
        .iter()
        .filter(|(_, _, d)| !d.is_empty())
        .map(|(path, source, diagnostics)| FileReport {
            path,
            source,
            diagnostics,
        })
        .collect();
    let summary = Summary::of(&reports, fixed);
    out.push_str(&match opts.format {
        Format::Text => output::text(&reports, summary),
        Format::Json => output::json(&reports, summary),
    });
    let has_errors = reports
        .iter()
        .flat_map(|r| r.diagnostics)
        .any(|(_, s)| *s == Severity::Error);
    if io_error {
        2
    } else if has_errors {
        1
    } else {
        0
    }
}

/// The config and the directory its globs are relative to.
fn find_config(opts: &Options, cwd: &Path) -> Result<(Config, PathBuf), String> {
    let path = match &opts.config {
        Some(p) => cwd.join(p),
        None => {
            let p = cwd.join(config::FILE_NAME);
            if !p.is_file() {
                return Ok((Config::default(), cwd.to_path_buf()));
            }
            p
        }
    };
    let config = config::load(&path).map_err(|e| {
        // Show the path as the user would type it.
        let shown = display(&path, cwd);
        match e.split_once(": ") {
            Some((_, rest)) => format!("{shown}: {rest}"),
            None => e,
        }
    })?;
    let base = path.parent().map_or(cwd.to_path_buf(), Path::to_path_buf);
    Ok((config, base))
}

fn walk(
    dir: &Path,
    base: &Path,
    config: &Config,
    files: &mut Vec<PathBuf>,
    err: &mut String,
    io_error: &mut bool,
) {
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            err.push_str(&format!("nlint: {}: {e}\n", dir.display()));
            *io_error = true;
            return;
        }
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        // Symlinked directories are not followed, so the walk cannot loop.
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let rel = relative(&path, base);
        if meta.is_dir() {
            if !config.is_ignored(&rel, true) {
                walk(&path, base, config, files, err, io_error);
            }
        } else if path.extension().is_some_and(|e| e == "rs")
            && path.is_file()
            && !config.is_ignored(&rel, false)
        {
            files.push(path);
        }
    }
}

/// `path` relative to `base` with `/` separators, or the whole path when it is not below
/// `base`. Lexical only: `.` components are dropped and `..` is kept.
fn relative(path: &Path, base: &Path) -> String {
    let norm = |p: &Path| -> Vec<String> {
        p.components()
            .filter(|c| *c != Component::CurDir)
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect()
    };
    let (p, b) = (norm(path), norm(base));
    if p.starts_with(&b) {
        p[b.len()..].join("/")
    } else {
        path.to_string_lossy().replace('\\', "/")
    }
}

fn display(path: &Path, cwd: &Path) -> String {
    let rel = relative(path, cwd);
    if rel.is_empty() { ".".to_string() } else { rel }
}

/// I/O errors with a platform-independent text for the common kinds.
fn io_message(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "no such file or directory".to_string(),
        std::io::ErrorKind::PermissionDenied => "permission denied".to_string(),
        std::io::ErrorKind::InvalidData => "not valid UTF-8".to_string(),
        _ => e.to_string(),
    }
}
