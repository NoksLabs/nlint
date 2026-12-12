//! The engine's only view of `crate::syntax`: `parse`, `index` and a few kind constants.
//!
//! STAND-IN UNTIL M1 MERGES. The parser lands in parallel, so this file holds a throwaway
//! tokenizer that produces a valid [`Tree`] with a single `SOURCE_FILE` root and lexes comments,
//! strings and chars well enough for directives to be found. It produces no expression nodes,
//! so the syntax rules cannot fire until the real parser is wired in here.
//!
//! After the merge, replace the body of this file with re-exports of the parser's entry
//! point, its `NodeIndex` constructor and its kind constants (rust-analyzer names), and delete
//! the stand-in tokenizer. Nothing else in the engine refers to `crate::syntax` directly.

pub use crate::syntax::{Kind, NO_PARENT, NodeId, NodeIndex, Tree};

/// Kind constants the engine needs, named as in rust-analyzer's `SyntaxKind`.
/// The values are placeholders until the M1 kind table exists.
pub mod kinds {
    use super::Kind;

    pub const WHITESPACE: Kind = Kind(1);
    pub const COMMENT: Kind = Kind(2);
    pub const STRING: Kind = Kind(3);
    pub const IDENT: Kind = Kind(4);
    /// Any other token (stand-in only).
    pub const OTHER: Kind = Kind(5);
    pub const SOURCE_FILE: Kind = Kind(6);
    pub const METHOD_CALL_EXPR: Kind = Kind(7);
    pub const MACRO_CALL: Kind = Kind(8);
    pub const NAME_REF: Kind = Kind(9);
    pub const PATH: Kind = Kind(10);
    pub const TOKEN_TREE: Kind = Kind(11);
    /// One past the largest kind value.
    pub const COUNT: u16 = 12;
}

/// Parses `source` into a tree.
pub fn parse(source: &str) -> Tree {
    let mut tree = Tree {
        source: source.to_string(),
        ..Tree::default()
    };
    for (kind, start) in tokenize(source) {
        tree.tok_kind.push(kind.0);
        tree.tok_start.push(start as u32);
    }
    tree.node_kind.push(kinds::SOURCE_FILE.0);
    tree.node_parent.push(NO_PARENT);
    tree.node_first_tok.push(0);
    tree.node_last_tok
        .push(tree.tok_kind.len().saturating_sub(1) as u32);
    tree.node_subtree_end.push(1);
    tree
}

/// Builds the kind index of `tree` (counting sort).
pub fn index(tree: &Tree) -> NodeIndex {
    let n = usize::from(kinds::COUNT);
    let mut counts = vec![0u32; n + 1];
    for &k in &tree.node_kind {
        counts[usize::from(k) + 1] += 1;
    }
    for k in 1..=n {
        counts[k] += counts[k - 1];
    }
    let offsets = counts.clone();
    let mut nodes = vec![NodeId(0); tree.node_kind.len()];
    for (i, &k) in tree.node_kind.iter().enumerate() {
        let slot = &mut counts[usize::from(k)];
        nodes[*slot as usize] = NodeId(i as u32);
        *slot += 1;
    }
    let mut present = vec![0u64; n.div_ceil(64)];
    for &k in &tree.node_kind {
        present[usize::from(k) / 64] |= 1 << (k % 64);
    }
    NodeIndex {
        offsets,
        nodes,
        present,
    }
}

/// Stand-in tokenizer: whitespace, comments (nested block comments), strings (plain, byte,
/// C and raw), char literals versus lifetimes, identifiers, and single-character other tokens.
fn tokenize(src: &str) -> Vec<(Kind, usize)> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let c = b[i];
        let kind = if c.is_ascii_whitespace() {
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            kinds::WHITESPACE
        } else if b[i..].starts_with(b"//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            kinds::COMMENT
        } else if b[i..].starts_with(b"/*") {
            let mut depth = 0;
            while i < b.len() {
                if b[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if b[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            kinds::COMMENT
        } else if let Some(end) = raw_string_end(b, i) {
            i = end;
            kinds::STRING
        } else if c == b'"' || ((c == b'b' || c == b'c') && b.get(i + 1) == Some(&b'"')) {
            i += if c == b'"' { 1 } else { 2 };
            while i < b.len() && b[i] != b'"' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i = (i + 1).min(b.len());
            kinds::STRING
        } else if c == b'\'' {
            // `'x'`, `'\n'`, `'\u{..}'` are chars; `'a` is a lifetime.
            let rest = &src[i + 1..];
            let mut chars = rest.char_indices();
            match chars.next() {
                Some((_, '\\')) => {
                    let close = rest[1..].find('\'').map_or(rest.len(), |p| p + 2);
                    i += 1 + close;
                }
                Some((_, ch)) if rest[ch.len_utf8()..].starts_with('\'') => {
                    i += 1 + ch.len_utf8() + 1;
                }
                _ => i += 1,
            }
            kinds::OTHER
        } else if c == b'_' || c.is_ascii_alphanumeric() || c >= 0x80 {
            while i < b.len() && (b[i] == b'_' || b[i].is_ascii_alphanumeric() || b[i] >= 0x80) {
                i += 1;
            }
            kinds::IDENT
        } else {
            i += 1;
            kinds::OTHER
        };
        while i < b.len() && !src.is_char_boundary(i) {
            i += 1;
        }
        out.push((kind, start));
    }
    out
}

/// End of a raw string (`r"…"`, `r#"…"#`, `br…`, `cr…`) starting at `i`.
fn raw_string_end(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    if matches!(b.get(j), Some(b'b' | b'c')) {
        j += 1;
    }
    if b.get(j) != Some(&b'r') {
        return None;
    }
    j += 1;
    let hashes = b[j..].iter().take_while(|&&x| x == b'#').count();
    j += hashes;
    if b.get(j) != Some(&b'"') {
        return None;
    }
    j += 1;
    while j < b.len() {
        if b[j] == b'"'
            && b[j + 1..]
                .iter()
                .take(hashes)
                .filter(|&&x| x == b'#')
                .count()
                == hashes
        {
            return Some(j + 1 + hashes);
        }
        j += 1;
    }
    Some(b.len())
}
