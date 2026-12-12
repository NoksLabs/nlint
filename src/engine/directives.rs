//! Suppression comments:
//!
//! ```text
//! // nlint-disable-next-line a, b -- reason
//! foo(); // nlint-disable-line a
//! // nlint-disable a          (until a matching `nlint-enable a` or the end of the file)
//! // nlint-enable a
//! // nlint-disable-file a     (anywhere in the file)
//! ```
//!
//! No rule list means every rule. Text after `--` is a free-form reason. Block comments work
//! too; doc comments (`///`, `//!`, `/** */`, `/*! */`) are never directives.
//!
//! `nlint-enable a` closes earlier `nlint-disable` comments that name `a`; it does not punch a
//! hole into a blanket `nlint-disable`. `nlint-enable` without names closes everything open.
//!
//! Parsing follows oxc's `crates/oxc_linter/src/disable_directives.rs` (`match_directive`,
//! `collect_rule_names`, `compute_comment_fix_span`), adapted to Rust comments.

use std::collections::BTreeSet;

use super::rules::{DEPRECATED_RULE, Registry, UNKNOWN_RULE, UNUSED_DIRECTIVE};
use super::{Diagnostic, Edit, Fix, LineIndex, Severity, Span};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectiveKind {
    DisableNextLine,
    DisableLine,
    Disable,
    Enable,
    DisableFile,
}

impl DirectiveKind {
    pub fn name(self) -> &'static str {
        match self {
            DirectiveKind::DisableNextLine => "nlint-disable-next-line",
            DirectiveKind::DisableLine => "nlint-disable-line",
            DirectiveKind::Disable => "nlint-disable",
            DirectiveKind::Enable => "nlint-enable",
            DirectiveKind::DisableFile => "nlint-disable-file",
        }
    }
}

#[derive(Clone, Debug)]
pub struct RuleRef {
    pub name: String,
    pub span: Span,
    pub used: bool,
}

#[derive(Clone, Debug)]
pub struct Directive {
    pub kind: DirectiveKind,
    /// The whole comment, delimiters included.
    pub comment: Span,
    /// Empty means every rule.
    pub rules: Vec<RuleRef>,
    pub reason: Option<String>,
    /// For a rule-less directive: whether it suppressed (or, for `enable`, closed) anything.
    pub used: bool,
}

/// Finds the directives among `comments` (spans of comment tokens in `source`).
pub fn parse(source: &str, comments: &[Span]) -> Vec<Directive> {
    comments
        .iter()
        .filter_map(|&span| parse_comment(&source[span.start as usize..span.end as usize], span))
        .collect()
}

fn parse_comment(text: &str, span: Span) -> Option<Directive> {
    let body = if let Some(rest) = text.strip_prefix("//") {
        if (rest.starts_with('/') && !rest.starts_with("//")) || rest.starts_with('!') {
            return None;
        }
        rest
    } else {
        let rest = text.strip_prefix("/*")?.strip_suffix("*/")?;
        if (rest.starts_with('*') && !rest.starts_with("**")) || rest.starts_with('!') {
            return None;
        }
        rest
    };
    let body_start = span.start as usize + 2;
    let trimmed = body.trim_start();
    let mut offset = body_start + (body.len() - trimmed.len());
    let rest = trimmed.strip_prefix("nlint-")?;
    offset += "nlint-".len();
    let is_end = |s: &str| s.is_empty() || s.starts_with(char::is_whitespace);
    let (kind, rest) = [
        ("disable-next-line", DirectiveKind::DisableNextLine),
        ("disable-line", DirectiveKind::DisableLine),
        ("disable-file", DirectiveKind::DisableFile),
        ("disable", DirectiveKind::Disable),
        ("enable", DirectiveKind::Enable),
    ]
    .into_iter()
    .find_map(|(word, kind)| {
        rest.strip_prefix(word)
            .filter(|r| is_end(r))
            .map(|r| (kind, r))
    })?;
    offset += trimmed.len() - "nlint-".len() - rest.len();
    let (list, reason) = match rest.find("--") {
        Some(i) => {
            let reason = rest[i + 2..].trim();
            (&rest[..i], (!reason.is_empty()).then(|| reason.to_string()))
        }
        None => (rest, None),
    };
    let mut rules = Vec::new();
    let mut start = None;
    for (i, c) in list
        .char_indices()
        .chain(std::iter::once((list.len(), ' ')))
    {
        if c == ',' || c.is_whitespace() {
            if let Some(s) = start.take() {
                rules.push(RuleRef {
                    name: list[s..i].to_string(),
                    span: Span {
                        start: (offset + s) as u32,
                        end: (offset + i) as u32,
                    },
                    used: false,
                });
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    Some(Directive {
        kind,
        comment: span,
        rules,
        reason,
        used: false,
    })
}

/// A diagnostic with its resolved severity.
pub type Reported = (Diagnostic, Severity);

/// Drops the diagnostics that `directives` suppress and adds the built-in reports
/// (`unused-directive`, `unknown-rule`, `deprecated-rule`) whose severity is not `Off`.
///
/// A disabling directive is not reported as unused for a rule in `not_run` (an enabled rule
/// that did not run on this file), nor, when `not_run` is not empty, one without rule names.
pub fn apply(
    source: &str,
    lines: &LineIndex,
    directives: &mut [Directive],
    diagnostics: Vec<Reported>,
    not_run: &BTreeSet<String>,
    registry: &Registry,
    severity_of: &dyn Fn(&str) -> Severity,
) -> Vec<Reported> {
    // `nlint-disable` ranges: (directive, rule index or None for all, start, end).
    let mut ranges: Vec<(usize, Option<usize>, u32, u32)> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let eof = source.len() as u32;
    for d in 0..directives.len() {
        match directives[d].kind {
            DirectiveKind::Disable => {
                let at = directives[d].comment.end;
                if directives[d].rules.is_empty() {
                    ranges.push((d, None, at, eof));
                    open.push(ranges.len() - 1);
                } else {
                    for r in 0..directives[d].rules.len() {
                        ranges.push((d, Some(r), at, eof));
                        open.push(ranges.len() - 1);
                    }
                }
            }
            DirectiveKind::Enable => {
                let at = directives[d].comment.start;
                if directives[d].rules.is_empty() {
                    directives[d].used = !open.is_empty();
                    for &o in &open {
                        ranges[o].3 = at;
                    }
                    open.clear();
                    continue;
                }
                for r in 0..directives[d].rules.len() {
                    let name = directives[d].rules[r].name.clone();
                    open.retain(|&o| {
                        let (od, or, _, _) = ranges[o];
                        let closes = or.is_some_and(|i| directives[od].rules[i].name == name);
                        if closes {
                            ranges[o].3 = at;
                            directives[d].rules[r].used = true;
                        }
                        !closes
                    });
                }
            }
            _ => {}
        }
    }

    let mut kept = Vec::new();
    for (diag, severity) in diagnostics {
        let line = lines.line(diag.span.start);
        let mut suppressed = false;
        for d in directives.iter_mut() {
            let applies = match d.kind {
                DirectiveKind::DisableFile => true,
                DirectiveKind::DisableLine => lines.line(d.comment.start) == line,
                DirectiveKind::DisableNextLine => lines.line(d.comment.end) + 1 == line,
                DirectiveKind::Disable | DirectiveKind::Enable => false,
            };
            if applies {
                suppressed |= mark(d, None, &diag.rule);
            }
        }
        for &(d, r, start, end) in &ranges {
            if start <= diag.span.start && diag.span.start < end {
                suppressed |= mark(&mut directives[d], Some(r), &diag.rule);
            }
        }
        if !suppressed {
            kept.push((diag, severity));
        }
    }

    let unknown_sev = severity_of(UNKNOWN_RULE);
    let deprecated_sev = severity_of(DEPRECATED_RULE);
    let unused_sev = severity_of(UNUSED_DIRECTIVE);
    for d in directives.iter() {
        let mut checked = Vec::new();
        for (i, r) in d.rules.iter().enumerate() {
            match registry.get(&r.name) {
                None => {
                    if unknown_sev != Severity::Off {
                        kept.push((
                            builtin(UNKNOWN_RULE, r.span, unknown_message(&r.name)),
                            unknown_sev,
                        ));
                    }
                }
                Some(rule) if rule.meta.replaced_by.is_some() => {
                    if deprecated_sev != Severity::Off {
                        let msg = deprecated_message(&r.name, rule.meta.replaced_by.as_deref());
                        kept.push((builtin(DEPRECATED_RULE, r.span, msg), deprecated_sev));
                    }
                }
                Some(_) => checked.push(i),
            }
        }
        if unused_sev == Severity::Off {
            continue;
        }
        let verb = if d.kind == DirectiveKind::Enable {
            "re-enabled nothing"
        } else {
            "suppressed nothing"
        };
        if d.rules.is_empty() {
            if !d.used && (not_run.is_empty() || d.kind == DirectiveKind::Enable) {
                kept.push((unused_whole(source, d, verb), unused_sev));
            }
            continue;
        }
        let unused: Vec<usize> = checked
            .iter()
            .copied()
            .filter(|&i| {
                !d.rules[i].used
                    && (d.kind == DirectiveKind::Enable || !not_run.contains(&d.rules[i].name))
            })
            .collect();
        if unused.is_empty() {
            continue;
        }
        if unused.len() == d.rules.len() {
            kept.push((unused_whole(source, d, verb), unused_sev));
            continue;
        }
        for i in unused {
            let r = &d.rules[i];
            let span = if i > 0 {
                Span {
                    start: d.rules[i - 1].span.end,
                    end: r.span.end,
                }
            } else {
                Span {
                    start: r.span.start,
                    end: d.rules[1].span.start,
                }
            };
            let mut diag = builtin(
                UNUSED_DIRECTIVE,
                r.span,
                format!("`{}` in this `{}` comment {verb}", r.name, d.kind.name()),
            );
            diag.fix = Some(Fix {
                message: format!("remove `{}`", r.name),
                edits: vec![Edit {
                    span,
                    text: String::new(),
                }],
            });
            kept.push((diag, unused_sev));
        }
    }
    kept
}

/// Marks `d` used if it covers `rule`. `which` selects one rule of a range entry
/// (`Some(None)` is a blanket range); `None` means any rule of the directive.
fn mark(d: &mut Directive, which: Option<Option<usize>>, rule: &str) -> bool {
    match which {
        Some(None) => {
            d.used = true;
            true
        }
        Some(Some(i)) => {
            let hit = d.rules[i].name == rule;
            d.rules[i].used |= hit;
            hit
        }
        None if d.rules.is_empty() => {
            d.used = true;
            true
        }
        None => {
            let mut hit = false;
            for r in d.rules.iter_mut().filter(|r| r.name == rule) {
                r.used = true;
                hit = true;
            }
            hit
        }
    }
}

pub fn unknown_message(name: &str) -> String {
    format!("unknown rule `{name}`")
}

pub fn deprecated_message(name: &str, replaced_by: Option<&str>) -> String {
    match replaced_by {
        Some(new) => format!("rule `{name}` is deprecated; use `{new}`"),
        None => format!("rule `{name}` is deprecated"),
    }
}

pub fn builtin(rule: &str, span: Span, message: String) -> Diagnostic {
    Diagnostic {
        rule: rule.to_string(),
        span,
        message,
        labels: Vec::new(),
        fix: None,
        suggestions: Vec::new(),
    }
}

fn unused_whole(source: &str, d: &Directive, verb: &str) -> Diagnostic {
    let mut diag = builtin(
        UNUSED_DIRECTIVE,
        d.comment,
        format!("unused `{}` comment: it {verb}", d.kind.name()),
    );
    diag.fix = Some(Fix {
        message: "remove the comment".to_string(),
        edits: vec![Edit {
            span: comment_removal_span(source, d.comment),
            text: String::new(),
        }],
    });
    diag
}

/// The whole line (with its newline) when the comment is alone on it; the comment plus the
/// blanks before it when it trails code; otherwise the comment plus the blanks after it.
fn comment_removal_span(source: &str, comment: Span) -> Span {
    let start = comment.start as usize;
    // A line comment token ends before `\n` but includes the `\r` of a CRLF line ending, which
    // must stay with the line.
    let end = match source[..comment.end as usize].strip_suffix('\r') {
        Some(s) => s.len(),
        None => comment.end as usize,
    };
    let line_start = source[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = source[end..]
        .find('\n')
        .map_or(source.len(), |i| end + i + 1);
    let before = &source[line_start..start];
    let after = source[end..line_end].trim_end_matches(['\r', '\n']);
    if before.trim().is_empty() && after.trim().is_empty() {
        return Span {
            start: line_start as u32,
            end: line_end as u32,
        };
    }
    if after.trim().is_empty() {
        let ws = before.len() - before.trim_end().len();
        return Span {
            start: (start - ws) as u32,
            end: end as u32,
        };
    }
    // Code follows on the same line: also take the blanks after the comment.
    let ws = after.len() - after.trim_start_matches([' ', '\t']).len();
    Span {
        start: comment.start,
        end: (end + ws) as u32,
    }
}
