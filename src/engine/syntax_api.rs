//! The engine's only view of `crate::syntax`: `parse`, `index` and the kind constants it needs.
//!
//! Trees come from the real parser (rust-analyzer's grammar and kind names). The engine sees the
//! main tree only; the macro overlay is not used by the built-in rules yet.

use crate::syntax::{Edition, SyntaxKind};

pub use crate::syntax::{Kind, NO_PARENT, NodeId, NodeIndex, Tree};

/// Kind constants the engine needs, with rust-analyzer's names and values.
pub mod kinds {
    use super::{Kind, SyntaxKind};

    const fn k(kind: SyntaxKind) -> Kind {
        Kind(kind as u16)
    }

    pub const WHITESPACE: Kind = k(SyntaxKind::WHITESPACE);
    /// Plain comments only. Doc comments are `OUTER_DOC_COMMENT` / `INNER_DOC_COMMENT` tokens,
    /// so directives inside `///` or `//!` are not recognised.
    pub const COMMENT: Kind = k(SyntaxKind::COMMENT);
    pub const STRING: Kind = k(SyntaxKind::STRING);
    pub const IDENT: Kind = k(SyntaxKind::IDENT);
    pub const SOURCE_FILE: Kind = k(SyntaxKind::SOURCE_FILE);
    pub const METHOD_CALL_EXPR: Kind = k(SyntaxKind::METHOD_CALL_EXPR);
    pub const MACRO_CALL: Kind = k(SyntaxKind::MACRO_CALL);
    pub const NAME_REF: Kind = k(SyntaxKind::NAME_REF);
    pub const PATH: Kind = k(SyntaxKind::PATH);
    pub const TOKEN_TREE: Kind = k(SyntaxKind::TOKEN_TREE);
    /// One past the largest kind value.
    pub const COUNT: u16 = SyntaxKind::COUNT as u16;
}

/// Parses `source` into a tree. `lint` has no file path, so the edition is the latest (2024);
/// see the M1 wiring report for per-crate editions.
pub fn parse(source: &str) -> Tree {
    crate::syntax::parse(source, Edition::LATEST).tree
}

/// Builds the kind index of `tree` (counting sort).
pub fn index(tree: &Tree) -> NodeIndex {
    NodeIndex::build(tree)
}
