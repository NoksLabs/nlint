//! `nlint dev pattern`: prints the matches of a pattern (or rule object) on Rust source, with
//! the tree each match came from and its captures.
//!
//! ```text
//! nlint dev pattern --pattern '<PATTERN>' <file.rs>
//! nlint dev pattern <case>                      a case file (below)
//! nlint dev pattern --golden <dir> [--bless]
//! ```
//!
//! A case file is optional leading `//` comment lines, a pattern on one line, or a rule object (JSON, as in `nlint.json`'s
//! `patterns` without `id`, `message`, `severity` and `files`), then a `---` line, then Rust
//! source. Matches are printed as `LINE:COL-LINE:COL TREE KIND `text``, followed by one
//! `$NAME = `text`` line per capture.

use std::fs;
use std::path::PathBuf;

use super::{Doc, Pattern, RuleObj};
use crate::config::patterns::{caret, rule_from_value};
use crate::engine::LineIndex;
use crate::json::{self, ParseOptions};
use crate::syntax::{self, Edition, NodeIndex};

const USAGE: &str = "usage: nlint dev pattern --pattern <PATTERN> <file.rs>
       nlint dev pattern <case>
       nlint dev pattern --golden <dir> [--bless]";

pub fn run(args: &[String]) -> u8 {
    let mut golden = None;
    let mut bless = false;
    let mut pattern = None;
    let mut file = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bless" => bless = true,
            "--golden" => golden = it.next().map(PathBuf::from),
            "--pattern" | "-p" => pattern = it.next().cloned(),
            s if !s.starts_with('-') && file.is_none() => file = Some(PathBuf::from(s)),
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        }
    }
    if let Some(dir) = golden {
        return crate::json::dev::run_golden(&dir, bless, |case| {
            let src = fs::read_to_string(case).map_err(|e| e.to_string())?;
            Ok(render_case(&src.replace("\r\n", "\n")))
        });
    }
    let Some(file) = file else {
        eprintln!("{USAGE}");
        return 2;
    };
    let src = match fs::read_to_string(&file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("nlint: cannot read {}: {e}", file.display());
            return 2;
        }
    };
    let out = match pattern {
        Some(p) => {
            let edition = syntax::edition_for_file(&file).unwrap_or(Edition::LATEST);
            render(&p, &src, edition)
        }
        None => render_case(&src),
    };
    print!("{out}");
    0
}

/// A case: a pattern line or a JSON rule object, `---`, then source.
pub fn render_case(case: &str) -> String {
    let Some((head, source)) = case.split_once("\n---\n") else {
        return "error: expected a pattern or rule, a `---` line, then Rust source\n".to_string();
    };
    // Leading `//` lines describe the case.
    let head: Vec<&str> = head
        .lines()
        .skip_while(|l| l.trim_start().starts_with("//"))
        .collect();
    render(head.join("\n").trim(), source, Edition::LATEST)
}

fn render(head: &str, source: &str, edition: Edition) -> String {
    let mut out = String::new();
    let rule = if head.starts_with('{') {
        let parsed = json::parse_with(head, ParseOptions::JSONC)
            .map_err(|e| e.to_string())
            .and_then(|v| rule_from_value(&v, "rule", head));
        match parsed {
            Ok(r) => r,
            Err(e) => return format!("error: {e}\n"),
        }
    } else {
        match Pattern::compile(head) {
            Ok(p) => RuleObj {
                pattern: Some(p),
                ..RuleObj::default()
            },
            Err(e) => {
                return format!(
                    "error: {}\n{}\n",
                    e.message,
                    caret(head, e.offset.min(head.len()))
                );
            }
        }
    };
    describe(&rule, "", &mut out);

    let parse = syntax::parse(source, edition);
    let index = NodeIndex::build(&parse.tree);
    let doc = Doc::new(&parse);
    let lines = LineIndex::new(source);
    let at = |o: usize| {
        let (l, c) = lines.line_col(source, o as u32);
        format!("{l}:{c}")
    };
    let matches = rule.find_all(&doc, &index);
    for m in &matches {
        let r = doc.significant_range(m.node);
        out.push_str(&format!(
            "{}-{} {} {} `{}`\n",
            at(r.start),
            at(r.end),
            doc.origin_label(m.node),
            doc.kind(m.node).name(),
            one_line(&source[r.clone()])
        ));
        for (name, cap) in &m.captures {
            out.push_str(&format!(
                "  ${name} = `{}`\n",
                one_line(doc.capture_text(cap))
            ));
        }
    }
    let n = matches.len();
    out.push_str(&format!("{n} match{}\n", if n == 1 { "" } else { "es" }));
    out
}

/// One line per compiled pattern in the rule: the entry that parsed it and its root kind.
fn describe(rule: &RuleObj, indent: &str, out: &mut String) {
    if let Some(p) = &rule.pattern {
        let kind = p.root_kind().map_or("any node", |k| k.name());
        out.push_str(&format!(
            "{indent}pattern `{}`: {}, {kind}\n",
            one_line(&p.text),
            p.entry.name()
        ));
    }
    if let Some(k) = rule.kind {
        out.push_str(&format!("{indent}kind {}\n", k.name()));
    }
    let deeper = format!("{indent}  ");
    for (name, rel) in [("inside", &rule.inside), ("has", &rule.has)] {
        if let Some(rel) = rel {
            let stop = match &rel.stop_by {
                super::StopBy::Neighbor => "neighbor",
                super::StopBy::End => "end",
                super::StopBy::Rule(_) => "rule",
            };
            out.push_str(&format!("{indent}{name} (stopBy {stop}):\n"));
            describe(&rel.rule, &deeper, out);
            if let super::StopBy::Rule(r) = &rel.stop_by {
                out.push_str(&format!("{deeper}stop at:\n"));
                describe(r, &format!("{deeper}  "), out);
            }
        }
    }
    if let Some(not) = &rule.not {
        out.push_str(&format!("{indent}not:\n"));
        describe(not, &deeper, out);
    }
}

fn one_line(s: &str) -> String {
    s.replace('\n', "\\n")
}
