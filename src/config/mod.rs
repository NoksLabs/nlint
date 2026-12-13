//! `nlint.json`: read as JSONC through [`crate::json`].
//!
//! ```jsonc
//! {
//!   "plugins": ["./plugins/local.ts"],
//!   "types": "rust-analyzer",
//!   "rules": { "nlint/unwrap-used": "error", "nlint/dbg-macro": ["warn", { "any": "options" }] },
//!   "overrides": [{ "files": ["tests/**"], "rules": { "nlint/unwrap-used": "off" } }],
//!   "ignore": ["generated/", "*.pb.rs"],
//!   "patterns": [{ "id": "local/no-unwrap", "pattern": "$X.unwrap()", "message": "..." }],
//!   "macros": { "logArgs": ["log::info", "tracing::debug"], "json": ["serde_json::json"] }
//! }
//! ```
//!
//! A rule setting is a severity (`"off"`, `"warn"`, `"error"`) or `[severity, options]`.
//! Overrides apply in order to files matching any of their `files` globs; later ones win.
//! Globs are relative to the directory of the config file (see [`glob`]).
//! `types` is `"rust-analyzer"` or `"none"` (the default); `nlint check --types` overrides it.
//! `patterns` holds pattern rules
//! (see [`patterns`]). `macros` lists macros by body shape (`exprArgs`, `logArgs`, `json`,
//! `message`, `items`, `stmts`, `holes`: [`crate::syntax::Shape::CONFIG`]), whose bodies are
//! parsed so that rules, patterns, flows and plugins see inside them (see [`MacroPaths`]).
//! Unknown keys are errors.

pub mod glob;
pub mod patterns;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use crate::engine::directives::{builtin, deprecated_message, unknown_message};
use crate::engine::rules::{DEPRECATED_RULE, UNKNOWN_RULE};
use crate::engine::{Registry, Reported, Settings, Severity, Span};
use crate::json::{self, ParseOptions, Value};
use crate::pattern::PatternRule;
use crate::syntax::MacroPaths;

pub use glob::Glob;

pub const FILE_NAME: &str = "nlint.json";

/// Directories skipped while walking, in addition to `ignore`.
pub const DEFAULT_IGNORE: [&str; 3] = [".git/", "target/", "node_modules/"];

#[derive(Clone, Debug, PartialEq)]
pub struct RuleSetting {
    pub name: String,
    pub severity: Severity,
    pub options: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Override {
    pub files: Vec<Glob>,
    pub rules: Vec<RuleSetting>,
}

#[derive(Clone, Debug, Default)]
pub struct Config {
    /// The file this was read from; `None` for the default config.
    pub path: Option<PathBuf>,
    /// The raw text, used to point at rule names in diagnostics.
    pub source: String,
    pub plugins: Vec<String>,
    pub types: Option<Value>,
    pub rules: Vec<RuleSetting>,
    pub overrides: Vec<Override>,
    pub ignore: Vec<Glob>,
    /// Pattern rules, in config order.
    pub patterns: Vec<Arc<PatternRule>>,
    /// `macros`: macros overlaid on top of the std list, by body shape.
    pub macros: Arc<MacroPaths>,
    /// [`Config::settings_for`] by which overrides and pattern `files` match, shared by the
    /// threads of a run.
    settings_cache: Arc<Mutex<HashMap<Vec<u64>, Settings>>>,
    /// The distinct `files` lists of the pattern rules, so that rules sharing one are matched
    /// once per file.
    pattern_groups: Arc<OnceLock<FilesGroups>>,
}

/// The pattern rules grouped by their `files` list.
#[derive(Debug, Default)]
struct FilesGroups {
    /// One pattern rule (by index) for each distinct non-empty `files` list.
    lists: Vec<usize>,
    /// The group of each pattern rule; `None` when its `files` is empty (it runs everywhere).
    of_pattern: Vec<Option<usize>>,
}

impl FilesGroups {
    fn of(patterns: &[Arc<PatternRule>]) -> FilesGroups {
        // Keyed by the glob texts: a glob is compiled from its text alone.
        let mut by_files: HashMap<Vec<&str>, usize> = HashMap::new();
        let mut groups = FilesGroups::default();
        for (i, p) in patterns.iter().enumerate() {
            let group = (!p.files.is_empty()).then(|| {
                let key = p.files.iter().map(|g| g.source.as_str()).collect();
                *by_files.entry(key).or_insert_with(|| {
                    groups.lists.push(i);
                    groups.lists.len() - 1
                })
            });
            groups.of_pattern.push(group);
        }
        groups
    }
}

/// Reads and parses a config file. Errors are prefixed with the path.
pub fn load(path: &Path) -> Result<Config, String> {
    let shown = path.display().to_string().replace('\\', "/");
    let src = fs::read_to_string(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("{shown}: no such file or directory"),
        _ => format!("{shown}: {e}"),
    })?;
    let mut config = parse(&src).map_err(|e| format!("{shown}: {e}"))?;
    config.path = Some(path.to_path_buf());
    Ok(config)
}

/// Parses config text.
pub fn parse(src: &str) -> Result<Config, String> {
    let value = json::parse_with(src, ParseOptions::JSONC).map_err(|e| e.to_string())?;
    let Value::Object(members) = value else {
        return Err("expected an object at the top level".to_string());
    };
    let mut config = Config {
        source: src.to_string(),
        ..Config::default()
    };
    let mut pattern_value = None;
    for (key, v) in members {
        match key.as_str() {
            "$schema" => {}
            "plugins" => config.plugins = strings(&v, "plugins")?,
            "types" => match v.as_str() {
                Some("rust-analyzer" | "none") => config.types = Some(v),
                _ => return Err("`types`: expected \"rust-analyzer\" or \"none\"".to_string()),
            },
            "rules" => config.rules = rule_settings(&v, "rules")?,
            "ignore" => config.ignore = globs(&v, "ignore")?,
            // Compiled below, once `macros` is known.
            "patterns" => pattern_value = Some(v),
            "macros" => config.macros = Arc::new(macros(&v)?),
            "overrides" => {
                let Value::Array(items) = v else {
                    return Err("`overrides`: expected an array".to_string());
                };
                for (i, item) in items.iter().enumerate() {
                    let at = format!("overrides[{i}]");
                    let Value::Object(fields) = item else {
                        return Err(format!("`{at}`: expected an object"));
                    };
                    let mut files = None;
                    let mut rules = Vec::new();
                    for (k, fv) in fields {
                        match k.as_str() {
                            "files" => files = Some(globs(fv, &format!("{at}.files"))?),
                            "rules" => rules = rule_settings(fv, &format!("{at}.rules"))?,
                            other => return Err(format!("`{at}`: unknown key `{other}`")),
                        }
                    }
                    let files = files.ok_or_else(|| format!("`{at}`: missing `files`"))?;
                    config.overrides.push(Override { files, rules });
                }
            }
            other => return Err(format!("unknown key `{other}`")),
        }
    }
    if let Some(v) = pattern_value {
        config.patterns = patterns::parse(&v, src, &config.macros)?;
    }
    Ok(config)
}

/// `{"exprArgs": ["anyhow::bail", ...], "json": ["serde_json::json"], ...}`: one key per
/// shape of [`crate::syntax::Shape::CONFIG`]. A path may appear under several keys.
fn macros(v: &Value) -> Result<MacroPaths, String> {
    let Value::Object(members) = v else {
        return Err("`macros`: expected an object".to_string());
    };
    let mut out = MacroPaths::default();
    for (k, mv) in members {
        let Some(&(_, shape)) = crate::syntax::Shape::CONFIG.iter().find(|(n, _)| *n == k) else {
            return Err(format!("`macros`: unknown key `{k}`"));
        };
        if !matches!(mv, Value::Array(_)) {
            return Err(format!("`macros.{k}`: expected an array of strings"));
        }
        let paths = strings(mv, &format!("macros.{k}"))?;
        out.add(shape, &paths)
            .map_err(|e| format!("`macros.{k}`: {e}"))?;
    }
    Ok(out)
}

fn strings(v: &Value, at: &str) -> Result<Vec<String>, String> {
    match v {
        Value::String(s) => Ok(vec![s.clone()]),
        Value::Array(items) => items
            .iter()
            .map(|i| match i {
                Value::String(s) => Ok(s.clone()),
                _ => Err(format!("`{at}`: expected strings")),
            })
            .collect(),
        _ => Err(format!("`{at}`: expected a string or an array of strings")),
    }
}

fn globs(v: &Value, at: &str) -> Result<Vec<Glob>, String> {
    strings(v, at)?
        .iter()
        .map(|s| Glob::new(s).map_err(|e| format!("`{at}`: {e}")))
        .collect()
}

fn rule_settings(v: &Value, at: &str) -> Result<Vec<RuleSetting>, String> {
    let Value::Object(members) = v else {
        return Err(format!("`{at}`: expected an object"));
    };
    let bad = |name: &str| {
        format!("`{at}.{name}`: expected \"off\", \"warn\", \"error\" or [severity, options]")
    };
    members
        .iter()
        .map(|(name, setting)| {
            let (sev, options) = match setting {
                Value::String(s) => (s.as_str(), None),
                Value::Array(items) => match items.as_slice() {
                    [Value::String(s)] => (s.as_str(), None),
                    [Value::String(s), opts] => (s.as_str(), Some(opts.clone())),
                    _ => return Err(bad(name)),
                },
                _ => return Err(bad(name)),
            };
            let severity = Severity::parse(sev).ok_or_else(|| bad(name))?;
            Ok(RuleSetting {
                name: name.clone(),
                severity,
                options,
            })
        })
        .collect()
}

impl Config {
    /// Settings for the file at `rel` (relative to the config directory, `/`-separated).
    ///
    /// The settings depend only on which overrides match `rel` and which pattern rules'
    /// `files` exclude it, so files that agree on both share one `Settings`, built the first
    /// time and cached in the config. This relies on a config not changing after [`parse`],
    /// which is the only place that sets its fields.
    pub fn settings_for(&self, rel: &str) -> Settings {
        let groups = self
            .pattern_groups
            .get_or_init(|| FilesGroups::of(&self.patterns));
        let n = self.overrides.len() + groups.lists.len();
        let mut key = vec![0u64; n.div_ceil(64)];
        let mut set = |i: usize| key[i / 64] |= 1 << (i % 64);
        for (i, o) in self.overrides.iter().enumerate() {
            if o.files.iter().any(|g| g.matches(rel, false)) {
                set(i);
            }
        }
        // Bit set: the pattern rules of that `files` list do not run on `rel`.
        let first = self.overrides.len();
        for (i, &p) in groups.lists.iter().enumerate() {
            if !self.patterns[p].files.iter().any(|g| g.matches(rel, false)) {
                set(first + i);
            }
        }
        let mut cache = self
            .settings_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(s) = cache.get(&key) {
            return s.clone();
        }
        let has = |i: usize| key[i / 64] & (1 << (i % 64)) != 0;
        let mut severities = HashMap::new();
        let mut options = HashMap::new();
        // As in ESLint, a setting without options keeps the options set before it.
        let mut apply = |rules: &[RuleSetting]| {
            for r in rules {
                severities.insert(r.name.clone(), r.severity);
                if let Some(o) = &r.options {
                    options.insert(r.name.clone(), o.clone());
                }
            }
        };
        apply(&self.rules);
        for (i, o) in self.overrides.iter().enumerate() {
            if has(i) {
                apply(&o.rules);
            }
        }
        // A pattern rule's `files` limits where it runs, whatever the settings say.
        for (p, group) in self.patterns.iter().zip(&groups.of_pattern) {
            if group.is_some_and(|g| has(first + g)) {
                severities.insert(p.id.clone(), Severity::Off);
            }
        }
        let settings = Settings::new(severities, options, Arc::clone(&self.macros));
        cache.insert(key, settings.clone());
        settings
    }

    /// Whether the walk skips `rel`. [`DEFAULT_IGNORE`] applies to directories only.
    pub fn is_ignored(&self, rel: &str, is_dir: bool) -> bool {
        static DEFAULTS: LazyLock<Vec<Glob>> = LazyLock::new(|| {
            DEFAULT_IGNORE
                .iter()
                .filter_map(|p| Glob::new(p).ok())
                .collect()
        });
        DEFAULTS.iter().any(|g| g.matches(rel, is_dir))
            || self.ignore.iter().any(|g| g.matches(rel, is_dir))
    }

    /// `unknown-rule` and `deprecated-rule` reports for rule names in this config, pointing
    /// at the quoted name in the config text. Severities come from the top-level `rules`.
    pub fn check_rule_names(&self, registry: &Registry) -> Vec<Reported> {
        let settings = self.settings_for("");
        let mut out = Vec::new();
        // Settings in order (top-level `rules`, then each override's) and the keys of those
        // objects in the text, in the same order.
        let (top, nested) = rule_keys(&self.source);
        let n_nested: usize = self.overrides.iter().map(|o| o.rules.len()).sum();
        let spans: Vec<Span> = if top.len() == self.rules.len() && nested.len() == n_nested {
            top.into_iter().chain(nested).collect()
        } else {
            Vec::new()
        };
        let names = self
            .rules
            .iter()
            .chain(self.overrides.iter().flat_map(|o| &o.rules));
        for (i, r) in names.enumerate() {
            let span = spans.get(i).copied().unwrap_or(Span { start: 0, end: 0 });
            let (rule, message) = match registry.get(&r.name) {
                None => (UNKNOWN_RULE, unknown_message(&r.name)),
                Some(rule) if rule.meta.replaced_by.is_some() => (
                    DEPRECATED_RULE,
                    deprecated_message(&r.name, rule.meta.replaced_by.as_deref()),
                ),
                Some(_) => continue,
            };
            let severity = settings.severity(registry, rule);
            if severity != Severity::Off {
                out.push((builtin(rule, span, message), severity));
            }
        }
        out.sort_by_key(|(d, _)| d.span);
        out
    }
}

/// Spans of the quoted keys of the top-level `rules` object and of `overrides[].rules`, in
/// text order. Comments and string contents are skipped, so a rule name that also appears
/// in a comment, a message or an option is not mistaken for the setting.
fn rule_keys(src: &str) -> (Vec<Span>, Vec<Span>) {
    // The key that opened each enclosing container (`None` for arrays and the top object).
    let mut stack: Vec<Option<String>> = Vec::new();
    let mut last_key: Option<String> = None;
    let (mut top, mut nested) = (Vec::new(), Vec::new());
    let b = src.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                i = src[i..].find('\n').map_or(b.len(), |n| i + n);
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = src[i + 2..].find("*/").map_or(b.len(), |n| i + 2 + n + 2);
                continue;
            }
            b'"' => {
                let start = i;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                let end = (i + 1).min(b.len());
                i = end;
                // A key when the next significant character is `:`.
                let rest = src[end..].trim_start();
                if rest.starts_with(':') {
                    let key = src[start + 1..end.saturating_sub(1).max(start + 1)].to_string();
                    let span = Span {
                        start: start as u32,
                        end: end as u32,
                    };
                    let in_rules = stack.last().is_some_and(|k| k.as_deref() == Some("rules"));
                    if in_rules && stack.len() == 2 {
                        top.push(span);
                    } else if in_rules
                        && stack.len() == 4
                        && stack[1].as_deref() == Some("overrides")
                    {
                        nested.push(span);
                    }
                    last_key = Some(key);
                }
                continue;
            }
            b'{' => stack.push(last_key.take()),
            b'[' => stack.push(last_key.take()),
            b'}' | b']' => {
                stack.pop();
                last_key = None;
            }
            b',' => last_key = None,
            _ => {}
        }
        i += 1;
    }
    (top, nested)
}
