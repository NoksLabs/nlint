//! `nlint dev parse`: dumps trees, runs the parser golden tests, and checks a corpus.
//!
//! ```text
//! nlint dev parse <file> --dump [--overlay] [--tokens] [--edition YYYY]
//! nlint dev parse <dir|file> [--edition YYYY]
//! nlint dev parse --golden <dir> [--bless]
//! ```
//!
//! * `--dump` prints the tree of one file in rust-analyzer's `.rast` format (`--overlay` adds the
//!   macro overlay, `--tokens` prints the lexer tokens instead).
//! * Without `--dump`, every `.rs` file under the path is parsed (skipping `target/` and hidden
//!   directories). Files with errors are listed; the summary counts errors inside and outside
//!   `vendor/` separately, checks the lossless round trip of every file, and reports the
//!   single-threaded throughput of parsing plus building the [`NodeIndex`]. Exit code 1 if a file outside `vendor/` has errors, a round trip
//!   fails or the parser panics.
//! * `--golden <dir>` compares every `X.rs` under `<dir>` with `X.rast`. Cases with a `lexer`
//!   path component compare the token dump, cases in a directory named `overlay` compare the tree plus
//!   the overlay, all others compare the tree. Suites with an `err` path component (rust-analyzer's
//!   error-recovery cases) are reported but do not fail the run. `--bless` rewrites mismatching or
//!   missing `.rast` files.
//!
//! The edition is `--edition`, else the nearest `Cargo.toml` (corpus mode), else a first line
//! `// 2015` or `//@ edition: 2015` (golden mode, as in rust-analyzer's tests), else 2024.
//!
//! In golden and dump mode a first line `//@ macros: logArgs=info,tracing::debug json=json`
//! configures macros as `"macros"` in `nlint.json` does: space-separated `key=path,path` groups,
//! keys from [`Shape::CONFIG`]. Such a file uses the latest edition. A bad header fails the case
//! (golden) or exits with 2 (dump).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{
    Edition, Kind, MacroPaths, NodeId, NodeIndex, Shape, Tree, dump, edition_for_file, lexer,
    parse, parse_with,
};

pub fn run(args: &[String]) -> u8 {
    let mut opts = Options::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--dump" => opts.dump = true,
            "--overlay" => opts.overlay = true,
            "--tokens" => opts.tokens = true,
            "--bless" => opts.bless = true,
            "--golden" => match it.next() {
                Some(dir) => opts.golden = Some(PathBuf::from(dir)),
                None => return usage(),
            },
            "--edition" => match it.next().and_then(|y| Edition::from_year(y)) {
                Some(e) => opts.edition = Some(e),
                None => return usage(),
            },
            s if !s.starts_with('-') && opts.path.is_none() => opts.path = Some(PathBuf::from(s)),
            _ => return usage(),
        }
    }
    if let Some(dir) = opts.golden.clone() {
        return run_golden(&dir, opts.bless);
    }
    let Some(path) = opts.path.clone() else {
        return usage();
    };
    if opts.dump || opts.tokens {
        return run_dump(&path, &opts);
    }
    run_corpus(&path, &opts)
}

#[derive(Default)]
struct Options {
    dump: bool,
    overlay: bool,
    tokens: bool,
    bless: bool,
    golden: Option<PathBuf>,
    edition: Option<Edition>,
    path: Option<PathBuf>,
}

fn usage() -> u8 {
    eprintln!(
        "usage: nlint dev parse <file> --dump [--overlay] [--tokens] [--edition YYYY]\n       \
         nlint dev parse <dir|file> [--edition YYYY]\n       \
         nlint dev parse --golden <dir> [--bless]"
    );
    2
}

fn run_dump(path: &Path, opts: &Options) -> u8 {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("nlint: cannot read {}: {e}", path.display());
            return 2;
        }
    };
    let edition = opts
        .edition
        .or_else(|| edition_for_file(path))
        .unwrap_or_else(|| edition_from_header(&text));
    if opts.tokens {
        print!("{}", dump::tokens(&text, &lexer::lex(&text, edition)));
        return 0;
    }
    let macros = match macros_from_header(&text) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("nlint: {}: {e}", path.display());
            return 2;
        }
    };
    let parse = parse_with(text, edition, &macros);
    if opts.overlay {
        print!("{}", dump::tree_with_overlay(&parse));
    } else {
        print!("{}", dump::tree(&parse));
    }
    0
}

/// rust-analyzer's test convention: `// 2015` (inline tests) or `//@ edition: 2015` (lexer tests).
fn edition_from_header(text: &str) -> Edition {
    let first = text.lines().next().unwrap_or("");
    let year = first
        .strip_prefix("//@ edition: ")
        .or_else(|| first.strip_prefix("// "))
        .map(|rest| rest.get(..4).unwrap_or(rest));
    year.and_then(Edition::from_year).unwrap_or(Edition::LATEST)
}

/// The macros of a first line `//@ macros: key=path,path key=path` (see the module docs).
/// Empty when there is no such line.
fn macros_from_header(text: &str) -> Result<MacroPaths, String> {
    let mut out = MacroPaths::default();
    let first = text.lines().next().unwrap_or("");
    let Some(rest) = first.strip_prefix("//@ macros:") else {
        return Ok(out);
    };
    for group in rest.split_whitespace() {
        let Some((key, paths)) = group.split_once('=') else {
            return Err(format!(
                "`//@ macros:`: expected `key=path,path`, found `{group}`"
            ));
        };
        let Some(&(_, shape)) = Shape::CONFIG.iter().find(|(k, _)| *k == key) else {
            return Err(format!("`//@ macros:`: unknown key `{key}`"));
        };
        let paths: Vec<String> = paths.split(',').map(str::to_string).collect();
        out.add(shape, &paths)
            .map_err(|e| format!("`//@ macros:` `{key}`: {e}"))?;
    }
    Ok(out)
}

fn collect_rs_files(root: &Path, out: &mut Vec<PathBuf>) {
    if root.is_file() {
        out.push(root.to_path_buf());
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p.is_dir() {
            if name.starts_with('.') || name == "target" {
                continue;
            }
            collect_rs_files(&p, out);
        } else if name.ends_with(".rs") {
            out.push(p);
        }
    }
}

#[derive(Default)]
struct Tally {
    files: usize,
    files_with_errors: usize,
    errors: usize,
}

fn run_corpus(root: &Path, opts: &Options) -> u8 {
    let mut files = Vec::new();
    collect_rs_files(root, &mut files);
    let mut edition_cache: HashMap<PathBuf, Option<Edition>> = HashMap::new();
    let (mut main, mut vendor) = (Tally::default(), Tally::default());
    let mut round_trip_failures = 0usize;
    let mut unreadable = 0usize;
    let mut panics = 0usize;
    let mut bytes = 0usize;
    let mut elapsed = Duration::ZERO;
    let mut editions: BTreeMap<u16, usize> = BTreeMap::new();

    for file in &files {
        let text = match fs::read(file) {
            Ok(b) => match String::from_utf8(b) {
                Ok(t) => t,
                Err(_) => {
                    unreadable += 1;
                    println!("{}: skipped, not UTF-8", file.display());
                    continue;
                }
            },
            Err(e) => {
                unreadable += 1;
                println!("{}: cannot read: {e}", file.display());
                continue;
            }
        };
        let edition = opts.edition.unwrap_or_else(|| {
            let dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
            edition_cache
                .entry(dir)
                .or_insert_with(|| edition_for_file(file))
                .unwrap_or(Edition::LATEST)
        });
        *editions.entry(edition.year()).or_default() += 1;
        bytes += text.len();

        let start = Instant::now();
        let parsed = std::panic::catch_unwind(|| {
            let parsed = parse(text, edition);
            let index = NodeIndex::build(&parsed.tree);
            (parsed, index)
        });
        elapsed += start.elapsed();
        let Ok((parsed, index)) = parsed else {
            panics += 1;
            println!("{}: the parser panicked", file.display());
            continue;
        };

        if let Err(msg) = parsed
            .tree
            .validate()
            .and_then(|()| check_index(&parsed.tree, &index))
        {
            round_trip_failures += 1;
            println!("{}: round trip failed: {msg}", file.display());
        }

        let rel = file.strip_prefix(root).unwrap_or(file);
        let in_vendor = rel.components().any(|c| c.as_os_str() == "vendor");
        let tally = if in_vendor { &mut vendor } else { &mut main };
        tally.files += 1;
        if !parsed.errors.is_empty() {
            tally.files_with_errors += 1;
            tally.errors += parsed.errors.len();
            let src = &parsed.tree.source;
            println!(
                "{}: {} error(s){}",
                file.display(),
                parsed.errors.len(),
                if in_vendor { " [vendor]" } else { "" }
            );
            for e in parsed.errors.iter().take(5) {
                let (line, col) = line_col(src, e.offset as usize);
                println!("  {line}:{col}: {}", e.message);
            }
        }
    }

    let secs = elapsed.as_secs_f64();
    let mbps = if secs > 0.0 {
        bytes as f64 / 1_000_000.0 / secs
    } else {
        0.0
    };
    let editions: Vec<String> = editions.iter().map(|(y, n)| format!("{y}: {n}")).collect();
    println!("---");
    println!(
        "files: {} ({} bytes), editions {{{}}}",
        files.len(),
        bytes,
        editions.join(", ")
    );
    println!(
        "outside vendor/: {} files, {} with errors, {} errors",
        main.files, main.files_with_errors, main.errors
    );
    println!(
        "vendor/: {} files, {} with errors, {} errors",
        vendor.files, vendor.files_with_errors, vendor.errors
    );
    println!(
        "round-trip failures: {round_trip_failures}; parser panics: {panics}; unreadable: {unreadable}"
    );
    println!(
        "parse time: {:.3} s, throughput: {mbps:.1} MB/s (single thread)",
        secs
    );

    if main.files_with_errors > 0 || round_trip_failures > 0 || panics > 0 {
        1
    } else {
        0
    }
}

/// Every node appears exactly once, under its own kind, in pre-order; `present` agrees.
fn check_index(tree: &Tree, index: &NodeIndex) -> Result<(), String> {
    let mut seen = 0usize;
    for k in 0..index.offsets.len().saturating_sub(1) {
        let kind = Kind(k as u16);
        let nodes = index.of_kind(kind);
        if nodes.is_empty() == index.is_present(kind) {
            return Err(format!("node index: presence bit wrong for {kind:?}"));
        }
        if nodes.windows(2).any(|w| w[0] >= w[1]) || nodes.iter().any(|&n| tree.kind(n) != kind) {
            return Err(format!("node index: bad bucket for {kind:?}"));
        }
        seen += nodes.len();
    }
    if seen != tree.node_count()
        || index.of_kind(tree.kind(NodeId::ROOT)).first() != Some(&NodeId::ROOT)
    {
        return Err("node index: does not cover every node".into());
    }
    Ok(())
}

fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(text.len());
    let before = &text.as_bytes()[..offset];
    let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
    let col = offset
        - before
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |p| p + 1)
        + 1;
    (line, col)
}

#[derive(Default)]
struct Suite {
    total: usize,
    matched: usize,
    mismatched: Vec<String>,
}

fn run_golden(dir: &Path, bless: bool) -> u8 {
    let mut files = Vec::new();
    collect_rs_files(dir, &mut files);
    let mut suites: BTreeMap<String, Suite> = BTreeMap::new();
    let mut blessed = 0usize;

    for case in &files {
        let rel = case.strip_prefix(dir).unwrap_or(case);
        let suite_name = case
            .parent()
            .map_or(String::new(), |p| p.display().to_string());
        let suite = suites.entry(suite_name).or_default();
        suite.total += 1;

        let text = match fs::read_to_string(case) {
            Ok(t) => t,
            Err(e) => {
                suite
                    .mismatched
                    .push(format!("{}: cannot read: {e}", rel.display()));
                continue;
            }
        };
        let edition = edition_from_header(&text);
        let is_lexer = case.components().any(|c| c.as_os_str() == "lexer");
        let is_overlay = rel
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|n| n == "overlay");
        let actual = if is_lexer {
            dump::tokens(&text, &lexer::lex(&text, edition))
        } else {
            let macros = match macros_from_header(&text) {
                Ok(m) => m,
                Err(e) => {
                    suite.mismatched.push(format!("{}: {e}", rel.display()));
                    continue;
                }
            };
            let parse = parse_with(text, edition, &macros);
            if let Err(msg) = parse.tree.validate() {
                suite
                    .mismatched
                    .push(format!("{}: round trip failed: {msg}", rel.display()));
                continue;
            }
            if is_overlay {
                dump::tree_with_overlay(&parse)
            } else {
                dump::tree(&parse)
            }
        };

        let expected_path = case.with_extension("rast");
        let expected = fs::read_to_string(&expected_path).ok();
        if expected.as_deref() == Some(actual.as_str()) {
            suite.matched += 1;
            continue;
        }
        if bless {
            if let Err(e) = fs::write(&expected_path, &actual) {
                eprintln!("nlint: cannot write {}: {e}", expected_path.display());
                return 2;
            }
            blessed += 1;
            suite.matched += 1;
            continue;
        }
        let detail = match expected {
            None => "missing .rast".to_string(),
            Some(expected) => first_difference(&expected, &actual),
        };
        suite
            .mismatched
            .push(format!("{}: {detail}", rel.display()));
    }

    let mut failed = false;
    let (mut ok_total, mut ok_matched, mut err_total, mut err_matched) = (0, 0, 0, 0);
    for (name, suite) in &suites {
        let blocking = !Path::new(name).components().any(|c| c.as_os_str() == "err");
        println!(
            "{name}: {}/{} match{}",
            suite.matched,
            suite.total,
            if blocking {
                ""
            } else {
                " (error-recovery cases, not blocking)"
            }
        );
        if blocking {
            ok_total += suite.total;
            ok_matched += suite.matched;
            for m in &suite.mismatched {
                println!("  MISMATCH {m}");
            }
            failed |= !suite.mismatched.is_empty();
        } else {
            err_total += suite.total;
            err_matched += suite.matched;
            for m in &suite.mismatched {
                println!("  differs {m}");
            }
        }
    }
    println!("---");
    println!("blocking: {ok_matched}/{ok_total} match");
    if err_total > 0 {
        println!("error-recovery (not blocking): {err_matched}/{err_total} match");
    }
    if blessed > 0 {
        println!("blessed {blessed} file(s)");
    }
    if failed { 1 } else { 0 }
}

fn first_difference(expected: &str, actual: &str) -> String {
    let mut e = expected.lines();
    let mut a = actual.lines();
    let mut line = 1;
    loop {
        match (e.next(), a.next()) {
            (Some(x), Some(y)) if x == y => line += 1,
            (x, y) => {
                return format!(
                    "line {line}: expected {:?}, got {:?}",
                    x.unwrap_or("<end>"),
                    y.unwrap_or("<end>")
                );
            }
        }
    }
}
