//! The parser input: non-trivia tokens with joint bits and contextual keyword kinds.
//!
//! Ported from rust-analyzer `crates/parser/src/input.rs` and `LexedStr::to_input` in
//! `crates/parser/src/shortcuts.rs` (MIT OR Apache-2.0, see NOTICE).

use super::Edition;
use super::kinds::SyntaxKind;
use super::lexer::Lexed;

/// A sequence of non-trivia tokens. The parser decides on kinds only, never on text.
pub(crate) struct Input {
    kind: Vec<SyntaxKind>,
    joint: Vec<u64>,
    contextual_kind: Vec<SyntaxKind>,
    edition: Edition,
}

impl Input {
    pub(crate) fn with_capacity(capacity: usize, edition: Edition) -> Self {
        Input {
            kind: Vec::with_capacity(capacity),
            joint: Vec::with_capacity(capacity.div_ceil(64)),
            contextual_kind: Vec::with_capacity(capacity),
            edition,
        }
    }

    #[inline]
    pub(crate) fn push(&mut self, kind: SyntaxKind) {
        self.push_impl(kind, SyntaxKind::EOF)
    }

    #[inline]
    pub(crate) fn push_ident(&mut self, contextual_kind: SyntaxKind) {
        self.push_impl(SyntaxKind::IDENT, contextual_kind)
    }

    /// Marks the last pushed token as joint with the next one.
    #[inline]
    pub(crate) fn was_joint(&mut self) {
        let n = self.len() - 1;
        self.joint[n / 64] |= 1 << (n % 64);
    }

    #[inline]
    fn push_impl(&mut self, kind: SyntaxKind, contextual_kind: SyntaxKind) {
        let idx = self.len();
        if idx.is_multiple_of(64) {
            self.joint.push(0);
        }
        self.kind.push(kind);
        self.contextual_kind.push(contextual_kind);
    }

    #[inline]
    pub(crate) fn kind(&self, idx: usize) -> SyntaxKind {
        self.kind.get(idx).copied().unwrap_or(SyntaxKind::EOF)
    }

    #[inline]
    pub(crate) fn contextual_kind(&self, idx: usize) -> SyntaxKind {
        self.contextual_kind
            .get(idx)
            .copied()
            .unwrap_or(SyntaxKind::EOF)
    }

    pub(crate) fn edition(&self) -> Edition {
        self.edition
    }

    #[inline]
    pub(crate) fn is_joint(&self, n: usize) -> bool {
        self.joint
            .get(n / 64)
            .is_some_and(|w| w & (1 << (n % 64)) != 0)
    }

    pub(crate) fn len(&self) -> usize {
        self.kind.len()
    }
}

impl Lexed {
    /// Builds the parser input for tokens `range` of this lexer output.
    pub(crate) fn to_input(
        &self,
        text: &str,
        range: std::ops::Range<usize>,
        edition: Edition,
    ) -> Input {
        let mut res = Input::with_capacity(range.len(), edition);
        let mut was_joint = false;
        for i in range {
            let kind = self.kind[i];
            if kind.is_trivia() {
                was_joint = false
            } else if kind == SyntaxKind::IDENT {
                let token_text = &text[self.range(i)];
                // nlint: a `$$$X` metavariable (pattern mode only) is marked with the contextual
                // kind `DOLLAR` so the grammar can accept it as a whole parameter list.
                let contextual = if token_text.starts_with("$$$") {
                    Some(SyntaxKind::DOLLAR)
                } else {
                    SyntaxKind::from_contextual_keyword(token_text, edition)
                };
                res.push_ident(contextual.unwrap_or(SyntaxKind::IDENT))
            } else {
                if was_joint {
                    res.was_joint();
                }
                res.push(kind);
                // A float with a fractional part is joint so that the parser knows which split
                // event to emit for `x.0.1`.
                if kind == SyntaxKind::FLOAT_NUMBER {
                    if !text[self.range(i)].ends_with('.') {
                        res.was_joint();
                    } else {
                        was_joint = false;
                    }
                } else {
                    was_joint = true;
                }
            }
        }
        res
    }
}
