//! The macro overlay: a side tree with the arguments of well-known std macros parsed as
//! expressions.
//!
//! rust-analyzer (and so our main tree) keeps macro arguments as a flat `TOKEN_TREE`. For a
//! fixed set of std macros whose arguments are ordinary expressions, we parse the token tree a
//! second time and store the result here. Overlay nodes use the same column layout as [`Tree`],
//! and their `first_tok`/`last_tok` are indices into the **main tree's** token arrays (the side
//! tree has no tokens of its own). The main tree is never changed.
//!
//! Inside a token tree the main tree has one token per lexer token, so token indices map one to
//! one. Two details follow from sharing tokens: a glued operator such as `>>` spans two main
//! tokens (`>` `>`), and in `x.0.1` the two `NAME_REF` nodes both cover the single `0.1` token.
//!
//! Recognised macros (by the last path segment, with an optional `std::`/`core::`/`alloc::`
//! prefix): see [`MACROS`], plus the paths of [`MacroPaths`] (`"macros": {"exprArgs": [...]}` in
//! `nlint.json`), whose arguments are parsed like `format!`'s. A call whose arguments do not
//! parse cleanly gets no overlay.
//!
//! [`Overlay::merged`] splices the overlay into a copy of the main tree, each overlay root as the
//! last child of its `MACRO_CALL`, for consumers that walk one tree (built-in rules, flows and
//! plugin visitors).

use std::collections::BTreeMap;
use std::ops::Range;

use super::build::{Sink, intersperse_trivia};
use super::grammar;
use super::kinds::SyntaxKind;
use super::lexer::Lexed;
use super::parser::Parser;
use super::tree::run_parser;
use super::{Edition, Kind, NO_PARENT, NodeId, Tree};

/// How a macro's arguments are parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// `(a, b, name = c)` as an `ARG_LIST` (named arguments are `FORMAT_ARGS_ARG`).
    Args,
    /// `[a, b]` or `[x; n]` as an `ARRAY_EXPR`.
    Array,
    /// `(expr, pat if guard)` as an `ARG_LIST` with the expression and a `MATCH_ARM`.
    Matches,
}

/// The macros that get an overlay, and the shape of their arguments.
pub const MACROS: &[(&str, Shape)] = &[
    ("assert", Shape::Args),
    ("assert_eq", Shape::Args),
    ("assert_ne", Shape::Args),
    ("debug_assert", Shape::Args),
    ("debug_assert_eq", Shape::Args),
    ("debug_assert_ne", Shape::Args),
    ("dbg", Shape::Args),
    ("eprint", Shape::Args),
    ("eprintln", Shape::Args),
    ("format", Shape::Args),
    ("format_args", Shape::Args),
    ("matches", Shape::Matches),
    ("panic", Shape::Args),
    ("print", Shape::Args),
    ("println", Shape::Args),
    ("todo", Shape::Args),
    ("unimplemented", Shape::Args),
    ("unreachable", Shape::Args),
    ("vec", Shape::Array),
    ("write", Shape::Args),
    ("writeln", Shape::Args),
];

/// Extra macros whose arguments are ordinary expressions (parsed with [`Shape::Args`]), from
/// `"macros": {"exprArgs": ["log::info", ...]}` in `nlint.json`.
///
/// A configured path `a::b::name` matches a call written with any non-empty suffix of it:
/// `name!`, `b::name!`, `a::b::name!` (a leading `::` is ignored). Paths are not resolved, so
/// `name!` matches whichever `name` macro is in scope.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MacroPaths {
    paths: Vec<Vec<String>>,
}

impl MacroPaths {
    /// Parses `a::b::name` paths. `Err` names the first invalid entry.
    pub fn parse(paths: &[String]) -> Result<MacroPaths, String> {
        let mut out = MacroPaths::default();
        for p in paths {
            let body = p.strip_prefix("::").unwrap_or(p);
            let segments: Vec<String> = body.split("::").map(str::to_string).collect();
            let ident = |s: &String| {
                s.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
                    && s.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
            };
            if !segments.iter().all(ident) {
                return Err(format!(
                    "`{p}` is not a macro path (write it like `log::info`, without `!`)"
                ));
            }
            if !out.paths.contains(&segments) {
                out.paths.push(segments);
            }
        }
        Ok(out)
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// Whether a call whose path has the identifiers `call` is one of these macros.
    fn matches(&self, call: &[&str]) -> bool {
        !call.is_empty()
            && self.paths.iter().any(|p| {
                p.len() >= call.len()
                    && p[p.len() - call.len()..]
                        .iter()
                        .zip(call)
                        .all(|(a, b)| a == b)
            })
    }
}

/// Where an overlaid macro call is: in the main tree, or (for a call nested in another
/// overlaid call's arguments, such as the `vec!` in `assert_eq!(v, vec![1])`) in the overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CallSite {
    Main(NodeId),
    Overlay(NodeId),
}

/// One overlaid macro call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MacroArgs {
    /// The `MACRO_CALL` node.
    pub call: CallSite,
    /// The root of the parsed arguments in the overlay (`ARG_LIST` or `ARRAY_EXPR`).
    pub root: NodeId,
}

/// Side tree of parsed macro arguments. Node ids index this overlay, not the main tree; token
/// indices index the main tree.
#[derive(Clone, Debug, Default)]
pub struct Overlay {
    pub node_kind: Vec<u16>,
    /// [`NO_PARENT`] for the root of each macro's arguments.
    pub node_parent: Vec<u32>,
    pub node_first_tok: Vec<u32>,
    /// Inclusive; `first_tok.wrapping_sub(1)` for a node without tokens.
    pub node_last_tok: Vec<u32>,
    pub node_subtree_end: Vec<u32>,
    /// Overlaid calls: main-tree calls in pre-order, each followed by the calls nested in it.
    pub macros: Vec<MacroArgs>,
}

impl Overlay {
    pub fn kind(&self, node: NodeId) -> Kind {
        Kind(self.node_kind[node.0 as usize])
    }

    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        match self.node_parent[node.0 as usize] {
            NO_PARENT => None,
            p => Some(NodeId(p)),
        }
    }

    /// Main-tree token indices covered by overlay node `node`.
    pub fn node_tokens(&self, node: NodeId) -> Range<u32> {
        let i = node.0 as usize;
        self.node_first_tok[i]..self.node_last_tok[i].wrapping_add(1)
    }

    /// Byte range of overlay node `node` in the main tree's source.
    pub fn range(&self, main: &Tree, node: NodeId) -> Range<usize> {
        let toks = self.node_tokens(node);
        if toks.is_empty() {
            let pos = main
                .tok_start
                .get(toks.start as usize)
                .map_or(main.source.len(), |&s| s as usize);
            return pos..pos;
        }
        main.tok_start[toks.start as usize] as usize..main.token_range(toks.end - 1).end
    }

    /// Byte range of overlay node `node` from its first significant token, as
    /// [`Tree::significant_range`].
    pub fn significant_range(&self, main: &Tree, node: NodeId) -> Range<usize> {
        let full = self.range(main, node);
        let kind = Kind(self.node_kind[node.0 as usize]);
        match super::tree::significant_token(main, self.node_tokens(node), kind) {
            Some(t) => main.tok_start[t as usize] as usize..full.end,
            None => full,
        }
    }

    /// Source text of overlay node `node`.
    pub fn text<'a>(&self, main: &'a Tree, node: NodeId) -> &'a str {
        &main.source[self.range(main, node)]
    }

    /// Child nodes of overlay node `node`.
    pub fn child_nodes(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let end = self.node_subtree_end[node.0 as usize];
        let mut next = node.0 + 1;
        std::iter::from_fn(move || {
            if next >= end {
                return None;
            }
            let id = next;
            next = self.node_subtree_end[id as usize];
            Some(NodeId(id))
        })
    }

    /// A copy of `main` with the overlay spliced in: each overlay root becomes the last child of
    /// its `MACRO_CALL`, in pre-order, so that one walk visits the parsed macro arguments too.
    /// Token columns are shared with `main`, so node spans are real source spans. The macro's
    /// `TOKEN_TREE` and the overlay root cover the same tokens. `None` when there is no overlay.
    pub fn merged(&self, main: &Tree) -> Option<Tree> {
        if self.macros.is_empty() || main.node_kind.is_empty() {
            return None;
        }
        let roots: BTreeMap<CallSite, NodeId> =
            self.macros.iter().map(|m| (m.call, m.root)).collect();
        let n = main.node_kind.len() + self.node_kind.len();
        let mut out = Tree {
            source: main.source.clone(),
            tok_kind: main.tok_kind.clone(),
            tok_start: main.tok_start.clone(),
            node_kind: Vec::with_capacity(n),
            node_parent: Vec::with_capacity(n),
            node_first_tok: Vec::with_capacity(n),
            node_last_tok: Vec::with_capacity(n),
            node_subtree_end: Vec::with_capacity(n),
        };
        enum Item {
            /// A node of the main tree (`true`) or of the overlay, and its new parent.
            Enter(bool, NodeId, u32),
            /// Closes the subtree of a new node.
            Exit(u32),
        }
        // An explicit stack: deeply nested input must not overflow the call stack.
        let mut stack = vec![Item::Enter(true, NodeId::ROOT, NO_PARENT)];
        let mut kids = Vec::new();
        while let Some(item) = stack.pop() {
            let (in_main, node, parent) = match item {
                Item::Exit(id) => {
                    out.node_subtree_end[id as usize] = out.node_kind.len() as u32;
                    continue;
                }
                Item::Enter(m, node, parent) => (m, node, parent),
            };
            let i = node.0 as usize;
            let id = out.node_kind.len() as u32;
            let (kind, first, last, site) = if in_main {
                let k = main.node_kind[i];
                (
                    k,
                    main.node_first_tok[i],
                    main.node_last_tok[i],
                    CallSite::Main(node),
                )
            } else {
                let k = self.node_kind[i];
                (
                    k,
                    self.node_first_tok[i],
                    self.node_last_tok[i],
                    CallSite::Overlay(node),
                )
            };
            out.node_kind.push(kind);
            out.node_parent.push(parent);
            out.node_first_tok.push(first);
            out.node_last_tok.push(last);
            out.node_subtree_end.push(id + 1);
            stack.push(Item::Exit(id));
            // Pushed before the children, so it is visited after them: the last child.
            if kind == SyntaxKind::MACRO_CALL as u16
                && let Some(&root) = roots.get(&site)
            {
                stack.push(Item::Enter(false, root, id));
            }
            kids.clear();
            if in_main {
                kids.extend(main.child_nodes(node));
            } else {
                kids.extend(self.child_nodes(node));
            }
            stack.extend(kids.iter().rev().map(|&c| Item::Enter(in_main, c, id)));
        }
        Some(out)
    }

    /// The macro name of an overlaid call (the last path segment).
    pub fn macro_name<'a>(&self, main: &'a Tree, args: &MacroArgs) -> &'a str {
        let path = match args.call {
            CallSite::Main(call) => main
                .child_of_kind(call, SyntaxKind::PATH)
                .map(|p| main.node_tokens(p)),
            CallSite::Overlay(call) => self
                .child_nodes(call)
                .find(|&c| self.kind(c) == SyntaxKind::PATH)
                .map(|p| self.node_tokens(p)),
        };
        path.and_then(|toks| macro_name(main, toks)).unwrap_or("?")
    }
}

/// The macro name from the tokens of a `MACRO_CALL`'s path, if the path is `name`,
/// `std::name`, `core::name` or `alloc::name` (optionally with a leading `::`).
fn macro_name(tree: &Tree, path: Range<u32>) -> Option<&str> {
    let mut idents = path
        .filter(|&t| tree.token_kind(t) == SyntaxKind::IDENT)
        .map(|t| tree.token_text(t));
    let (first, second, third) = (idents.next(), idents.next(), idents.next());
    match (first, second, third) {
        (Some(name), None, None) => Some(name),
        (Some("std" | "core" | "alloc"), Some(name), None) => Some(name),
        _ => None,
    }
}

/// The identifiers of a `MACRO_CALL`'s path, in order (`::` and keywords skipped).
fn path_idents(tree: &Tree, path: Range<u32>) -> Vec<&str> {
    path.filter(|&t| tree.token_kind(t) == SyntaxKind::IDENT)
        .map(|t| tree.token_text(t))
        .collect()
}

/// The argument shape of the macro whose path tokens are `path`, if it gets an overlay.
fn shape_of(tree: &Tree, path: Range<u32>, extra: &MacroPaths) -> Option<Shape> {
    if let Some(name) = macro_name(tree, path.clone())
        && let Some(&(_, shape)) = MACROS.iter().find(|(n, _)| *n == name)
    {
        return Some(shape);
    }
    extra
        .matches(&path_idents(tree, path))
        .then_some(Shape::Args)
}

/// Builds the overlay for every recognised macro call in `tree`, with `extra` macros on top of
/// [`MACROS`].
pub(crate) fn build(tree: &Tree, lexed: &Lexed, edition: Edition, extra: &MacroPaths) -> Overlay {
    let mut overlay = Overlay::default();
    for (i, &k) in tree.node_kind.iter().enumerate() {
        if k != SyntaxKind::MACRO_CALL as u16 {
            continue;
        }
        let call = NodeId(i as u32);
        let path = tree
            .child_of_kind(call, SyntaxKind::PATH)
            .map(|p| tree.node_tokens(p));
        let tt = tree
            .child_of_kind(call, SyntaxKind::TOKEN_TREE)
            .map(|t| tree.node_tokens(t));
        let (Some(path), Some(tt)) = (path, tt) else {
            continue;
        };
        let Some(root) = overlay_call(&mut overlay, tree, lexed, edition, extra, path, tt) else {
            continue;
        };
        overlay.macros.push(MacroArgs {
            call: CallSite::Main(call),
            root,
        });

        // Calls nested in the new overlay nodes (and in theirs) live only in the overlay.
        let mut next = root.0;
        while (next as usize) < overlay.node_kind.len() {
            let node = NodeId(next);
            next += 1;
            if overlay.kind(node) != SyntaxKind::MACRO_CALL {
                continue;
            }
            let child = |kind: SyntaxKind| {
                overlay
                    .child_nodes(node)
                    .find(|&c| overlay.kind(c) == kind)
                    .map(|c| overlay.node_tokens(c))
            };
            let (Some(path), Some(tt)) = (child(SyntaxKind::PATH), child(SyntaxKind::TOKEN_TREE))
            else {
                continue;
            };
            if let Some(root) = overlay_call(&mut overlay, tree, lexed, edition, extra, path, tt) {
                overlay.macros.push(MacroArgs {
                    call: CallSite::Overlay(node),
                    root,
                });
            }
        }
    }
    overlay
}

/// Parses the token tree `tt` (main-tree token indices) of a call whose path tokens are `path`.
/// Appends the nodes to `overlay` and returns the root, or `None` (leaving `overlay` unchanged)
/// if the macro is neither in [`MACROS`] nor in `extra`, or its arguments do not parse cleanly.
fn overlay_call(
    overlay: &mut Overlay,
    tree: &Tree,
    lexed: &Lexed,
    edition: Edition,
    extra: &MacroPaths,
    path: Range<u32>,
    tt: Range<u32>,
) -> Option<NodeId> {
    let shape = shape_of(tree, path, extra)?;
    if tt.is_empty() {
        return None;
    }
    // Inside a token tree, main-tree tokens and lexer tokens correspond one to one.
    let start = tree.tok_start[tt.start as usize];
    let lex_first = lexed.start.binary_search(&start).ok()?;
    let lex_end = lex_first + tt.len();
    if lex_end > lexed.len() || lexed.start[lex_end] as usize != tree.token_range(tt.end - 1).end {
        return None;
    }
    let entry: fn(&mut Parser<'_>) = match shape {
        Shape::Args => grammar::entry::overlay::arg_list,
        Shape::Array => grammar::entry::overlay::array,
        Shape::Matches => grammar::entry::overlay::matches,
    };
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_parser(lexed, &tree.source, lex_first..lex_end, edition, entry)
    }));
    let (steps, messages) = parsed.ok()?;
    if !messages.is_empty() {
        return None;
    }
    let mark = overlay.node_kind.len();
    let mut sink = OverlaySink {
        o: overlay,
        stack: Vec::new(),
        lex_first,
        tok_first: tt.start,
        next: tt.start,
        last: None,
        failed: false,
    };
    let all = intersperse_trivia(
        lexed,
        &tree.source,
        lex_first..lex_end,
        &steps,
        &messages,
        &mut sink,
    );
    if !all || sink.failed {
        overlay.truncate(mark);
        return None;
    }
    Some(NodeId(mark as u32))
}

impl Overlay {
    fn truncate(&mut self, len: usize) {
        self.node_kind.truncate(len);
        self.node_parent.truncate(len);
        self.node_first_tok.truncate(len);
        self.node_last_tok.truncate(len);
        self.node_subtree_end.truncate(len);
    }
}

struct OverlaySink<'a> {
    o: &'a mut Overlay,
    stack: Vec<u32>,
    lex_first: usize,
    tok_first: u32,
    /// Main-tree index of the next token to be consumed.
    next: u32,
    /// Main-tree index of the last token consumed.
    last: Option<u32>,
    failed: bool,
}

impl OverlaySink<'_> {
    fn main_tok(&self, lex: usize) -> u32 {
        self.tok_first + (lex - self.lex_first) as u32
    }
}

impl Sink for OverlaySink<'_> {
    fn token(&mut self, _kind: SyntaxKind, lex: Range<usize>, _text: Range<usize>, partial: bool) {
        self.last = Some(self.main_tok(lex.end - 1));
        if !partial {
            self.next = self.main_tok(lex.end);
        }
    }

    fn enter(&mut self, kind: SyntaxKind) {
        let id = self.o.node_kind.len() as u32;
        self.o.node_kind.push(kind as u16);
        self.o
            .node_parent
            .push(self.stack.last().copied().unwrap_or(NO_PARENT));
        self.o.node_first_tok.push(self.next);
        self.o.node_last_tok.push(0);
        self.o.node_subtree_end.push(0);
        self.stack.push(id);
    }

    fn exit(&mut self) {
        let Some(id) = self.stack.pop() else {
            self.failed = true;
            return;
        };
        let first = self.o.node_first_tok[id as usize];
        self.o.node_last_tok[id as usize] = match self.last {
            Some(last) if last >= first => last,
            _ => first.wrapping_sub(1),
        };
        self.o.node_subtree_end[id as usize] = self.o.node_kind.len() as u32;
    }

    fn error(&mut self, _msg: &str, _pos: usize) {
        self.failed = true;
    }
}
