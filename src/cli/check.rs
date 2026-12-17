//! `nlint check [paths] [--fix] [--format text|json] [--config nlint.json]` and `nlint fix`.
//!
//! The config is `--config`, else the nearest `nlint.json` in the current directory or one of
//! its ancestors (the search stops at a directory that holds `.git`), else the defaults. Globs
//! in the config are relative to the config's directory.
//! Directories are walked in sorted order for `*.rs` files, skipping `ignore` globs and
//! [`config::DEFAULT_IGNORE`]; explicitly named files are linted unless ignored.
//!
//! Types: `"types": "rust-analyzer" | "none"` in nlint.json (default `"none"`), overridden by
//! `--types`. With rust-analyzer, the server is started for the workspace root (the nearest
//! directory at or above the config directory whose `Cargo.toml` has `[workspace]`, else the
//! config directory) the first time an enabled rule needs types. When types are off or not
//! usable, or rust-analyzer stops during the run, type-aware rules are skipped with one note
//! on stderr, which also counts type queries that timed out. `--types-timeout N` waits up to
//! N seconds for an answer (default 30) and 4N for the workspace to load (default 120).
//! With `--fix`, type-aware rules run in every fix pass, on the text of that pass.
//!
//! Threads: files are linted on worker threads (`NLINT_THREADS`, 1 to 256, else one per CPU)
//! and each file's report is rendered as soon as it is linted, so that its source is dropped
//! early. With plugins, each thread has its own plugin host, at most [`MAX_PLUGIN_HOSTS`], and
//! without `NLINT_THREADS` small runs use one. With `--fix`, or when a type-aware rule is
//! enabled, plugin runs stay in order on one thread. The report is collected and
//! written once at the end, in sorted file order, so the output is the same for any number of
//! threads, and a closed pipe is handled in one place.
//!
//! Exit codes: 0 when no error-level diagnostics remain, 1 when some do, 2 on usage, config or
//! I/O errors, when the plugin host crashed, hung or failed a call, and with `--require-types`
//! when type-aware rules had to be skipped or type queries timed out.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::config::{self, Config};
use crate::engine::Registry;
use crate::engine::output::{self, FileReport, Rendered, Summary};
use crate::engine::plugins;
use crate::engine::syntax_api::Editions;

pub const USAGE: &str = "\
Usage: nlint check [PATHS...] [--fix] [--format text|json] [--config FILE] [--node PATH]
                   [--types rust-analyzer|none] [--rust-analyzer PATH] [--require-types]
                   [--types-timeout SECONDS]
       nlint fix   [PATHS...] (same options)
";

/// Where type information comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypesMode {
    None,
    RustAnalyzer,
}

impl TypesMode {
    fn parse(s: &str) -> Option<TypesMode> {
        match s {
            "none" => Some(TypesMode::None),
            "rust-analyzer" => Some(TypesMode::RustAnalyzer),
            _ => None,
        }
    }
}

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
    /// `--types`: overrides `types` in nlint.json.
    pub types: Option<TypesMode>,
    /// `--rust-analyzer`: the rust-analyzer binary.
    pub rust_analyzer: Option<String>,
    /// `--require-types`: fail when type-aware rules would be skipped.
    pub require_types: bool,
    /// `--types-timeout`: seconds to wait for a type answer (4 times that for loading).
    pub types_timeout: Option<u64>,
}

pub fn parse_args(args: &[String], fix: bool) -> Result<Options, String> {
    let mut o = Options {
        paths: Vec::new(),
        fix,
        format: Format::Text,
        config: None,
        node: None,
        types: None,
        rust_analyzer: None,
        require_types: false,
        types_timeout: None,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        // `--flag=value` and `-f=value`; a lone `-` is a path.
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with('-') && f != "-" => (f, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        let mut value = |name: &str| {
            inline
                .clone()
                .or_else(|| it.next().cloned())
                .ok_or_else(|| format!("`{name}` needs a value"))
        };
        if inline.is_some() && matches!(flag, "--fix" | "--require-types" | "--") {
            return Err(format!("`{flag}` takes no value"));
        }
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
            "--types" => {
                let v = value("--types")?;
                o.types =
                    Some(TypesMode::parse(&v).ok_or_else(|| {
                        format!("unknown types backend `{v}` (rust-analyzer, none)")
                    })?);
            }
            "--rust-analyzer" => o.rust_analyzer = Some(value("--rust-analyzer")?),
            "--require-types" => o.require_types = true,
            "--types-timeout" => {
                let v = value("--types-timeout")?;
                o.types_timeout = Some(v.parse().ok().filter(|&n: &u64| n > 0).ok_or(
                    "`--types-timeout` needs a number of seconds (1 or more)".to_string(),
                )?);
            }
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
    let mut code = code;
    // A reader that stops early (`nlint check | head`) ends the output quietly; the exit code
    // stays the lint result.
    if let Err(e) = write_all(&mut std::io::stdout().lock(), &out)
        && e.kind() != std::io::ErrorKind::BrokenPipe
    {
        err.push_str(&format!("nlint: cannot write the report: {e}\n"));
        code = 2;
    }
    let _ = write_all(&mut std::io::stderr().lock(), &err);
    code
}

fn write_all(w: &mut impl std::io::Write, text: &str) -> std::io::Result<()> {
    w.write_all(text.as_bytes())?;
    w.flush()
}

/// Runs a check in `cwd`, writing the report to `out` and errors to `err`.
pub fn run(opts: &Options, cwd: &Path, out: &mut String, err: &mut String) -> u8 {
    run_with(opts, cwd, out, err, None)
}

/// [`run`] with the type session `types` instead of the one the options and config pick (the
/// golden tests pass a fake backend).
pub fn run_with(
    opts: &Options,
    cwd: &Path,
    out: &mut String,
    err: &mut String,
    types: Option<plugins::Types>,
) -> u8 {
    let threads = match thread_count() {
        Ok(n) => n,
        Err(e) => {
            err.push_str(&format!("nlint: {e}\n"));
            return 2;
        }
    };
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
    let mut types = types.unwrap_or_else(|| types_session(opts, &config, &base, cwd));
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
                if full.extension().is_none_or(|e| e != "rs") {
                    err.push_str(&format!("nlint: note: {p}: not a .rs file, skipped\n"));
                } else if !config.is_ignored(&rel, false) {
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
    // The same file named twice (`src/a.rs`, `./src/../src/a.rs`) is linted once, under its
    // shortest spelling.
    let mut by_file: std::collections::HashMap<PathBuf, usize> = std::collections::HashMap::new();
    let mut keep = vec![true; files.len()];
    for i in 0..files.len() {
        let key = fs::canonicalize(&files[i]).unwrap_or_else(|_| files[i].clone());
        match by_file.get(&key).copied() {
            None => {
                by_file.insert(key, i);
            }
            Some(j) => {
                let shorter = files[i].as_os_str().len() < files[j].as_os_str().len();
                let (drop, kept) = if shorter { (j, i) } else { (i, j) };
                keep[drop] = false;
                by_file.insert(key, kept);
            }
        }
    }
    let mut keep = keep.into_iter();
    files.retain(|_| keep.next().unwrap_or(true));

    let shared = Shared {
        opts,
        cwd,
        base: &base,
        config: &config,
        registry: &registry,
    };
    let mut outcomes = Vec::with_capacity(files.len() + 1);
    if let Some(path) = &config.path {
        let diags = config.check_rule_names(&registry);
        if !diags.is_empty() {
            let report = FileReport {
                path: &display(path, cwd),
                source: &config.source,
                diagnostics: &diags,
            };
            outcomes.push(FileOutcome {
                rendered: render(opts.format, &report),
                ..FileOutcome::default()
            });
        }
    }
    let workers = match plugin_host {
        Some(_) => plugin_host_count(&files, &shared, threads),
        None => threads.count.min(files.len()).max(1),
    };
    outcomes.extend(lint_all(
        &files,
        &shared,
        workers,
        plugin_host.as_mut(),
        &mut types,
    ));

    let mut summary = Summary::default();
    let mut bodies = Vec::with_capacity(outcomes.len());
    for o in &mut outcomes {
        if let Some(p) = plugin_host.as_mut() {
            p.absorb(std::mem::take(&mut o.plugins));
        }
    }
    for o in &outcomes {
        err.push_str(&o.err);
        io_error |= o.io_error;
        summary.fixed += o.fixed;
        summary.errors += o.rendered.errors;
        summary.warnings += o.rendered.warnings;
        summary.fixable += o.rendered.fixable;
        bodies.push(o.rendered.body.as_str());
    }
    match opts.format {
        Format::Text => {
            out.extend(bodies);
            out.push_str(&output::text_summary(summary));
        }
        Format::Json => out.push_str(&output::json_document(bodies.into_iter(), summary)),
    }
    let has_errors = summary.errors > 0;
    // A host crash or failure is not a lint finding: no directive or severity hides it.
    let host_failed = match &plugin_host {
        Some(p) => {
            for f in p.failures() {
                err.push_str(&format!("nlint: error: {f}\n"));
            }
            if let Some(note) = p.note() {
                err.push_str(&format!("nlint: note: {note}\n"));
            }
            !p.failures().is_empty()
        }
        None => false,
    };
    if let Some(note) = types.note() {
        err.push_str(&format!("nlint: note: {note}\n"));
    }
    let types_missing = opts.require_types && types.incomplete();
    if types_missing {
        err.push_str("nlint: error: --require-types: type-aware rules could not run\n");
    }
    if io_error || types_missing || host_failed {
        2
    } else if has_errors {
        1
    } else {
        0
    }
}

/// One file's result. The source is gone by then: only the rendered report is kept.
#[derive(Debug, Default)]
struct FileOutcome {
    rendered: Rendered,
    /// Messages for stderr, each ending in a newline.
    err: String,
    io_error: bool,
    /// Fixes applied and written.
    fixed: usize,
    /// Plugin host failures and skipped files.
    plugins: plugins::Report,
}

/// What every file of a run needs. All of it is read only, so worker threads share it.
struct Shared<'a> {
    opts: &'a Options,
    cwd: &'a Path,
    base: &'a Path,
    config: &'a Config,
    registry: &'a Registry,
}

fn render(format: Format, report: &FileReport<'_>) -> Rendered {
    match format {
        Format::Text => output::render_text(report),
        Format::Json => output::render_json(report),
    }
}

/// Reads, lints and renders one file; with `--fix`, also fixes it and writes it back.
fn lint_one(
    file: &Path,
    shared: &Shared<'_>,
    editions: &mut Editions,
    plugin_host: Option<&mut plugins::Plugins>,
    types: &mut plugins::Types,
) -> FileOutcome {
    let mut o = FileOutcome::default();
    let shown = display(file, shared.cwd);
    let source = match fs::read_to_string(file) {
        Ok(s) => s,
        Err(e) => {
            o.err = format!("nlint: {shown}: {}\n", io_message(&e));
            o.io_error = true;
            return o;
        }
    };
    let rel = relative(file, shared.base);
    let settings = shared.config.settings_for(&rel);
    let target = plugins::FileRef {
        path: &rel,
        file,
        edition: editions.for_file(file),
    };
    let registry = shared.registry;
    let (text, diagnostics) = if shared.opts.fix {
        let r = plugins::lint_and_fix(plugin_host, target, &source, registry, &settings, types);
        if let Some(why) = &r.rejected {
            o.err.push_str(&format!("nlint: {shown}: {why}\n"));
        }
        let changed = r.source != source;
        let written = if changed {
            fs::write(file, &r.source)
        } else {
            Ok(())
        };
        // The type backend had the text of the last pass; from here on it reads the disk.
        types.done(file);
        if let Err(e) = written {
            o.err
                .push_str(&format!("nlint: cannot write {shown}: {e}\n"));
            o.io_error = true;
            return o;
        }
        if changed {
            o.fixed = r.fixes_applied;
        }
        (r.source, r.diagnostics)
    } else {
        let diagnostics = plugins::lint(plugin_host, target, &source, registry, &settings, types);
        types.done(file);
        (source, diagnostics)
    };
    if !diagnostics.is_empty() {
        let report = FileReport {
            path: &shown,
            source: &text,
            diagnostics: &diagnostics,
        };
        o.rendered = render(shared.opts.format, &report);
    }
    o
}

/// The most plugin hosts of one run. Each is a Node process, so more of them cost memory and
/// startup time.
const MAX_PLUGIN_HOSTS: usize = 8;

/// Unless `NLINT_THREADS` is set, one more plugin host is started for each this many bytes of
/// source. Below that, starting the host takes longer than it saves.
const BYTES_PER_PLUGIN_HOST: u64 = 2 * 1024 * 1024;

/// The number of worker threads to use.
#[derive(Clone, Copy, Debug)]
struct Threads {
    count: usize,
    /// Set with `NLINT_THREADS`.
    chosen: bool,
}

/// `NLINT_THREADS` (1 to 256), else the available parallelism, else 1.
fn thread_count() -> Result<Threads, String> {
    match std::env::var_os("NLINT_THREADS") {
        Some(v) => v
            .to_str()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|n| (1..=256).contains(n))
            .map(|count| Threads {
                count,
                chosen: true,
            })
            .ok_or_else(|| {
                format!(
                    "NLINT_THREADS: expected a number from 1 to 256, got `{}`",
                    v.to_string_lossy()
                )
            }),
        None => Ok(Threads {
            count: std::thread::available_parallelism().map_or(1, |n| n.get()),
            chosen: false,
        }),
    }
}

/// How many plugin hosts, each on its own thread, lint `files`.
///
/// One with `--fix`, because files after a host crash must not be fixed by plugin rules and a
/// written file cannot be taken back, and one when a type-aware rule is enabled for some file,
/// because the type backend is a single session.
fn plugin_host_count(files: &[PathBuf], shared: &Shared<'_>, threads: Threads) -> usize {
    let max = threads.count.min(files.len()).min(MAX_PLUGIN_HOSTS);
    if max <= 1 || shared.opts.fix {
        return 1;
    }
    let wanted = if threads.chosen {
        max
    } else {
        let bytes: u64 = files
            .iter()
            .filter_map(|f| fs::metadata(f).ok())
            .map(|m| m.len())
            .sum();
        max.min(usize::try_from(bytes / BYTES_PER_PLUGIN_HOST).map_or(max, |n| n + 1))
    };
    let types_needed = || {
        shared.registry.rules.iter().any(|r| r.meta.needs.types)
            && files.iter().any(|f| {
                let settings = shared.config.settings_for(&relative(f, shared.base));
                plugins::needs_types(shared.registry, &settings)
            })
    };
    if wanted > 1 && types_needed() {
        1
    } else {
        wanted
    }
}

/// Lints `files` on up to `threads` threads, the calling one included. Each thread takes the
/// next file index until none is left; the outcomes come back in file order, so the output
/// does not depend on the thread count. A thread that cannot be started only means fewer
/// workers; a panic in a worker is passed on to the caller.
///
/// With plugins, the calling thread uses `plugin_host` and every other thread starts its own
/// host; one that does not start only means fewer workers too. When a host crashes, plugin
/// rules are skipped for all files after the one it crashed on, as with a single host: results
/// that other hosts already have for those files are dropped and the files are linted again
/// without plugin rules. `types` is used by the calling thread only, so `threads` must be 1
/// when type-aware rules are enabled.
fn lint_all(
    files: &[PathBuf],
    shared: &Shared<'_>,
    threads: usize,
    mut plugin_host: Option<&mut plugins::Plugins>,
    types: &mut plugins::Types,
) -> Vec<FileOutcome> {
    let next = AtomicUsize::new(0);
    // The first file a plugin host crashed on.
    let crashed_at = AtomicUsize::new(usize::MAX);
    let spawner = plugin_host.as_ref().map(|p| p.spawner());
    let work = |mut host: Option<&mut plugins::Plugins>, types: &mut plugins::Types| {
        let mut editions = Editions::default();
        let mut done = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(file) = files.get(i) else {
                break;
            };
            if i > crashed_at.load(Ordering::Relaxed) {
                break;
            }
            let mut o = lint_one(file, shared, &mut editions, host.as_deref_mut(), types);
            let mut crashed = false;
            if let Some(p) = host.as_deref_mut() {
                o.plugins = p.take_report();
                crashed = p.crashed();
            }
            done.push((i, o));
            if crashed {
                crashed_at.fetch_min(i, Ordering::Relaxed);
                break;
            }
        }
        done
    };
    let worker = || {
        let mut types = plugins::Types::off("no type-aware rules");
        match &spawner {
            None => work(None, &mut types),
            Some(s) => match s.start() {
                Ok(mut p) => work(Some(&mut p), &mut types),
                Err(_) => Vec::new(),
            },
        }
    };
    let mut slots: Vec<Option<FileOutcome>> =
        std::iter::repeat_with(|| None).take(files.len()).collect();
    std::thread::scope(|s| {
        let handles: Vec<_> = (1..threads)
            .filter_map(|n| {
                std::thread::Builder::new()
                    .name(format!("nlint-worker-{n}"))
                    .stack_size(super::STACK_SIZE)
                    .spawn_scoped(s, worker)
                    .ok()
            })
            .collect();
        for (i, o) in work(plugin_host.as_deref_mut(), types) {
            slots[i] = Some(o);
        }
        for h in handles {
            match h.join() {
                Ok(done) => {
                    for (i, o) in done {
                        slots[i] = Some(o);
                    }
                }
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
    });
    let crashed_at = crashed_at.into_inner();
    if let Some(p) = plugin_host
        && crashed_at < files.len()
    {
        p.set_crashed();
        let mut editions = Editions::default();
        for (i, file) in files.iter().enumerate().skip(crashed_at + 1) {
            slots[i] = Some(lint_one(file, shared, &mut editions, Some(&mut *p), types));
        }
    }
    slots.into_iter().map(Option::unwrap_or_default).collect()
}

/// The type session for this run: `--types`, else `types` in the config (already checked by
/// `config::parse`), else none.
fn types_session(opts: &Options, config: &Config, base: &Path, cwd: &Path) -> plugins::Types {
    let from_config = config
        .types
        .as_ref()
        .and_then(|v| v.as_str())
        .and_then(TypesMode::parse);
    let mode = opts.types.or(from_config).unwrap_or(TypesMode::None);
    if mode == TypesMode::None {
        return plugins::Types::off(
            "types are off (set \"types\": \"rust-analyzer\" in nlint.json or pass \
             --types rust-analyzer)",
        );
    }
    let root = workspace_root(base);
    let mut ra = crate::types::Options {
        binary: opts.rust_analyzer.as_ref().map(|p| cwd.join(p)),
        ..crate::types::Options::default()
    };
    if let Some(secs) = opts.types_timeout {
        // The defaults (30 s per answer, 120 s to load) have the same ratio.
        ra.request_timeout = std::time::Duration::from_secs(secs);
        ra.ready_timeout = std::time::Duration::from_secs(secs.saturating_mul(4));
    }
    plugins::Types::lazy(move || Box::new(crate::types::RustAnalyzer::start(&root, &ra)))
}

/// The nearest directory at or above `base` whose `Cargo.toml` declares `[workspace]`, else
/// `base`.
pub(crate) fn workspace_root(base: &Path) -> PathBuf {
    let base = std::path::absolute(base).unwrap_or_else(|_| base.to_path_buf());
    for dir in base.ancestors() {
        let Ok(text) = fs::read_to_string(dir.join("Cargo.toml")) else {
            continue;
        };
        // `[workspace]`, allowing spaces inside the brackets and a trailing comment.
        let is_workspace = |l: &str| {
            let l = l.split('#').next().unwrap_or("").trim();
            l.strip_prefix('[')
                .and_then(|l| l.strip_suffix(']'))
                .is_some_and(|name| name.trim() == "workspace")
        };
        if text.lines().any(is_workspace) {
            return dir.to_path_buf();
        }
    }
    base
}

/// The config and the directory its globs are relative to.
fn find_config(opts: &Options, cwd: &Path) -> Result<(Config, PathBuf), String> {
    let path = match &opts.config {
        Some(p) => cwd.join(p),
        None => match discover_config(cwd) {
            Some(p) => p,
            None => return Ok((Config::default(), cwd.to_path_buf())),
        },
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

/// The nearest `nlint.json` at or above `cwd`. A directory with `.git` is the last one
/// searched, so a config outside the repository is never picked up.
pub(crate) fn discover_config(cwd: &Path) -> Option<PathBuf> {
    for dir in cwd.ancestors() {
        let p = dir.join(config::FILE_NAME);
        if p.is_file() {
            return Some(p);
        }
        if dir.join(".git").exists() {
            break;
        }
    }
    None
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
pub(crate) fn relative(path: &Path, base: &Path) -> String {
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
