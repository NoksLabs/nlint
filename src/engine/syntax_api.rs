//! The engine's only view of `crate::syntax`: `parse`, `index` and the kind constants it needs.
//!
//! Trees come from the real parser (rust-analyzer's grammar and kind names). Pattern rules match
//! the main tree and the macro overlay; node rules and plugins walk the merged tree
//! ([`crate::syntax::Overlay::merged`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::syntax::SyntaxKind;

pub use crate::syntax::{Edition, Kind, NO_PARENT, NodeId, NodeIndex, Parse, Tree};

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

/// Parses `source` into a tree. Keywords depend on `edition` (see [`Editions`]).
pub fn parse(source: &str, edition: Edition) -> Tree {
    crate::syntax::parse(source, edition).tree
}

/// Parses `source` keeping the macro overlay (pattern rules match inside macro arguments).
pub fn parse_full(source: &str, edition: Edition) -> Parse {
    crate::syntax::parse(source, edition)
}

/// [`parse_full`] with the configured `exprArgs` macros overlaid too.
pub fn parse_with(source: &str, edition: Edition, macros: &crate::syntax::MacroPaths) -> Parse {
    crate::syntax::parse_with(source, edition, macros)
}

/// A [`Parse`] for a tree built some other way: no syntax errors and an empty overlay.
pub fn without_overlay(tree: Tree) -> Parse {
    Parse {
        tree,
        errors: Vec::new(),
        overlay: crate::syntax::Overlay::default(),
    }
}

/// Per-crate editions: the `edition` of the nearest `Cargo.toml` above a file, or the latest
/// edition when there is none. Lookups are cached per directory.
#[derive(Debug, Default)]
pub struct Editions {
    by_dir: HashMap<PathBuf, Edition>,
}

impl Editions {
    pub fn for_file(&mut self, file: &Path) -> Edition {
        let dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
        *self
            .by_dir
            .entry(dir)
            .or_insert_with(|| crate::syntax::edition_for_file(file).unwrap_or(Edition::LATEST))
    }
}

/// Builds the kind index of `tree` (counting sort).
pub fn index(tree: &Tree) -> NodeIndex {
    NodeIndex::build(tree)
}
