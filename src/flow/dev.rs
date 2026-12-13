//! `nlint dev flow`: prints the flows of a file, runs the flow goldens, and counts flows over a
//! corpus.
//!
//! ```text
//! nlint dev flow <file>                     every flow: the subject, then one line per step
//! nlint dev flow --golden <dir> [--bless]   compares every `X.rs` in <dir> with `X.out`
//! nlint dev flow --count <dir|file>...      files, flows, steps and build time over `.rs` files
//! ```
//!
//! Output per flow:
//!
//! ```text
//! flow 3:5 `x.iter().map(f).collect::<Vec<u8>>()`
//!   subject `x` 40..41
//!   method `iter` () 42..48
//!   method `map` (`f`) 49..55
//!   method `collect` types `::<Vec<u8>>` () 56..76
//! ```
//!
//! The flow line has the 1-based line and column of the root. Spans are UTF-8 byte ranges (see
//! [`super::Step::span`]). `types` is the step's turbofish ([`super::Step::type_args`]), shown
//! only when there is one. Texts are shown with whitespace runs collapsed to one space.
//!
//! Flows are built as rules see them: over the main tree with the parsed macro arguments spliced
//! in ([`crate::syntax::Overlay::merged`]). Only the std macro list is parsed; macros from
//! `macros.exprArgs` in `nlint.json` are seen by rules but not here.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::engine::LineIndex;
use crate::syntax::{Edition, MacroPaths, Tree, edition_for_file, parse_with};

pub fn run(args: &[String]) -> u8 {
    let mut golden = None;
    let mut bless = false;
    let mut count = false;
    let mut paths = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bless" => bless = true,
            "--count" => count = true,
            "--golden" => match it.next() {
                Some(d) => golden = Some(PathBuf::from(d)),
                None => return usage(),
            },
            s if !s.starts_with('-') => paths.push(PathBuf::from(s)),
            _ => return usage(),
        }
    }
    if let Some(dir) = golden {
        if !paths.is_empty() || count {
            return usage();
        }
        return crate::json::dev::run_golden(&dir, bless, |case| {
            if case.extension().is_none_or(|e| e != "rs") {
                return Err("golden cases must be `.rs` files".to_string());
            }
            let src = fs::read_to_string(case).map_err(|e| e.to_string())?;
            Ok(render(&src.replace("\r\n", "\n"), Edition::LATEST))
        });
    }
    if count {
        return count_corpus(&paths);
    }
    let [file] = paths.as_slice() else {
        return usage();
    };
    match fs::read_to_string(file) {
        Ok(src) => {
            let edition = edition_for_file(file).unwrap_or(Edition::LATEST);
            out!("{}", render(&src, edition));
            0
        }
        Err(e) => {
            eprintln!("nlint: cannot read {}: {e}", file.display());
            2
        }
    }
}

fn usage() -> u8 {
    eprintln!(
        "usage: nlint dev flow <file>\n       nlint dev flow --golden <dir> [--bless]\n       \
         nlint dev flow --count <dir|file>..."
    );
    2
}

/// The tree flows are built from: the main tree with the std macros' arguments spliced in.
fn flow_tree(src: String, edition: Edition) -> Tree {
    let parse = parse_with(src, edition, &MacroPaths::default());
    parse.overlay.merged(&parse.tree).unwrap_or(parse.tree)
}

/// The flows of `src`, one block per flow.
pub fn render(src: &str, edition: Edition) -> String {
    let tree = flow_tree(src.to_string(), edition);
    let lines = LineIndex::new(src);
    let mut out = String::new();
    for f in super::flows(&tree) {
        let root = tree.range(f.root);
        let (line, col) = lines.line_col(src, root.start as u32);
        out.push_str(&format!(
            "flow {line}:{col} `{}`\n",
            shown(&tree.source[root])
        ));
        let subject = tree.range(f.subject);
        out.push_str(&format!(
            "  subject `{}` {}..{}\n",
            shown(&tree.source[subject.clone()]),
            subject.start,
            subject.end
        ));
        for s in &f.steps {
            let args: Vec<String> = s
                .args
                .iter()
                .map(|&a| format!("`{}`", shown(tree.text(a))))
                .collect();
            let types = s
                .type_args
                .map(|t| format!("types `{}` ", shown(tree.text(t))))
                .unwrap_or_default();
            out.push_str(&format!(
                "  {} `{}` {types}({}) {}..{}\n",
                s.kind.as_str(),
                shown(s.callee),
                args.join(", "),
                s.span.start,
                s.span.end
            ));
        }
    }
    if out.is_empty() {
        out.push_str("no flows\n");
    }
    out
}

/// `text` with every whitespace run collapsed to one space.
fn shown(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `--count`: parses every `.rs` file under `paths` (skipping `target/` and hidden
/// directories) and reports how many flows and steps were built and how long building took,
/// apart from parsing. Parsing includes the macro overlay and the merged tree.
fn count_corpus(paths: &[PathBuf]) -> u8 {
    if paths.is_empty() {
        return usage();
    }
    let mut files = Vec::new();
    for p in paths {
        collect_rs(p, &mut files);
    }
    files.sort();
    let (mut flows, mut steps, mut bytes, mut unreadable) = (0usize, 0usize, 0usize, 0usize);
    let mut longest = 0usize;
    let mut kinds = [0usize; 5];
    let (mut parse_time, mut flow_time) = (Duration::ZERO, Duration::ZERO);
    for file in &files {
        let Ok(src) = fs::read_to_string(file) else {
            unreadable += 1;
            continue;
        };
        bytes += src.len();
        let edition = edition_for_file(file).unwrap_or(Edition::LATEST);
        let t0 = Instant::now();
        let tree = flow_tree(src, edition);
        let t1 = Instant::now();
        let built = super::flows(&tree);
        flow_time += t1.elapsed();
        parse_time += t1 - t0;
        flows += built.len();
        for f in &built {
            steps += f.steps.len();
            longest = longest.max(f.steps.len());
            for s in &f.steps {
                kinds[s.kind as usize] += 1;
            }
        }
    }
    outln!(
        "files: {} ({bytes} bytes), unreadable: {unreadable}",
        files.len()
    );
    outln!("flows: {flows}, steps: {steps}, longest flow: {longest} steps");
    outln!(
        "steps by kind: method {}, path {}, call {}, try {}, await {}",
        kinds[0],
        kinds[1],
        kinds[2],
        kinds[3],
        kinds[4]
    );
    let pct = if parse_time.is_zero() {
        0.0
    } else {
        100.0 * flow_time.as_secs_f64() / parse_time.as_secs_f64()
    };
    outln!(
        "parse: {:.3} s, flows: {:.3} s ({pct:.1}% of parse), single thread",
        parse_time.as_secs_f64(),
        flow_time.as_secs_f64()
    );
    0
}

fn collect_rs(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        if path.extension().is_some_and(|e| e == "rs") {
            out.push(path.to_path_buf());
        }
        return;
    }
    let Ok(rd) = fs::read_dir(path) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if p.is_dir() && (name.starts_with('.') || name == "target") {
            continue;
        }
        collect_rs(&p, out);
    }
}
