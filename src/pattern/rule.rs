//! Rule objects: a `pattern` and/or `kind`, plus the relations `inside`, `has` and `not`, with
//! ast-grep's semantics (<https://ast-grep.github.io/reference/rule.html>).
//!
//! * `inside`: some ancestor matches. `stopBy: "neighbor"` (the default) checks only the
//!   parent, `"end"` every ancestor up to the root, and a rule stops at (and includes) the first
//!   ancestor that matches it.
//! * `has`: some descendant matches, with the same `stopBy` choices (children only, the whole
//!   subtree, or descending until a node matches the stop rule).
//! * `not`: the node does not match the inner rule.
//!
//! Metavariables are shared: a name bound by `pattern` must capture the same text in `has` and
//! `inside`. Bindings made inside `not` are dropped. The overlay is part of the tree: an overlay
//! root's parent is its macro call, and a macro call's children include its overlay root.

use super::Pattern;
use super::matcher::{Capture, Doc, Env, Match, NodeRef, match_pattern};
use crate::config::Glob;
use crate::engine::Severity;
use crate::syntax::{Kind, NodeIndex};

/// A rule from the `patterns` array of `nlint.json`.
#[derive(Debug)]
pub struct PatternRule {
    pub id: String,
    pub message: String,
    pub severity: Severity,
    /// Files the rule applies to (relative to the config directory); empty means all files.
    pub files: Vec<Glob>,
    pub rule: RuleObj,
}

/// One rule object. At least one key is set.
#[derive(Debug, Default)]
pub struct RuleObj {
    pub pattern: Option<Pattern>,
    pub kind: Option<Kind>,
    pub inside: Option<Box<Relation>>,
    pub has: Option<Box<Relation>>,
    pub not: Option<Box<RuleObj>>,
}

#[derive(Debug)]
pub struct Relation {
    pub rule: RuleObj,
    pub stop_by: StopBy,
}

#[derive(Debug)]
pub enum StopBy {
    Neighbor,
    End,
    Rule(Box<RuleObj>),
}

impl RuleObj {
    /// The node kind every match has, if the rule fixes one.
    pub fn candidate_kind(&self) -> Option<Kind> {
        self.kind
            .or_else(|| self.pattern.as_ref().and_then(Pattern::root_kind))
    }

    /// Every node of the main tree and the overlay that matches, main tree first.
    pub fn find_all(&self, doc: &Doc<'_>, index: &NodeIndex) -> Vec<Match> {
        let mut out = Vec::new();
        let mut env = Env::new();
        for node in doc.nodes_of_kind(self.candidate_kind(), index) {
            env.clear();
            if self.matches(doc, node, &mut env) {
                let captures = env
                    .drain(..)
                    .map(|(name, bound)| {
                        let elements = bound.elements().to_vec();
                        (name.to_string(), Capture { elements })
                    })
                    .collect();
                out.push(Match { node, captures });
            }
        }
        out.sort_by_key(|m| {
            let r = doc.significant_range(m.node);
            (r.start, std::cmp::Reverse(r.end), m.node)
        });
        out
    }

    /// Whether `node` matches; on success the bindings are left in `env`.
    pub(crate) fn matches<'r>(&'r self, doc: &Doc<'_>, node: NodeRef, env: &mut Env<'r>) -> bool {
        let mark = env.len();
        let ok = self.kind.is_none_or(|k| doc.kind(node) == k)
            && self
                .pattern
                .as_ref()
                .is_none_or(|p| match_pattern(p, doc, node, env))
            && self.has.as_ref().is_none_or(|r| r.has(doc, node, env))
            && self
                .inside
                .as_ref()
                .is_none_or(|r| r.inside(doc, node, env))
            && self.not.as_ref().is_none_or(|r| {
                let mut scratch = env.clone();
                !r.matches(doc, node, &mut scratch)
            });
        if !ok {
            env.truncate(mark);
        }
        ok
    }
}

impl StopBy {
    /// Whether the search stops after `node`.
    fn stops_at<'r>(&'r self, doc: &Doc<'_>, node: NodeRef, env: &Env<'r>) -> bool {
        match self {
            StopBy::Neighbor => true,
            StopBy::End => false,
            StopBy::Rule(r) => r.matches(doc, node, &mut env.clone()),
        }
    }
}

impl Relation {
    fn inside<'r>(&'r self, doc: &Doc<'_>, node: NodeRef, env: &mut Env<'r>) -> bool {
        let mut cur = doc.parent(node);
        while let Some(a) = cur {
            if self.rule.matches(doc, a, env) {
                return true;
            }
            if self.stop_by.stops_at(doc, a, env) {
                return false;
            }
            cur = doc.parent(a);
        }
        false
    }

    fn has<'r>(&'r self, doc: &Doc<'_>, node: NodeRef, env: &mut Env<'r>) -> bool {
        let mut stack: Vec<NodeRef> = doc.relation_children(node);
        stack.reverse();
        while let Some(c) = stack.pop() {
            if self.rule.matches(doc, c, env) {
                return true;
            }
            if !self.stop_by.stops_at(doc, c, env) {
                let mut kids = doc.relation_children(c);
                kids.reverse();
                stack.extend(kids);
            }
        }
        false
    }
}
