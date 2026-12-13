//! Rule registry, dispatch, directives, severity, fixer and output.
//!
//! [`lint`] runs every enabled rule over a parsed file, dispatching each rule only to the node
//! kinds it declares (`NodeIndex::of_kind`, skipping rules whose kinds are absent, as oxc does),
//! then applies directives and adds the built-in reports. Node rules walk the main tree with the
//! macro overlay spliced in ([`crate::syntax::Overlay::merged`]), so they see inside
//! `assert!`, `println!`, `vec!` and the configured macros. The merged tree is built only when it
//! can change a result (see `needs_merge`). [`lint_and_fix`] repeats that with
//! the fixer for up to [`fixer::MAX_PASSES`] passes, and drops a pass whose fixes add syntax
//! errors.

pub mod directives;
pub mod fixer;
pub mod flow_rules;
pub mod output;
pub mod plugins;
pub mod rules;
pub mod syntax_api;

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};

pub use rules::{Registry, Rule};
pub use syntax_api::Kind;

/// A byte range in UTF-8 source, `start..end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Off,
    Warn,
    Error,
}

/// Replace `span` with `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub span: Span,
    pub text: String,
}

/// A set of edits applied together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub message: String,
    pub edits: Vec<Edit>,
}

/// A secondary span with its own message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub span: Span,
    pub message: String,
}

/// What a rule reports. Severity and directives are applied by the engine afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub rule: String,
    pub span: Span,
    pub message: String,
    pub labels: Vec<Label>,
    pub fix: Option<Fix>,
    pub suggestions: Vec<Fix>,
}

/// Which kind of fix a rule may offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixKind {
    None,
    Fix,
    Suggestion,
    Dangerous,
}

/// Extra inputs a rule needs beyond the syntax tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    pub types: bool,
    pub flows: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleMeta {
    pub name: String,
    pub group: String,
    pub default_severity: Severity,
    pub fix: FixKind,
    pub needs: Needs,
    /// Node kinds the rule visits. The rule is skipped when none are present.
    pub kinds: Vec<Kind>,
    pub replaced_by: Option<String>,
    pub docs: String,
}

impl Severity {
    pub fn parse(s: &str) -> Option<Severity> {
        match s {
            "off" => Some(Severity::Off),
            "warn" => Some(Severity::Warn),
            "error" => Some(Severity::Error),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Off => "off",
            Severity::Warn => "warn",
            Severity::Error => "error",
        }
    }
}

/// Byte offset to line and column.
pub struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    pub fn new(source: &str) -> LineIndex {
        let mut starts = vec![0];
        starts.extend(source.match_indices('\n').map(|(i, _)| i as u32 + 1));
        LineIndex { starts }
    }

    /// Number of lines (a final line without a newline counts; an empty text has one line).
    pub fn line_count(&self) -> u32 {
        self.starts.len() as u32
    }

    /// Byte offset where 0-based `line` starts.
    pub fn start(&self, line: u32) -> u32 {
        self.starts[line as usize]
    }

    /// 0-based line of `offset`.
    pub fn line(&self, offset: u32) -> u32 {
        (self.starts.partition_point(|&s| s <= offset) - 1) as u32
    }

    /// 1-based line and 1-based column in Unicode scalar values. A byte order mark at the
    /// start of the file is not counted, as editors do not show it.
    pub fn line_col(&self, source: &str, offset: u32) -> (u32, u32) {
        let line = self.line(offset);
        let mut start = self.starts[line as usize] as usize;
        if line == 0 && source.starts_with('\u{feff}') && offset as usize >= 3 {
            start = 3;
        }
        let end = (offset as usize).min(source.len());
        let col = source
            .get(start..end)
            .map_or(end - start, |s| s.chars().count());
        (line + 1, col as u32 + 1)
    }
}

/// Rule settings for one file: explicit severities over each rule's default, rule options
/// (top level, then matching overrides) and the configured macros.
///
/// Files whose overrides match the same way share one `Settings` (see
/// [`crate::config::Config::settings_for`]); cloning it copies four pointers.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub severities: Arc<HashMap<String, Severity>>,
    /// Options by rule name, from `["warn", options]` settings.
    pub options: Arc<HashMap<String, crate::json::Value>>,
    /// `macros` from `nlint.json` (by body shape): overlaid like the std macros.
    pub macros: Arc<crate::syntax::MacroPaths>,
    /// The severity of every rule of a registry, by position in [`Registry::rules`], filled
    /// on first use. Shared by the clones, so it is computed once per distinct settings.
    resolved: Arc<OnceLock<Resolved>>,
}

/// [`Settings::resolved`] for one registry, recognised by the address and length of its
/// rule list.
#[derive(Debug)]
struct Resolved {
    rules: usize,
    len: usize,
    severities: Vec<Severity>,
}

/// Equal when the settings are; the cache of resolved severities is not compared.
impl PartialEq for Settings {
    fn eq(&self, other: &Settings) -> bool {
        self.severities == other.severities
            && self.options == other.options
            && self.macros == other.macros
    }
}

impl Settings {
    pub fn new(
        severities: HashMap<String, Severity>,
        options: HashMap<String, crate::json::Value>,
        macros: Arc<crate::syntax::MacroPaths>,
    ) -> Settings {
        Settings {
            severities: Arc::new(severities),
            options: Arc::new(options),
            macros,
            resolved: Arc::default(),
        }
    }

    pub fn severity(&self, registry: &Registry, rule: &str) -> Severity {
        match self.severities.get(rule) {
            Some(&s) => s,
            None => registry
                .get(rule)
                .map_or(Severity::Off, |r| r.meta.default_severity),
        }
    }

    /// [`Settings::severity`] of every rule of `registry`, in [`Registry::rules`] order.
    /// Computed once for the first registry it is asked about; a different registry (one
    /// run uses only one) gets a fresh list.
    pub fn resolved(&self, registry: &Registry) -> Cow<'_, [Severity]> {
        let compute = || -> Vec<Severity> {
            registry
                .rules
                .iter()
                .map(|r| self.severity(registry, &r.meta.name))
                .collect()
        };
        let (rules, len) = (registry.rules.as_ptr() as usize, registry.rules.len());
        let cached = self.resolved.get_or_init(|| Resolved {
            rules,
            len,
            severities: compute(),
        });
        if cached.rules == rules && cached.len == len {
            Cow::Borrowed(&cached.severities)
        } else {
            Cow::Owned(compute())
        }
    }
}

/// A diagnostic with its resolved severity.
pub type Reported = directives::Reported;

/// Lints `source`: rules, then directives and built-in reports. Sorted by position.
pub fn lint(
    source: &str,
    edition: syntax_api::Edition,
    registry: &Registry,
    settings: &Settings,
) -> Vec<Reported> {
    let parse = syntax_api::parse_with(source, edition, &settings.macros);
    lint_tree(&parse, registry, settings, |_, _, _| Extra::default())
}

/// What the plugin rules add to a lint of one file.
#[derive(Debug, Default)]
pub struct Extra {
    pub diagnostics: Vec<Reported>,
    /// Enabled rules that did not run on this file (type-aware rules without types, plugin
    /// rules after a host failure). Directives that name them are neither reported as unused
    /// nor removed: nothing is known about what they suppress.
    pub not_run: BTreeSet<String>,
}

/// [`lint`] over a parsed file, adding the diagnostics of `extra` (plugin rules) before
/// directives are applied. Pattern rules also match in `parse.overlay` (macro arguments); node
/// rules and `extra` get the main tree with the overlay spliced in, and its index. `extra` also
/// gets the new ids of the main-tree and overlay nodes in that tree (`None`: nothing was
/// spliced in, the tree is the main tree).
pub fn lint_tree(
    parse: &syntax_api::Parse,
    registry: &Registry,
    settings: &Settings,
    extra: impl FnOnce(
        &syntax_api::Tree,
        &syntax_api::NodeIndex,
        Option<&syntax_api::MergeMap>,
    ) -> Extra,
) -> Vec<Reported> {
    let tree = &parse.tree;
    let severities = settings.resolved(registry);
    let patterns = registry
        .rules
        .iter()
        .zip(severities.iter())
        .any(|(r, &s)| matches!(r.check, rules::Check::Pattern(_)) && s != Severity::Off);
    let (merged, merge_map) = match needs_merge(parse, registry, &severities)
        .then(|| parse.overlay.merged_with_map(tree))
        .flatten()
    {
        Some((t, m)) => (Some(t), Some(m)),
        None => (None, None),
    };
    let merged_index = merged.as_ref().map(syntax_api::index);
    // The main tree's index serves the pattern rules, and the node rules when nothing was merged.
    let index = (patterns || merged.is_none()).then(|| syntax_api::index(tree));
    let (all, all_index) = match (&merged, &merged_index, &index) {
        (Some(t), Some(i), _) => (t, i),
        (_, _, Some(i)) => (tree, i),
        _ => unreachable!("the main index is built when nothing was merged"),
    };
    let mut raw = Vec::new();
    // One view of the file for every pattern rule, made at the first one that runs.
    let mut doc = None;
    for (rule, &severity) in registry.rules.iter().zip(severities.iter()) {
        let check = match rule.check {
            rules::Check::Node(check) => check,
            rules::Check::Pattern(i) => {
                if severity != Severity::Off
                    && let Some(index) = &index
                {
                    let doc = doc.get_or_insert_with(|| crate::pattern::Doc::new(parse));
                    let rule = &registry.patterns[i as usize];
                    let found = crate::pattern::lint_with(doc, rule, index);
                    raw.extend(found.into_iter().map(|d| (d, severity)));
                }
                continue;
            }
            _ => continue,
        };
        if severity == Severity::Off || !rule.meta.kinds.iter().any(|&k| all_index.is_present(k)) {
            continue;
        }
        let ctx = rules::Ctx {
            tree: all,
            rule: &rule.meta.name,
        };
        let mut out = Vec::new();
        for &kind in &rule.meta.kinds {
            for &node in all_index.of_kind(kind) {
                check(&ctx, node, &mut out);
            }
        }
        // A rule may only report under its own name.
        raw.extend(out.into_iter().map(|mut d| {
            d.rule.clone_from(&rule.meta.name);
            (d, severity)
        }));
    }
    let parse_error = settings.severity(registry, rules::PARSE_ERROR);
    if parse_error != Severity::Off
        && let Some(first) = parse.errors.iter().min_by_key(|e| e.offset)
    {
        let n = parse.errors.len();
        let more = match n {
            1 => String::new(),
            _ => format!(" ({} more in this file)", n - 1),
        };
        let at = Span {
            start: first.offset,
            end: first.offset,
        };
        let message = format!("syntax error: {}{more}", first.message);
        raw.push((
            directives::builtin(rules::PARSE_ERROR, at, message),
            parse_error,
        ));
    }
    let extra = extra(all, all_index, merge_map.as_ref());
    raw.extend(extra.diagnostics);
    finish(tree, raw, &extra.not_run, registry, settings)
}

/// Whether splicing the macro overlay into the main tree can change a result: an enabled plugin
/// rule (plugins walk the merged tree and query it), an enabled node rule that walks the whole
/// file (it needs flows, or visits `SOURCE_FILE`), or an enabled node rule that visits a node
/// kind present in the overlay. Otherwise every visited node is a main-tree node, and the extra
/// overlay child of a `MACRO_CALL` changes neither its span nor its other children.
fn needs_merge(parse: &syntax_api::Parse, registry: &Registry, severities: &[Severity]) -> bool {
    let overlay = &parse.overlay;
    if overlay.macros.is_empty() {
        return false;
    }
    let mut present: Vec<u64> = Vec::new();
    for &k in &overlay.node_kind {
        let k = usize::from(k);
        if present.len() <= k / 64 {
            present.resize(k / 64 + 1, 0);
        }
        present[k / 64] |= 1 << (k % 64);
    }
    let in_overlay = |k: Kind| {
        let k = usize::from(k.0);
        present
            .get(k / 64)
            .is_some_and(|w| w & (1 << (k % 64)) != 0)
    };
    registry
        .rules
        .iter()
        .zip(severities)
        .any(|(rule, &severity)| {
            let walks = match rule.check {
                rules::Check::Plugin => true,
                rules::Check::Node(_) => {
                    rule.meta.needs.flows
                        || rule
                            .meta
                            .kinds
                            .iter()
                            .any(|&k| k == syntax_api::kinds::SOURCE_FILE || in_overlay(k))
                }
                _ => false,
            };
            walks && severity != Severity::Off
        })
}

/// Spans of the comment tokens of `tree`.
pub fn comment_spans(tree: &syntax_api::Tree) -> Vec<Span> {
    let len = tree.source.len() as u32;
    (0..tree.tok_kind.len())
        .filter(|&t| Kind(tree.tok_kind[t]) == syntax_api::kinds::COMMENT)
        .map(|t| Span {
            start: tree.tok_start[t],
            end: tree.tok_start.get(t + 1).copied().unwrap_or(len),
        })
        .collect()
}

/// Applies the directives of `tree` (the main tree of the file) to `raw` and sorts. Shared by
/// [`lint`] and `nlint dev directives`. Directives that name a rule in `not_run` are never
/// reported as unused.
pub fn finish(
    tree: &syntax_api::Tree,
    raw: Vec<Reported>,
    not_run: &BTreeSet<String>,
    registry: &Registry,
    settings: &Settings,
) -> Vec<Reported> {
    let source = tree.source.as_str();
    let lines = LineIndex::new(source);
    let mut dirs = directives::parse(source, &comment_spans(tree));
    let code_lines = if dirs
        .iter()
        .any(|d| d.kind == directives::DirectiveKind::DisableNextLine)
    {
        directives::code_lines(tree, &lines)
    } else {
        Vec::new()
    };
    let severity_of = |name: &str| settings.severity(registry, name);
    let mut out = directives::apply(
        source,
        &lines,
        &code_lines,
        &mut dirs,
        raw,
        not_run,
        registry,
        &severity_of,
    );
    out.sort_by(|a, b| {
        (a.0.span, &a.0.rule, &a.0.message).cmp(&(b.0.span, &b.0.rule, &b.0.message))
    });
    out
}

/// The result of linting one file with fixes applied.
pub struct Fixed {
    /// The final text (equal to the input when nothing was fixed).
    pub source: String,
    pub fixes_applied: usize,
    /// Diagnostics of the final text.
    pub diagnostics: Vec<Reported>,
    /// Why a fix pass was dropped: its fixes added syntax errors. The text is the one before
    /// that pass.
    pub rejected: Option<String>,
}

/// Lints, applies safe fixes, and re-lints, up to [`fixer::MAX_PASSES`] fix passes.
pub fn lint_and_fix(
    source: &str,
    edition: syntax_api::Edition,
    registry: &Registry,
    settings: &Settings,
) -> Fixed {
    fix_loop(source, |text| {
        let parse = syntax_api::parse_with(text, edition, &settings.macros);
        let diags = lint_tree(&parse, registry, settings, |_, _, _| Extra::default());
        (diags, parse.errors.len())
    })
}

/// The fix loop over any lint function, which returns the diagnostics and the number of syntax
/// errors of a text: lint, apply the safe fixes that do not conflict, repeat while something
/// changed, at most [`fixer::MAX_PASSES`] times. A pass whose result has more syntax errors
/// than its input is dropped, and the loop stops there ([`Fixed::rejected`] says why).
pub fn fix_loop(source: &str, mut lint: impl FnMut(&str) -> (Vec<Reported>, usize)) -> Fixed {
    let mut text = source.to_string();
    let mut total = 0;
    let (mut diagnostics, mut errors) = lint(&text);
    let mut rejected = None;
    for _ in 0..fixer::MAX_PASSES {
        let fixes: Vec<&Fix> = diagnostics
            .iter()
            .filter_map(|(d, _)| d.fix.as_ref())
            .collect();
        if fixes.is_empty() {
            break;
        }
        let (next, taken) = fixer::apply_tracked(&text, &fixes);
        if taken.is_empty() || next == text {
            break;
        }
        let (next_diagnostics, next_errors) = lint(&next);
        if next_errors > errors {
            let mut rules: Vec<&str> = Vec::new();
            for &i in &taken {
                let fix = fixes[i];
                if let Some((d, _)) = diagnostics
                    .iter()
                    .find(|(d, _)| d.fix.as_ref() == Some(fix))
                    && !rules.contains(&d.rule.as_str())
                {
                    rules.push(&d.rule);
                }
            }
            let added = next_errors - errors;
            rejected = Some(format!(
                "{} fix{} from {} {} not applied: the result has {added} more syntax error{}",
                taken.len(),
                if taken.len() == 1 { "" } else { "es" },
                rules
                    .iter()
                    .map(|r| format!("`{r}`"))
                    .collect::<Vec<_>>()
                    .join(", "),
                if taken.len() == 1 { "was" } else { "were" },
                if added == 1 { "" } else { "s" },
            ));
            break;
        }
        total += taken.len();
        text = next;
        diagnostics = next_diagnostics;
        errors = next_errors;
    }
    Fixed {
        source: text,
        fixes_applied: total,
        diagnostics,
        rejected,
    }
}
