//! Parser events and their conversion into a balanced list of tree-building steps.
//!
//! Ported from rust-analyzer `crates/parser/src/event.rs` and `crates/parser/src/output.rs`
//! (MIT OR Apache-2.0, see NOTICE). The output is a plain `Vec<Step>` instead of the packed `u32`
//! encoding upstream.

use std::mem;
use std::num::NonZeroU32;

use super::kinds::SyntaxKind::{self, *};

/// The parser produces a flat list of events; [`process`] turns them into tree steps.
///
/// For left-recursive constructs the parser produces a child before its parent; `forward_parent`
/// is the offset from a `Start` to the `Start` of its parent (see `CompletedMarker::precede`).
#[derive(Debug, PartialEq, Clone, Copy)]
pub(crate) enum Event {
    /// Start of a node. Either abandoned (kind `TOMBSTONE`, ignored) or closed by `Finish`.
    Start {
        kind: SyntaxKind,
        forward_parent: Option<NonZeroU32>,
    },
    /// Closes the previous `Start`.
    Finish,
    /// One leaf. `n_raw_tokens` glues composite tokens such as `>>` from `>` `>`.
    Token { kind: SyntaxKind, n_raw_tokens: u8 },
    /// Splits a float literal in `x.0.1` into integer, dot and integer.
    FloatSplitHack { ends_in_dot: bool },
    /// Index into the parser's error list.
    Error { err: u32 },
}

impl Event {
    pub(crate) fn tombstone() -> Self {
        Event::Start {
            kind: TOMBSTONE,
            forward_parent: None,
        }
    }
}

/// A tree-building step: a depth-first walk over the tree, without trivia.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Step {
    Token {
        kind: SyntaxKind,
        n_input_tokens: u8,
    },
    FloatSplit {
        ends_in_dot: bool,
    },
    Enter {
        kind: SyntaxKind,
    },
    Exit,
    Error {
        err: u32,
    },
}

/// Resolves forward parents and tombstones. Returns the steps and the error messages.
pub(crate) fn process(mut events: Vec<Event>, errors: Vec<String>) -> (Vec<Step>, Vec<String>) {
    let mut res = Vec::with_capacity(events.len());
    let mut forward_parents = Vec::new();

    for i in 0..events.len() {
        match events[i] {
            Event::Start {
                kind,
                forward_parent,
            } => {
                // For events [A, B, C] where B is A's forward parent and C is B's, the tree is
                // C -> B -> A, so the kinds are entered in reverse.
                forward_parents.push(kind);
                let mut idx = i;
                let mut fp = forward_parent;
                while let Some(fwd) = fp {
                    idx += fwd.get() as usize;
                    fp = match mem::replace(&mut events[idx], Event::tombstone()) {
                        Event::Start {
                            kind,
                            forward_parent,
                        } => {
                            forward_parents.push(kind);
                            forward_parent
                        }
                        _ => unreachable!(),
                    };
                }

                for kind in forward_parents.drain(..).rev() {
                    if kind != TOMBSTONE {
                        res.push(Step::Enter { kind });
                    }
                }
            }
            Event::Finish => res.push(Step::Exit),
            Event::Token { kind, n_raw_tokens } => {
                res.push(Step::Token {
                    kind,
                    n_input_tokens: n_raw_tokens,
                });
            }
            Event::FloatSplitHack { ends_in_dot } => {
                res.push(Step::FloatSplit { ends_in_dot });
                let ev = mem::replace(&mut events[i + 1], Event::tombstone());
                assert!(matches!(ev, Event::Finish), "{ev:?}");
            }
            Event::Error { err } => res.push(Step::Error { err }),
        }
    }

    (res, errors)
}
