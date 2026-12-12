//! A bit-set of token kinds.
//!
//! Ported from rust-analyzer `crates/parser/src/token_set.rs` (MIT OR Apache-2.0, see NOTICE).

use super::kinds::SyntaxKind;

/// A bit-set of token `SyntaxKind`s.
#[derive(Clone, Copy)]
pub(crate) struct TokenSet([u64; 3]);

/// Only token kinds may be stored; node kinds come after this one.
const LAST_TOKEN_KIND: usize = SyntaxKind::WHITESPACE as usize;

impl TokenSet {
    pub(crate) const EMPTY: TokenSet = TokenSet([0; 3]);

    pub(crate) const fn new(kinds: &[SyntaxKind]) -> TokenSet {
        let mut res = [0; 3];
        let mut i = 0;
        while i < kinds.len() {
            let discriminant = kinds[i] as usize;
            assert!(discriminant <= LAST_TOKEN_KIND, "expected a token kind");
            res[discriminant / 64] |= 1 << (discriminant % 64);
            i += 1;
        }
        TokenSet(res)
    }

    pub(crate) const fn union(self, other: TokenSet) -> TokenSet {
        TokenSet([
            self.0[0] | other.0[0],
            self.0[1] | other.0[1],
            self.0[2] | other.0[2],
        ])
    }

    pub(crate) const fn contains(&self, kind: SyntaxKind) -> bool {
        let discriminant = kind as usize;
        if discriminant > LAST_TOKEN_KIND {
            return false;
        }
        self.0[discriminant / 64] & (1 << (discriminant % 64)) != 0
    }
}
