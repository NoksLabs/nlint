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

pub fn text(files: &[FileReport<'_>], summary: Summary) -> String {
    let mut out = String::new();
    for f in files {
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
    }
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
    let mut diags = Vec::new();
    for f in files {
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
        for (d, sev) in f.diagnostics {
            diags.push(Value::object([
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
            ]));
        }
    }
    let doc = Value::object([
        ("diagnostics", Value::Array(diags)),
        (
            "summary",
            Value::object([
                ("errors", Value::from(summary.errors as i64)),
                ("warnings", Value::from(summary.warnings as i64)),
                ("fixable", Value::from(summary.fixable as i64)),
                ("fixed", Value::from(summary.fixed as i64)),
            ]),
        ),
    ]);
    let mut out = doc.to_json();
    out.push('\n');
    out
}
