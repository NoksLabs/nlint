//! Text dumps in rust-analyzer's `.rast` format.
//!
//! The tree dump matches rust-analyzer `crates/parser/src/tests.rs` (`parse`): one line per node
//! or token, indented by two spaces per level, tokens as `KIND "text"` with Rust string escaping,
//! then `error <offset>: <message>` lines. The lexer dump matches `lex` in the same file.

use std::fmt::Write;

use super::lexer::Lexed;
use super::tree::Element;
use super::{NodeId, Parse, Tree};

/// The tree and errors, exactly as rust-analyzer's parser tests print them.
pub fn tree(parse: &Parse) -> String {
    let mut buf = String::with_capacity(parse.tree.source.len() * 8);
    write_tree(&mut buf, &parse.tree, NodeId::ROOT, 0, |t, n| {
        t.kind(n).name()
    });
    for e in &parse.errors {
        let _ = writeln!(buf, "error {}: {}", e.offset, e.message);
    }
    buf
}

/// The tree, then one section per macro overlay (see [`super::Overlay`]).
pub fn tree_with_overlay(parse: &Parse) -> String {
    let mut buf = tree(parse);
    let overlay = &parse.overlay;
    for args in &overlay.macros {
        let range = overlay.range(&parse.tree, args.root);
        let site = match args.call {
            super::CallSite::Main(_) => "",
            super::CallSite::Overlay(_) => " (nested)",
        };
        let _ = writeln!(
            buf,
            "overlay {}!{site} {}..{}",
            overlay.macro_name(&parse.tree, args),
            range.start,
            range.end
        );
        write_overlay_node(&mut buf, parse, args.root, 1);
    }
    buf
}

/// Tokens as rust-analyzer's lexer tests print them.
pub fn tokens(text: &str, lexed: &Lexed) -> String {
    let mut buf = String::new();
    let mut errors = lexed.errors.iter().peekable();
    for i in 0..lexed.len() {
        let _ = write!(buf, "{:?} {:?}", lexed.kind[i], &text[lexed.range(i)]);
        while let Some((_, msg)) = errors.next_if(|(t, _)| *t as usize == i) {
            let _ = write!(buf, " error: {msg}");
        }
        buf.push('\n');
    }
    buf
}

fn write_tree(
    buf: &mut String,
    tree: &Tree,
    node: NodeId,
    depth: usize,
    name: impl Fn(&Tree, NodeId) -> &'static str + Copy,
) {
    indent(buf, depth);
    buf.push_str(name(tree, node));
    buf.push('\n');
    for child in tree.children(node) {
        match child {
            Element::Node(n) => write_tree(buf, tree, n, depth + 1, name),
            Element::Token(t) => write_token(buf, tree, t, depth + 1),
        }
    }
}

fn write_token(buf: &mut String, tree: &Tree, tok: u32, depth: usize) {
    indent(buf, depth);
    let _ = writeln!(buf, "{:?} {:?}", tree.token_kind(tok), tree.token_text(tok));
}

fn indent(buf: &mut String, depth: usize) {
    for _ in 0..depth {
        buf.push_str("  ");
    }
}

/// Overlay nodes reference main-tree tokens; tokens are printed with their main-tree kind.
fn write_overlay_node(buf: &mut String, parse: &Parse, node: NodeId, depth: usize) {
    let o = &parse.overlay;
    let main = &parse.tree;
    indent(buf, depth);
    buf.push_str(o.kind(node).name());
    buf.push('\n');
    let mut next_tok = o.node_first_tok[node.0 as usize];
    let last_tok = o.node_last_tok[node.0 as usize];
    let end_node = o.node_subtree_end[node.0 as usize];
    let mut child = node.0 + 1;
    while child < end_node {
        let first = o.node_first_tok[child as usize];
        while next_tok < first {
            write_token(buf, main, next_tok, depth + 1);
            next_tok += 1;
        }
        write_overlay_node(buf, parse, NodeId(child), depth + 1);
        next_tok = next_tok.max(o.node_last_tok[child as usize].wrapping_add(1));
        child = o.node_subtree_end[child as usize];
    }
    while next_tok <= last_tok && last_tok != u32::MAX {
        write_token(buf, main, next_tok, depth + 1);
        next_tok += 1;
    }
}
