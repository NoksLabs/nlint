//! Building the flat tree, navigating it, and the [`NodeIndex`].

use std::ops::Range;

use super::build::{Sink, intersperse_trivia};
use super::event::{self, Step};
use super::grammar;
use super::kinds::SyntaxKind;
use super::lexer::Lexed;
use super::parser::Parser;
use super::{Edition, Kind, NO_PARENT, NodeId, NodeIndex, SyntaxError, Tree};

/// Runs `entry` over lexer tokens `range` and returns the steps and error messages.
pub(crate) fn run_parser(
    lexed: &Lexed,
    text: &str,
    range: Range<usize>,
    edition: Edition,
    entry: fn(&mut Parser<'_>),
) -> (Vec<Step>, Vec<String>) {
    let input = lexed.to_input(text, range, edition);
    let mut p = Parser::new(&input);
    entry(&mut p);
    let (events, errors) = p.finish();
    event::process(events, errors)
}

/// Lexes nothing; parses `lexed` as a source file and builds the tree.
pub(crate) fn build_source_file(
    source: String,
    lexed: &Lexed,
    edition: Edition,
) -> (Tree, Vec<SyntaxError>) {
    build_with_entry(source, lexed, edition, grammar::entry::top::source_file)
}

/// Parses all of `lexed` with `entry` (which must produce one root node) and builds the tree.
pub(crate) fn build_with_entry(
    source: String,
    lexed: &Lexed,
    edition: Edition,
    entry: fn(&mut Parser<'_>),
) -> (Tree, Vec<SyntaxError>) {
    let n = lexed.len();
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_parser(lexed, &source, 0..n, edition, entry)
    }));
    let mut sink = TreeSink::new(&source, n);
    match parsed {
        Ok((steps, messages)) => {
            intersperse_trivia(lexed, &source, 0..n, &steps, &messages, &mut sink);
        }
        Err(_) => {
            // A parser bug. Keep the tree lossless: one ERROR node under the root.
            sink.enter(SyntaxKind::SOURCE_FILE);
            sink.error("internal error: the parser panicked", 0);
            sink.enter(SyntaxKind::ERROR);
            for i in 0..n {
                sink.token(lexed.kind[i], i..i + 1, lexed.range(i), false);
            }
            sink.exit();
            sink.exit();
        }
    }
    for (token, msg) in &lexed.errors {
        sink.errors.push(SyntaxError {
            offset: lexed.start[*token as usize],
            message: msg.clone(),
        });
    }
    let errors = std::mem::take(&mut sink.errors);
    let mut tree = sink.finish();
    tree.source = source;
    (tree, errors)
}

struct TreeSink {
    tree: Tree,
    stack: Vec<u32>,
    errors: Vec<SyntaxError>,
    /// End of the last token, to check that tokens are contiguous.
    end: usize,
    contiguous: bool,
}

impl TreeSink {
    fn new(source: &str, n_lexed: usize) -> TreeSink {
        let estimate_nodes = n_lexed / 2 + 1;
        TreeSink {
            tree: Tree {
                source: String::new(),
                tok_kind: Vec::with_capacity(n_lexed),
                tok_start: Vec::with_capacity(n_lexed),
                node_kind: Vec::with_capacity(estimate_nodes),
                node_parent: Vec::with_capacity(estimate_nodes),
                node_first_tok: Vec::with_capacity(estimate_nodes),
                node_last_tok: Vec::with_capacity(estimate_nodes),
                node_subtree_end: Vec::with_capacity(estimate_nodes),
            },
            stack: Vec::with_capacity(64),
            errors: Vec::new(),
            end: 0,
            contiguous: source.len() < u32::MAX as usize,
        }
    }

    fn finish(self) -> Tree {
        debug_assert!(self.stack.is_empty());
        debug_assert!(self.contiguous, "tokens are not contiguous");
        self.tree
    }
}

impl Sink for TreeSink {
    fn token(&mut self, kind: SyntaxKind, _lex: Range<usize>, text: Range<usize>, _partial: bool) {
        self.contiguous &= text.start == self.end;
        self.end = text.end;
        self.tree.tok_kind.push(kind as u16);
        self.tree.tok_start.push(text.start as u32);
    }

    fn enter(&mut self, kind: SyntaxKind) {
        let id = self.tree.node_kind.len() as u32;
        let t = &mut self.tree;
        t.node_kind.push(kind as u16);
        t.node_parent
            .push(self.stack.last().copied().unwrap_or(NO_PARENT));
        t.node_first_tok.push(t.tok_kind.len() as u32);
        t.node_last_tok.push(0);
        t.node_subtree_end.push(0);
        self.stack.push(id);
    }

    fn exit(&mut self) {
        let Some(id) = self.stack.pop() else {
            return;
        };
        let t = &mut self.tree;
        t.node_last_tok[id as usize] = (t.tok_kind.len() as u32).wrapping_sub(1);
        t.node_subtree_end[id as usize] = t.node_kind.len() as u32;
    }

    fn error(&mut self, msg: &str, pos: usize) {
        self.errors.push(SyntaxError {
            offset: pos as u32,
            message: msg.to_string(),
        });
    }
}

/// A child of a node: another node or a token (by token index).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Element {
    Node(NodeId),
    Token(u32),
}

/// Iterator over the children of a node, nodes and tokens interleaved in source order.
pub struct Children<'a> {
    tree: &'a Tree,
    next_node: u32,
    end_node: u32,
    next_tok: u32,
    end_tok: u32,
}

impl Iterator for Children<'_> {
    type Item = Element;

    fn next(&mut self) -> Option<Element> {
        let t = self.tree;
        if self.next_node < self.end_node {
            let n = self.next_node as usize;
            if self.next_tok < t.node_first_tok[n] {
                let tok = self.next_tok;
                self.next_tok += 1;
                return Some(Element::Token(tok));
            }
            self.next_node = t.node_subtree_end[n];
            self.next_tok = t.node_last_tok[n].wrapping_add(1);
            return Some(Element::Node(NodeId(n as u32)));
        }
        if self.next_tok < self.end_tok {
            let tok = self.next_tok;
            self.next_tok += 1;
            return Some(Element::Token(tok));
        }
        None
    }
}

impl Tree {
    /// Number of nodes.
    pub fn node_count(&self) -> usize {
        self.node_kind.len()
    }

    /// Number of tokens.
    pub fn token_count(&self) -> usize {
        self.tok_kind.len()
    }

    pub fn kind(&self, node: NodeId) -> Kind {
        Kind(self.node_kind[node.0 as usize])
    }

    /// The node kind as a [`SyntaxKind`].
    pub fn syntax_kind(&self, node: NodeId) -> SyntaxKind {
        SyntaxKind::from_raw(self.node_kind[node.0 as usize]).unwrap_or(SyntaxKind::ERROR)
    }

    pub fn token_kind(&self, tok: u32) -> SyntaxKind {
        SyntaxKind::from_raw(self.tok_kind[tok as usize]).unwrap_or(SyntaxKind::ERROR)
    }

    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        match self.node_parent[node.0 as usize] {
            NO_PARENT => None,
            p => Some(NodeId(p)),
        }
    }

    /// Token indices of `node` (empty for a node without tokens).
    pub fn node_tokens(&self, node: NodeId) -> Range<u32> {
        let i = node.0 as usize;
        self.node_first_tok[i]..self.node_last_tok[i].wrapping_add(1)
    }

    /// Byte range of token `tok`.
    pub fn token_range(&self, tok: u32) -> Range<usize> {
        let start = self.tok_start[tok as usize] as usize;
        let end = self
            .tok_start
            .get(tok as usize + 1)
            .map_or(self.source.len(), |&s| s as usize);
        start..end
    }

    pub fn token_text(&self, tok: u32) -> &str {
        &self.source[self.token_range(tok)]
    }

    /// Byte range of `node` (empty at the position of the next token if it has no tokens).
    pub fn range(&self, node: NodeId) -> Range<usize> {
        let toks = self.node_tokens(node);
        if toks.is_empty() {
            let pos = self
                .tok_start
                .get(toks.start as usize)
                .map_or(self.source.len(), |&s| s as usize);
            return pos..pos;
        }
        self.tok_start[toks.start as usize] as usize..self.token_range(toks.end - 1).end
    }

    pub fn text(&self, node: NodeId) -> &str {
        &self.source[self.range(node)]
    }

    /// The first significant token of `node`: not whitespace, not a plain comment and, unless
    /// `node` is itself a `DOC_COMMENT`, not a doc comment. Items own the comments and doc
    /// comments above them (as in rust-analyzer); this is where the item's code starts.
    /// `None` when the node has only such tokens.
    pub fn significant_token(&self, node: NodeId) -> Option<u32> {
        significant_token(self, self.node_tokens(node), self.kind(node))
    }

    /// The node's range from its first significant token ([`Tree::significant_token`]) to its
    /// end; [`Tree::range`] when it has none. Diagnostics on a node start here.
    pub fn significant_range(&self, node: NodeId) -> Range<usize> {
        let full = self.range(node);
        match self.significant_token(node) {
            Some(t) => self.tok_start[t as usize] as usize..full.end,
            None => full,
        }
    }

    /// [`Tree::significant_token`] of every node, as a column next to `node_first_tok`
    /// (equal to it for nodes without a significant token).
    pub fn significant_first_tokens(&self) -> Vec<u32> {
        (0..self.node_count() as u32)
            .map(|i| {
                let id = NodeId(i);
                self.significant_token(id)
                    .unwrap_or(self.node_first_tok[i as usize])
            })
            .collect()
    }

    /// Children of `node`, nodes and tokens interleaved.
    pub fn children(&self, node: NodeId) -> Children<'_> {
        let toks = self.node_tokens(node);
        Children {
            tree: self,
            next_node: node.0 + 1,
            end_node: self.node_subtree_end[node.0 as usize],
            next_tok: toks.start,
            end_tok: toks.end,
        }
    }

    /// Child nodes of `node`.
    pub fn child_nodes(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.children(node).filter_map(|e| match e {
            Element::Node(n) => Some(n),
            Element::Token(_) => None,
        })
    }

    /// All nodes strictly inside `node`, in pre-order.
    pub fn descendants(&self, node: NodeId) -> impl Iterator<Item = NodeId> + use<> {
        (node.0 + 1..self.node_subtree_end[node.0 as usize]).map(NodeId)
    }

    /// The first child node of kind `kind`.
    pub fn child_of_kind(&self, node: NodeId, kind: SyntaxKind) -> Option<NodeId> {
        self.child_nodes(node).find(|&c| self.kind(c) == kind)
    }

    /// The first direct child token of kind `kind`.
    pub fn child_token(&self, node: NodeId, kind: SyntaxKind) -> Option<u32> {
        self.children(node).find_map(|e| match e {
            Element::Token(t) if self.tok_kind[t as usize] == kind as u16 => Some(t),
            _ => None,
        })
    }

    /// Checks the structural invariants and that the tokens reproduce the source exactly.
    pub fn validate(&self) -> Result<(), String> {
        let n_tok = self.tok_kind.len();
        if self.source.is_empty() && n_tok == 0 {
            // An empty file has no tokens.
        } else {
            if self.tok_start.first() != Some(&0) {
                return Err("first token does not start at 0".into());
            }
            for w in self.tok_start.windows(2) {
                if w[1] <= w[0] {
                    return Err(format!("token starts not increasing at byte {}", w[1]));
                }
            }
            for &s in &self.tok_start {
                if !self.source.is_char_boundary(s as usize) {
                    return Err(format!("token starts inside a character at byte {s}"));
                }
            }
        }
        let n_nodes = self.node_kind.len();
        if n_nodes == 0 {
            return Err("no root node".into());
        }
        let columns = [
            self.node_parent.len(),
            self.node_first_tok.len(),
            self.node_last_tok.len(),
            self.node_subtree_end.len(),
        ];
        if columns.iter().any(|&l| l != n_nodes) {
            return Err("node columns have different lengths".into());
        }
        if self.node_parent[0] != NO_PARENT
            || self.node_first_tok[0] != 0
            || self.node_last_tok[0] != (n_tok as u32).wrapping_sub(1)
            || self.node_subtree_end[0] as usize != n_nodes
        {
            return Err("root does not cover the whole file".into());
        }
        for i in 1..n_nodes {
            let p = self.node_parent[i] as usize;
            if p >= i {
                return Err(format!("node {i}: parent {p} is not before it"));
            }
            let end = self.node_subtree_end[i] as usize;
            if end <= i || end > self.node_subtree_end[p] as usize {
                return Err(format!("node {i}: subtree end {end} outside its parent"));
            }
            let toks = self.node_tokens(NodeId(i as u32));
            let ptoks = self.node_tokens(NodeId(p as u32));
            if toks.start < ptoks.start || toks.end > ptoks.end {
                return Err(format!("node {i}: tokens outside its parent"));
            }
        }
        // Rebuild the text by walking the tree.
        let mut text = String::with_capacity(self.source.len());
        let mut stack = vec![self.children(NodeId::ROOT)];
        while let Some(top) = stack.last_mut() {
            match top.next() {
                Some(Element::Token(t)) => text.push_str(self.token_text(t)),
                Some(Element::Node(n)) => stack.push(self.children(n)),
                None => {
                    stack.pop();
                }
            }
        }
        if text != self.source {
            let at = text
                .bytes()
                .zip(self.source.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            return Err(format!("round trip differs at byte {at}"));
        }
        Ok(())
    }
}

/// The first token in `toks` that is neither trivia nor (outside a `DOC_COMMENT` node) a doc
/// comment. Shared by the main tree and the overlay, whose nodes index the main tree's tokens.
pub(crate) fn significant_token(tree: &Tree, toks: Range<u32>, kind: Kind) -> Option<u32> {
    let skip_docs = kind != SyntaxKind::DOC_COMMENT;
    toks.into_iter().find(|&t| {
        let k = tree.token_kind(t);
        !(k.is_trivia()
            || (skip_docs
                && matches!(
                    k,
                    SyntaxKind::OUTER_DOC_COMMENT | SyntaxKind::INNER_DOC_COMMENT
                )))
    })
}

impl NodeIndex {
    /// Groups the nodes of `tree` by kind with a counting sort.
    pub fn build(tree: &Tree) -> NodeIndex {
        let n_kinds = SyntaxKind::COUNT.max(
            tree.node_kind
                .iter()
                .map(|&k| k as usize + 1)
                .max()
                .unwrap_or(0),
        );
        let mut offsets = vec![0u32; n_kinds + 1];
        for &k in &tree.node_kind {
            offsets[k as usize + 1] += 1;
        }
        for k in 0..n_kinds {
            offsets[k + 1] += offsets[k];
        }
        let mut next = offsets.clone();
        let mut nodes = vec![NodeId(0); tree.node_kind.len()];
        for (i, &k) in tree.node_kind.iter().enumerate() {
            let slot = &mut next[k as usize];
            nodes[*slot as usize] = NodeId(i as u32);
            *slot += 1;
        }
        let mut present = vec![0u64; n_kinds.div_ceil(64)];
        for k in 0..n_kinds {
            if offsets[k + 1] > offsets[k] {
                present[k / 64] |= 1 << (k % 64);
            }
        }
        NodeIndex {
            offsets,
            nodes,
            present,
        }
    }
}
