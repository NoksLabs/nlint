//! The `patterns` array of `nlint.json`: pattern rules (see [`crate::pattern`]).
//!
//! ```jsonc
//! "patterns": [{
//!   "id": "local/no-unwrap-in-lib",       // required; used in directives and `rules`
//!   "pattern": "$X.unwrap()",             // and/or "kind": "METHOD_CALL_EXPR"
//!   "message": "avoid unwrap on `$X`",    // `$NAME` is replaced by the captured text
//!   "severity": "warn",                   // "off" | "warn" (default) | "error"
//!   "inside": { "pattern": "fn main() { $$$ }", "stopBy": "end" },
//!   "has": { "kind": "MACRO_CALL" },
//!   "not": { "inside": { "kind": "MACRO_CALL", "stopBy": "end" } },
//!   "files": ["src/**"]                   // globs relative to the config directory
//! }]
//! ```
//!
//! Sub-rules under `inside`, `has` and `not` take `pattern`, `kind`, `inside`, `has` and `not`;
//! relations also take `stopBy` (`"neighbor"`, the default, `"end"` or a rule object).
//! ast-grep's `field` is rejected with an error: nlint's syntax tree has no field names, so a
//! relation is narrowed with `kind` and a `stopBy` rule instead (see `docs/plugins.md`).
//! An invalid pattern is reported at its position in the config text.

use std::sync::Arc;

use super::{Glob, globs};
use crate::engine::{LineIndex, Registry, Severity};
use crate::json::{self, Value};
use crate::pattern::{Pattern, PatternError, PatternRule, Relation, RuleObj, StopBy};
use crate::syntax::{Kind, MacroPaths, SyntaxKind};

/// Parses the `patterns` value. `src` is the whole config text, for error positions.
/// `macros` are the configured `macros` (by body shape), overlaid in patterns as in source files.
pub fn parse(v: &Value, src: &str, macros: &MacroPaths) -> Result<Vec<Arc<PatternRule>>, String> {
    let Value::Array(items) = v else {
        return Err("`patterns`: expected an array".to_string());
    };
    let builtin = Registry::builtin();
    let mut out: Vec<Arc<PatternRule>> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let at = format!("patterns[{i}]");
        let Value::Object(fields) = item else {
            return Err(format!("`{at}`: expected an object"));
        };
        let mut id = None;
        let mut message = None;
        let mut severity = Severity::Warn;
        let mut files: Vec<Glob> = Vec::new();
        let mut rule_fields = Vec::new();
        for (k, fv) in fields {
            match k.as_str() {
                "id" => id = Some(string(fv, &format!("{at}.id"))?),
                "message" => message = Some(string(fv, &format!("{at}.message"))?),
                "severity" => {
                    severity = string(fv, &format!("{at}.severity"))
                        .ok()
                        .and_then(|s| Severity::parse(&s))
                        .ok_or_else(|| {
                            format!("`{at}.severity`: expected \"off\", \"warn\" or \"error\"")
                        })?;
                }
                "files" => files = globs(fv, &format!("{at}.files"))?,
                "pattern" | "kind" | "inside" | "has" | "not" => rule_fields.push((k, fv)),
                other => return Err(format!("`{at}`: unknown key `{other}`")),
            }
        }
        let id = id.ok_or_else(|| format!("`{at}`: missing `id`"))?;
        if id.is_empty() || id.chars().any(char::is_whitespace) {
            return Err(format!("`{at}.id`: expected a name without spaces"));
        }
        if builtin.get(&id).is_some() || id.starts_with("nlint/") {
            return Err(format!("`{at}.id`: `{id}` is reserved for a built-in rule"));
        }
        if out.iter().any(|r| r.id == id) {
            return Err(format!("`{at}.id`: duplicate id `{id}`"));
        }
        if !rule_fields
            .iter()
            .any(|(k, _)| *k == "pattern" || *k == "kind")
        {
            return Err(format!("`{at}`: needs `pattern` or `kind`"));
        }
        let rule = rule_obj(&rule_fields, &at, src, macros)?;
        let message = message.unwrap_or_else(|| match &rule.pattern {
            Some(p) => format!("matches `{}`", p.text),
            None => format!("matches `{id}`"),
        });
        out.push(Arc::new(PatternRule {
            id,
            message,
            severity,
            files,
            rule,
        }));
    }
    Ok(out)
}

/// A rule object given as a JSON value (used by `nlint dev pattern`).
pub fn rule_from_value(v: &Value, at: &str, src: &str) -> Result<RuleObj, String> {
    let Value::Object(fields) = v else {
        return Err(format!("`{at}`: expected an object"));
    };
    let fields: Vec<(&String, &Value)> = fields.iter().map(|(k, v)| (k, v)).collect();
    if let Some((k, _)) = fields
        .iter()
        .find(|(k, _)| !RULE_KEYS.contains(&k.as_str()))
    {
        return Err(format!("`{at}`: unknown key `{k}`"));
    }
    rule_obj(&fields, at, src, &MacroPaths::default())
}

const RULE_KEYS: [&str; 5] = ["pattern", "kind", "inside", "has", "not"];

fn rule_obj(
    fields: &[(&String, &Value)],
    at: &str,
    src: &str,
    macros: &MacroPaths,
) -> Result<RuleObj, String> {
    let mut rule = RuleObj::default();
    for (k, v) in fields {
        let here = format!("{at}.{k}");
        match k.as_str() {
            "pattern" => {
                let text = string(v, &here)?;
                rule.pattern = Some(
                    Pattern::compile_with(&text, macros)
                        .map_err(|e| pattern_error(src, &here, &text, &e))?,
                );
            }
            "kind" => rule.kind = Some(kind(&string(v, &here)?, &here)?),
            "inside" => rule.inside = Some(Box::new(relation(v, &here, src, macros)?)),
            "has" => rule.has = Some(Box::new(relation(v, &here, src, macros)?)),
            "not" => rule.not = Some(Box::new(sub_rule(v, &here, src, &[], macros)?)),
            other => return Err(format!("`{at}`: unknown key `{other}`")),
        }
    }
    Ok(rule)
}

/// A nested rule object; `extra` lists keys the caller handles (`stopBy`, and `field`, which
/// [`relation`] rejects with a pointer to the alternatives).
fn sub_rule(
    v: &Value,
    at: &str,
    src: &str,
    extra: &[&str],
    macros: &MacroPaths,
) -> Result<RuleObj, String> {
    let Value::Object(fields) = v else {
        return Err(format!("`{at}`: expected a rule object"));
    };
    let mut keep = Vec::new();
    for (k, fv) in fields {
        if RULE_KEYS.contains(&k.as_str()) {
            keep.push((k, fv));
        } else if !extra.contains(&k.as_str()) {
            return Err(format!("`{at}`: unknown key `{k}`"));
        }
    }
    if keep.is_empty() {
        return Err(format!(
            "`{at}`: needs at least one of `pattern`, `kind`, `inside`, `has`, `not`"
        ));
    }
    rule_obj(&keep, at, src, macros)
}

fn relation(v: &Value, at: &str, src: &str, macros: &MacroPaths) -> Result<Relation, String> {
    let rule = sub_rule(v, at, src, &["stopBy", "field"], macros)?;
    let Value::Object(fields) = v else {
        unreachable!("sub_rule checked the object");
    };
    let mut stop_by = StopBy::Neighbor;
    for (k, fv) in fields {
        let here = format!("{at}.{k}");
        match (k.as_str(), fv) {
            ("stopBy", Value::String(s)) if s == "neighbor" => stop_by = StopBy::Neighbor,
            ("stopBy", Value::String(s)) if s == "end" => stop_by = StopBy::End,
            ("stopBy", Value::Object(_)) => {
                stop_by = StopBy::Rule(Box::new(sub_rule(fv, &here, src, &[], macros)?));
            }
            ("stopBy", _) => {
                return Err(format!(
                    "`{here}`: expected \"neighbor\", \"end\" or a rule object"
                ));
            }
            ("field", _) => {
                return Err(format!(
                    "`{here}`: `field` is not supported: nlint's syntax tree has no field \
                     names. Narrow the relation with `kind` and a `stopBy` rule, or write the \
                     rule in TypeScript"
                ));
            }
            _ => {}
        }
    }
    Ok(Relation { rule, stop_by })
}

fn string(v: &Value, at: &str) -> Result<String, String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        _ => Err(format!("`{at}`: expected a string")),
    }
}

/// `FN`, `fn`, `METHOD_CALL_EXPR` or `method_call_expr`: a node kind by rust-analyzer's name.
fn kind(name: &str, at: &str) -> Result<Kind, String> {
    match SyntaxKind::from_name(&name.to_ascii_uppercase()) {
        Some(k) if !k.is_token() => Ok(Kind::from(k)),
        _ => Err(format!(
            "`{at}`: unknown node kind `{name}` (use rust-analyzer's names, such as `FN`, \
             `METHOD_CALL_EXPR` or `MACRO_CALL`)"
        )),
    }
}

/// `L:C: `at`: message`, pointing into the config text at the error, followed by the pattern
/// line with a caret under the error.
pub fn pattern_error(src: &str, at: &str, text: &str, e: &PatternError) -> String {
    let offset = e.offset.min(text.len());
    let mut literal = String::new();
    json::write_string(text, &mut literal);
    let mut position = String::new();
    if let Some(start) = src.find(&literal)
        && let Some(before) = text.get(..offset)
    {
        let mut prefix = String::new();
        json::write_string(before, &mut prefix);
        // Both literals start with the same quote; drop the prefix's closing quote.
        let at_src = start + prefix.len() - 1;
        let (line, col) = LineIndex::new(src).line_col(src, at_src as u32);
        position = format!("{line}:{col}: ");
    }
    format!("{position}`{at}`: {}\n{}", e.message, caret(text, offset))
}

/// The pattern line containing `offset`, indented, and a caret under `offset`.
pub fn caret(text: &str, offset: usize) -> String {
    let line_start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    let col = text[line_start..offset].chars().count();
    format!(
        "    {}\n    {}^",
        &text[line_start..line_end],
        " ".repeat(col)
    )
}
