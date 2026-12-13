//! The low-level parser API used by the grammar: a cursor over [`Input`] that records events.
//!
//! Ported from rust-analyzer `crates/parser/src/parser.rs` (MIT OR Apache-2.0, see NOTICE).
//! Differences: no `drop_bomb` crate (an unfinished [`Marker`] is caught by a debug assertion),
//! one edition per input instead of one per token, and a nesting limit: [`MAX_DEPTH`] open
//! nodes, plus [`MAX_LINKS`] links of `else if` chains, which the grammar parses in a loop
//! (see [`Parser::start_link`]).

use std::cell::Cell;
use std::num::NonZeroU32;

use super::Edition;
use super::event::Event;
use super::input::Input;
use super::kinds::SyntaxKind::{self, EOF, ERROR, TOMBSTONE};
use super::kinds::T;
use super::token_set::TokenSet;

#[inline]
fn fwd_parent(offset: u32) -> NonZeroU32 {
    NonZeroU32::new(offset).expect("forward-parent offset must be non-zero")
}

/// A cursor over the token stream that produces a flat list of [`Event`]s.
pub(crate) struct Parser<'t> {
    inp: &'t Input,
    pos: usize,
    events: Vec<Event>,
    errors: Vec<String>,
    steps: Cell<u32>,
    /// Markers started and not yet completed or abandoned: the nesting depth. Link markers
    /// ([`Parser::start_link`]) are counted in `links` instead.
    open: u32,
    /// Link markers started and not yet completed or abandoned.
    links: u32,
    /// Set when `open` passed [`MAX_DEPTH`] or `links` passed [`MAX_LINKS`]: from then on the
    /// parser sees `EOF`, so the grammar unwinds, and [`Parser::finish`] puts the rest of the
    /// input in an `ERROR` node.
    halted: bool,
}

/// The deepest nesting of open nodes the grammar may build. The grammar is recursive, so this
/// bounds its stack use; real code stays far below it. Links of `else if` chains are not
/// counted here but in [`MAX_LINKS`], so the tree is at most `MAX_DEPTH + MAX_LINKS` deep.
pub(crate) const MAX_DEPTH: u32 = 1_500;

/// The most open link markers ([`Parser::start_link`]): the arms of one `else if` chain, or of
/// chains nested in one another. The grammar parses chains in a loop, so this bounds the tree
/// depth, not the stack use.
pub(crate) const MAX_LINKS: u32 = 100_000;

const PARSER_STEP_LIMIT: usize = if cfg!(debug_assertions) {
    150_000
} else {
    15_000_000
};

impl<'t> Parser<'t> {
    pub(crate) fn new(inp: &'t Input) -> Parser<'t> {
        Parser {
            inp,
            pos: 0,
            events: Vec::with_capacity(2 * inp.len()),
            errors: Vec::new(),
            steps: Cell::new(0),
            open: 0,
            links: 0,
            halted: false,
        }
    }

    pub(crate) fn finish(mut self) -> (Vec<Event>, Vec<String>) {
        if self.halted && self.pos < self.inp.len() {
            // The input after the point where nesting got too deep, as one `ERROR` node inside
            // the root (or around everything when the entry abandoned its root).
            let mut tail = vec![Event::Start {
                kind: ERROR,
                forward_parent: None,
            }];
            tail.extend((self.pos..self.inp.len()).map(|i| Event::Token {
                kind: self.inp.kind(i),
                n_raw_tokens: 1,
            }));
            tail.push(Event::Finish);
            if matches!(self.events.last(), Some(Event::Finish)) {
                let at = self.events.len() - 1;
                self.events.splice(at..at, tail);
            } else {
                self.events.insert(
                    0,
                    Event::Start {
                        kind: ERROR,
                        forward_parent: None,
                    },
                );
                self.events.extend(tail);
                self.events.push(Event::Finish);
            }
        }
        (self.events, self.errors)
    }

    /// The kind of token `i`, or `EOF` once the parser has halted.
    #[inline]
    fn kind_at(&self, i: usize) -> SyntaxKind {
        if self.halted { EOF } else { self.inp.kind(i) }
    }

    /// The kind of the current token, or `EOF`.
    pub(crate) fn current(&self) -> SyntaxKind {
        self.nth(0)
    }

    /// Lookahead: the kind of the `n`th next token.
    pub(crate) fn nth(&self, n: usize) -> SyntaxKind {
        assert!(n <= 3);

        let steps = self.steps.get();
        assert!(
            (steps as usize) < PARSER_STEP_LIMIT,
            "the parser seems stuck"
        );
        self.steps.set(steps + 1);

        self.kind_at(self.pos + n)
    }

    /// Whether the current token is `kind`.
    pub(crate) fn at(&self, kind: SyntaxKind) -> bool {
        self.nth_at(0, kind)
    }

    pub(crate) fn nth_at(&self, n: usize, kind: SyntaxKind) -> bool {
        match kind {
            T![-=] => self.at_composite2(n, T![-], T![=]),
            T![->] => self.at_composite2(n, T![-], T![>]),
            T![::] => self.at_composite2(n, T![:], T![:]),
            T![!=] => self.at_composite2(n, T![!], T![=]),
            T![..] => self.at_composite2(n, T![.], T![.]),
            T![*=] => self.at_composite2(n, T![*], T![=]),
            T![/=] => self.at_composite2(n, T![/], T![=]),
            T![&&] => self.at_composite2(n, T![&], T![&]),
            T![&=] => self.at_composite2(n, T![&], T![=]),
            T![%=] => self.at_composite2(n, T![%], T![=]),
            T![^=] => self.at_composite2(n, T![^], T![=]),
            T![+=] => self.at_composite2(n, T![+], T![=]),
            T![<<] => self.at_composite2(n, T![<], T![<]),
            T![<=] => self.at_composite2(n, T![<], T![=]),
            T![==] => self.at_composite2(n, T![=], T![=]),
            T![=>] => self.at_composite2(n, T![=], T![>]),
            T![>=] => self.at_composite2(n, T![>], T![=]),
            T![>>] => self.at_composite2(n, T![>], T![>]),
            T![|=] => self.at_composite2(n, T![|], T![=]),
            T![||] => self.at_composite2(n, T![|], T![|]),

            T![...] => self.at_composite3(n, T![.], T![.], T![.]),
            T![..=] => self.at_composite3(n, T![.], T![.], T![=]),
            T![<<=] => self.at_composite3(n, T![<], T![<], T![=]),
            T![>>=] => self.at_composite3(n, T![>], T![>], T![=]),

            _ => self.kind_at(self.pos + n) == kind,
        }
    }

    /// Whether the `n`th token is an identifier or a keyword. Unlike [`Parser::nth`], `n` has no
    /// upper bound (nlint addition, for the keys of macro bodies).
    pub(crate) fn nth_at_any_identifier(&self, n: usize) -> bool {
        self.kind_at(self.pos + n).is_any_identifier()
    }

    /// Consumes the next token if it is `kind`.
    pub(crate) fn eat(&mut self, kind: SyntaxKind) -> bool {
        if !self.at(kind) {
            return false;
        }
        let n_raw_tokens = match kind {
            T![-=]
            | T![->]
            | T![::]
            | T![!=]
            | T![..]
            | T![*=]
            | T![/=]
            | T![&&]
            | T![&=]
            | T![%=]
            | T![^=]
            | T![+=]
            | T![<<]
            | T![<=]
            | T![==]
            | T![=>]
            | T![>=]
            | T![>>]
            | T![|=]
            | T![||] => 2,

            T![...] | T![..=] | T![<<=] | T![>>=] => 3,
            _ => 1,
        };
        self.do_bump(kind, n_raw_tokens);
        true
    }

    pub(crate) fn eat_contextual_kw(&mut self, kind: SyntaxKind) -> bool {
        if !self.at_contextual_kw(kind) {
            return false;
        }
        self.bump_remap(kind);
        true
    }

    /// Consumes the next token as an identifier, even if it is a strict keyword.
    pub(crate) fn bump_remap_any_ident(&mut self) {
        assert!(self.current().is_any_identifier());
        self.bump_remap(T![ident]);
    }

    fn at_composite2(&self, n: usize, k1: SyntaxKind, k2: SyntaxKind) -> bool {
        self.kind_at(self.pos + n) == k1
            && self.kind_at(self.pos + n + 1) == k2
            && self.inp.is_joint(self.pos + n)
    }

    fn at_composite3(&self, n: usize, k1: SyntaxKind, k2: SyntaxKind, k3: SyntaxKind) -> bool {
        self.kind_at(self.pos + n) == k1
            && self.kind_at(self.pos + n + 1) == k2
            && self.kind_at(self.pos + n + 2) == k3
            && self.inp.is_joint(self.pos + n)
            && self.inp.is_joint(self.pos + n + 1)
    }

    /// Whether the current token is in `kinds`.
    pub(crate) fn at_ts(&self, kinds: TokenSet) -> bool {
        kinds.contains(self.current())
    }

    /// Whether the current token is the contextual keyword `kw`.
    pub(crate) fn at_contextual_kw(&self, kw: SyntaxKind) -> bool {
        !self.halted && self.inp.contextual_kind(self.pos) == kw
    }

    /// Whether the `n`th token is the contextual keyword `kw`.
    pub(crate) fn nth_at_contextual_kw(&self, n: usize, kw: SyntaxKind) -> bool {
        !self.halted && self.inp.contextual_kind(self.pos + n) == kw
    }

    /// Whether the `n`th token is a contextual keyword in `kinds`.
    pub(crate) fn nth_at_contextual_ts(&self, n: usize, kinds: TokenSet) -> bool {
        !self.halted && kinds.contains(self.inp.contextual_kind(self.pos + n))
    }

    /// Starts a node. Everything consumed until the marker is completed belongs to it.
    pub(crate) fn start(&mut self) -> Marker {
        self.open += 1;
        if self.open > MAX_DEPTH {
            self.halt();
        }
        let pos = self.events.len() as u32;
        self.push_event(Event::tombstone());
        Marker::new(pos, false)
    }

    /// Starts a node like [`Parser::start`], for a link of a chain that the grammar parses in a
    /// loop instead of by recursion (the `IF_EXPR` of an `else if`). It counts towards
    /// [`MAX_LINKS`] instead of [`MAX_DEPTH`]. Not in rust-analyzer, which recurses there.
    pub(crate) fn start_link(&mut self) -> Marker {
        self.links += 1;
        if self.links > MAX_LINKS {
            self.halt();
        }
        let pos = self.events.len() as u32;
        self.push_event(Event::tombstone());
        Marker::new(pos, true)
    }

    /// Stops parsing: from now on the parser sees `EOF` (reported once).
    fn halt(&mut self) {
        if !self.halted {
            self.error("nesting too deep: the rest of the file is not parsed");
            self.halted = true;
        }
    }

    /// Consumes the next token, which must be `kind` (nothing once the parser has halted).
    pub(crate) fn bump(&mut self, kind: SyntaxKind) {
        if self.halted {
            return;
        }
        assert!(self.eat(kind));
    }

    /// Consumes one token, whatever it is.
    pub(crate) fn bump_any(&mut self) {
        let kind = self.nth(0);
        if kind == EOF {
            return;
        }
        self.do_bump(kind, 1);
    }

    /// Consumes a float literal that is really `<int>.<int>` or `<int>.` after a field access.
    pub(crate) fn split_float(&mut self, mut marker: Marker) -> (bool, Marker) {
        assert!(self.at(SyntaxKind::FLOAT_NUMBER));
        debug_assert!(!marker.link);
        let ends_in_dot = !self.inp.is_joint(self.pos);
        if !ends_in_dot {
            let new_marker = self.start();
            let idx = marker.pos as usize;
            match &mut self.events[idx] {
                Event::Start {
                    forward_parent,
                    kind,
                } => {
                    *kind = SyntaxKind::FIELD_EXPR;
                    *forward_parent = Some(fwd_parent(new_marker.pos - marker.pos));
                }
                _ => unreachable!(),
            }
            marker.defuse();
            self.open -= 1;
            marker = new_marker;
        };
        self.pos += 1;
        self.push_event(Event::FloatSplitHack { ends_in_dot });
        (ends_in_dot, marker)
    }

    /// Consumes one token and gives it kind `kind` (contextual keywords).
    pub(crate) fn bump_remap(&mut self, kind: SyntaxKind) {
        if self.nth(0) == EOF {
            return;
        }
        self.do_bump(kind, 1);
    }

    pub(crate) fn start_builtin_kw(&mut self, kw: SyntaxKind) -> Option<Marker> {
        if self.at(kw) {
            let m = self.start();
            self.bump(kw);
            Some(m)
        } else if self.at_contextual_kw(T![builtin])
            && self.nth_at(1, T![#])
            && self.nth_at_contextual_kw(2, kw)
        {
            let m = self.start();
            self.bump_remap(T![builtin]);
            self.bump(T![#]);
            self.bump_remap(kw);
            Some(m)
        } else {
            None
        }
    }

    pub(crate) fn eat_builtin_kw(&mut self, kw: SyntaxKind) -> bool {
        self.start_builtin_kw(kw).map(|m| m.abandon(self)).is_some()
    }

    pub(crate) fn at_builtin_ts(&mut self, keywords: TokenSet) -> bool {
        self.at_ts(keywords)
            || (self.at_contextual_kw(T![builtin])
                && self.nth_at(1, T![#])
                && self.nth_at_contextual_ts(2, keywords))
    }

    /// Records an error at the current position.
    pub(crate) fn error<T: Into<String>>(&mut self, message: T) {
        // After a halt, the grammar unwinds over a fake `EOF`; its errors would only be noise.
        if self.halted {
            return;
        }
        let err = self.errors.len() as u32;
        self.errors.push(message.into());
        self.push_event(Event::Error { err });
    }

    /// Consumes `kind` or records an error.
    pub(crate) fn expect(&mut self, kind: SyntaxKind) -> bool {
        if self.eat(kind) {
            return true;
        }
        self.error(format!("expected {kind:?}"));
        false
    }

    /// Wraps the next token in an `ERROR` node.
    pub(crate) fn err_and_bump(&mut self, message: &str) {
        let m = self.start();
        self.error(message);
        self.bump_any();
        m.complete(self, ERROR);
    }

    /// Records an error and consumes the next token unless it is in `recovery` (or a brace).
    /// Returns true if recovery kicked in.
    pub(crate) fn err_recover(&mut self, message: &str, recovery: TokenSet) -> bool {
        if matches!(self.current(), T!['{'] | T!['}']) {
            self.error(message);
            return true;
        }

        if self.at_ts(recovery) {
            self.error(message);
            return true;
        }

        let m = self.start();
        self.error(message);
        self.bump_any();
        m.complete(self, ERROR);
        false
    }

    fn do_bump(&mut self, kind: SyntaxKind, n_raw_tokens: u8) {
        self.pos += n_raw_tokens as usize;
        self.steps.set(0);
        self.push_event(Event::Token { kind, n_raw_tokens });
    }

    fn push_event(&mut self, event: Event) {
        self.events.push(event);
    }

    pub(crate) fn current_edition(&self) -> Edition {
        self.inp.edition()
    }
}

/// An open node. It must be completed or abandoned.
pub(crate) struct Marker {
    pos: u32,
    /// Started by [`Parser::start_link`]: counted in `links`, not `open`.
    link: bool,
    #[cfg(debug_assertions)]
    done: bool,
}

impl Marker {
    fn new(pos: u32, link: bool) -> Marker {
        Marker {
            pos,
            link,
            #[cfg(debug_assertions)]
            done: false,
        }
    }

    /// Closes the marker in the parser's counts.
    #[inline]
    fn close(&self, p: &mut Parser<'_>) {
        if self.link {
            p.links -= 1;
        } else {
            p.open -= 1;
        }
    }

    #[inline]
    fn defuse(&mut self) {
        #[cfg(debug_assertions)]
        {
            self.done = true;
        }
    }

    /// Finishes the node with kind `kind`.
    pub(crate) fn complete(mut self, p: &mut Parser<'_>, kind: SyntaxKind) -> CompletedMarker {
        self.defuse();
        self.close(p);
        let idx = self.pos as usize;
        match &mut p.events[idx] {
            Event::Start { kind: slot, .. } => {
                *slot = kind;
            }
            _ => unreachable!(),
        }
        p.push_event(Event::Finish);
        let end_pos = p.events.len() as u32;
        CompletedMarker::new(self.pos, end_pos, kind)
    }

    /// Drops the node; its children are attached to its parent.
    pub(crate) fn abandon(mut self, p: &mut Parser<'_>) {
        self.defuse();
        self.close(p);
        let idx = self.pos as usize;
        if idx == p.events.len() - 1 {
            assert!(matches!(
                p.events.pop(),
                Some(Event::Start {
                    kind: TOMBSTONE,
                    forward_parent: None
                })
            ));
        }
    }
}

#[cfg(debug_assertions)]
impl Drop for Marker {
    fn drop(&mut self) {
        if !self.done && !std::thread::panicking() {
            panic!("Marker must be either completed or abandoned");
        }
    }
}

pub(crate) struct CompletedMarker {
    start_pos: u32,
    end_pos: u32,
    kind: SyntaxKind,
}

impl CompletedMarker {
    fn new(start_pos: u32, end_pos: u32, kind: SyntaxKind) -> Self {
        CompletedMarker {
            start_pos,
            end_pos,
            kind,
        }
    }

    /// Starts a new node that will become the parent of this one (left recursion).
    pub(crate) fn precede(self, p: &mut Parser<'_>) -> Marker {
        let new_pos = p.start();
        let idx = self.start_pos as usize;
        match &mut p.events[idx] {
            Event::Start { forward_parent, .. } => {
                *forward_parent = Some(fwd_parent(new_pos.pos - self.start_pos));
            }
            _ => unreachable!(),
        }
        new_pos
    }

    /// Extends this completed marker to the left, up to `m`.
    pub(crate) fn extend_to(self, p: &mut Parser<'_>, mut m: Marker) -> CompletedMarker {
        m.defuse();
        m.close(p);
        let idx = m.pos as usize;
        match &mut p.events[idx] {
            Event::Start { forward_parent, .. } => {
                *forward_parent = Some(fwd_parent(self.start_pos - m.pos));
            }
            _ => unreachable!(),
        }
        self
    }

    pub(crate) fn kind(&self) -> SyntaxKind {
        self.kind
    }

    pub(crate) fn last_token(&self, p: &Parser<'_>) -> Option<SyntaxKind> {
        let end_pos = self.end_pos as usize;
        debug_assert_eq!(p.events[end_pos - 1], Event::Finish);
        p.events[..end_pos]
            .iter()
            .rev()
            .find_map(|event| match event {
                Event::Token { kind, .. } => Some(*kind),
                _ => None,
            })
    }
}
