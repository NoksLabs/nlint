//! The bridge between the plugin host ([`crate::host`]) and the engine.
//!
//! [`load`] starts the host when the config lists plugins, registers each plugin rule in the
//! [`Registry`] as [`Check::Plugin`] and sends the rule options. [`lint`] runs the built-in
//! rules and the enabled plugin rules over one file; the host's `types/*` requests are answered
//! by the caller's [`TypeBackend`].
//!
//! Plugin rules are off until `nlint.json` enables them (as in oxlint). A plugin that cannot
//! be loaded is a setup error: [`load`] fails and nothing is linted. Failures while linting
//! become diagnostics of the built-in rule [`PLUGIN_ERROR`], never a crash of nlint: a rule
//! that throws is reported on the file (at the node being visited, when known); a host that
//! crashes or hangs is reported once, on the file being linted, and plugin rules are skipped
//! for the rest of the run.

use std::path::{Path, PathBuf};

use super::rules::{Check, Rule};
use super::syntax_api::{self, Edition, Tree};
use super::{
    Diagnostic, Edit, Fix, FixKind, Fixed, Needs, Registry, Reported, RuleMeta, Settings, Severity,
    Span, directives,
};
use crate::config::Config;
use crate::host::{self, Host};
use crate::json::Value;
use crate::syntax::SyntaxKind;
use crate::types::{Answer, Query, TypeBackend};

/// Reports plugin rule exceptions and host crashes.
pub const PLUGIN_ERROR: &str = "plugin-error";

/// Severity of plugin rules that `nlint.json` does not mention.
pub const DEFAULT_SEVERITY: Severity = Severity::Off;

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
    /// The crash has been reported; plugin rules are skipped from now on.
    crash_reported: bool,
}

impl Plugins {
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
            docs: "A plugin rule threw, reported an invalid span, or the plugin host crashed."
                .to_string(),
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
    let no_requests = &mut |m: &str, _: &Value| Err(format!("`{m}` is not available during init"));
    let init = host
        .call("init", params, no_requests)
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
    host.call("configure", configure, no_requests)
        .map_err(|e| format!("the plugin host failed: {}", scrub(&e, base)))?;
    Ok(Loaded {
        registry,
        plugins: Some(Plugins {
            host,
            send_tree: true,
            crash_reported: false,
        }),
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
    types: &mut dyn TypeBackend,
) -> Vec<Reported> {
    let parse = syntax_api::parse_full(source, file.edition);
    lint_tree(plugins, file, &parse, registry, settings, types)
}

/// [`lint`] over an already parsed file (the overlay is used by pattern rules).
pub fn lint_tree(
    plugins: Option<&mut Plugins>,
    file: FileRef<'_>,
    parse: &syntax_api::Parse,
    registry: &Registry,
    settings: &Settings,
    types: &mut dyn TypeBackend,
) -> Vec<Reported> {
    super::lint_tree(parse, registry, settings, |tree, _| match plugins {
        Some(p) => run_plugins(p, file, tree, registry, settings, types),
        None => Vec::new(),
    })
}

/// [`lint`] with fixes applied, as [`super::lint_and_fix`].
pub fn lint_and_fix(
    mut plugins: Option<&mut Plugins>,
    file: FileRef<'_>,
    source: &str,
    registry: &Registry,
    settings: &Settings,
    types: &mut dyn TypeBackend,
) -> Fixed {
    super::fix_loop(source, |text| {
        lint(
            plugins.as_deref_mut(),
            file,
            text,
            registry,
            settings,
            types,
        )
    })
}

fn run_plugins(
    plugins: &mut Plugins,
    target: FileRef<'_>,
    tree: &Tree,
    registry: &Registry,
    settings: &Settings,
    types: &mut dyn TypeBackend,
) -> Vec<Reported> {
    if plugins.crash_reported {
        return Vec::new();
    }
    let enabled: Vec<&str> = registry
        .rules
        .iter()
        .filter(|r| matches!(r.check, Check::Plugin))
        .map(|r| r.meta.name.as_str())
        .filter(|n| settings.severity(registry, n) != Severity::Off)
        .collect();
    if enabled.is_empty() {
        return Vec::new();
    }
    let error_severity = settings.severity(registry, PLUGIN_ERROR);
    let source = tree.source.as_str();
    let params = Value::object([
        ("path", Value::from(target.path)),
        ("source", Value::from(source)),
        (
            "rules",
            Value::Array(enabled.iter().map(|&n| Value::from(n)).collect()),
        ),
        (
            "tree",
            if plugins.send_tree {
                host::encode_tree(tree)
            } else {
                Value::Null
            },
        ),
        ("matches", Value::Array(Vec::new())),
        ("flows", Value::Array(Vec::new())),
    ]);
    let mut on_request = |method: &str, p: &Value| -> Result<Value, String> {
        match method {
            "file/tree" => Ok(host::encode_tree(tree)),
            "types/typeOf" => {
                let span = wire_span(p.get("span"), source).ok_or("invalid span")?;
                Ok(match types.query(target.file, &Query::TypeOf(span)) {
                    Answer::Type(t) => Value::from(t),
                    _ => Value::Null,
                })
            }
            "types/implements" => {
                let span = wire_span(p.get("span"), source).ok_or("invalid span")?;
                let trait_path = p.get("trait").and_then(Value::as_str).unwrap_or("");
                let q = Query::Implements {
                    span,
                    trait_path: trait_path.to_string(),
                };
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
    let error = |span: Span, message: String| {
        (
            directives::builtin(PLUGIN_ERROR, span, message),
            error_severity,
        )
    };
    let zero = Span { start: 0, end: 0 };
    let result = match result {
        Ok(r) => r,
        Err(e) if plugins.host.dead().is_some() => {
            plugins.crash_reported = true;
            let msg = format!("plugin host crashed: {e}; plugin rules are skipped from here on");
            return vec![error(zero, msg)];
        }
        Err(e) => return vec![error(zero, format!("plugin host error: {e}"))],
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
    }
    out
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
