//! Entries for the macro overlay: the arguments of a fixed set of std macros parsed as
//! expressions. This file is nlint's own (not ported); it reuses the ported productions.
//!
//! Each entry parses one delimited token tree (`(...)`, `[...]` or `{...}`) and must consume all
//! of it. The overlay is dropped for a call when the entry reports any error, so these entries
//! never change what users see.

use super::*;

/// `(a, b, name = c)`: format-style and assert-style arguments, as an `ARG_LIST`. Named
/// arguments are `FORMAT_ARGS_ARG` nodes (as in rust-analyzer's `format_args` grammar).
pub(crate) fn arg_list(p: &mut Parser<'_>) {
    let m = p.start();
    let close = open_delimiter(p);
    while !p.at(EOF) && !p.at(close) {
        if p.current().is_any_identifier() && p.nth_at(1, T![=]) && !p.nth_at(2, T![=]) {
            let arg = p.start();
            name_any_identifier(p);
            p.bump(T![=]);
            if expressions::expr(p).is_none() {
                p.error("expected expression");
            }
            arg.complete(p, FORMAT_ARGS_ARG);
        } else if expressions::expr(p).is_none() {
            p.err_and_bump("expected expression");
            continue;
        }
        if !p.at(close) && !p.expect(T![,]) {
            break;
        }
    }
    close_delimiter(p, close);
    m.complete(p, ARG_LIST);
}

/// `vec![a, b]` and `vec![x; n]`, as an `ARRAY_EXPR`.
pub(crate) fn array(p: &mut Parser<'_>) {
    let m = p.start();
    let close = open_delimiter(p);
    if !p.at(close) && !p.at(EOF) {
        if expressions::expr(p).is_none() {
            p.err_and_bump("expected expression");
        }
        if p.eat(T![;]) {
            if expressions::expr(p).is_none() {
                p.error("expected expression");
            }
        } else {
            while p.eat(T![,]) && !p.at(close) && !p.at(EOF) {
                if expressions::expr(p).is_none() {
                    p.err_and_bump("expected expression");
                }
            }
        }
    }
    close_delimiter(p, close);
    m.complete(p, ARRAY_EXPR);
}

/// `matches!(expr, pat if guard)`, as an `ARG_LIST` holding the expression and a `MATCH_ARM`
/// with the pattern and the optional `MATCH_GUARD` (and no `=>` or body).
pub(crate) fn matches(p: &mut Parser<'_>) {
    let m = p.start();
    let close = open_delimiter(p);
    if expressions::expr(p).is_none() {
        p.error("expected expression");
    }
    p.expect(T![,]);
    let arm = p.start();
    patterns::pattern_top_r(p, TokenSet::EMPTY);
    if p.at(T![if]) {
        let guard = p.start();
        p.bump(T![if]);
        if expressions::expr(p).is_none() {
            p.error("expected expression");
        }
        guard.complete(p, MATCH_GUARD);
    }
    arm.complete(p, MATCH_ARM);
    p.eat(T![,]);
    close_delimiter(p, close);
    m.complete(p, ARG_LIST);
}

fn open_delimiter(p: &mut Parser<'_>) -> SyntaxKind {
    let close = match p.current() {
        T!['('] => T![')'],
        T!['['] => T![']'],
        T!['{'] => T!['}'],
        _ => {
            p.error("expected a delimiter");
            return EOF;
        }
    };
    p.bump_any();
    close
}

fn close_delimiter(p: &mut Parser<'_>, close: SyntaxKind) {
    if close != EOF {
        p.expect(close);
    }
    if !p.at(EOF) {
        p.error("unexpected tokens after the macro arguments");
        while !p.at(EOF) {
            p.bump_any();
        }
    }
}

// Entries for pattern rules (`crate::pattern`): one construct inside a `SOURCE_FILE` wrapper,
// built on the prefix entry points. Leftover tokens are an error, so the caller can try the
// next entry.

fn pattern_wrapper(p: &mut Parser<'_>, inner: fn(&mut Parser<'_>)) {
    let m = p.start();
    inner(p);
    if !p.at(EOF) {
        p.error("unexpected tokens after the pattern");
        while !p.at(EOF) {
            p.bump_any();
        }
    }
    m.complete(p, SOURCE_FILE);
}

pub(crate) fn pattern_expr(p: &mut Parser<'_>) {
    pattern_wrapper(p, super::entry::prefix::expr);
}

/// Like `prefix::stmt`, but a trailing `;` is allowed (`let $X = $Y;`).
pub(crate) fn pattern_stmt(p: &mut Parser<'_>) {
    pattern_wrapper(p, |p| {
        expressions::stmt(p, expressions::Semicolon::Optional)
    });
}

pub(crate) fn pattern_item(p: &mut Parser<'_>) {
    pattern_wrapper(p, super::entry::prefix::item);
}

pub(crate) fn pattern_type(p: &mut Parser<'_>) {
    pattern_wrapper(p, super::entry::prefix::ty);
}
