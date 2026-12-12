//! Interleaves trivia with parser steps and feeds the result to a tree sink.
//!
//! Ported from rust-analyzer `crates/parser/src/shortcuts.rs` (`intersperse_trivia`, `Builder`,
//! `n_attached_trivias`; MIT OR Apache-2.0, see NOTICE). Comments and doc comments before an item
//! are attached to the item; other trivia goes to the enclosing node.

use std::mem;
use std::ops::Range;

use super::event::Step;
use super::kinds::SyntaxKind::{self, *};
use super::lexer::Lexed;

/// Receives the tree in depth-first order, with trivia.
pub(crate) trait Sink {
    /// A token covering lexer tokens `lex` and source bytes `text`. `partial` is true for the
    /// pieces of a split float literal except the last one.
    fn token(&mut self, kind: SyntaxKind, lex: Range<usize>, text: Range<usize>, partial: bool);
    fn enter(&mut self, kind: SyntaxKind);
    fn exit(&mut self);
    fn error(&mut self, msg: &str, pos: usize);
}

enum State {
    PendingEnter,
    Normal,
    PendingExit,
}

struct Builder<'a, S: Sink> {
    lexed: &'a Lexed,
    text: &'a str,
    pos: usize,
    end: usize,
    state: State,
    sink: &'a mut S,
}

/// Replays `steps` over lexer tokens `range`, attaching trivia. Returns whether all tokens were
/// consumed.
pub(crate) fn intersperse_trivia<S: Sink>(
    lexed: &Lexed,
    text: &str,
    range: Range<usize>,
    steps: &[Step],
    errors: &[String],
    sink: &mut S,
) -> bool {
    let mut builder = Builder {
        lexed,
        text,
        pos: range.start,
        end: range.end,
        state: State::PendingEnter,
        sink,
    };

    for step in steps {
        match *step {
            Step::Token {
                kind,
                n_input_tokens,
            } => builder.token(kind, n_input_tokens),
            Step::FloatSplit { ends_in_dot } => builder.float_split(ends_in_dot),
            Step::Enter { kind } => builder.enter(kind),
            Step::Exit => builder.exit(),
            Step::Error { err } => {
                let text_pos = builder.lexed.start[builder.pos] as usize;
                builder.sink.error(&errors[err as usize], text_pos);
            }
        }
    }

    match mem::replace(&mut builder.state, State::Normal) {
        State::PendingExit => {
            builder.eat_trivias();
            builder.sink.exit();
        }
        State::PendingEnter | State::Normal => unreachable!(),
    }

    builder.pos == builder.end
}

impl<S: Sink> Builder<'_, S> {
    fn kind(&self, i: usize) -> SyntaxKind {
        self.lexed.kind[i]
    }

    fn token(&mut self, kind: SyntaxKind, n_tokens: u8) {
        match mem::replace(&mut self.state, State::Normal) {
            State::PendingEnter => unreachable!(),
            State::PendingExit => self.sink.exit(),
            State::Normal => (),
        }
        self.eat_trivias();
        self.do_token(kind, n_tokens as usize);
    }

    fn float_split(&mut self, has_pseudo_dot: bool) {
        match mem::replace(&mut self.state, State::Normal) {
            State::PendingEnter => unreachable!(),
            State::PendingExit => self.sink.exit(),
            State::Normal => (),
        }
        self.eat_trivias();
        self.do_float_split(has_pseudo_dot);
    }

    fn enter(&mut self, kind: SyntaxKind) {
        match mem::replace(&mut self.state, State::Normal) {
            State::PendingEnter => {
                self.sink.enter(kind);
                // No previous node to attach trivia to.
                return;
            }
            State::PendingExit => self.sink.exit(),
            State::Normal => (),
        }

        let n_trivias = (self.pos..self.end)
            .take_while(|&it| self.kind(it).is_trivia())
            .count();
        let leading = self.pos..self.pos + n_trivias;
        let n_attached = n_attached_trivias(
            kind,
            leading
                .rev()
                .map(|it| (self.kind(it), &self.text[self.lexed.range(it)])),
        );
        self.eat_n_trivias(n_trivias - n_attached);
        self.sink.enter(kind);
        self.eat_n_trivias(n_attached);
    }

    fn exit(&mut self) {
        match mem::replace(&mut self.state, State::PendingExit) {
            State::PendingEnter => unreachable!(),
            State::PendingExit => self.sink.exit(),
            State::Normal => (),
        }
    }

    fn eat_trivias(&mut self) {
        while self.pos < self.end {
            let kind = self.kind(self.pos);
            if !kind.is_trivia() {
                break;
            }
            self.do_token(kind, 1);
        }
    }

    fn eat_n_trivias(&mut self, n: usize) {
        for _ in 0..n {
            let kind = self.kind(self.pos);
            debug_assert!(kind.is_trivia());
            self.do_token(kind, 1);
        }
    }

    fn do_token(&mut self, kind: SyntaxKind, n_tokens: usize) {
        let lo = self.lexed.start[self.pos] as usize;
        let hi = self.lexed.start[self.pos + n_tokens] as usize;
        self.sink
            .token(kind, self.pos..self.pos + n_tokens, lo..hi, false);
        self.pos += n_tokens;
    }

    fn do_float_split(&mut self, has_pseudo_dot: bool) {
        let lex = self.pos..self.pos + 1;
        let range = self.lexed.range(self.pos);
        let text = &self.text[range.clone()];

        match text.find('.') {
            Some(dot) => {
                let left = range.start..range.start + dot;
                let dot_range = left.end..left.end + 1;
                let right = dot_range.end..range.end;
                assert!(!left.is_empty());
                self.sink.enter(NAME_REF);
                self.sink.token(INT_NUMBER, lex.clone(), left, true);
                self.sink.exit();

                // The original exit was removed by `process`; close the field expression here.
                self.sink.exit();

                self.sink
                    .token(DOT, lex.clone(), dot_range, !has_pseudo_dot);

                if has_pseudo_dot {
                    assert!(right.is_empty(), "{text}");
                    self.state = State::Normal;
                } else {
                    assert!(!right.is_empty(), "{text}");
                    self.sink.enter(NAME_REF);
                    self.sink.token(INT_NUMBER, lex, right, false);
                    self.sink.exit();

                    // The parser left an unbalanced start node; close it on the next step.
                    self.state = State::PendingExit;
                }
            }
            None => {
                // A float without a dot (`1e0`) after a field access.
                self.sink.error("illegal float literal", self.pos);
                self.sink.enter(ERROR);
                self.sink.token(FLOAT_NUMBER, lex, range, false);
                self.sink.exit();

                self.sink.exit();

                self.state = if has_pseudo_dot {
                    State::Normal
                } else {
                    State::PendingExit
                };
            }
        }

        self.pos += 1;
    }
}

fn n_attached_trivias<'a>(
    kind: SyntaxKind,
    trivias: impl Iterator<Item = (SyntaxKind, &'a str)>,
) -> usize {
    match kind {
        CONST | ENUM | FN | IMPL | MACRO_CALL | MACRO_DEF | MACRO_RULES | MODULE | RECORD_FIELD
        | STATIC | STRUCT | TRAIT | TUPLE_FIELD | TYPE_ALIAS | UNION | USE | VARIANT
        | EXTERN_CRATE => {
            let mut res = 0;
            let mut trivias = trivias.enumerate().peekable();

            while let Some((i, (kind, text))) = trivias.next() {
                match kind {
                    WHITESPACE if text.contains("\n\n") => {
                        // Skip the blank line if a doc comment follows.
                        if let Some((COMMENT, peek_text)) = trivias.peek().map(|(_, pair)| pair)
                            && is_outer(peek_text)
                        {
                            continue;
                        }
                        break;
                    }
                    COMMENT => {
                        if is_inner(text) {
                            break;
                        }
                        res = i + 1;
                    }
                    _ => (),
                }
            }
            res
        }
        _ => 0,
    }
}

fn is_outer(text: &str) -> bool {
    if text.starts_with("////") || text.starts_with("/***") {
        return false;
    }
    text.starts_with("///") || text.starts_with("/**")
}

fn is_inner(text: &str) -> bool {
    text.starts_with("//!") || text.starts_with("/*!")
}
