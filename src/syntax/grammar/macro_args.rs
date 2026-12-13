//! Entries for the macro overlay: one per body shape (`Shape` in `syntax::overlay`). This file
//! is nlint's own (not ported); it reuses the ported productions and rust-analyzer's node kinds.
//!
//! Each entry parses one delimited token tree (`(...)`, `[...]` or `{...}`) and must consume all
//! of it ([`block`] parses one `{ .. }` group inside a token tree). The overlay is dropped for a
//! call when the entry reports any error, so these entries never change what users see.
//!
//! Wherever a `key: value` entry may stand, a bare expression is accepted too, so that patterns
//! such as `json!({ $$$A, "id": $V })` parse (`$$$A` is lexed as an identifier).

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

fn expr_or_error(p: &mut Parser<'_>) {
    if expressions::expr(p).is_none() {
        p.error("expected expression");
    }
}

/// `=` that is not the start of `==` or `=>`.
fn nth_at_eq(p: &Parser<'_>, n: usize) -> bool {
    p.nth_at(n, T![=]) && !p.nth_at(n, T![==]) && !p.nth_at(n, T![=>])
}

/// The number of tokens of a field key at the cursor: one literal, one identifier (keywords
/// included), or `a.b.c` (plain identifiers). 0 when there is none.
fn key_len(p: &Parser<'_>) -> usize {
    if matches!(p.current(), STRING | INT_NUMBER) {
        return 1;
    }
    if !p.current().is_any_identifier() {
        return 0;
    }
    let mut n = 1;
    while p.nth_at(n, T![.]) && !p.nth_at(n, T![..]) && p.nth_at_any_identifier(n + 1) {
        n += 2;
    }
    n
}

fn key(p: &mut Parser<'_>, len: usize) {
    if matches!(p.current(), STRING | INT_NUMBER) {
        let m = p.start();
        p.bump_any();
        m.complete(p, LITERAL);
        return;
    }
    let m = p.start();
    p.bump_remap_any_ident();
    for _ in 1..len {
        p.bump_any();
    }
    m.complete(p, NAME);
}

/// `logArgs`: the arguments of `log` and `tracing` style macros, as an `ARG_LIST`.
///
/// Entries are separated by `,` or `;`. An entry is `?expr` or `%expr`; `key = expr`,
/// `key = ?expr`, `key = %expr`, `key:? = expr`, `key:?` (a `FORMAT_ARGS_ARG`; the key is a
/// `NAME`, `a.b.c` included, or a `LITERAL`); `label: expr` (a `RECORD_EXPR_FIELD`); or an
/// expression, optionally followed by `=> expr`.
pub(crate) fn log_args(p: &mut Parser<'_>) {
    let m = p.start();
    let close = open_delimiter(p);
    while !p.at(EOF) && !p.at(close) {
        log_entry(p, close);
        if !p.at(close) && !p.eat(T![;]) && !p.expect(T![,]) {
            break;
        }
    }
    close_delimiter(p, close);
    m.complete(p, ARG_LIST);
}

fn log_entry(p: &mut Parser<'_>, close: SyntaxKind) {
    if p.at(T![?]) || p.at(T![%]) {
        p.bump_any();
        expr_or_error(p);
        return;
    }
    let len = key_len(p);
    if len > 0 && nth_at_eq(p, len) {
        let m = p.start();
        key(p, len);
        p.bump(T![=]);
        if p.at(T![?]) || p.at(T![%]) {
            p.bump_any();
        }
        expr_or_error(p);
        m.complete(p, FORMAT_ARGS_ARG);
        return;
    }
    if len > 0 && p.nth_at(len, T![:]) && !p.nth_at(len, T![::]) {
        // `key:?`, `key:% = v`, `key:debug = v` (log's captures).
        let sigil = (p.nth_at(len + 1, T![?]) || p.nth_at(len + 1, T![%]))
            && (nth_at_eq(p, len + 2)
                || p.nth_at(len + 2, T![,])
                || p.nth_at(len + 2, T![;])
                || p.nth_at(len + 2, close)
                || p.nth_at(len + 2, EOF));
        let word = p.nth_at(len + 1, IDENT) && nth_at_eq(p, len + 2);
        if sigil || word {
            let m = p.start();
            key(p, len);
            p.bump(T![:]);
            p.bump_any();
            if p.eat(T![=]) {
                expr_or_error(p);
            }
            m.complete(p, FORMAT_ARGS_ARG);
            return;
        }
        if len == 1 && p.current().is_any_identifier() {
            let m = p.start();
            let n = p.start();
            p.bump_remap_any_ident();
            n.complete(p, NAME_REF);
            p.bump(T![:]);
            expr_or_error(p);
            m.complete(p, RECORD_EXPR_FIELD);
            return;
        }
    }
    if expressions::expr(p).is_none() {
        p.err_and_bump("expected expression");
        return;
    }
    if p.eat(T![=>]) {
        expr_or_error(p);
    }
}

/// `json`: one JSON-like value between the macro's delimiters, as an `ARG_LIST`.
pub(crate) fn json(p: &mut Parser<'_>) {
    let m = p.start();
    let close = open_delimiter(p);
    if !p.at(EOF) && !p.at(close) {
        json_value(p);
    }
    close_delimiter(p, close);
    m.complete(p, ARG_LIST);
}

/// A value: `[value, ...]` (an `ARRAY_EXPR`), `{key: value, ...}` (a `RECORD_EXPR_FIELD_LIST`
/// of `RECORD_EXPR_FIELD`s whose key is an expression), `null` (a `LITERAL`) or an expression.
fn json_value(p: &mut Parser<'_>) {
    match p.current() {
        T!['['] => {
            let m = p.start();
            p.bump_any();
            while !p.at(EOF) && !p.at(T![']']) {
                json_value(p);
                if !p.at(T![']']) && !p.expect(T![,]) {
                    break;
                }
            }
            p.expect(T![']']);
            m.complete(p, ARRAY_EXPR);
        }
        T!['{'] => {
            let m = p.start();
            p.bump_any();
            while !p.at(EOF) && !p.at(T!['}']) {
                // `key: value`. A key without `: value` stays a plain expression, so that a
                // pattern can write `{ $$$A, "id": $V }`.
                let f = p.start();
                expr_or_error(p);
                if p.eat(T![:]) {
                    json_value(p);
                    f.complete(p, RECORD_EXPR_FIELD);
                } else {
                    f.abandon(p);
                }
                if !p.at(T!['}']) && !p.expect(T![,]) {
                    break;
                }
            }
            p.expect(T!['}']);
            m.complete(p, RECORD_EXPR_FIELD_LIST);
        }
        _ if p.at_contextual_kw(T![null]) => {
            let m = p.start();
            p.bump_any();
            m.complete(p, LITERAL);
        }
        _ => {
            if expressions::expr(p).is_none() {
                p.err_and_bump("expected a value");
            }
        }
    }
}

/// `items`: the body as items, as a `MACRO_ITEMS` that includes the macro's delimiters.
pub(crate) fn items(p: &mut Parser<'_>) {
    let m = p.start();
    let close = open_delimiter(p);
    while !p.at(EOF) && !p.at(close) {
        items::item_or_macro(p, close == T!['}'], true);
    }
    close_delimiter(p, close);
    m.complete(p, MACRO_ITEMS);
}

/// `stmts`: the body as the statements of a block, as a `MACRO_STMTS` that includes the
/// macro's delimiters.
pub(crate) fn stmts(p: &mut Parser<'_>) {
    let m = p.start();
    let close = open_delimiter(p);
    while !p.at(EOF) && !p.at(close) {
        expressions::stmt(p, expressions::Semicolon::Optional);
    }
    close_delimiter(p, close);
    m.complete(p, MACRO_STMTS);
}

/// `message`: `receiver, selector` or `receiver, part: arg part: arg` (commas between the
/// parts are optional), as an `ARG_LIST`. A selector without arguments is a `NAME_REF`; each
/// `part: arg` is a `RECORD_EXPR_FIELD`.
pub(crate) fn message(p: &mut Parser<'_>) {
    let m = p.start();
    let close = open_delimiter(p);
    expr_or_error(p);
    p.expect(T![,]);
    while !p.at(EOF) && !p.at(close) {
        if !p.current().is_any_identifier() {
            p.err_and_bump("expected a selector");
            continue;
        }
        // `part: arg`. A part without `: arg` stays a `NAME_REF`: a selector without arguments,
        // or `$$$REST` in a pattern.
        let f = p.start();
        let n = p.start();
        p.bump_remap_any_ident();
        n.complete(p, NAME_REF);
        if p.at(T![:]) && !p.at(T![::]) {
            p.bump(T![:]);
            expr_or_error(p);
            f.complete(p, RECORD_EXPR_FIELD);
        } else {
            f.abandon(p);
        }
        p.eat(T![,]);
    }
    close_delimiter(p, close);
    m.complete(p, ARG_LIST);
}

/// One `{ ... }` group as a `BLOCK_EXPR` (for `holes`).
pub(crate) fn block(p: &mut Parser<'_>) {
    expressions::block_expr(p);
    if !p.at(EOF) {
        p.error("unexpected tokens after the block");
        while !p.at(EOF) {
            p.bump_any();
        }
    }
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
