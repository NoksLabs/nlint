//! Pattern rules: ast-grep-style patterns compiled to tree matchers.
//!
//! A pattern is Rust source parsed by our own parser, with metavariables lexed as identifiers
//! (`crate::syntax::parse_pattern`):
//!
//! * `$X` matches one node (or token) and captures it as `X`;
//! * `$$$X` matches zero or more sibling nodes and tokens, captured as `X`;
//! * `$_` and `$$$` match the same without capturing.
//!
//! Matching follows ast-grep's "smart" strictness: whitespace, comments and doc comments are
//! ignored on both sides, every other node and token of the pattern must match, tokens compare
//! by text, and a metavariable used twice must capture the same tokens both times. Commas
//! outside token trees are ignored too, so `foo($A)` matches rustfmt's multi-line `foo(\n a,\n)`
//! and `foo($A, $$$REST)` matches `foo(1)`. A glued operator (`::`, `->`, `>>`) matches its
//! one-character pieces, which is how the overlay nodes of a macro body see it. A match is
//! reported from the node's first significant token (after the comments and doc comments an
//! item owns).
//!
//! Rules combine a `pattern` and/or a `kind` with the relations `inside`, `has` and `not`
//! (ast-grep semantics, `stopBy: "neighbor" | "end" | <rule>`, default `neighbor`). Matching
//! covers the main tree and the macro overlay (`assert_eq!(x.unwrap(), 1)`); each match says
//! which tree it came from.
//!
//! References: ast-grep's pattern syntax, relational rules and match algorithm
//! (<https://ast-grep.github.io/advanced/core-concepts.html>, `crates/core/src/match_tree`).

pub mod dev;
mod matcher;
mod rule;

pub use matcher::{Capture, Doc, El, Match, NodeRef, Origin};
pub use rule::{PatternRule, Relation, RuleObj, StopBy};

use crate::engine::{Diagnostic, Span};
use crate::syntax::{
    Edition, Kind, MacroPaths, NodeId, NodeIndex, Parse, PatternEntry, SyntaxError, SyntaxKind,
};

/// A metavariable in a pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meta {
    /// `None` for `$_` and `$$$`.
    pub name: Option<String>,
    /// `$$$` forms.
    pub multi: bool,
}

/// A compiled pattern.
#[derive(Debug)]
pub struct Pattern {
    pub text: String,
    pub entry: PatternEntry,
    parse: Parse,
    links: matcher::Links,
    /// The pattern node (the single child of the wrapper root).
    root: NodeRef,
    /// Metavariable of each pattern node, by origin and id.
    meta_main: Vec<Option<Meta>>,
    meta_overlay: Vec<Option<Meta>>,
    /// Metavariable of each pattern token.
    meta_tok: Vec<Option<Meta>>,
    /// [`Doc::children`] of each pattern node, by origin and id, computed once.
    kids_main: Vec<Vec<El>>,
    kids_overlay: Vec<Vec<El>>,
    /// Whether those children include an attribute.
    attr_main: Vec<bool>,
    attr_overlay: Vec<bool>,
}

/// A pattern that failed to compile: `offset` is a byte offset into the pattern text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatternError {
    pub offset: usize,
    pub message: String,
}

impl Pattern {
    /// Compiles `text`. The pattern is parsed with the latest edition.
    pub fn compile(text: &str) -> Result<Pattern, PatternError> {
        Pattern::compile_with(text, &MacroPaths::default())
    }

    /// [`Pattern::compile`] with `macros` overlaid as in the files it is matched against, so
    /// that `log::info!($X)` compares parsed arguments.
    pub fn compile_with(text: &str, macros: &MacroPaths) -> Result<Pattern, PatternError> {
        if text.trim().is_empty() {
            return Err(PatternError {
                offset: 0,
                message: "the pattern is empty".into(),
            });
        }
        let (parse, entry) = crate::syntax::parse_pattern(text, Edition::LATEST, macros).map_err(
            |SyntaxError { offset, message }| {
                let mut message =
                    format!("not a Rust expression, statement, item or type: {message}");
                if let Some(word) = lowercase_meta(text) {
                    message.push_str(&format!(
                        " (`{word}` is not a metavariable: names are uppercase, like `$X` or \
                         `$$$ARGS`)"
                    ));
                }
                PatternError {
                    offset: offset as usize,
                    message,
                }
            },
        )?;
        let tree = &parse.tree;
        let root_children: Vec<NodeId> = tree.child_nodes(NodeId::ROOT).collect();
        let [root] = root_children.as_slice() else {
            return Err(PatternError {
                offset: 0,
                message: "expected exactly one construct".into(),
            });
        };

        // Metavariables: tokens whose text starts with `$`, and nodes whose only non-trivia
        // token is one.
        let mut meta_tok = vec![None; tree.token_count()];
        for (t, slot) in meta_tok.iter_mut().enumerate() {
            let text = tree.token_text(t as u32);
            if tree.token_kind(t as u32) == SyntaxKind::IDENT && text.starts_with('$') {
                *slot = Some(parse_meta(text).map_err(|message| PatternError {
                    offset: tree.token_range(t as u32).start,
                    message,
                })?);
            }
        }
        let single_meta = |toks: std::ops::Range<u32>| -> Option<Meta> {
            let mut it = toks.filter(|&t| !tree.token_kind(t).is_trivia());
            let t = it.next()?;
            if it.next().is_some() {
                return None;
            }
            meta_tok[t as usize].clone()
        };
        let meta_main = (0..tree.node_count())
            .map(|i| single_meta(tree.node_tokens(NodeId(i as u32))))
            .collect();
        let o = &parse.overlay;
        let meta_overlay = (0..o.node_kind.len())
            .map(|i| single_meta(o.node_tokens(NodeId(i as u32))))
            .collect();
        let root = NodeRef {
            origin: Origin::Main,
            id: *root,
        };
        let links = matcher::Links::new(&parse);
        let doc = Doc::with_links(&parse, &links);
        let kids = |origin: Origin, n: usize| -> Vec<Vec<El>> {
            (0..n as u32)
                .map(|id| {
                    doc.children(NodeRef {
                        origin,
                        id: NodeId(id),
                    })
                })
                .collect()
        };
        let kids_main = kids(Origin::Main, tree.node_count());
        let kids_overlay = kids(Origin::Overlay, o.node_kind.len());
        let has_attr = |kids: &[Vec<El>]| -> Vec<bool> {
            kids.iter()
                .map(|k| {
                    k.iter()
                        .any(|e| matches!(e, El::Node(n) if doc.kind(*n) == SyntaxKind::ATTR))
                })
                .collect()
        };
        let attr_main = has_attr(&kids_main);
        let attr_overlay = has_attr(&kids_overlay);
        drop(doc);
        Ok(Pattern {
            text: text.to_string(),
            entry,
            root,
            parse,
            links,
            meta_main,
            meta_overlay,
            meta_tok,
            kids_main,
            kids_overlay,
            attr_main,
            attr_overlay,
        })
    }

    /// The kind of node this pattern can match, or `None` if the pattern is a lone
    /// metavariable (it matches any node).
    pub fn root_kind(&self) -> Option<Kind> {
        match self.meta(El::Node(self.root)) {
            Some(_) => None,
            None => Some(self.parse.tree.kind(self.root.id)),
        }
    }

    fn meta(&self, el: El) -> Option<&Meta> {
        match el {
            El::Node(NodeRef {
                origin: Origin::Main,
                id,
            }) => self.meta_main[id.0 as usize].as_ref(),
            El::Node(NodeRef {
                origin: Origin::Overlay,
                id,
            }) => self.meta_overlay[id.0 as usize].as_ref(),
            El::Tok(t) => self.meta_tok[t as usize].as_ref(),
        }
    }

    /// The structural children of a pattern node ([`Doc::children`]).
    fn children(&self, n: NodeRef) -> &[El] {
        match n.origin {
            Origin::Main => &self.kids_main[n.id.0 as usize],
            Origin::Overlay => &self.kids_overlay[n.id.0 as usize],
        }
    }

    /// Whether a pattern node has an attribute among its children.
    fn has_attr(&self, n: NodeRef) -> bool {
        match n.origin {
            Origin::Main => self.attr_main[n.id.0 as usize],
            Origin::Overlay => self.attr_overlay[n.id.0 as usize],
        }
    }

    /// Metavariable names, in order of first appearance.
    pub fn metavariables(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for m in self.meta_tok.iter().flatten() {
            if let Some(n) = &m.name
                && !names.contains(n)
            {
                names.push(n.clone());
            }
        }
        names
    }

    /// Metavariable names and whether each is a `$$$` list, in order of first appearance.
    pub fn metavariable_kinds(&self) -> Vec<(String, bool)> {
        let mut out: Vec<(String, bool)> = Vec::new();
        for m in self.meta_tok.iter().flatten() {
            if let Some(n) = &m.name
                && !out.iter().any(|(o, _)| o == n)
            {
                out.push((n.clone(), m.multi));
            }
        }
        out
    }
}

/// A `$` word starting with a lowercase letter (a likely mistyped metavariable).
fn lowercase_meta(text: &str) -> Option<&str> {
    let i = text
        .match_indices('$')
        .map(|(i, _)| i)
        .find(|&i| text[i + 1..].starts_with(|c: char| c.is_ascii_lowercase()))?;
    let len = text[i + 1..]
        .find(|c: char| !(c == '_' || c.is_alphanumeric()))
        .map_or(text.len() - i, |n| n + 1);
    Some(&text[i..i + len])
}

/// `$X`, `$$$X`, `$_`, `$$$`, `$$$_`. Names are `[A-Z_][A-Z0-9_]*`, as in ast-grep.
fn parse_meta(text: &str) -> Result<Meta, String> {
    let (multi, name) = match text.strip_prefix("$$$") {
        Some(rest) => (true, rest),
        None => (false, &text[1..]),
    };
    // The lexer only produces `$` identifiers for valid names (`lexer::lex_pattern`).
    if name.is_empty() && !multi {
        return Err(format!("`{text}` is not a metavariable"));
    }
    if name.is_empty() || name == "_" {
        return Ok(Meta { name: None, multi });
    }
    Ok(Meta {
        name: Some(name.to_string()),
        multi,
    })
}

/// Runs a pattern rule over a parsed file and returns its diagnostics.
pub fn lint(rule: &PatternRule, parse: &Parse, index: &NodeIndex) -> Vec<Diagnostic> {
    lint_with(&Doc::new(parse), rule, index)
}

/// [`lint`] over a [`Doc`] shared by the pattern rules of a file, so that what it builds on
/// first use is built once per file.
pub fn lint_with(doc: &Doc<'_>, rule: &PatternRule, index: &NodeIndex) -> Vec<Diagnostic> {
    rule.rule
        .find_all(doc, index)
        .into_iter()
        .map(|m| {
            let range = doc.significant_range(m.node);
            Diagnostic {
                rule: rule.id.clone(),
                span: Span {
                    start: range.start as u32,
                    end: range.end as u32,
                },
                message: interpolate(&rule.message, &m, doc),
                labels: Vec::new(),
                fix: None,
                suggestions: Vec::new(),
            }
        })
        .collect()
}

/// Replaces `$NAME` and `$$$NAME` in `message` with the captured text, in one pass from the
/// left, so captured text is never interpolated again. At each `$` the longest captured name
/// that follows (after `$$$`, else after `$`) wins; any other `$` is kept as written, so a
/// literal `$$` or an unknown `$NAME` stays in the message.
pub fn interpolate(message: &str, m: &Match, doc: &Doc<'_>) -> String {
    let longest = |rest: &str| {
        m.captures
            .iter()
            .filter(|(name, _)| rest.starts_with(name.as_str()))
            .max_by_key(|(name, _)| name.len())
    };
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let found = rest
            .strip_prefix("$$$")
            .and_then(|r| longest(r).map(|c| (c, 3)))
            .or_else(|| longest(&rest[1..]).map(|c| (c, 1)));
        match found {
            Some(((name, cap), dollars)) => {
                out.push_str(doc.capture_text(cap));
                rest = &rest[dollars + name.len()..];
            }
            None => {
                out.push('$');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}
