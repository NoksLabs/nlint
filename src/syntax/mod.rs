//! Lexer, parser and flat lossless CST. Implemented in M1.
//!
//! Kind names follow rust-analyzer's `SyntaxKind` exactly.

/// A token or node kind. Values are assigned by the M1 kind table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Kind(pub u16);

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
/// in UTF-8 bytes. Trivia (whitespace, comments) are tokens.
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
