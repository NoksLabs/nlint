//! One view over the main tree and the macro overlay, and the structural matcher.

use std::collections::HashMap;
use std::ops::Range;

use super::{Meta, Pattern};
use crate::syntax::{CallSite, Kind, NO_PARENT, NodeId, Parse, SyntaxKind};

/// Which tree a node is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Origin {
    Main,
    /// The macro overlay (parsed arguments of `assert_eq!`, `vec!`, `format!`, ...).
    Overlay,
}

/// A node in the main tree or in the overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeRef {
    pub origin: Origin,
    pub id: NodeId,
}

/// A child: a node, or a token (an index into the main tree's tokens; overlay nodes share them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum El {
    Node(NodeRef),
    Tok(u32),
}

/// What a metavariable captured: one element for `$X`, any number for `$$$X`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capture {
    pub elements: Vec<El>,
}

/// One match of a rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub node: NodeRef,
    /// `(name, capture)` in binding order.
    pub captures: Vec<(String, Capture)>,
}

/// Links between the overlay and its call sites, computed once per parse.
#[derive(Clone, Debug, Default)]
pub(crate) struct Links {
    /// Overlay root → the `MACRO_CALL` it belongs to.
    parent_of_root: HashMap<u32, NodeRef>,
    /// `MACRO_CALL` → its overlay root.
    root_of_call: HashMap<NodeRef, NodeId>,
}

impl Links {
    pub(crate) fn new(parse: &Parse) -> Links {
        let mut links = Links::default();
        for m in &parse.overlay.macros {
            let call = match m.call {
                CallSite::Main(n) => NodeRef {
                    origin: Origin::Main,
                    id: n,
                },
                CallSite::Overlay(n) => NodeRef {
                    origin: Origin::Overlay,
                    id: n,
                },
            };
            links.parent_of_root.insert(m.root.0, call);
            links.root_of_call.insert(call, m.root);
        }
        links
    }
}

/// A parsed file (or pattern) seen as one tree: overlay roots hang under their macro calls.
pub struct Doc<'a> {
    pub parse: &'a Parse,
    links: std::borrow::Cow<'a, Links>,
}

impl<'a> Doc<'a> {
    pub fn new(parse: &'a Parse) -> Doc<'a> {
        Doc {
            parse,
            links: std::borrow::Cow::Owned(Links::new(parse)),
        }
    }

    pub(crate) fn with_links(parse: &'a Parse, links: &'a Links) -> Doc<'a> {
        Doc {
            parse,
            links: std::borrow::Cow::Borrowed(links),
        }
    }

    pub fn kind(&self, n: NodeRef) -> Kind {
        match n.origin {
            Origin::Main => self.parse.tree.kind(n.id),
            Origin::Overlay => self.parse.overlay.kind(n.id),
        }
    }

    fn tokens(&self, n: NodeRef) -> Range<u32> {
        match n.origin {
            Origin::Main => self.parse.tree.node_tokens(n.id),
            Origin::Overlay => self.parse.overlay.node_tokens(n.id),
        }
    }

    /// Byte range in the source.
    pub fn range(&self, n: NodeRef) -> Range<usize> {
        match n.origin {
            Origin::Main => self.parse.tree.range(n.id),
            Origin::Overlay => self.parse.overlay.range(&self.parse.tree, n.id),
        }
    }

    /// Byte range from the node's first significant token (see
    /// [`crate::syntax::Tree::significant_range`]): where a match is reported.
    pub fn significant_range(&self, n: NodeRef) -> Range<usize> {
        match n.origin {
            Origin::Main => self.parse.tree.significant_range(n.id),
            Origin::Overlay => self.parse.overlay.significant_range(&self.parse.tree, n.id),
        }
    }

    pub fn text(&self, n: NodeRef) -> &'a str {
        let parse: &'a Parse = self.parse;
        match n.origin {
            Origin::Main => parse.tree.text(n.id),
            Origin::Overlay => parse.overlay.text(&parse.tree, n.id),
        }
    }

    pub fn token_text(&self, t: u32) -> &'a str {
        let parse: &'a Parse = self.parse;
        parse.tree.token_text(t)
    }

    fn is_trivia_tok(&self, t: u32) -> bool {
        self.parse.tree.token_kind(t).is_trivia()
    }

    /// The parent, crossing from an overlay root to its macro call.
    pub fn parent(&self, n: NodeRef) -> Option<NodeRef> {
        match n.origin {
            Origin::Main => self.parse.tree.parent(n.id).map(|id| NodeRef {
                origin: Origin::Main,
                id,
            }),
            Origin::Overlay => match self.parse.overlay.node_parent[n.id.0 as usize] {
                NO_PARENT => self.links.parent_of_root.get(&n.id.0).copied(),
                p => Some(NodeRef {
                    origin: Origin::Overlay,
                    id: NodeId(p),
                }),
            },
        }
    }

    /// The overlay root for a `MACRO_CALL`, if its arguments were overlaid.
    pub fn overlay_of(&self, call: NodeRef) -> Option<NodeRef> {
        self.links.root_of_call.get(&call).map(|&id| NodeRef {
            origin: Origin::Overlay,
            id,
        })
    }

    /// Children for structural matching: nodes and non-trivia tokens in order. Doc comments
    /// are trivia for matching, and so are commas outside token trees: list elements stay
    /// separate nodes, so `foo($A)` also matches rustfmt's `foo(\n    a,\n)` and
    /// `foo($A, $$$R)` matches `foo(1)`.
    pub fn children(&self, n: NodeRef) -> Vec<El> {
        let mut out = Vec::new();
        let keep_commas = self.kind(n) == SyntaxKind::TOKEN_TREE;
        let skip_tok = |t: u32| {
            let k = self.parse.tree.token_kind(t);
            k.is_trivia() || (k == SyntaxKind::COMMA && !keep_commas)
        };
        match n.origin {
            Origin::Main => {
                let tree = &self.parse.tree;
                for e in tree.children(n.id) {
                    match e {
                        crate::syntax::Element::Node(c) => {
                            if tree.kind(c) != SyntaxKind::DOC_COMMENT {
                                out.push(El::Node(NodeRef {
                                    origin: Origin::Main,
                                    id: c,
                                }));
                            }
                        }
                        crate::syntax::Element::Token(t) => {
                            if !skip_tok(t) {
                                out.push(El::Tok(t));
                            }
                        }
                    }
                }
            }
            Origin::Overlay => {
                let o = &self.parse.overlay;
                let toks = o.node_tokens(n.id);
                let mut next = toks.start;
                let end_node = o.node_subtree_end[n.id.0 as usize];
                let mut child = n.id.0 + 1;
                let push_tok = |t: u32, out: &mut Vec<El>| {
                    if !skip_tok(t) {
                        out.push(El::Tok(t));
                    }
                };
                while child < end_node {
                    let ctoks = o.node_tokens(NodeId(child));
                    while next < ctoks.start && next < toks.end {
                        push_tok(next, &mut out);
                        next += 1;
                    }
                    if o.node_kind[child as usize] != SyntaxKind::DOC_COMMENT as u16 {
                        out.push(El::Node(NodeRef {
                            origin: Origin::Overlay,
                            id: NodeId(child),
                        }));
                    }
                    next = next.max(ctoks.end);
                    child = o.node_subtree_end[child as usize];
                }
                while next < toks.end {
                    push_tok(next, &mut out);
                    next += 1;
                }
            }
        }
        out
    }

    /// Child nodes for relations (`has`): the structural children, plus the overlay root of a
    /// macro call.
    pub fn relation_children(&self, n: NodeRef) -> Vec<NodeRef> {
        let mut out: Vec<NodeRef> = self
            .children(n)
            .into_iter()
            .filter_map(|e| match e {
                El::Node(c) => Some(c),
                El::Tok(_) => None,
            })
            .collect();
        if let Some(root) = self.overlay_of(n) {
            out.push(root);
        }
        out
    }

    /// Every node of `kind` (all nodes when `None`) in the main tree, then in the overlay.
    pub fn nodes_of_kind(
        &self,
        kind: Option<Kind>,
        index: &crate::syntax::NodeIndex,
    ) -> Vec<NodeRef> {
        let mut out: Vec<NodeRef> = match kind {
            Some(k) => index
                .of_kind(k)
                .iter()
                .map(|&id| NodeRef {
                    origin: Origin::Main,
                    id,
                })
                .collect(),
            None => (0..self.parse.tree.node_count() as u32)
                .map(|i| NodeRef {
                    origin: Origin::Main,
                    id: NodeId(i),
                })
                .collect(),
        };
        let o = &self.parse.overlay;
        for (i, &k) in o.node_kind.iter().enumerate() {
            if kind.is_none_or(|want| want.0 == k) {
                out.push(NodeRef {
                    origin: Origin::Overlay,
                    id: NodeId(i as u32),
                });
            }
        }
        out
    }

    /// Non-trivia token texts of an element, for comparing repeated metavariables.
    fn token_texts(&self, el: El, out: &mut Vec<&'a str>) {
        let toks = match el {
            El::Tok(t) => t..t + 1,
            El::Node(n) => self.tokens(n),
        };
        for t in toks {
            if !self.is_trivia_tok(t) {
                out.push(self.token_text(t));
            }
        }
    }

    /// Source text spanned by a capture (empty for an empty `$$$`).
    pub fn capture_text(&self, cap: &Capture) -> &'a str {
        let range = |el: &El| match *el {
            El::Tok(t) => self.parse.tree.token_range(t),
            El::Node(n) => self.range(n),
        };
        match (cap.elements.first(), cap.elements.last()) {
            (Some(a), Some(b)) => {
                let parse: &'a Parse = self.parse;
                &parse.tree.source[range(a).start..range(b).end]
            }
            _ => "",
        }
    }

    /// Short name of the tree a node is in: `main`, or `overlay <macro>!`.
    pub fn origin_label(&self, n: NodeRef) -> String {
        if n.origin == Origin::Main {
            return "main".to_string();
        }
        // Walk up to the overlay root to find the macro.
        let mut cur = n;
        loop {
            match self.parse.overlay.node_parent[cur.id.0 as usize] {
                NO_PARENT => break,
                p => {
                    cur = NodeRef {
                        origin: Origin::Overlay,
                        id: NodeId(p),
                    }
                }
            }
        }
        let name = self
            .parse
            .overlay
            .macros
            .iter()
            .find(|m| m.root == cur.id)
            .map_or("?", |m| self.parse.overlay.macro_name(&self.parse.tree, m));
        format!("overlay {name}!")
    }
}

/// Bindings while matching: `(name, capture)`, undone by truncation on backtracking.
pub(crate) type Env = Vec<(String, Capture)>;

/// Matches pattern `p` against node `target`, adding bindings to `env`.
pub(crate) fn match_pattern(p: &Pattern, doc: &Doc<'_>, target: NodeRef, env: &mut Env) -> bool {
    let pdoc = Doc::with_links(&p.parse, &p.links);
    let m = Matcher {
        p,
        pdoc: &pdoc,
        doc,
    };
    let mark = env.len();
    let ok = m.el(El::Node(p.root), El::Node(target), env);
    if !ok {
        env.truncate(mark);
    }
    ok
}

struct Matcher<'p, 'd> {
    p: &'p Pattern,
    pdoc: &'p Doc<'p>,
    doc: &'d Doc<'d>,
}

impl Matcher<'_, '_> {
    fn el(&self, pe: El, te: El, env: &mut Env) -> bool {
        if let Some(meta) = self.p.meta(pe) {
            return self.bind(meta, vec![te], env);
        }
        match (pe, te) {
            (El::Tok(pt), El::Tok(tt)) => self.pdoc.token_text(pt) == self.doc.token_text(tt),
            (El::Node(pn), El::Node(tn)) => {
                if self.pdoc.kind(pn) != self.doc.kind(tn) {
                    return false;
                }
                // Macro calls with overlaid arguments on both sides: compare the path and the
                // parsed arguments instead of raw token trees.
                if self.pdoc.kind(pn) == SyntaxKind::MACRO_CALL
                    && let (Some(pr), Some(tr)) =
                        (self.pdoc.overlay_of(pn), self.doc.overlay_of(tn))
                {
                    let path = |d: &Doc<'_>, n: NodeRef| {
                        d.children(n)
                            .into_iter()
                            .find(|e| matches!(e, El::Node(c) if d.kind(*c) == SyntaxKind::PATH))
                    };
                    let mark = env.len();
                    let ok = match (path(self.pdoc, pn), path(self.doc, tn)) {
                        (Some(a), Some(b)) => self.el(a, b, env),
                        _ => false,
                    } && self.el(El::Node(pr), El::Node(tr), env);
                    if !ok {
                        env.truncate(mark);
                    }
                    return ok;
                }
                let ps = self.pdoc.children(pn);
                let mut ts = self.doc.children(tn);
                // Attributes are matched only when the pattern has some (`fn $F() {}` also
                // matches `#[test] fn t() {}`, as in ast-grep, where they are siblings).
                let is_attr = |d: &Doc<'_>, e: &El| matches!(e, El::Node(n) if d.kind(*n) == SyntaxKind::ATTR);
                if !ps.iter().any(|e| is_attr(self.pdoc, e)) {
                    ts.retain(|e| !is_attr(self.doc, e));
                }
                self.seq(&ps, &ts, env)
            }
            _ => false,
        }
    }

    fn seq(&self, ps: &[El], ts: &[El], env: &mut Env) -> bool {
        let Some((&first, rest)) = ps.split_first() else {
            return ts.is_empty();
        };
        if let Some(meta) = self.p.meta(first)
            && meta.multi
        {
            // The last pattern element takes everything that is left.
            let range: Box<dyn Iterator<Item = usize>> = if rest.is_empty() {
                Box::new(std::iter::once(ts.len()))
            } else {
                Box::new(0..=ts.len())
            };
            for k in range {
                let mark = env.len();
                if self.bind(meta, ts[..k].to_vec(), env) && self.seq(rest, &ts[k..], env) {
                    return true;
                }
                env.truncate(mark);
            }
            return false;
        }
        let Some((&t, trest)) = ts.split_first() else {
            return false;
        };
        if let Some((np, nt)) = self.glued(ps, ts) {
            return self.seq(&ps[np..], &ts[nt..], env);
        }
        let mark = env.len();
        if self.el(first, t, env) && self.seq(rest, trest, env) {
            return true;
        }
        env.truncate(mark);
        false
    }

    /// A glued operator on one side against its pieces on the other: inside a token tree the
    /// main tree has one token per character of `::`, `->` or `>>`, so an overlay node lists
    /// `:` `:` where a pattern written outside a macro has `::` (and the other way round).
    /// Returns how many pattern and target elements spell the same punctuation, when both
    /// sides start with differing punctuation tokens and the pieces are adjacent tokens.
    fn glued(&self, ps: &[El], ts: &[El]) -> Option<(usize, usize)> {
        let tok = |xs: &[El], k: usize| match xs.get(k) {
            Some(&El::Tok(t)) => Some(t),
            _ => None,
        };
        let punct = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_punctuation());
        let (p0, t0) = (tok(ps, 0)?, tok(ts, 0)?);
        let (mut a, mut b) = (
            self.pdoc.token_text(p0).to_string(),
            self.doc.token_text(t0).to_string(),
        );
        if a == b || !punct(&a) || !punct(&b) {
            return None;
        }
        let (mut i, mut j, mut lp, mut lt) = (1, 1, p0, t0);
        while a != b {
            if a.len() < b.len() && b.starts_with(&a) {
                let n = tok(ps, i).filter(|&n| n == lp + 1)?;
                let text = self.pdoc.token_text(n);
                if !punct(text) {
                    return None;
                }
                a.push_str(text);
                (lp, i) = (n, i + 1);
            } else if b.len() < a.len() && a.starts_with(&b) {
                let n = tok(ts, j).filter(|&n| n == lt + 1)?;
                let text = self.doc.token_text(n);
                if !punct(text) {
                    return None;
                }
                b.push_str(text);
                (lt, j) = (n, j + 1);
            } else {
                return None;
            }
        }
        Some((i, j))
    }

    fn bind(&self, meta: &Meta, elements: Vec<El>, env: &mut Env) -> bool {
        let Some(name) = &meta.name else {
            return true;
        };
        if let Some((_, prev)) = env.iter().find(|(n, _)| n == name) {
            let (mut a, mut b) = (Vec::new(), Vec::new());
            for &e in &prev.elements {
                self.doc.token_texts(e, &mut a);
            }
            for &e in &elements {
                self.doc.token_texts(e, &mut b);
            }
            return a == b;
        }
        env.push((name.clone(), Capture { elements }));
        true
    }
}
