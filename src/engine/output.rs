//! Text and JSON output.
//!
//! Text, one diagnostic per line plus indented notes, then a summary when anything was found:
//!
//! ```text
//! src/main.rs:3:5: warning[nlint/dbg-macro]: `dbg!` left in the code
//!   suggestion: replace with `x`
//! 1 problem (0 errors, 1 warning)
//! ```
//!
//! JSON: `{"diagnostics": [...], "summary": {...}}` on one line. Spans are UTF-8 byte offsets;
//! `line` and `column` are 1-based, columns in Unicode scalar values.

use crate::json::Value;

use super::{Fix, LineIndex, Reported, Severity, Span};

/// The diagnostics of one file.
pub struct FileReport<'a> {
    /// Displayed path, `/`-separated.
    pub path: &'a str,
    pub source: &'a str,
    pub diagnostics: &'a [Reported],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub errors: usize,
    pub warnings: usize,
    /// Diagnostics with a safe fix (applied by `--fix`).
    pub fixable: usize,
    /// Fixes applied by `--fix`.
    pub fixed: usize,
}

impl Summary {
    pub fn of(files: &[FileReport<'_>], fixed: usize) -> Summary {
        let mut s = Summary {
            fixed,
            ..Summary::default()
        };
        for (d, sev) in files.iter().flat_map(|f| f.diagnostics) {
            match sev {
                Severity::Error => s.errors += 1,
                Severity::Warn => s.warnings += 1,
                Severity::Off => {}
            }
            if d.fix.is_some() {
                s.fixable += 1;
            }
        }
        s
    }
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("{n} {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// One file's report, rendered while its source was at hand, so that the source can be
/// dropped before the whole run is written.
#[derive(Debug, Default)]
pub struct Rendered {
    /// Text: the file's lines. JSON: its diagnostic objects joined by `,`, without brackets.
    pub body: String,
    pub errors: usize,
    pub warnings: usize,
    pub fixable: usize,
}

impl Rendered {
    fn count(file: &FileReport<'_>, body: String) -> Rendered {
        let s = Summary::of(std::slice::from_ref(file), 0);
        Rendered {
            body,
            errors: s.errors,
            warnings: s.warnings,
            fixable: s.fixable,
        }
    }
}

pub fn text(files: &[FileReport<'_>], summary: Summary) -> String {
    let mut out = String::new();
    for f in files {
        out.push_str(&render_text(f).body);
    }
    out.push_str(&text_summary(summary));
    out
}

/// The text lines of one file.
pub fn render_text(f: &FileReport<'_>) -> Rendered {
    let mut out = String::new();
    let lines = LineIndex::new(f.source);
    let at = |span: Span| {
        let (l, c) = lines.line_col(f.source, span.start);
        format!("{}:{l}:{c}", f.path)
    };
    for (d, sev) in f.diagnostics {
        let level = if *sev == Severity::Error {
            "error"
        } else {
            "warning"
        };
        out.push_str(&format!(
            "{}: {level}[{}]: {}\n",
            at(d.span),
            d.rule,
            d.message
        ));
        for l in &d.labels {
            out.push_str(&format!("  {}: note: {}\n", at(l.span), l.message));
        }
        if let Some(fix) = &d.fix {
            out.push_str(&format!("  fix: {}\n", fix.message));
        }
        for s in &d.suggestions {
            out.push_str(&format!("  suggestion: {}\n", s.message));
        }
    }
    Rendered::count(f, out)
}

/// The summary lines that end a text report (empty when nothing was found or fixed).
pub fn text_summary(summary: Summary) -> String {
    let mut out = String::new();
    let total = summary.errors + summary.warnings;
    if total > 0 {
        out.push_str(&format!(
            "{} ({}, {})",
            plural(total, "problem"),
            plural(summary.errors, "error"),
            plural(summary.warnings, "warning")
        ));
        if summary.fixable > 0 {
            out.push_str(&format!(", {} fixable with --fix", summary.fixable));
        }
        out.push('\n');
    }
    if summary.fixed > 0 {
        out.push_str(&format!("fixed {}\n", plural(summary.fixed, "problem")));
    }
    out
}

pub fn json(files: &[FileReport<'_>], summary: Summary) -> String {
    let bodies: Vec<String> = files.iter().map(|f| render_json(f).body).collect();
    json_document(bodies.iter().map(String::as_str), summary)
}

/// The diagnostic objects of one file, compact and joined by `,`.
pub fn render_json(f: &FileReport<'_>) -> Rendered {
    let lines = LineIndex::new(f.source);
    let span = |s: Span| {
        let (sl, sc) = lines.line_col(f.source, s.start);
        let (el, ec) = lines.line_col(f.source, s.end);
        Value::object([
            ("start", Value::from(s.start)),
            ("end", Value::from(s.end)),
            ("startLine", Value::from(sl)),
            ("startColumn", Value::from(sc)),
            ("endLine", Value::from(el)),
            ("endColumn", Value::from(ec)),
        ])
    };
    let fix = |fx: &Fix| {
        Value::object([
            ("message", Value::from(fx.message.as_str())),
            (
                "edits",
                Value::Array(
                    fx.edits
                        .iter()
                        .map(|e| {
                            Value::object([
                                ("span", span(e.span)),
                                ("text", Value::from(e.text.as_str())),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    };
    let mut out = String::new();
    for (i, (d, sev)) in f.diagnostics.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        Value::object([
            ("file", Value::from(f.path)),
            ("rule", Value::from(d.rule.as_str())),
            ("severity", Value::from(sev.as_str())),
            ("message", Value::from(d.message.as_str())),
            ("span", span(d.span)),
            (
                "labels",
                Value::Array(
                    d.labels
                        .iter()
                        .map(|l| {
                            Value::object([
                                ("span", span(l.span)),
                                ("message", Value::from(l.message.as_str())),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("fix", d.fix.as_ref().map_or(Value::Null, fix)),
            (
                "suggestions",
                Value::Array(d.suggestions.iter().map(fix).collect()),
            ),
        ])
        .write(&mut out);
    }
    Rendered::count(f, out)
}

/// `{"diagnostics":[...],"summary":{...}}` and a newline, from the bodies of
/// [`render_json`] in order. Empty bodies are skipped. The writer is compact, so this is the
/// same text as one `Value` written at once.
pub fn json_document<'a>(bodies: impl Iterator<Item = &'a str>, summary: Summary) -> String {
    let mut out = String::from("{\"diagnostics\":[");
    let mut first = true;
    for body in bodies.filter(|b| !b.is_empty()) {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(body);
    }
    out.push_str("],\"summary\":");
    Value::object([
        ("errors", Value::from(summary.errors as i64)),
        ("warnings", Value::from(summary.warnings as i64)),
        ("fixable", Value::from(summary.fixable as i64)),
        ("fixed", Value::from(summary.fixed as i64)),
    ])
    .write(&mut out);
    out.push_str("}\n");
    out
}
