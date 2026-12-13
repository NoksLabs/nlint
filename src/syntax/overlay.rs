//! The macro overlay: a side tree with the bodies of known macros parsed by a body shape.
//!
//! rust-analyzer (and so our main tree) keeps a macro's body as a flat `TOKEN_TREE`. For known
//! macros we parse the token tree a second time with the grammar of the body's [`Shape`] and
//! store the result here. Overlay nodes use the same column layout as [`Tree`], and their
//! `first_tok`/`last_tok` are indices into the **main tree's** token arrays (the side tree has
//! no tokens of its own). The main tree is never changed.
//!
//! Inside a token tree the main tree has one token per lexer token, so token indices map one to
//! one. A glued operator such as `>>` spans two main tokens (`>` `>`). A tuple-field float such
//! as the `0.1` of `x.0.1` is already three main tokens (`0` `.` `1`, see
//! `Lexed::split_tuple_floats`), so each `FIELD_EXPR` and `NAME_REF` has its own span.
//!
//! Known macros: the std macros of [`MACROS`] (by the last path segment, with an optional
//! `std::`/`core::`/`alloc::` prefix), then the paths of [`MacroPaths`] (`"macros"` in
//! `nlint.json`, one key per shape of [`Shape::CONFIG`]). The root of a call's overlay covers
//! the whole token tree, delimiters included. A body that no tried shape parses cleanly gets
//! no overlay. For [`Shape::Holes`] the root is a `TOKEN_TREE` built here, and only the
//! `{ .. }` groups inside it are parsed (each a sub-range of the token tree).
//!
//! [`Overlay::merged`] splices the overlay into a copy of the main tree, each overlay root as the
//! last child of its `MACRO_CALL`, for consumers that walk one tree (built-in rules, flows and
//! plugin visitors).

use std::ops::Range;

use super::build::{Sink, intersperse_trivia};
use super::grammar;
use super::kinds::SyntaxKind;
use super::lexer::Lexed;
use super::parser::Parser;
use super::tree::run_parser;
use super::{Edition, Kind, NO_PARENT, NodeId, Tree};

/// How a macro's body is parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// `(a, b, name = c)` as an `ARG_LIST` (named arguments are `FORMAT_ARGS_ARG`).
    Args,
    /// `[a, b]` or `[x; n]` as an `ARRAY_EXPR`.
    Array,
    /// `(expr, pat if guard)` as an `ARG_LIST` with the expression and a `MATCH_ARM`.
    Matches,
    /// `(target: "db", ?x, a.b = %v, "fmt {}", y)` (log and tracing style) as an `ARG_LIST`:
    /// `label: expr` is a `RECORD_EXPR_FIELD`, `key = value` a `FORMAT_ARGS_ARG`.
    LogArgs,
    /// One JSON-like value, as an `ARG_LIST`: `[..]` is an `ARRAY_EXPR`, `{..}` a
    /// `RECORD_EXPR_FIELD_LIST` of `RECORD_EXPR_FIELD`s, `null` a `LITERAL`.
    Json,
    /// `[receiver, part: arg, part: arg]` (a message send) as an `ARG_LIST`.
    Message,
    /// Items, as a `MACRO_ITEMS`.
    Items,
    /// The statements of a block, as a `MACRO_STMTS`.
    Stmts,
    /// Any tokens, with each outermost `{ .. }` group that parses as a block as a `BLOCK_EXPR`
    /// child of a `TOKEN_TREE`.
    Holes,
}

impl Shape {
    /// The keys of `macros` in `nlint.json` and their shapes, in the order they are tried for a
    /// call that matches paths under several keys (narrowest grammar first).
    pub const CONFIG: [(&'static str, Shape); 7] = [
        ("exprArgs", Shape::Args),
        ("logArgs", Shape::LogArgs),
        ("json", Shape::Json),
        ("message", Shape::Message),
        ("items", Shape::Items),
        ("stmts", Shape::Stmts),
        ("holes", Shape::Holes),
    ];
}

/// The macros that get an overlay, and the shape of their body.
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
    ("thread_local", Shape::Items),
    ("todo", Shape::Args),
    ("unimplemented", Shape::Args),
    ("unreachable", Shape::Args),
    ("vec", Shape::Array),
    ("write", Shape::Args),
    ("writeln", Shape::Args),
];

/// Extra macros and the shapes of their bodies, from `"macros"` in `nlint.json`
/// (`{"exprArgs": ["log::info"], "json": ["serde_json::json"], ...}`, keys in [`Shape::CONFIG`]).
///
/// A configured path `a::b::name` matches a call written with any non-empty suffix of it:
/// `name!`, `b::name!`, `a::b::name!` (a leading `::` is ignored). Paths are not resolved, so
/// `name!` matches whichever `name` macro is in scope, and one call can match paths under
/// several keys: their shapes are tried in [`Shape::CONFIG`] order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MacroPaths {
    /// Path segments and the bit of their shape's index in [`Shape::CONFIG`].
    paths: Vec<(Vec<String>, u8)>,
}

impl MacroPaths {
    /// Adds `a::b::name` paths with `shape` (one of [`Shape::CONFIG`]). `Err` names the first
    /// invalid entry.
    pub fn add(&mut self, shape: Shape, paths: &[String]) -> Result<(), String> {
        let Some(index) = Shape::CONFIG.iter().position(|&(_, s)| s == shape) else {
            return Err(format!("{shape:?} is not a configurable shape"));
        };
        let bit = 1u8 << index;
        let segments_of = |p: &str| -> Option<Vec<String>> {
            let body = p.strip_prefix("::").unwrap_or(p);
            let ident = |s: &str| {
                s.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
                    && s.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
            };
            let segments: Vec<String> = body.split("::").map(str::to_string).collect();
            segments.iter().all(|s| ident(s)).then_some(segments)
        };
        for p in paths {
            let Some(segments) = segments_of(p) else {
                // Suggest the path without its `!` when that is all that is wrong.
                let fixed = p.strip_suffix('!').filter(|f| segments_of(f).is_some());
                let example = fixed.unwrap_or("log::info");
                return Err(format!(
                    "`{p}` is not a macro path (write it like `{example}`, without `!`)"
                ));
            };
            match self.paths.iter_mut().find(|(s, _)| *s == segments) {
                Some((_, bits)) => *bits |= bit,
                None => self.paths.push((segments, bit)),
            }
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// The shapes configured for a call whose path has the identifiers `call`: bit `i` is set
    /// for `Shape::CONFIG[i]`.
    fn mask(&self, call: &[&str]) -> u8 {
        if call.is_empty() {
            return 0;
        }
        let mut mask = 0u8;
        for (p, bits) in &self.paths {
            if p.len() >= call.len()
                && p[p.len() - call.len()..]
                    .iter()
                    .zip(call)
                    .all(|(a, b)| a == b)
            {
                mask |= bits;
            }
        }
        mask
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
    /// The root of the parsed body in the overlay (`ARG_LIST`, `ARRAY_EXPR`, `MACRO_ITEMS`,
    /// `MACRO_STMTS` or, for [`Shape::Holes`], `TOKEN_TREE`).
    pub root: NodeId,
}

/// Where the nodes of the main tree and the overlay are in [`Overlay::merged_with_map`]'s tree:
/// `main[id]` and `overlay[id]` are new node ids.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeMap {
    pub main: Vec<u32>,
    pub overlay: Vec<u32>,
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
    ///
    /// The nodes between two insertion points keep their order, so they are copied in bulk;
    /// one pass then maps the parent ids and one backwards pass recomputes the subtree ends.
    pub fn merged(&self, main: &Tree) -> Option<Tree> {
        self.merged_with_map(main).map(|(tree, _)| tree)
    }

    /// [`Overlay::merged`] and the new id of every main-tree and overlay node.
    pub fn merged_with_map(&self, main: &Tree) -> Option<(Tree, MergeMap)> {
        if self.macros.is_empty() || main.node_kind.is_empty() {
            return None;
        }
        // Where each overlay root goes: right after the subtree of its call, in the call's tree.
        // At the same position a deeper call (a larger id) comes first: its root is inside the
        // outer call, whose own root follows it.
        let mut points: Vec<(bool, u32, std::cmp::Reverse<u32>, u32)> = self
            .macros
            .iter()
            .map(|m| match m.call {
                CallSite::Main(c) => (
                    false,
                    main.node_subtree_end[c.0 as usize],
                    std::cmp::Reverse(c.0),
                    m.root.0,
                ),
                CallSite::Overlay(c) => (
                    true,
                    self.node_subtree_end[c.0 as usize],
                    std::cmp::Reverse(c.0),
                    m.root.0,
                ),
            })
            .collect();
        points.sort_unstable();

        let n = main.node_kind.len() + self.node_kind.len();
        let mut out = Tree {
            source: main.source.clone(),
            tok_kind: main.tok_kind.clone(),
            tok_start: main.tok_start.clone(),
            node_kind: Vec::with_capacity(n),
            node_parent: Vec::with_capacity(n),
            node_first_tok: Vec::with_capacity(n),
            node_last_tok: Vec::with_capacity(n),
            node_subtree_end: Vec::new(),
        };
        enum Task {
            /// Copy nodes `from..to` of the main tree (`false`) or the overlay (`true`).
            Copy(bool, u32, u32),
            /// Insert the subtree of overlay root `root`, a child of `call`.
            Insert(u32, CallSite),
        }
        // (from overlay, first source id, first new id, count)
        let mut segments: Vec<(bool, u32, u32, u32)> = Vec::new();
        // (new id of an overlay root, its call)
        let mut roots: Vec<(u32, CallSite)> = Vec::new();
        // Tasks in reverse order; an explicit stack, so deep macro nesting cannot overflow.
        let mut stack: Vec<Task> = Vec::new();
        let expand = |stack: &mut Vec<Task>, in_overlay: bool, from: u32, to: u32| {
            // The insertion points inside `from..to` are those at positions `from + 1..=to`.
            let lo = points.partition_point(|p| (p.0, p.1) <= (in_overlay, from));
            let hi = points.partition_point(|p| (p.0, p.1) <= (in_overlay, to));
            let mut end = to;
            for p in points[lo..hi].iter().rev() {
                let call = if in_overlay {
                    CallSite::Overlay(NodeId(p.2.0))
                } else {
                    CallSite::Main(NodeId(p.2.0))
                };
                stack.push(Task::Copy(in_overlay, p.1, end));
                stack.push(Task::Insert(p.3, call));
                end = p.1;
            }
            stack.push(Task::Copy(in_overlay, from, end));
        };
        expand(&mut stack, false, 0, main.node_kind.len() as u32);
        while let Some(task) = stack.pop() {
            match task {
                Task::Copy(in_overlay, from, to) => {
                    if from >= to {
                        continue;
                    }
                    let (kind, parent, first, last) = if in_overlay {
                        (
                            &self.node_kind,
                            &self.node_parent,
                            &self.node_first_tok,
                            &self.node_last_tok,
                        )
                    } else {
                        (
                            &main.node_kind,
                            &main.node_parent,
                            &main.node_first_tok,
                            &main.node_last_tok,
                        )
                    };
                    let r = from as usize..to as usize;
                    segments.push((in_overlay, from, out.node_kind.len() as u32, to - from));
                    out.node_kind.extend_from_slice(&kind[r.clone()]);
                    out.node_parent.extend_from_slice(&parent[r.clone()]);
                    out.node_first_tok.extend_from_slice(&first[r.clone()]);
                    out.node_last_tok.extend_from_slice(&last[r]);
                }
                Task::Insert(root, call) => {
                    roots.push((out.node_kind.len() as u32, call));
                    expand(&mut stack, true, root, self.node_subtree_end[root as usize]);
                }
            }
        }

        // New ids of the source nodes; overlay nodes that were not copied keep 0 (never read).
        let mut new_main = vec![0u32; main.node_kind.len()];
        let mut new_overlay = vec![0u32; self.node_kind.len()];
        for &(in_overlay, from, to, len) in &segments {
            let map = if in_overlay {
                &mut new_overlay
            } else {
                &mut new_main
            };
            for (i, slot) in map[from as usize..(from + len) as usize]
                .iter_mut()
                .enumerate()
            {
                *slot = to + i as u32;
            }
        }
        for &(in_overlay, _, to, len) in &segments {
            let map = if in_overlay { &new_overlay } else { &new_main };
            for p in &mut out.node_parent[to as usize..(to + len) as usize] {
                if *p != NO_PARENT {
                    *p = map[*p as usize];
                }
            }
        }
        for &(id, call) in &roots {
            out.node_parent[id as usize] = match call {
                CallSite::Main(c) => new_main[c.0 as usize],
                CallSite::Overlay(c) => new_overlay[c.0 as usize],
            };
        }
        // Pre-order: a subtree ends where the last subtree of its children ends.
        let len = out.node_kind.len();
        out.node_subtree_end = (1..=len as u32).collect();
        for i in (1..len).rev() {
            let p = out.node_parent[i] as usize;
            if out.node_subtree_end[p] < out.node_subtree_end[i] {
                out.node_subtree_end[p] = out.node_subtree_end[i];
            }
        }
        Some((
            out,
            MergeMap {
                main: new_main,
                overlay: new_overlay,
            },
        ))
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
        path.and_then(|toks| path_idents(main, toks).pop())
            .unwrap_or("?")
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

/// The shape of a std macro ([`MACROS`]) whose path tokens are `path`.
fn std_shape(tree: &Tree, path: Range<u32>) -> Option<Shape> {
    let name = macro_name(tree, path)?;
    MACROS.iter().find(|(n, _)| *n == name).map(|&(_, s)| s)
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
/// if the macro is neither in [`MACROS`] nor in `extra`, or no shape parses its body cleanly.
/// A std macro has one shape; a configured one is tried with the shape of every matching
/// entry, in [`Shape::CONFIG`] order. Unknown macros return before any lexer work.
fn overlay_call(
    overlay: &mut Overlay,
    tree: &Tree,
    lexed: &Lexed,
    edition: Edition,
    extra: &MacroPaths,
    path: Range<u32>,
    tt: Range<u32>,
) -> Option<NodeId> {
    let std = std_shape(tree, path.clone());
    let mask = match std {
        Some(_) => 0,
        None if extra.is_empty() => 0,
        None => extra.mask(&path_idents(tree, path)),
    };
    if (std.is_none() && mask == 0) || tt.is_empty() {
        return None;
    }
    // Inside a token tree, main-tree tokens and lexer tokens correspond one to one.
    let start = tree.tok_start[tt.start as usize];
    let lex_first = lexed.start.binary_search(&start).ok()?;
    let lex_end = lex_first + tt.len();
    if lex_end > lexed.len() || lexed.start[lex_end] as usize != tree.token_range(tt.end - 1).end {
        return None;
    }
    let config = Shape::CONFIG
        .iter()
        .enumerate()
        .filter(|(i, _)| mask & (1 << i) != 0)
        .map(|(_, &(_, shape))| shape);
    for shape in std.into_iter().chain(config) {
        let root = match shape {
            Shape::Holes => holes(overlay, tree, lexed, edition, lex_first, tt.clone()),
            _ => {
                let mark = overlay.node_kind.len();
                let ok = parse_range(
                    overlay,
                    tree,
                    lexed,
                    edition,
                    entry_of(shape),
                    lex_first..lex_end,
                    lex_first,
                    tt.start,
                    None,
                );
                ok.then_some(NodeId(mark as u32))
            }
        };
        if root.is_some() {
            return root;
        }
    }
    None
}

fn entry_of(shape: Shape) -> fn(&mut Parser<'_>) {
    match shape {
        Shape::Args => grammar::entry::overlay::arg_list,
        Shape::Array => grammar::entry::overlay::array,
        Shape::Matches => grammar::entry::overlay::matches,
        Shape::LogArgs => grammar::entry::overlay::log_args,
        Shape::Json => grammar::entry::overlay::json,
        Shape::Items => grammar::entry::overlay::items,
        Shape::Stmts => grammar::entry::overlay::stmts,
        Shape::Message => grammar::entry::overlay::message,
        Shape::Holes => grammar::entry::overlay::block,
    }
}

/// Parses lexer tokens `range` with `entry` and appends the nodes to `overlay`, under `parent`
/// when given. `lex_first`/`tok_first` are the lexer and main-tree indices of the token tree's
/// first token. Returns false, leaving `overlay` unchanged, unless the parse is clean and
/// consumes the whole range.
#[allow(clippy::too_many_arguments)]
fn parse_range(
    overlay: &mut Overlay,
    tree: &Tree,
    lexed: &Lexed,
    edition: Edition,
    entry: fn(&mut Parser<'_>),
    range: Range<usize>,
    lex_first: usize,
    tok_first: u32,
    parent: Option<u32>,
) -> bool {
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_parser(lexed, &tree.source, range.clone(), edition, entry)
    }));
    let Ok((steps, messages)) = parsed else {
        return false;
    };
    if !messages.is_empty() {
        return false;
    }
    let mark = overlay.node_kind.len();
    let first = tok_first + (range.start - lex_first) as u32;
    let mut sink = OverlaySink {
        o: overlay,
        stack: parent.into_iter().collect(),
        base: usize::from(parent.is_some()),
        lex_first,
        tok_first,
        next: first,
        last: None,
        failed: false,
    };
    let all = intersperse_trivia(lexed, &tree.source, range, &steps, &messages, &mut sink);
    if !all || sink.failed {
        overlay.truncate(mark);
        return false;
    }
    true
}

/// `holes`: a `TOKEN_TREE` root over the whole body whose children are the `{ ... }` groups
/// that parse as block expressions, outermost first. `None` when no group does.
fn holes(
    overlay: &mut Overlay,
    tree: &Tree,
    lexed: &Lexed,
    edition: Edition,
    lex_first: usize,
    tt: Range<u32>,
) -> Option<NodeId> {
    let root = overlay.node_kind.len() as u32;
    overlay.node_kind.push(SyntaxKind::TOKEN_TREE as u16);
    overlay.node_parent.push(NO_PARENT);
    overlay.node_first_tok.push(tt.start);
    overlay.node_last_tok.push(tt.end - 1);
    overlay.node_subtree_end.push(0);
    let lex = |t: u32| lex_first + (t - tt.start) as usize;
    let mut t = tt.start + 1;
    while t + 1 < tt.end {
        if tree.token_kind(t) != SyntaxKind::L_CURLY {
            t += 1;
            continue;
        }
        // The matching `}`: token trees are balanced.
        let mut depth = 0u32;
        let mut close = t;
        for u in t..tt.end - 1 {
            match tree.token_kind(u) {
                SyntaxKind::L_CURLY => depth += 1,
                SyntaxKind::R_CURLY => {
                    depth -= 1;
                    if depth == 0 {
                        close = u;
                        break;
                    }
                }
                _ => {}
            }
        }
        if close == t {
            break;
        }
        let entry = grammar::entry::overlay::block;
        if parse_range(
            overlay,
            tree,
            lexed,
            edition,
            entry,
            lex(t)..lex(close) + 1,
            lex_first,
            tt.start,
            Some(root),
        ) {
            t = close + 1;
        } else {
            t += 1;
        }
    }
    if overlay.node_kind.len() as u32 == root + 1 {
        overlay.truncate(root as usize);
        return None;
    }
    overlay.node_subtree_end[root as usize] = overlay.node_kind.len() as u32;
    Some(NodeId(root))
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
    /// Entries at the bottom of `stack` that are not ours to close (the root of `holes`).
    base: usize,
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
        if self.stack.len() <= self.base {
            self.failed = true;
            return;
        }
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
