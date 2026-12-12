//! Lexer, parser and flat lossless CST.
//!
//! The pipeline is: [`lexer::lex`] (our own lexer) → parser input with joint bits → the grammar
//! ported from rust-analyzer produces events → events become steps → trivia are attached and a
//! flat [`Tree`] is built. Kind names follow rust-analyzer's `SyntaxKind` exactly, so our dump
//! can be compared with rust-analyzer's `test_data/*.rast` files.
//!
//! Macro calls from a fixed std list (plus configured [`MacroPaths`]) get a second parse of their
//! arguments in the [`Overlay`]; the main tree stays identical to rust-analyzer's.

mod build;
pub mod dev;
pub mod dump;
mod edition;
mod event;
// The ported grammar keeps upstream's prefix and macro entry points; the pattern compiler (M3)
// is expected to use them.
#[allow(dead_code)]
mod grammar;
mod input;
mod kinds;
pub mod lexer;
mod overlay;
mod parser;
mod token_set;
mod tree;
#[rustfmt::skip]
mod unicode;

pub use edition::{Edition, edition_for_file};
pub use kinds::SyntaxKind;
pub use overlay::{CallSite, MACROS, MacroArgs, MacroPaths, Overlay, Shape};
pub use tree::{Children, Element};

/// A token or node kind: the value of a [`SyntaxKind`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Kind(pub u16);

impl Kind {
    /// The [`SyntaxKind`] with this value, if it is in range.
    pub fn syntax_kind(self) -> Option<SyntaxKind> {
        SyntaxKind::from_raw(self.0)
    }

    /// rust-analyzer's name for this kind (`METHOD_CALL_EXPR`), or `"?"` if out of range.
    pub fn name(self) -> &'static str {
        self.syntax_kind().map_or("?", SyntaxKind::name)
    }
}

impl From<SyntaxKind> for Kind {
    fn from(kind: SyntaxKind) -> Kind {
        Kind(kind as u16)
    }
}

impl PartialEq<SyntaxKind> for Kind {
    fn eq(&self, other: &SyntaxKind) -> bool {
        self.0 == *other as u16
    }
}

impl std::fmt::Debug for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Index of a node in [`Tree`]'s node columns (pre-order).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u32);

impl NodeId {
    /// The root node is always first in pre-order.
    pub const ROOT: NodeId = NodeId(0);
}

/// Parent value of the root node.
pub const NO_PARENT: u32 = u32::MAX;

/// A flat, lossless syntax tree stored as columns.
///
/// Token `i` covers `tok_start[i]..tok_start[i + 1]` (or `..source.len()` for the last one),
/// in UTF-8 bytes. Trivia (whitespace, comments) are tokens. Every byte of `source` belongs to
/// exactly one token, so concatenating the tokens gives the source back.
///
/// A node owns tokens `node_first_tok..=node_last_tok`. A node without tokens (rare, only after
/// errors) has `node_last_tok == node_first_tok.wrapping_sub(1)`; use [`Tree::node_tokens`].
#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub source: String,
    pub tok_kind: Vec<u16>,
    pub tok_start: Vec<u32>,
    pub node_kind: Vec<u16>,
    /// [`NO_PARENT`] for the root.
    pub node_parent: Vec<u32>,
    pub node_first_tok: Vec<u32>,
    /// Inclusive.
    pub node_last_tok: Vec<u32>,
    /// One past the last node of this node's subtree, in pre-order.
    pub node_subtree_end: Vec<u32>,
}

/// Nodes grouped by kind (counting sort), plus a bitset of kinds present in the tree.
#[derive(Clone, Debug, Default)]
pub struct NodeIndex {
    /// `nodes[offsets[k]..offsets[k + 1]]` are the nodes of kind `k`, in pre-order.
    pub offsets: Vec<u32>,
    pub nodes: Vec<NodeId>,
    /// Bit `k` is set when at least one node of kind `k` exists.
    pub present: Vec<u64>,
}

impl NodeIndex {
    /// All nodes of `kind`, in pre-order. Empty if the kind is absent.
    pub fn of_kind(&self, kind: Kind) -> &[NodeId] {
        let k = usize::from(kind.0);
        match (self.offsets.get(k), self.offsets.get(k + 1)) {
            (Some(&start), Some(&end)) => &self.nodes[start as usize..end as usize],
            _ => &[],
        }
    }

    /// Whether any node of `kind` exists.
    pub fn is_present(&self, kind: Kind) -> bool {
        let k = usize::from(kind.0);
        self.present
            .get(k / 64)
            .is_some_and(|word| word & (1 << (k % 64)) != 0)
    }
}

/// A lexer or parser error at a byte offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    pub offset: u32,
    pub message: String,
}

/// The result of [`parse`]: the tree, the errors in rust-analyzer's order (parser errors, then
/// lexer errors) and the macro overlay.
#[derive(Clone, Debug, Default)]
pub struct Parse {
    pub tree: Tree,
    pub errors: Vec<SyntaxError>,
    pub overlay: Overlay,
}

/// Which grammar entry parsed a pattern (tried in this order by [`parse_pattern`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternEntry {
    Expr,
    Stmt,
    Item,
    Type,
}

impl PatternEntry {
    pub const ALL: [PatternEntry; 4] = [
        PatternEntry::Expr,
        PatternEntry::Stmt,
        PatternEntry::Item,
        PatternEntry::Type,
    ];

    pub fn name(self) -> &'static str {
        match self {
            PatternEntry::Expr => "expression",
            PatternEntry::Stmt => "statement",
            PatternEntry::Item => "item",
            PatternEntry::Type => "type",
        }
    }
}

/// Parses pattern text: `$NAME`/`$$$NAME`/`$_`/`$$$` are lexed as identifiers, and the
/// expression, statement, item and type entries are tried in that order. The first entry that
/// consumes everything without errors wins; the tree's root is a `SOURCE_FILE` wrapper around
/// the pattern node. On failure, returns the error of the entry that got furthest.
///
/// `macros` extends the overlaid macros, as for [`parse_with`].
pub fn parse_pattern(
    text: &str,
    edition: Edition,
    macros: &MacroPaths,
) -> Result<(Parse, PatternEntry), SyntaxError> {
    let lexed = lexer::lex_pattern(text, edition);
    if let Some((tok, msg)) = lexed.errors.first() {
        return Err(SyntaxError {
            offset: lexed.start[*tok as usize],
            message: msg.clone(),
        });
    }
    let mut best: Option<SyntaxError> = None;
    for entry in PatternEntry::ALL {
        let f: fn(&mut parser::Parser<'_>) = match entry {
            PatternEntry::Expr => grammar::entry::overlay::pattern_expr,
            PatternEntry::Stmt => grammar::entry::overlay::pattern_stmt,
            PatternEntry::Item => grammar::entry::overlay::pattern_item,
            PatternEntry::Type => grammar::entry::overlay::pattern_type,
        };
        let (tree, errors) = tree::build_with_entry(text.to_string(), &lexed, edition, f);
        match errors.into_iter().next() {
            None => {
                let overlay = overlay::build(&tree, &lexed, edition, macros);
                return Ok((
                    Parse {
                        tree,
                        errors: Vec::new(),
                        overlay,
                    },
                    entry,
                ));
            }
            Some(e) => {
                if best.as_ref().is_none_or(|b| e.offset > b.offset) {
                    best = Some(e);
                }
            }
        }
    }
    Err(best.unwrap_or(SyntaxError {
        offset: 0,
        message: "empty pattern".into(),
    }))
}

/// Parses a whole source file.
pub fn parse(source: impl Into<String>, edition: Edition) -> Parse {
    parse_with(source, edition, &MacroPaths::default())
}

/// [`parse`] with `macros` overlaid on top of the std list ([`MACROS`]).
pub fn parse_with(source: impl Into<String>, edition: Edition, macros: &MacroPaths) -> Parse {
    let source = source.into();
    let lexed = lexer::lex(&source, edition);
    let (mut tree, errors) = tree::build_source_file(source, &lexed, edition);
    let overlay = overlay::build(&tree, &lexed, edition, macros);
    tree.source.shrink_to_fit();
    Parse {
        tree,
        errors,
        overlay,
    }
}
