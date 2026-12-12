//! The bridge between the plugin host ([`crate::host`]) and the engine.
//!
//! [`load`] starts the host when the config lists plugins, registers each plugin rule in the
//! [`Registry`] as [`Check::Plugin`] and sends the rule options. [`lint`] runs the built-in
//! rules and the enabled plugin rules over one file; the host's `types/*` requests are answered
//! by the caller's [`TypeBackend`].
//!
//! Failures become diagnostics of the built-in rule [`PLUGIN_ERROR`], never a crash of nlint:
//! a plugin that fails to load is reported once on `nlint.json`; a rule that throws is reported
//! on the file (at the node being visited, when known); a host that crashes or hangs is reported
//! once on the file being linted, and plugin rules are skipped for the rest of the run.

use std::path::{Path, PathBuf};

use super::rules::{Check, Rule, UNKNOWN_RULE};
use super::syntax_api::{self, Tree, kinds};
use super::{
    Diagnostic, Edit, Fix, FixKind, Fixed, Needs, Registry, Reported, RuleMeta, Settings, Severity,
    Span, directives,
};
use crate::config::Config;
use crate::host::{self, Host};
use crate::json::Value;
use crate::types::{Answer, Query, TypeBackend};

/// Reports plugin load errors, rule exceptions and host crashes.
pub const PLUGIN_ERROR: &str = "plugin-error";

/// Severity of plugin rules that `nlint.json` does not mention.
pub const DEFAULT_SEVERITY: Severity = Severity::Warn;

/// PascalCase kind names by kind value, sent to the host so that visitor keys can be resolved.
///
/// STAND-IN UNTIL M1 MERGES: built from the placeholder constants in [`syntax_api::kinds`].
/// After the merge, build it from the parser's kind table (every rust-analyzer kind).
pub fn kind_names() -> Vec<String> {
    let table = [
        (kinds::WHITESPACE, "WHITESPACE"),
        (kinds::COMMENT, "COMMENT"),
        (kinds::STRING, "STRING"),
        (kinds::IDENT, "IDENT"),
        (kinds::SOURCE_FILE, "SOURCE_FILE"),
        (kinds::METHOD_CALL_EXPR, "METHOD_CALL_EXPR"),
        (kinds::MACRO_CALL, "MACRO_CALL"),
        (kinds::NAME_REF, "NAME_REF"),
        (kinds::PATH, "PATH"),
        (kinds::TOKEN_TREE, "TOKEN_TREE"),
    ];
    let mut names = vec![String::new(); usize::from(kinds::COUNT)];
    for (k, name) in table {
        names[usize::from(k.0)] = pascal_case(name);
    }
    names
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
    /// The input registry plus [`PLUGIN_ERROR`] and every plugin rule.
    pub registry: Registry,
    /// `None` when the config lists no plugins.
    pub plugins: Option<Plugins>,
    /// Plugin load errors, located in the config text.
    pub config_diagnostics: Vec<Reported>,
    /// Some plugin failed to load, so its rule names are unknown.
    some_failed: bool,
}

impl Loaded {
    /// `config.check_rule_names` plus the plugin load errors. While a plugin failed to load,
    /// `unknown-rule` reports for plugin-style names (`x/y` outside `nlint/`) are dropped:
    /// the load error already explains them.
    pub fn check_rule_names(&self, config: &Config) -> Vec<Reported> {
        let mut out: Vec<Reported> = config
            .check_rule_names(&self.registry)
            .into_iter()
            .filter(|(d, _)| {
                !(self.some_failed && d.rule == UNKNOWN_RULE && is_plugin_style(config, d.span))
            })
            .collect();
        out.extend(self.config_diagnostics.iter().cloned());
        out.sort_by_key(|(d, _)| d.span);
        out
    }
}

fn is_plugin_style(config: &Config, span: Span) -> bool {
    let quoted = config
        .source
        .get(span.start as usize..span.end as usize)
        .unwrap_or("");
    let name = quoted.trim_matches('"');
    name.contains('/') && !name.starts_with("nlint/")
}

/// Starts the host for `config.plugins` (paths relative to `base`) and registers their rules.
/// Returns the registry unchanged when there are no plugins. `Err` only when the host cannot
/// run at all (no Node, Node too old, cannot spawn); that is a setup error, like a bad config.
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
            config_diagnostics: Vec::new(),
            some_failed: false,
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
            docs: "A plugin failed to load, a plugin rule threw, or the plugin host crashed."
                .to_string(),
        },
        check: Check::Builtin,
    });
    let error_severity = config.settings_for("").severity(&registry, PLUGIN_ERROR);
    let mut diags = Vec::new();
    let at_plugin = |p: &str| -> Span {
        let quoted = crate::json::Value::from(p).to_json();
        match config.source.find(&quoted) {
            Some(i) => Span {
                start: i as u32,
                end: (i + quoted.len()) as u32,
            },
            None => Span { start: 0, end: 0 },
        }
    };

    let mut paths: Vec<(String, PathBuf)> = Vec::new();
    for p in &config.plugins {
        let full = std::path::absolute(base.join(p)).unwrap_or_else(|_| base.join(p));
        if full.is_file() {
            paths.push((p.clone(), full));
        } else {
            let d = directives::builtin(
                PLUGIN_ERROR,
                at_plugin(p),
                format!("cannot find plugin `{p}`"),
            );
            diags.push((d, error_severity));
        }
    }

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
    let init = host.call("init", params, no_requests);
    let init = match init {
        Ok(v) => v,
        Err(e) => {
            let span = paths
                .first()
                .map_or(Span { start: 0, end: 0 }, |(p, _)| at_plugin(p));
            let msg = format!("the plugin host failed to start: {}", scrub(&e, base));
            diags.push((directives::builtin(PLUGIN_ERROR, span, msg), error_severity));
            return Ok(Loaded {
                registry,
                plugins: None,
                config_diagnostics: diags,
                some_failed: true,
            });
        }
    };

    let mut some_failed = !diags.is_empty();
    for err in init.get("errors").and_then(Value::as_array).unwrap_or(&[]) {
        let file = err.get("plugin").and_then(Value::as_str).unwrap_or("");
        let shown = paths
            .iter()
            .find(|(_, f)| f.to_string_lossy() == file)
            .map_or(file, |(p, _)| p.as_str());
        let message = err.get("message").and_then(Value::as_str).unwrap_or("");
        let msg = format!("cannot load plugin `{shown}`: {}", scrub(message, base));
        diags.push((
            directives::builtin(PLUGIN_ERROR, at_plugin(shown), msg),
            error_severity,
        ));
        some_failed = true;
    }

    let mut options = Vec::new();
    for r in init.get("rules").and_then(Value::as_array).unwrap_or(&[]) {
        let Some(name) = r.get("name").and_then(Value::as_str) else {
            continue;
        };
        let meta = r.get("meta").cloned().unwrap_or(Value::Null);
        if registry.get(name).is_some() {
            let msg = format!("plugin rule `{name}` has the same name as an existing rule");
            diags.push((
                directives::builtin(PLUGIN_ERROR, Span { start: 0, end: 0 }, msg),
                error_severity,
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
    let configure = Value::object([("rules", Value::Object(options))]);
    if let Err(e) = host.call("configure", configure, no_requests) {
        let msg = format!("the plugin host failed: {}", scrub(&e, base));
        diags.push((
            directives::builtin(PLUGIN_ERROR, Span { start: 0, end: 0 }, msg),
            error_severity,
        ));
        return Ok(Loaded {
            registry,
            plugins: None,
            config_diagnostics: diags,
            some_failed: true,
        });
    }
    Ok(Loaded {
        registry,
        plugins: Some(Plugins {
            host,
            send_tree: true,
            crash_reported: false,
        }),
        config_diagnostics: diags,
        some_failed,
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

/// Lints one file: built-in rules plus the enabled plugin rules. `path` is shown to rules as
/// `ctx.path`; `file` is what the type backend is asked about.
pub fn lint(
    plugins: Option<&mut Plugins>,
    path: &str,
    file: &Path,
    source: &str,
    registry: &Registry,
    settings: &Settings,
    types: &mut dyn TypeBackend,
) -> Vec<Reported> {
    lint_tree(
        plugins,
        path,
        file,
        &syntax_api::parse(source),
        registry,
        settings,
        types,
    )
}

/// [`lint`] over an already parsed tree.
pub fn lint_tree(
    plugins: Option<&mut Plugins>,
    path: &str,
    file: &Path,
    tree: &Tree,
    registry: &Registry,
    settings: &Settings,
    types: &mut dyn TypeBackend,
) -> Vec<Reported> {
    super::lint_tree(tree, registry, settings, |tree, _| match plugins {
        Some(p) => run_plugins(p, path, file, tree, registry, settings, types),
        None => Vec::new(),
    })
}

/// [`lint`] with fixes applied, as [`super::lint_and_fix`].
pub fn lint_and_fix(
    mut plugins: Option<&mut Plugins>,
    path: &str,
    file: &Path,
    source: &str,
    registry: &Registry,
    settings: &Settings,
    types: &mut dyn TypeBackend,
) -> Fixed {
    super::fix_loop(source, |text| {
        lint(
            plugins.as_deref_mut(),
            path,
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
    path: &str,
    file: &Path,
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
        ("path", Value::from(path)),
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
                Ok(match types.query(file, &Query::TypeOf(span)) {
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
                Ok(Value::from(match types.query(file, &q) {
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
