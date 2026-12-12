//! The rule registry and the built-in rules.
//!
//! A rule is metadata plus a function, as in the Effect language service
//! (`internal/rule/rule.go`): the rule returns diagnostics and the engine applies directives and
//! severity afterwards.

use std::sync::Arc;

use super::syntax_api::{Element, Kind, NodeId, SyntaxKind, Tree, kinds};
use super::{Diagnostic, Fix, FixKind, Needs, RuleMeta, Severity, Span};
use crate::pattern::PatternRule;

/// Called once per node of one of the rule's `kinds`.
pub type NodeCheck = fn(&Ctx<'_>, NodeId, &mut Vec<Diagnostic>);

#[derive(Clone, Copy, Debug)]
pub enum Check {
    Node(NodeCheck),
    /// Reported by the engine itself (`unused-directive`, `unknown-rule`, `deprecated-rule`).
    Builtin,
    /// A deprecated rule kept only so that its name is known; it never runs.
    Deprecated,
    /// A pattern rule from `nlint.json`: index into [`Registry::patterns`].
    Pattern(u32),
    /// A TypeScript rule run by the plugin host ([`super::plugins`]).
    Plugin,
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub meta: RuleMeta,
    pub check: Check,
}

pub const UNUSED_DIRECTIVE: &str = "unused-directive";
pub const UNKNOWN_RULE: &str = "unknown-rule";
pub const DEPRECATED_RULE: &str = "deprecated-rule";
pub const PARSE_ERROR: &str = "parse-error";

#[derive(Clone, Debug, Default)]
pub struct Registry {
    pub rules: Vec<Rule>,
    /// Pattern rules, referenced by [`Check::Pattern`].
    pub patterns: Vec<Arc<PatternRule>>,
}

impl Registry {
    /// Built-in diagnostics and built-in syntax rules.
    pub fn builtin() -> Registry {
        let mut r = Registry::default();
        let builtin = |name: &str, docs: &str, fix| Rule {
            meta: meta(name, "nlint", Severity::Warn, fix, &[], docs),
            check: Check::Builtin,
        };
        r.rules.push(builtin(
            UNUSED_DIRECTIVE,
            "An `nlint-disable` or `nlint-enable` comment that suppressed nothing.",
            FixKind::Fix,
        ));
        r.rules.push(builtin(
            UNKNOWN_RULE,
            "A rule name in a directive or in `nlint.json` that no rule has.",
            FixKind::None,
        ));
        r.rules.push(builtin(
            DEPRECATED_RULE,
            "A deprecated rule name in a directive or in `nlint.json`.",
            FixKind::None,
        ));
        r.rules.push(builtin(
            PARSE_ERROR,
            "A file that does not parse. Rules run on the recovered tree and may miss findings; \
             reported once per file, at the first error.",
            FixKind::None,
        ));
        r.rules.push(Rule {
            meta: meta(
                "nlint/unwrap-used",
                "restriction",
                Severity::Off,
                FixKind::None,
                &[kinds::METHOD_CALL_EXPR],
                "Calls to a method named `unwrap`.",
            ),
            check: Check::Node(unwrap_used),
        });
        r.rules.push(Rule {
            meta: meta(
                "nlint/dbg-macro",
                "suspicious",
                Severity::Warn,
                FixKind::Suggestion,
                &[kinds::MACRO_CALL],
                "`dbg!` calls left in the code.",
            ),
            check: Check::Node(dbg_macro),
        });
        r.rules.push(Rule {
            meta: meta(
                "nlint/todo-macro",
                "suspicious",
                Severity::Warn,
                FixKind::None,
                &[kinds::MACRO_CALL],
                "`todo!` and `unimplemented!` calls.",
            ),
            check: Check::Node(todo_macro),
        });
        let mut old = meta(
            "nlint/unimplemented-macro",
            "suspicious",
            Severity::Off,
            FixKind::None,
            &[],
            "Merged into `nlint/todo-macro`, which reports both `todo!` and `unimplemented!`.",
        );
        old.replaced_by = Some("nlint/todo-macro".to_string());
        r.rules.push(Rule {
            meta: old,
            check: Check::Deprecated,
        });
        r.rules.extend(super::flow_rules::rules());
        r
    }

    /// Adds pattern rules (from `Config::patterns`). Their default severity is the one in
    /// the config; `rules` and `overrides` can still change it by id.
    pub fn add_patterns(&mut self, patterns: &[Arc<PatternRule>]) {
        for p in patterns {
            let mut m = meta(&p.id, "pattern", p.severity, FixKind::None, &[], &p.message);
            m.docs = format!("Pattern rule: {}", p.message);
            self.rules.push(Rule {
                meta: m,
                check: Check::Pattern(self.patterns.len() as u32),
            });
            self.patterns.push(Arc::clone(p));
        }
    }

    pub fn get(&self, name: &str) -> Option<&Rule> {
        self.rules.iter().find(|r| r.meta.name == name)
    }
}

fn meta(
    name: &str,
    group: &str,
    default_severity: Severity,
    fix: FixKind,
    kinds: &[Kind],
    docs: &str,
) -> RuleMeta {
    RuleMeta {
        name: name.to_string(),
        group: group.to_string(),
        default_severity,
        fix,
        needs: Needs::default(),
        kinds: kinds.to_vec(),
        replaced_by: None,
        docs: docs.to_string(),
    }
}

/// What a rule sees: the tree plus helpers over its columns.
pub struct Ctx<'a> {
    pub tree: &'a Tree,
    pub rule: &'a str,
}

impl Ctx<'_> {
    pub fn kind(&self, node: NodeId) -> Kind {
        Kind(self.tree.node_kind[node.0 as usize])
    }

    pub fn token_span(&self, tok: u32) -> Span {
        let t = &self.tree.tok_start;
        let start = t[tok as usize];
        let end = t
            .get(tok as usize + 1)
            .copied()
            .unwrap_or(self.tree.source.len() as u32);
        Span { start, end }
    }

    /// The node from its first significant token (after the comments and doc comments an
    /// item owns, see [`Tree::significant_range`]) to its end.
    pub fn node_span(&self, node: NodeId) -> Span {
        let r = self.tree.significant_range(node);
        Span {
            start: r.start as u32,
            end: r.end as u32,
        }
    }

    pub fn text(&self, span: Span) -> &str {
        &self.tree.source[span.start as usize..span.end as usize]
    }

    /// Direct child nodes, in order.
    pub fn children(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let end = self.tree.node_subtree_end[node.0 as usize];
        let mut next = node.0 + 1;
        std::iter::from_fn(move || {
            if next >= end {
                return None;
            }
            let id = NodeId(next);
            next = self.tree.node_subtree_end[next as usize];
            Some(id)
        })
    }

    pub fn child_of_kind(&self, node: NodeId, kind: Kind) -> Option<NodeId> {
        self.children(node).find(|&c| self.kind(c) == kind)
    }

    pub fn diagnostic(&self, span: Span, message: String) -> Diagnostic {
        Diagnostic {
            rule: self.rule.to_string(),
            span,
            message,
            labels: Vec::new(),
            fix: None,
            suggestions: Vec::new(),
        }
    }

    /// The last identifier of a macro call's path: `dbg` for `std::dbg!(x)`.
    fn macro_name(&self, call: NodeId) -> Option<&str> {
        let path = self.child_of_kind(call, kinds::PATH)?;
        let last = self.tree.node_last_tok[path.0 as usize];
        Some(self.text(self.token_span(last)))
    }
}

/// `x.unwrap()`: reported from the method name to the end of the call.
fn unwrap_used(ctx: &Ctx<'_>, node: NodeId, out: &mut Vec<Diagnostic>) {
    let Some(name) = ctx.child_of_kind(node, kinds::NAME_REF) else {
        return;
    };
    let name_span = ctx.node_span(name);
    if ctx.text(name_span) != "unwrap" {
        return;
    }
    let span = Span {
        start: name_span.start,
        end: ctx.node_span(node).end,
    };
    out.push(
        ctx.diagnostic(
            span,
            "`unwrap` panics on `None` or `Err`; handle the case or use `expect` with a reason"
                .to_string(),
        ),
    );
}

/// `dbg!(..)`. With one argument, suggests replacing the call with the argument, in
/// parentheses when it is not a simple expression and the call is an operand
/// (`dbg!(a + b) * 2` becomes `(a + b) * 2`).
fn dbg_macro(ctx: &Ctx<'_>, node: NodeId, out: &mut Vec<Diagnostic>) {
    if ctx.macro_name(node) != Some("dbg") {
        return;
    }
    let span = ctx.node_span(node);
    let mut d = ctx.diagnostic(span, "`dbg!` left in the code".to_string());
    if let Some(tt) = ctx.child_of_kind(node, kinds::TOKEN_TREE)
        && let Some(arg) = single_arg(ctx.tree, tt)
    {
        let tree = ctx.tree;
        let start = match arg[0] {
            Element::Token(t) => tree.token_range(t).start,
            Element::Node(n) => tree.range(n).start,
        };
        let end = match arg[arg.len() - 1] {
            Element::Token(t) => tree.token_range(t).end,
            Element::Node(n) => tree.range(n).end,
        };
        let inner = &tree.source[start..end];
        let text = if !is_simple(tree, &arg) && is_operand(ctx, node) {
            format!("({inner})")
        } else {
            inner.to_string()
        };
        d.suggestions.push(Fix {
            message: format!("replace with `{text}`"),
            edits: vec![super::Edit { span, text }],
        });
    }
    out.push(d);
}

/// The elements of the only argument of a macro's token tree (delimiters, trivia and a
/// trailing comma left out), or `None` without arguments or with more than one. Commas inside
/// string literals and nested delimiters are not separators: they are not direct tokens.
fn single_arg(tree: &Tree, tt: NodeId) -> Option<Vec<Element>> {
    let mut els: Vec<Element> = tree
        .children(tt)
        .filter(|e| !matches!(e, Element::Token(t) if tree.token_kind(*t).is_trivia()))
        .collect();
    // The opening and closing delimiter.
    if els.len() < 2 {
        return None;
    }
    els.remove(0);
    els.pop();
    let is_comma =
        |e: &Element| matches!(e, Element::Token(t) if tree.token_kind(*t) == SyntaxKind::COMMA);
    if els.last().is_some_and(is_comma) {
        els.pop();
    }
    (!els.is_empty() && !els.iter().any(is_comma)).then_some(els)
}

/// A path, literal, field access, call, index, macro call or `?` chain: safe as an operand
/// without parentheses.
fn is_simple(tree: &Tree, arg: &[Element]) -> bool {
    arg.iter().enumerate().all(|(i, e)| match *e {
        // `f(..)`, `a[..]`, `m!(..)`: a group right after a name or another group.
        Element::Node(_) => i > 0,
        Element::Token(t) => {
            let k = tree.token_kind(t);
            k.is_literal()
                || matches!(
                    k,
                    SyntaxKind::IDENT
                        | SyntaxKind::SELF_KW
                        | SyntaxKind::SELF_TYPE_KW
                        | SyntaxKind::SUPER_KW
                        | SyntaxKind::CRATE_KW
                        | SyntaxKind::TRUE_KW
                        | SyntaxKind::FALSE_KW
                        | SyntaxKind::DOT
                        | SyntaxKind::COLON
                        | SyntaxKind::QUESTION
                )
                || (k == SyntaxKind::BANG
                    && i > 0
                    && matches!(arg.get(i + 1), Some(Element::Node(_))))
        }
    })
}

/// Whether the macro call is an operand of an operator, method call, field access, cast,
/// index or `?`, where an expression without parentheses could bind differently.
fn is_operand(ctx: &Ctx<'_>, call: NodeId) -> bool {
    let tree = ctx.tree;
    let Some(expr) = tree.parent(call) else {
        return false;
    };
    if tree.syntax_kind(expr) != SyntaxKind::MACRO_EXPR {
        return false;
    }
    tree.parent(expr).is_some_and(|p| {
        matches!(
            tree.syntax_kind(p),
            SyntaxKind::BIN_EXPR
                | SyntaxKind::PREFIX_EXPR
                | SyntaxKind::REF_EXPR
                | SyntaxKind::METHOD_CALL_EXPR
                | SyntaxKind::FIELD_EXPR
                | SyntaxKind::CAST_EXPR
                | SyntaxKind::INDEX_EXPR
                | SyntaxKind::TRY_EXPR
                | SyntaxKind::AWAIT_EXPR
                | SyntaxKind::CALL_EXPR
                | SyntaxKind::RANGE_EXPR
        )
    })
}

/// `todo!(..)` and `unimplemented!(..)`.
fn todo_macro(ctx: &Ctx<'_>, node: NodeId, out: &mut Vec<Diagnostic>) {
    let Some(name) = ctx.macro_name(node) else {
        return;
    };
    if name != "todo" && name != "unimplemented" {
        return;
    }
    out.push(ctx.diagnostic(
        ctx.node_span(node),
        format!("`{name}!` panics when reached; finish the code"),
    ));
}
