//! One view over the main tree and the macro overlay, and the structural matcher.

use std::cell::{OnceCell, RefCell};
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
///
/// The links between the overlay and its call sites, and the overlay nodes by kind, are built
/// on first use, so a rule that finds no candidate in a file builds neither. Share one `Doc`
/// between the rules of a file to build them once.
pub struct Doc<'a> {
    pub parse: &'a Parse,
    /// Links computed elsewhere (a compiled pattern's), else `own`.
    shared: Option<&'a Links>,
    own: OnceCell<Links>,
    /// Overlay nodes by kind, in id order.
    overlay_by_kind: OnceCell<HashMap<u16, Vec<NodeId>>>,
    /// The matcher's stack of child lists, reused from candidate to candidate.
    scratch: RefCell<Vec<El>>,
}

impl<'a> Doc<'a> {
    pub fn new(parse: &'a Parse) -> Doc<'a> {
        Doc {
            parse,
            shared: None,
            own: OnceCell::new(),
            overlay_by_kind: OnceCell::new(),
            scratch: RefCell::new(Vec::new()),
        }
    }

    pub(crate) fn with_links(parse: &'a Parse, links: &'a Links) -> Doc<'a> {
        Doc {
            shared: Some(links),
            ..Doc::new(parse)
        }
    }

    fn links(&self) -> &Links {
        match self.shared {
            Some(l) => l,
            None => self.own.get_or_init(|| Links::new(self.parse)),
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
                NO_PARENT => self.links().parent_of_root.get(&n.id.0).copied(),
                p => Some(NodeRef {
                    origin: Origin::Overlay,
                    id: NodeId(p),
                }),
            },
        }
    }

    /// The overlay root for a `MACRO_CALL`, if its arguments were overlaid.
    pub fn overlay_of(&self, call: NodeRef) -> Option<NodeRef> {
        if self.parse.overlay.macros.is_empty() {
            return None;
        }
        self.links().root_of_call.get(&call).map(|&id| NodeRef {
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
        self.children_into(n, &mut out);
        out
    }

    /// [`Doc::children`], appended to `out`.
    pub(crate) fn children_into(&self, n: NodeRef, out: &mut Vec<El>) {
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
                        push_tok(next, out);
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
                    push_tok(next, out);
                    next += 1;
                }
            }
        }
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
        let overlay = |id: u32| NodeRef {
            origin: Origin::Overlay,
            id: NodeId(id),
        };
        match kind {
            None => out.extend((0..o.node_kind.len() as u32).map(overlay)),
            Some(_) if o.node_kind.is_empty() => {}
            Some(k) => {
                let by_kind = self.overlay_by_kind.get_or_init(|| {
                    let mut m: HashMap<u16, Vec<NodeId>> = HashMap::new();
                    for (i, &k) in o.node_kind.iter().enumerate() {
                        m.entry(k).or_default().push(NodeId(i as u32));
                    }
                    m
                });
                if let Some(ids) = by_kind.get(&k.0) {
                    out.extend(ids.iter().map(|id| overlay(id.0)));
                }
            }
        }
        out
    }

    /// Non-trivia token texts of some elements, for comparing repeated metavariables.
    fn token_texts<'s>(&'s self, els: &'s [El]) -> impl Iterator<Item = &'a str> + 's {
        els.iter()
            .flat_map(|&el| match el {
                El::Tok(t) => t..t + 1,
                El::Node(n) => self.tokens(n),
            })
            .filter(|&t| !self.is_trivia_tok(t))
            .map(|t| self.token_text(t))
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

/// What a metavariable is bound to while matching: one element inline, or any number.
#[derive(Clone, Debug)]
pub(crate) enum Bound {
    One(El),
    Many(Vec<El>),
}

impl Bound {
    fn of(elements: &[El]) -> Bound {
        match elements {
            &[one] => Bound::One(one),
            many => Bound::Many(many.to_vec()),
        }
    }

    pub(crate) fn elements(&self) -> &[El] {
        match self {
            Bound::One(e) => std::slice::from_ref(e),
            Bound::Many(v) => v,
        }
    }
}

/// Bindings while matching: `(name, bound)`, with names borrowed from the rule, undone by
/// truncation on backtracking. Turned into [`Capture`]s only for a match.
pub(crate) type Env<'r> = Vec<(&'r str, Bound)>;

/// Matches pattern `p` against node `target`, adding bindings to `env`.
pub(crate) fn match_pattern<'r>(
    p: &'r Pattern,
    doc: &Doc<'_>,
    target: NodeRef,
    env: &mut Env<'r>,
) -> bool {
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
    pdoc: &'d Doc<'p>,
    doc: &'d Doc<'d>,
}

impl<'p> Matcher<'p, '_> {
    fn el(&self, pe: El, te: El, env: &mut Env<'p>) -> bool {
        if let Some(meta) = self.p.meta(pe) {
            return self.bind(meta, &[te], env);
        }
        match (pe, te) {
            (El::Tok(pt), El::Tok(tt)) => self.pdoc.token_text(pt) == self.doc.token_text(tt),
            (El::Node(pn), El::Node(tn)) => {
                if self.pdoc.kind(pn) != self.doc.kind(tn) {
                    return false;
                }
                let ps = self.p.children(pn);
                // Macro calls with overlaid arguments on both sides: compare the path and the
                // parsed arguments instead of raw token trees.
                if self.pdoc.kind(pn) == SyntaxKind::MACRO_CALL
                    && let (Some(pr), Some(tr)) =
                        (self.pdoc.overlay_of(pn), self.doc.overlay_of(tn))
                {
                    let is_path = |d: &Doc<'_>, e: &El| matches!(e, El::Node(c) if d.kind(*c) == SyntaxKind::PATH);
                    let target_path = self
                        .doc
                        .children(tn)
                        .into_iter()
                        .find(|e| is_path(self.doc, e));
                    let mark = env.len();
                    let ok = match (ps.iter().find(|e| is_path(self.pdoc, e)), target_path) {
                        (Some(&a), Some(b)) => self.el(a, b, env),
                        _ => false,
                    } && self.el(El::Node(pr), El::Node(tr), env);
                    if !ok {
                        env.truncate(mark);
                    }
                    return ok;
                }
                // The target's children go on top of the scratch stack and come off when this
                // node is done, so deeper calls never move them.
                let (start, end) = {
                    let mut stack = self.doc.scratch.borrow_mut();
                    let start = stack.len();
                    self.doc.children_into(tn, &mut stack);
                    // Attributes are matched only when the pattern has some (`fn $F() {}` also
                    // matches `#[test] fn t() {}`, as in ast-grep, where they are siblings).
                    if !self.p.has_attr(pn) {
                        let mut kept = start;
                        for i in start..stack.len() {
                            let e = stack[i];
                            if !matches!(e, El::Node(n) if self.doc.kind(n) == SyntaxKind::ATTR) {
                                stack[kept] = e;
                                kept += 1;
                            }
                        }
                        stack.truncate(kept);
                    }
                    (start, stack.len())
                };
                let ok = self.seq(ps, start..end, env);
                self.doc.scratch.borrow_mut().truncate(start);
                ok
            }
            _ => false,
        }
    }

    /// Matches the pattern elements `ps` against the target elements `ts`, a range of the
    /// scratch stack.
    fn seq(&self, ps: &[El], ts: Range<usize>, env: &mut Env<'p>) -> bool {
        let Some((&first, rest)) = ps.split_first() else {
            return ts.is_empty();
        };
        if let Some(meta) = self.p.meta(first)
            && meta.multi
        {
            // The last pattern element takes everything that is left.
            let from = if rest.is_empty() { ts.end } else { ts.start };
            for k in from..=ts.end {
                let mark = env.len();
                let bound = self.bind(meta, &self.doc.scratch.borrow()[ts.start..k], env);
                if bound && self.seq(rest, k..ts.end, env) {
                    return true;
                }
                env.truncate(mark);
            }
            return false;
        }
        if ts.is_empty() {
            return false;
        }
        if let Some((np, nt)) = self.glued(ps, ts.clone()) {
            return self.seq(&ps[np..], ts.start + nt..ts.end, env);
        }
        let t = self.doc.scratch.borrow()[ts.start];
        let mark = env.len();
        if self.el(first, t, env) && self.seq(rest, ts.start + 1..ts.end, env) {
            return true;
        }
        env.truncate(mark);
        false
    }

    /// A glued operator on one side against its pieces on the other: inside a token tree the
    /// main tree has one token per character of `::`, `->` or `>>`, so an overlay node lists
    /// `:` `:` where a pattern written outside a macro has `::` (and the other way round).
    /// Returns how many pattern and target elements spell the same punctuation, when both
    /// sides start with differing punctuation tokens and the pieces are adjacent tokens. `ts`
    /// is a range of the scratch stack, as in [`Matcher::seq`].
    fn glued(&self, ps: &[El], ts: Range<usize>) -> Option<(usize, usize)> {
        let stack = self.doc.scratch.borrow();
        let ts = &stack[ts];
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

    fn bind(&self, meta: &'p Meta, elements: &[El], env: &mut Env<'p>) -> bool {
        let Some(name) = meta.name.as_deref() else {
            return true;
        };
        if let Some((_, prev)) = env.iter().find(|(n, _)| *n == name) {
            return self
                .doc
                .token_texts(prev.elements())
                .eq(self.doc.token_texts(elements));
        }
        env.push((name, Bound::of(elements)));
        true
    }
}
