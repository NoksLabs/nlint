//! `nlint dev json`: prints how a file parses, and runs the JSON golden tests.
//!
//! ```text
//! nlint dev json [--jsonc] <file>          parse and print the value pretty-printed
//! nlint dev json --golden <dir> [--bless]  compare every case in <dir> with its .out file
//! ```
//!
//! In golden mode, `*.json` cases are parsed as strict JSON and `*.jsonc` cases as JSONC.
//! The expected output of `name.json` is `name.out`.

use std::fs;
use std::path::{Path, PathBuf};

use super::{ParseOptions, Value, parse_with};

pub fn run(args: &[String]) -> u8 {
    let mut jsonc = false;
    let mut golden = None;
    let mut bless = false;
    let mut file = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--jsonc" => jsonc = true,
            "--bless" => bless = true,
            "--golden" => match it.next() {
                Some(dir) => golden = Some(PathBuf::from(dir)),
                None => return usage(),
            },
            s if !s.starts_with('-') && file.is_none() => file = Some(PathBuf::from(s)),
            _ => return usage(),
        }
    }
    if let Some(dir) = golden {
        return run_golden(&dir, bless, |case| {
            let jsonc = case.extension().is_some_and(|e| e == "jsonc");
            let src = fs::read_to_string(case).map_err(|e| e.to_string())?;
            Ok(render(&src, jsonc))
        });
    }
    let Some(file) = file else {
        return usage();
    };
    match fs::read_to_string(&file) {
        Ok(src) => {
            print!("{}", render(&src, jsonc));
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
        "usage: nlint dev json [--jsonc] <file>\n       nlint dev json --golden <dir> [--bless]"
    );
    2
}

/// The golden output for one input: the pretty value, or the error, plus a round-trip check
/// of both writers.
fn render(src: &str, jsonc: bool) -> String {
    let options = if jsonc {
        ParseOptions::JSONC
    } else {
        ParseOptions::JSON
    };
    match parse_with(src, options) {
        Err(e) => format!("error: {e}\n"),
        Ok(v) => {
            let mut out = v.to_pretty();
            out.push('\n');
            out.push_str(&format!("compact: {}\n", v.to_json()));
            for (name, text) in [("compact", v.to_json()), ("pretty", v.to_pretty())] {
                if parse_with(&text, ParseOptions::JSON).as_ref() != Ok(&v) {
                    out.push_str(&format!("roundtrip mismatch ({name})\n"));
                }
            }
            out.push_str(&format!("kinds: {}\n", kinds(&v)));
            out
        }
    }
}

/// The value kinds in pre-order, so that `Int` and `Float` differences show in the golden.
fn kinds(v: &Value) -> String {
    fn walk(v: &Value, out: &mut Vec<&'static str>) {
        out.push(v.kind_name());
        match v {
            Value::Array(items) => items.iter().for_each(|i| walk(i, out)),
            Value::Object(members) => members.iter().for_each(|(_, m)| walk(m, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, &mut out);
    out.join(" ")
}

/// Runs every case file in `dir` (any file not ending in `.out`) through `render` and
/// compares the result with `<stem>.out`. With `bless`, writes the `.out` files instead.
/// Prints one line per failing case and a summary; returns the exit code.
pub fn run_golden(dir: &Path, bless: bool, render: impl Fn(&Path) -> Result<String, String>) -> u8 {
    let mut cases: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && p.extension().is_none_or(|e| e != "out"))
            .collect(),
        Err(e) => {
            eprintln!("nlint: cannot read {}: {e}", dir.display());
            return 2;
        }
    };
    cases.sort();
    let mut failed = 0;
    for case in &cases {
        let expected_path = case.with_extension("out");
        let actual = match render(case) {
            Ok(s) => s,
            Err(e) => {
                println!("FAIL {}: {e}", case.display());
                failed += 1;
                continue;
            }
        };
        if bless {
            if let Err(e) = fs::write(&expected_path, &actual) {
                println!("FAIL {}: cannot write: {e}", expected_path.display());
                failed += 1;
            }
            continue;
        }
        let expected = fs::read_to_string(&expected_path)
            .map(|s| s.replace("\r\n", "\n"))
            .unwrap_or_default();
        if expected != actual {
            failed += 1;
            println!("FAIL {}", case.display());
            print_diff(&expected, &actual);
        }
    }
    let verb = if bless { "blessed" } else { "passed" };
    println!(
        "{} {verb}, {failed} failed ({})",
        cases.len() - failed,
        dir.display()
    );
    if failed == 0 && !cases.is_empty() {
        0
    } else {
        1
    }
}

/// A line-by-line diff that is good enough for short golden files.
fn print_diff(expected: &str, actual: &str) {
    let e: Vec<&str> = expected.lines().collect();
    let a: Vec<&str> = actual.lines().collect();
    for i in 0..e.len().max(a.len()) {
        match (e.get(i), a.get(i)) {
            (Some(x), Some(y)) if x == y => {}
            (x, y) => {
                if let Some(x) = x {
                    println!("  -{:>4} {x}", i + 1);
                }
                if let Some(y) = y {
                    println!("  +{:>4} {y}", i + 1);
                }
            }
        }
    }
}
