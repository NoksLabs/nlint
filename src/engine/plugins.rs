//! The bridge between the plugin host ([`crate::host`]) and the engine.
//!
//! [`load`] starts the host when the config lists plugins, registers each plugin rule in the
//! [`Registry`] as [`Check::Plugin`] and sends the rule options. [`lint`] runs the built-in
//! rules and the enabled plugin rules over one file; the host's `types/*` requests are answered
//! by the caller's [`TypeBackend`].
//!
//! Plugin rules are off until `nlint.json` enables them (as in oxlint). A plugin that cannot
//! be loaded is a setup error: [`load`] fails and nothing is linted. A rule that throws or
//! reports an invalid span is a diagnostic of the built-in rule [`PLUGIN_ERROR`] on the file
//! (at the node being visited, when known). A host that crashes, hangs or fails a call is not
//! a lint finding: it is kept in [`Plugins::failures`], which the caller reports on stderr with
//! exit 2, so no directive or severity can hide it. After a crash or hang, plugin rules are
//! skipped for the rest of the run.
//!
//! Files larger than [`MAX_FILE_BYTES`] are not sent to the host; [`Plugins::note`] lists them.
//!
//! `ctx.matches(node, pattern)` asks `pattern/matches {pattern}` once per pattern and file:
//! [`Matches`] runs the pattern engine over the main tree and the overlay, as for the
//! `patterns` of `nlint.json`, and translates the matched nodes into ids of the tree the host
//! walks (the merged tree) with the [`MergeMap`] that built it.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::rules::{Check, Rule};
use super::syntax_api::{self, Edition, MergeMap, NodeIndex, Parse, Tree};
use super::{
    Diagnostic, Edit, Fix, FixKind, Fixed, Needs, Registry, Reported, RuleMeta, Settings, Severity,
    Span, directives,
};
use crate::config::Config;
use crate::host::{self, Host};
use crate::json::Value;
use crate::pattern::{Doc, El, Origin, Pattern, PatternError, RuleObj};
use crate::syntax::{MacroPaths, SyntaxKind};
use crate::types::{Answer, Query, Readiness, TypeBackend};

/// Reports plugin rule exceptions and host crashes.
pub const PLUGIN_ERROR: &str = "plugin-error";

/// Severity of plugin rules that `nlint.json` does not mention.
pub const DEFAULT_SEVERITY: Severity = Severity::Off;

/// Files larger than this are not linted by plugin rules (the host holds the source and the
/// node table of a file in memory at once).
pub const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;

/// PascalCase kind names by kind value (`MethodCallExpr`), sent to the host so that visitor
/// keys can be resolved. Built from the parser's kind table (rust-analyzer's names).
pub fn kind_names() -> Vec<String> {
    (0..SyntaxKind::COUNT)
        .map(|i| {
            u16::try_from(i)
                .ok()
                .and_then(SyntaxKind::from_raw)
                .map_or_else(String::new, |k| pascal_case(k.name()))
        })
        .collect()
}

/// `METHOD_CALL_EXPR` -> `MethodCallExpr`.
pub fn pascal_case(screaming: &str) -> String {
    let mut out = String::with_capacity(screaming.len());
    for word in screaming.split('_').filter(|w| !w.is_empty()) {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars.map(|c| c.to_ascii_lowercase()));
        }
    }
    out
}

/// A running host and what the engine knows about its rules.
pub struct Plugins {
    host: Host,
    /// Send the node table with `lintFile`. Starts true; afterwards follows the host's
    /// `usesNodes` answer for the previous file (the host fetches it with `file/tree` if a
    /// later file needs it after all).
    send_tree: bool,
    /// The host crashed or hung; plugin rules are skipped from now on.
    crashed: bool,
    /// Host failures, one line each, for stderr.
    failures: Vec<String>,
    /// Files above `max_file_bytes` that plugin rules skipped.
    too_large: Vec<String>,
    max_file_bytes: usize,
    /// The config directory, canonical: `types.definition` files are shown relative to it.
    base: PathBuf,
    /// Patterns compiled for `ctx.matches`, kept across files.
    patterns: PatternCache,
    /// How to start another host with the same plugins and options.
    spawner: Arc<Spawner>,
}

/// Starts further hosts like the one [`load`] started, so that a run can lint files on several
/// threads with one host each.
pub struct Spawner {
    opts: host::Options,
    init: Value,
    configure: Value,
    /// The `rules` of the first host's `init` answer.
    rules: Value,
    base: PathBuf,
}

impl Spawner {
    /// A new host with the plugins loaded and configured. `Err` when it cannot be started or
    /// does not offer the same rules as the first one.
    pub fn start(self: &Arc<Spawner>) -> Result<Plugins, String> {
        let mut host = Host::start_another(&self.opts)?;
        let init = host.call("init", self.init.clone(), &mut no_requests)?;
        if init.get("rules") != Some(&self.rules) {
            return Err("the plugins did not load the same rules again".to_string());
        }
        host.call("configure", self.configure.clone(), &mut no_requests)?;
        Ok(Plugins::new(host, Arc::clone(self)))
    }
}

/// Answers the host's requests during `init` and `configure`, when there is no file.
fn no_requests(method: &str, _: &Value) -> Result<Value, String> {
    Err(format!("`{method}` is not available during init"))
}

/// What [`Plugins::failures`] and [`Plugins::note`] hold about some files, taken out with
/// [`Plugins::take_report`] and put back with [`Plugins::absorb`].
#[derive(Debug, Default)]
pub struct Report {
    failures: Vec<String>,
    too_large: Vec<String>,
}

impl Plugins {
    fn new(host: Host, spawner: Arc<Spawner>) -> Plugins {
        Plugins {
            host,
            send_tree: true,
            crashed: false,
            failures: Vec::new(),
            too_large: Vec::new(),
            max_file_bytes: MAX_FILE_BYTES,
            base: spawner.base.clone(),
            patterns: PatternCache::default(),
            spawner,
        }
    }

    /// Starts more hosts like this one.
    pub fn spawner(&self) -> Arc<Spawner> {
        Arc::clone(&self.spawner)
    }

    /// The host crashed or hung, so plugin rules are skipped from now on.
    pub fn crashed(&self) -> bool {
        self.crashed
    }

    /// Skips plugin rules from now on, as after a crash: another host of the run crashed.
    pub fn set_crashed(&mut self) {
        self.crashed = true;
    }

    /// Takes out the failures and skipped files recorded since the last call.
    pub fn take_report(&mut self) -> Report {
        Report {
            failures: std::mem::take(&mut self.failures),
            too_large: std::mem::take(&mut self.too_large),
        }
    }

    /// Adds what [`Plugins::take_report`] took out of this or another host.
    pub fn absorb(&mut self, report: Report) {
        self.failures.extend(report.failures);
        self.too_large.extend(report.too_large);
    }

    /// Host crashes, hangs and failed calls, in order, as `error:` lines for stderr. Any of
    /// them makes the run fail with exit 2.
    pub fn failures(&self) -> &[String] {
        &self.failures
    }

    /// `plugin rules skipped for N file(s) larger than ...`, if any file was too large.
    pub fn note(&self) -> Option<String> {
        let n = self.too_large.len();
        if n == 0 {
            return None;
        }
        const MIB: usize = 1024 * 1024;
        let limit = match self.max_file_bytes {
            b if b % MIB == 0 => format!("{} MiB", b / MIB),
            b => format!("{b} bytes"),
        };
        let files = if n == 1 { "file" } else { "files" };
        let mut shown = self.too_large[..n.min(3)].join(", ");
        if n > 3 {
            shown.push_str(&format!(" and {} more", n - 3));
        }
        Some(format!(
            "plugin rules skipped for {n} {files} larger than {limit}: {shown}"
        ))
    }

    /// Changes the size limit (for tests).
    pub fn set_max_file_bytes(&mut self, bytes: usize) {
        self.max_file_bytes = bytes;
    }

    /// Asks the host to exit and waits for it.
    pub fn shutdown(&mut self) {
        self.host.shutdown();
    }

    /// Changes the per-call timeout of the host.
    pub fn set_timeout(&mut self, timeout: std::time::Duration) {
        self.host.set_timeout(timeout);
    }

    /// Whether the host process has exited.
    pub fn exited(&mut self) -> bool {
        self.host.exited()
    }
}

/// The result of [`load`].
pub struct Loaded {
    /// The input registry plus, with plugins, [`PLUGIN_ERROR`] and every plugin rule.
    pub registry: Registry,
    /// `None` when the config lists no plugins.
    pub plugins: Option<Plugins>,
}

/// Starts the host for `config.plugins` (paths relative to `base`) and registers their rules.
/// Returns the registry unchanged when there are no plugins.
///
/// `Err` is a setup error, one problem per line: no Node or a Node that is too old, a plugin
/// file that is missing or does not load, a rule name that is taken, or a host that fails
/// during startup.
pub fn load(
    config: &Config,
    base: &Path,
    mut registry: Registry,
    opts: &host::Options,
) -> Result<Loaded, String> {
    if config.plugins.is_empty() {
        return Ok(Loaded {
            registry,
            plugins: None,
        });
    }
    registry.rules.push(Rule {
        meta: RuleMeta {
            name: PLUGIN_ERROR.to_string(),
            group: "nlint".to_string(),
            default_severity: Severity::Error,
            fix: FixKind::None,
            needs: Needs::default(),
            kinds: Vec::new(),
            replaced_by: None,
            docs: "A plugin rule threw or reported an invalid span.".to_string(),
        },
        check: Check::Builtin,
    });

    let mut errors = Vec::new();
    let mut paths: Vec<(String, PathBuf)> = Vec::new();
    for p in &config.plugins {
        let full = std::path::absolute(base.join(p)).unwrap_or_else(|_| base.join(p));
        if full.is_file() {
            paths.push((p.clone(), full));
        } else {
            errors.push(format!("cannot find plugin `{p}`"));
        }
    }
    // Missing files are reported together with load errors of the others, below.
    let mut host = Host::start(opts)?;
    let params = Value::object([
        ("version", Value::from(env!("CARGO_PKG_VERSION"))),
        (
            "plugins",
            Value::Array(
                paths
                    .iter()
                    .map(|(_, f)| Value::from(f.to_string_lossy().into_owned()))
                    .collect(),
            ),
        ),
        (
            "kinds",
            Value::Array(kind_names().into_iter().map(Value::from).collect()),
        ),
    ]);
    let init = host
        .call("init", params.clone(), &mut no_requests)
        .map_err(|e| format!("the plugin host failed to start: {}", scrub(&e, base)))?;

    for err in init.get("errors").and_then(Value::as_array).unwrap_or(&[]) {
        let file = err.get("plugin").and_then(Value::as_str).unwrap_or("");
        let shown = paths
            .iter()
            .find(|(_, f)| f.to_string_lossy() == file)
            .map_or(file, |(p, _)| p.as_str());
        let message = err.get("message").and_then(Value::as_str).unwrap_or("");
        errors.push(format!(
            "cannot load plugin `{shown}`: {}",
            scrub(message, base)
        ));
    }

    let mut options = Vec::new();
    for r in init.get("rules").and_then(Value::as_array).unwrap_or(&[]) {
        let Some(name) = r.get("name").and_then(Value::as_str) else {
            continue;
        };
        let meta = r.get("meta").cloned().unwrap_or(Value::Null);
        if registry.get(name).is_some() {
            errors.push(format!(
                "plugin rule `{name}` has the same name as an existing rule"
            ));
            continue;
        }
        registry.rules.push(Rule {
            meta: rule_meta(name, &meta),
            check: Check::Plugin,
        });
        if let Some(setting) = config.rules.iter().rev().find(|s| s.name == name)
            && let Some(o) = &setting.options
        {
            options.push((name.to_string(), o.clone()));
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    let configure = Value::object([("rules", Value::Object(options))]);
    host.call("configure", configure.clone(), &mut no_requests)
        .map_err(|e| format!("the plugin host failed: {}", scrub(&e, base)))?;
    let spawner = Arc::new(Spawner {
        opts: opts.clone(),
        init: params,
        configure,
        rules: init.get("rules").cloned().unwrap_or(Value::Null),
        base: crate::types::text::normalize(base),
    });
    Ok(Loaded {
        registry,
        plugins: Some(Plugins::new(host, spawner)),
    })
}

fn rule_meta(name: &str, meta: &Value) -> RuleMeta {
    let s = |k: &str| meta.get(k).and_then(Value::as_str);
    let flag = |k: &str| {
        meta.get_path(&["needs", k])
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    RuleMeta {
        name: name.to_string(),
        group: s("group").unwrap_or("plugin").to_string(),
        default_severity: DEFAULT_SEVERITY,
        fix: match s("fixable") {
            Some("fix") => FixKind::Fix,
            Some("suggestion") => FixKind::Suggestion,
            Some("dangerous") => FixKind::Dangerous,
            _ => FixKind::None,
        },
        needs: Needs {
            types: flag("types"),
            flows: flag("flows"),
        },
        kinds: Vec::new(),
        replaced_by: s("replacedBy").map(str::to_string),
        docs: s("docs").unwrap_or("").to_string(),
    }
}

/// Replaces the config directory (as a path and as a file URL) with `.` so that messages
/// are short and the same on every machine.
fn scrub(message: &str, base: &Path) -> String {
    let Ok(abs) = std::path::absolute(base) else {
        return message.to_string();
    };
    let dir = abs.to_string_lossy().into_owned();
    let url_dir = format!(
        "file://{}{}",
        if dir.starts_with('/') { "" } else { "/" },
        dir.replace('\\', "/")
    );
    message.replace(&url_dir, ".").replace(&dir, ".")
}

/// The file being linted.
#[derive(Clone, Copy, Debug)]
pub struct FileRef<'a> {
    /// Shown to rules as `ctx.path`: relative to the config directory, `/`-separated.
    pub path: &'a str,
    /// What the type backend is asked about.
    pub file: &'a Path,
    pub edition: Edition,
}

/// Lints one file: built-in rules plus the enabled plugin rules.
pub fn lint(
    plugins: Option<&mut Plugins>,
    file: FileRef<'_>,
    source: &str,
    registry: &Registry,
    settings: &Settings,
    types: &mut Types,
) -> Vec<Reported> {
    let parse = syntax_api::parse_with(source, file.edition, &settings.macros);
    lint_tree(plugins, file, &parse, registry, settings, types)
}

/// [`lint`] over an already parsed file (the overlay is used by pattern rules).
pub fn lint_tree(
    plugins: Option<&mut Plugins>,
    file: FileRef<'_>,
    parse: &syntax_api::Parse,
    registry: &Registry,
    settings: &Settings,
    types: &mut Types,
) -> Vec<Reported> {
    super::lint_tree(parse, registry, settings, |tree, _, map| match plugins {
        Some(p) => {
            let matches = Matches::new(
                parse,
                map,
                &settings.macros,
                std::mem::take(&mut p.patterns),
            );
            run_plugins(p, file, tree, registry, settings, types, matches)
        }
        None => super::Extra::default(),
    })
}

/// [`lint`] with fixes applied, as [`super::lint_and_fix`].
///
/// Type-aware rules run in every pass: the type backend is given the text of each pass
/// ([`TypeBackend::open`]), so their answers and fixes are about the text being fixed. The
/// caller writes the result and then calls [`Types::done`].
pub fn lint_and_fix(
    mut plugins: Option<&mut Plugins>,
    file: FileRef<'_>,
    source: &str,
    registry: &Registry,
    settings: &Settings,
    types: &mut Types,
) -> Fixed {
    super::fix_loop(source, |text| {
        let parse = syntax_api::parse_with(text, file.edition, &settings.macros);
        let p = plugins.as_deref_mut();
        let diags = lint_tree(p, file, &parse, registry, settings, types);
        (diags, parse.errors.len())
    })
}

/// Type information for one run.
///
/// The backend is started on first use (only when some enabled rule needs types) and its
/// readiness is checked then, and again after each lint pass over a file. When it is not usable, or stops
/// during the run, type-aware rules are skipped from then on and [`Types::note`] says so once
/// for the whole run, with the number of queries that timed out.
///
/// Batching: before the real pass over a file, the type-aware rules run once in a recording
/// pass where `ctx.types.*` answers `null` / `"unknown"` and only records the query; all
/// recorded queries go to the backend in one pipelined [`TypeBackend::prefetch`], and the
/// real pass is then answered from the backend's cache. Queries that only arise from real
/// answers (asked after a branch on a type) are still answered, one round trip each.
/// `NLINT_TYPES_PREFETCH=0` turns the recording pass off.
pub struct Types {
    start: Option<Box<dyn FnOnce() -> Box<dyn TypeBackend>>>,
    backend: Option<Box<dyn TypeBackend>>,
    /// Why types cannot be used, once known.
    unusable: Option<String>,
    /// Type-aware rules that were skipped at least once.
    skipped: BTreeSet<String>,
    /// Run the recording pass and prefetch.
    pub prefetch: bool,
}

impl Types {
    /// No type information, for `reason` (shown in the note if type-aware rules are enabled).
    pub fn off(reason: impl Into<String>) -> Types {
        Types {
            start: None,
            backend: None,
            unusable: Some(reason.into()),
            skipped: BTreeSet::new(),
            prefetch: true,
        }
    }

    /// A backend started by `start` the first time a type-aware rule needs it.
    pub fn lazy(start: impl FnOnce() -> Box<dyn TypeBackend> + 'static) -> Types {
        Types {
            start: Some(Box::new(start)),
            backend: None,
            unusable: None,
            skipped: BTreeSet::new(),
            prefetch: std::env::var_os("NLINT_TYPES_PREFETCH").is_none_or(|v| v != "0"),
        }
    }

    /// The backend, started or not, for the next session (`nlint lsp` keeps one per
    /// workspace across lints). `None` when there is none.
    pub fn into_backend(mut self) -> Option<Box<dyn TypeBackend>> {
        match self.start.take() {
            Some(start) => Some(start()),
            None => self.backend.take(),
        }
    }

    /// After a lint pass over a file: checks that the backend is still usable. If it is not, the type-aware `rules` count as skipped and types stay off.
    ///
    /// Returns whether the type answers for this file can be trusted: false when the backend
    /// stopped or when queries timed out during the file (`timed_out_before` is the count
    /// before it). The caller then counts the type-aware rules as not run on this file, so
    /// that their directives are not reported as unused.
    fn after_file(&mut self, file: &FileRef<'_>, rules: &[&str], timed_out_before: usize) -> bool {
        if self.unusable.is_some() {
            return false;
        }
        let Some(backend) = self.backend.as_deref_mut() else {
            return false;
        };
        let complete = backend.timed_out() == timed_out_before;
        let mut readiness = backend.readiness();
        if readiness == Readiness::Loading {
            // The workspace is loading again (a manifest changed, for example). Ask once more:
            // a backend waits up to its ready timeout before it answers `Loading` again.
            readiness = backend.readiness();
        }
        let why = match readiness {
            Readiness::Ready | Readiness::Degraded(_) => return complete,
            Readiness::Loading => "it was still loading the workspace again".to_string(),
            Readiness::Unavailable(why) => why,
        };
        self.unusable = Some(format!(
            "the type backend stopped while linting {}: {why}",
            file.path
        ));
        self.skipped.extend(rules.iter().map(|n| n.to_string()));
        false
    }

    /// No more lint passes over `file` for now: call it once the file is linted and, with
    /// fixes, written, so that the backend drops its copy of the text and reads the disk again
    /// if the file comes up later (as the definition of a type, for example).
    pub fn done(&mut self, file: &Path) {
        if let Some(backend) = self.backend.as_deref_mut() {
            backend.done(file);
        }
    }

    /// Type queries that the backend did not answer in time (answered as unknown).
    pub fn timed_out(&self) -> usize {
        self.backend.as_ref().map_or(0, |b| b.timed_out())
    }

    /// Whether type-aware rules could not run fully: some were skipped or queries timed out.
    pub fn incomplete(&self) -> bool {
        self.skipped() > 0 || self.timed_out() > 0
    }

    /// The backend, started and ready, or `None` when types cannot be used.
    fn usable(&mut self) -> Option<&mut (dyn TypeBackend + 'static)> {
        if self.unusable.is_some() {
            return None;
        }
        if let Some(start) = self.start.take() {
            let mut backend = start();
            match backend.readiness() {
                Readiness::Ready => {}
                Readiness::Degraded(why) => {
                    self.unusable = Some(format!("the type backend reported an error: {why}"));
                }
                Readiness::Loading => {
                    self.unusable =
                        Some("the type backend was still loading the workspace".to_string());
                }
                Readiness::Unavailable(why) => self.unusable = Some(why),
            }
            self.backend = Some(backend);
            if self.unusable.is_some() {
                return None;
            }
        }
        self.backend.as_deref_mut()
    }

    /// Type-aware rules skipped so far.
    pub fn skipped(&self) -> usize {
        self.skipped.len()
    }

    /// `N type-aware rule(s) skipped: <reason>`, once per run, if any rule was skipped.
    ///
    /// Queries that timed out are counted in the same note (or alone, when no rule was
    /// skipped).
    pub fn note(&self) -> Option<String> {
        let n = self.skipped.len();
        let t = self.timed_out();
        let timeouts = format!(
            "{t} type {} timed out and {} answered as unknown",
            if t == 1 { "query" } else { "queries" },
            if t == 1 { "was" } else { "were" }
        );
        if n == 0 {
            return (t > 0).then_some(timeouts);
        }
        let why = self.unusable.as_deref().unwrap_or("no type information");
        let rules = if n == 1 { "rule" } else { "rules" };
        let mut note = format!("{n} type-aware {rules} skipped: {why}");
        if t > 0 {
            note.push_str(&format!("; {timeouts}"));
        }
        Some(note)
    }
}

/// Whether `settings` enable a plugin rule that needs types.
pub fn needs_types(registry: &Registry, settings: &Settings) -> bool {
    registry.rules.iter().any(|r| {
        matches!(r.check, Check::Plugin)
            && r.meta.needs.types
            && settings.severity(registry, &r.meta.name) != Severity::Off
    })
}

/// Runs the plugin rules over `tree` (the merged tree). `matches` answers `ctx.matches`; its
/// cache goes back to `plugins` on every return.
fn run_plugins(
    plugins: &mut Plugins,
    target: FileRef<'_>,
    tree: &Tree,
    registry: &Registry,
    settings: &Settings,
    types: &mut Types,
    mut matches: Matches<'_>,
) -> super::Extra {
    let extra = run_plugins_with(
        plugins,
        target,
        tree,
        registry,
        settings,
        types,
        &mut matches,
    );
    plugins.patterns = matches.into_cache();
    extra
}

fn run_plugins_with(
    plugins: &mut Plugins,
    target: FileRef<'_>,
    tree: &Tree,
    registry: &Registry,
    settings: &Settings,
    types: &mut Types,
    matches: &mut Matches<'_>,
) -> super::Extra {
    let rules: Vec<&Rule> = registry
        .rules
        .iter()
        .filter(|r| matches!(r.check, Check::Plugin))
        .filter(|r| settings.severity(registry, &r.meta.name) != Severity::Off)
        .collect();
    let mut not_run: BTreeSet<String> = BTreeSet::new();
    let all_rules = |not_run: &mut BTreeSet<String>| {
        not_run.extend(rules.iter().map(|r| r.meta.name.clone()));
    };
    if plugins.crashed {
        all_rules(&mut not_run);
        return super::Extra {
            diagnostics: Vec::new(),
            not_run,
        };
    }
    let type_aware: Vec<&str> = rules
        .iter()
        .filter(|r| r.meta.needs.types)
        .map(|r| r.meta.name.as_str())
        .collect();
    // The backend starts only when an enabled rule needs it. Its answers are about the text
    // of this pass, which during a fix differs from the disk.
    let backend = (!type_aware.is_empty()).then(|| types.usable()).flatten();
    let types_ok = backend.is_some();
    if let Some(backend) = backend {
        backend.open(target.file, &tree.source);
    }
    if !type_aware.is_empty() && !types_ok {
        types
            .skipped
            .extend(type_aware.iter().map(|n| n.to_string()));
    }
    if !types_ok {
        not_run.extend(type_aware.iter().map(|n| n.to_string()));
    }
    let enabled: Vec<&str> = rules
        .iter()
        .filter(|r| types_ok || !r.meta.needs.types)
        .map(|r| r.meta.name.as_str())
        .collect();
    if enabled.is_empty() {
        return super::Extra {
            diagnostics: Vec::new(),
            not_run,
        };
    }
    if tree.source.len() > plugins.max_file_bytes {
        if !plugins.too_large.iter().any(|p| p == target.path) {
            plugins.too_large.push(target.path.to_string());
        }
        all_rules(&mut not_run);
        return super::Extra {
            diagnostics: Vec::new(),
            not_run,
        };
    }
    let error_severity = settings.severity(registry, PLUGIN_ERROR);
    let source = tree.source.as_str();
    // Timeouts before this file; the prefetch below counts as part of it.
    let timed_out_before = types.timed_out();
    if types_ok && types.prefetch {
        let flows = rules
            .iter()
            .any(|r| r.meta.needs.types && r.meta.needs.flows)
            .then(|| host::encode_flows(tree));
        let params = lint_params(plugins, target, tree, &type_aware, settings, flows, true);
        record_and_prefetch(plugins, target, tree, params, types, matches);
    }
    let flows = rules
        .iter()
        .any(|r| r.meta.needs.flows && enabled.contains(&r.meta.name.as_str()))
        .then(|| host::encode_flows(tree));
    let params = lint_params(
        plugins,
        target,
        tree,
        &enabled,
        settings,
        flows.clone(),
        false,
    );
    let base = plugins.base.clone();
    let base = base.as_path();
    let mut on_request = |method: &str, p: &Value| -> Result<Value, String> {
        match method {
            "file/tree" => Ok(host::encode_tree(tree)),
            "pattern/matches" => Ok(matches.answer(p)),
            "types/typeOf" => {
                let span = wire_span(p.get("span"), source).ok_or("invalid span")?;
                let Some(types) = types.usable() else {
                    return Ok(Value::Null);
                };
                Ok(match types.query(target.file, &Query::TypeOf(span)) {
                    Answer::Type(t) => Value::from(t),
                    _ => Value::Null,
                })
            }
            "types/definition" => {
                let span = wire_span(p.get("span"), source).ok_or("invalid span")?;
                let Some(types) = types.usable() else {
                    return Ok(Value::Null);
                };
                Ok(
                    match types.query(target.file, &Query::TypeDefinition(span)) {
                        Answer::TypeDefinition { path, location } => Value::object([
                            ("path", Value::from(path)),
                            ("file", Value::from(shown_file(base, &location.file))),
                            ("start", Value::Int(i64::from(location.span.start))),
                            ("end", Value::Int(i64::from(location.span.end))),
                        ]),
                        _ => Value::Null,
                    },
                )
            }
            "types/implements" => {
                let span = wire_span(p.get("span"), source).ok_or("invalid span")?;
                let trait_path = p.get("trait").and_then(Value::as_str).unwrap_or("");
                let q = Query::Implements {
                    span,
                    trait_path: trait_path.to_string(),
                };
                let Some(types) = types.usable() else {
                    return Ok(Value::from("unknown"));
                };
                // `Invalid` (the predicate could not be evaluated) is not "does not hold".
                Ok(Value::from(match types.query(target.file, &q) {
                    Answer::Holds => "holds",
                    Answer::NotProven => "notProven",
                    Answer::Invalid => "invalid",
                    _ => "unknown",
                }))
            }
            other => Err(format!("unknown method `{other}`")),
        }
    };
    let result = plugins.host.call("lintFile", params, &mut on_request);
    // Type answers that were lost on this file (the backend stopped, or queries timed out)
    // were `null`: the type-aware rules did not really run here.
    if types_ok && !types.after_file(&target, &type_aware, timed_out_before) {
        not_run.extend(type_aware.iter().map(|n| n.to_string()));
    }
    let error = |span: Span, message: String| {
        (
            directives::builtin(PLUGIN_ERROR, span, message),
            error_severity,
        )
    };
    let zero = Span { start: 0, end: 0 };
    let result = match result {
        Ok(r) => r,
        Err(e) => {
            // A host failure is not a lint finding: the caller reports it on stderr (exit 2).
            let failure = if plugins.host.dead().is_some() {
                plugins.crashed = true;
                format!(
                    "the plugin host stopped while linting {}: {e}; plugin rules were skipped \
                     for the rest of the run",
                    target.path
                )
            } else {
                format!("the plugin host failed on {}: {e}", target.path)
            };
            plugins.failures.push(failure);
            all_rules(&mut not_run);
            return super::Extra {
                diagnostics: Vec::new(),
                not_run,
            };
        }
    };
    plugins.send_tree = result
        .get("usesNodes")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let mut out = Vec::new();
    for d in result
        .get("diagnostics")
        .and_then(Value::as_array)
        .unwrap_or(&[])
    {
        let rule = d.get("rule").and_then(Value::as_str).unwrap_or("");
        if !enabled.contains(&rule) {
            continue;
        }
        match diagnostic(d, source) {
            Some(diag) => out.push((diag, settings.severity(registry, rule))),
            None => out.push(error(
                zero,
                format!("rule `{rule}` reported a span outside the file or inside a character"),
            )),
        }
    }
    for e in result
        .get("errors")
        .and_then(Value::as_array)
        .unwrap_or(&[])
    {
        let rule = e.get("rule").and_then(Value::as_str).unwrap_or("");
        let message = e.get("message").and_then(Value::as_str).unwrap_or("");
        let at = e
            .get("at")
            .and_then(Value::as_str)
            .map(|a| format!(" ({a})"))
            .unwrap_or_default();
        let span = wire_span(e.get("span"), source).unwrap_or(zero);
        out.push(error(span, format!("rule `{rule}` threw: {message}{at}")));
        // A rule that threw did not finish: what its directives suppress is unknown.
        if enabled.contains(&rule) {
            not_run.insert(rule.to_string());
        }
    }
    super::Extra {
        diagnostics: out,
        not_run,
    }
}

/// The `lintFile` request for `rules` over `tree`. `record` asks for the recording pass.
fn lint_params(
    plugins: &Plugins,
    target: FileRef<'_>,
    tree: &Tree,
    rules: &[&str],
    settings: &Settings,
    flows: Option<Value>,
    record: bool,
) -> Value {
    let options = rules
        .iter()
        .filter_map(|&n| Some((n.to_string(), settings.options.get(n)?.clone())))
        .collect();
    let mut members = vec![
        ("path", Value::from(target.path)),
        ("source", Value::from(tree.source.as_str())),
        (
            "rules",
            Value::Array(rules.iter().map(|&n| Value::from(n)).collect()),
        ),
        ("options", Value::Object(options)),
        (
            "tree",
            if plugins.send_tree {
                host::encode_tree(tree)
            } else {
                Value::Null
            },
        ),
    ];
    if let Some(f) = flows {
        members.push(("flows", f));
    }
    if record {
        members.push(("recordTypes", Value::Bool(true)));
    }
    Value::object(members)
}

/// `file` relative to the config directory `base` (`/`-separated) when inside it, else the
/// absolute path.
fn shown_file(base: &Path, file: &Path) -> String {
    let file = crate::types::text::normalize(file);
    file.strip_prefix(base)
        .unwrap_or(&file)
        .to_string_lossy()
        .replace('\\', "/")
}

/// The recording pass: runs the type-aware rules with `recordTypes`, so that `ctx.types.*`
/// only records its queries, then prefetches them all at once. Its diagnostics are dropped.
fn record_and_prefetch(
    plugins: &mut Plugins,
    target: FileRef<'_>,
    tree: &Tree,
    params: Value,
    types: &mut Types,
    matches: &mut Matches<'_>,
) {
    let source = tree.source.as_str();
    let mut on_request = |method: &str, p: &Value| -> Result<Value, String> {
        match method {
            "file/tree" => Ok(host::encode_tree(tree)),
            "pattern/matches" => Ok(matches.answer(p)),
            other => Err(format!("`{other}` is not available while recording")),
        }
    };
    // A failure here shows up again, and is reported, in the real pass.
    let Ok(result) = plugins.host.call("lintFile", params, &mut on_request) else {
        return;
    };
    let mut queries = Vec::new();
    for q in result
        .get("typeQueries")
        .and_then(Value::as_array)
        .unwrap_or(&[])
    {
        let Some(span) = wire_span(q.get("span"), source) else {
            continue;
        };
        let query = match q.get("method").and_then(Value::as_str) {
            Some("types/typeOf") => Query::TypeOf(span),
            Some("types/definition") => Query::TypeDefinition(span),
            Some("types/implements") => Query::Implements {
                span,
                trait_path: q
                    .get("trait")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            },
            _ => continue,
        };
        if !queries.contains(&query) {
            queries.push(query);
        }
    }
    if let (false, Some(backend)) = (queries.is_empty(), types.usable()) {
        backend.prefetch(target.file, &queries);
    }
}

/// Patterns compiled for `ctx.matches`, by text, with the `macros` they were compiled with (a
/// file whose settings have other macros clears the cache). The cache is bounded: adding a
/// pattern when it holds [`PATTERN_CACHE_MAX`] entries clears it first, so a rule that builds
/// pattern strings per node cannot grow it without limit.
#[derive(Default)]
struct PatternCache {
    macros: Arc<MacroPaths>,
    by_text: HashMap<String, Result<RuleObj, PatternError>>,
}

/// The most patterns [`PatternCache`] keeps.
const PATTERN_CACHE_MAX: usize = 256;

/// Answers `pattern/matches` for one file.
struct Matches<'a> {
    parse: &'a Parse,
    /// `None` when the host's tree is the main tree (nothing was spliced in).
    map: Option<&'a MergeMap>,
    /// The main tree's index and the file as one tree, built on the first request.
    doc: Option<(NodeIndex, Doc<'a>)>,
    cache: PatternCache,
}

impl<'a> Matches<'a> {
    fn new(
        parse: &'a Parse,
        map: Option<&'a MergeMap>,
        macros: &Arc<MacroPaths>,
        mut cache: PatternCache,
    ) -> Matches<'a> {
        if !Arc::ptr_eq(&cache.macros, macros) && *cache.macros != **macros {
            cache.by_text.clear();
            cache.macros = Arc::clone(macros);
        }
        Matches {
            parse,
            map,
            doc: None,
            cache,
        }
    }

    fn into_cache(self) -> PatternCache {
        self.cache
    }

    /// `{vars: [[name, multi]], matches: [[node, [[code, ...] per var]]]}` for `{pattern}`, or
    /// `{error, offset}` when the pattern does not compile. Node ids and codes `>= 0` are ids of
    /// the host's tree; a code `< 0` is token `-(code + 1)`.
    fn answer(&mut self, p: &Value) -> Value {
        let text = p.get("pattern").and_then(Value::as_str).unwrap_or("");
        let macros = Arc::clone(&self.cache.macros);
        let cache = &mut self.cache.by_text;
        if cache.len() >= PATTERN_CACHE_MAX && !cache.contains_key(text) {
            cache.clear();
        }
        let rule = self
            .cache
            .by_text
            .entry(text.to_string())
            .or_insert_with(|| {
                Pattern::compile_with(text, &macros).map(|pattern| RuleObj {
                    pattern: Some(pattern),
                    ..RuleObj::default()
                })
            });
        let rule = match rule {
            Ok(rule) => &*rule,
            Err(e) => {
                return Value::object([
                    ("error", Value::from(e.message.as_str())),
                    ("offset", Value::Int(e.offset as i64)),
                ]);
            }
        };
        let parse = self.parse;
        let (index, doc) = self
            .doc
            .get_or_insert_with(|| (syntax_api::index(&parse.tree), Doc::new(parse)));
        let vars = rule
            .pattern
            .as_ref()
            .map(Pattern::metavariable_kinds)
            .unwrap_or_default();
        let map = self.map;
        let node_id = |n: crate::pattern::NodeRef| -> Option<i64> {
            let id = match (n.origin, map) {
                (Origin::Main, None) => n.id.0,
                (Origin::Main, Some(m)) => *m.main.get(n.id.0 as usize)?,
                (Origin::Overlay, Some(m)) => *m.overlay.get(n.id.0 as usize)?,
                // Without a merged tree the host cannot see overlay nodes.
                (Origin::Overlay, None) => return None,
            };
            Some(i64::from(id))
        };
        let mut out = Vec::new();
        for m in rule.find_all(doc, index) {
            let Some(node) = node_id(m.node) else {
                continue;
            };
            let mut caps = Vec::with_capacity(vars.len());
            let mut complete = true;
            for (name, _) in &vars {
                let mut codes = Vec::new();
                let elements = m
                    .captures
                    .iter()
                    .find(|(n, _)| n == name)
                    .map_or(&[][..], |(_, c)| &c.elements[..]);
                for &e in elements {
                    let code = match e {
                        El::Node(n) => node_id(n),
                        El::Tok(t) => Some(-(i64::from(t)) - 1),
                    };
                    match code {
                        Some(c) => codes.push(Value::Int(c)),
                        None => complete = false,
                    }
                }
                caps.push(Value::Array(codes));
            }
            if complete {
                out.push(Value::Array(vec![Value::Int(node), Value::Array(caps)]));
            }
        }
        Value::object([
            (
                "vars",
                Value::Array(
                    vars.iter()
                        .map(|(n, multi)| {
                            Value::Array(vec![Value::from(n.as_str()), Value::Bool(*multi)])
                        })
                        .collect(),
                ),
            ),
            ("matches", Value::Array(out)),
        ])
    }
}

/// A `{start, end}` span that lies on character boundaries of `source`.
fn wire_span(v: Option<&Value>, source: &str) -> Option<Span> {
    let v = v?;
    let start = u32::try_from(v.get("start")?.as_i64()?).ok()?;
    let end = u32::try_from(v.get("end")?.as_i64()?).ok()?;
    let ok = start <= end
        && source.is_char_boundary(start as usize)
        && source.is_char_boundary(end as usize);
    ok.then_some(Span { start, end })
}

fn edits(v: &Value, source: &str) -> Option<Vec<Edit>> {
    v.as_array()?
        .iter()
        .map(|e| {
            Some(Edit {
                span: wire_span(e.get("span"), source)?,
                text: e.get("text")?.as_str()?.to_string(),
            })
        })
        .collect()
}

fn fix(v: &Value, source: &str) -> Option<Fix> {
    Some(Fix {
        message: v.get("message")?.as_str()?.to_string(),
        edits: edits(v.get("edits")?, source)?,
    })
}

/// A diagnostic from the host, or `None` when any span is invalid.
fn diagnostic(d: &Value, source: &str) -> Option<Diagnostic> {
    let mut out = Diagnostic {
        rule: d.get("rule")?.as_str()?.to_string(),
        span: wire_span(d.get("span"), source)?,
        message: d.get("message")?.as_str()?.to_string(),
        labels: Vec::new(),
        fix: None,
        suggestions: Vec::new(),
    };
    if let Some(f) = d.get("fix").filter(|f| !f.is_null()) {
        let f2 = fix(f, source)?;
        // A dangerous fix is never applied by `nlint fix`; offer it as a suggestion.
        if f.get("dangerous").and_then(Value::as_bool) == Some(true) {
            out.suggestions.push(f2);
        } else {
            out.fix = Some(f2);
        }
    }
    for s in d
        .get("suggestions")
        .and_then(Value::as_array)
        .unwrap_or(&[])
    {
        out.suggestions.push(fix(s, source)?);
    }
    Some(out)
}
