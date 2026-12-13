//! `nlint dev types`: asks the type backend about one span of a file.
//!
//! ```text
//! nlint dev types <file> <byte-start> <byte-end> [--implements <trait path>]...
//!     [--locations] [--rust-analyzer <path>] [--root <dir>] [--timeout <seconds>] [--utf16]
//! ```
//!
//! Stdout holds only stable lines (`readiness:`, `type:`, `implements …:`, and with
//! `--locations` the `type definition:`, `definition:` and `implementation:` lines), so that it can be compared
//! exactly. Details that vary between machines (binary, version, timing, error text) go to
//! stderr. The workspace root defaults to the nearest ancestor of `<file>` that holds a
//! `Cargo.toml`. `--utf16` stops offering UTF-8 positions, to test the conversion. All
//! queries are sent together through one pipelined `prefetch`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::text::normalize;
use super::{Answer, Options, Query, Readiness, RustAnalyzer, TypeBackend};
use crate::engine::Span;

const USAGE: &str = "usage: nlint dev types <file> <byte-start> <byte-end> \
[--implements <trait path>]... [--locations] [--rust-analyzer <path>] [--root <dir>] \
[--timeout <seconds>] [--utf16]";

pub fn run(args: &[String]) -> u8 {
    let mut positional = Vec::new();
    let mut traits = Vec::new();
    let mut locations = false;
    let mut options = Options::default();
    let mut root = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned();
        match a.as_str() {
            "--implements" => match value() {
                Some(v) => traits.push(v),
                None => return usage(),
            },
            "--rust-analyzer" => match value() {
                Some(v) => options.binary = Some(PathBuf::from(v)),
                None => return usage(),
            },
            "--root" => match value() {
                Some(v) => root = Some(PathBuf::from(v)),
                None => return usage(),
            },
            "--timeout" => match value().and_then(|v| v.parse::<u64>().ok()) {
                Some(secs) => options.ready_timeout = Duration::from_secs(secs),
                None => return usage(),
            },
            "--locations" => locations = true,
            "--utf16" => options.offer_utf8 = false,
            s if !s.starts_with("--") => positional.push(s.to_string()),
            _ => return usage(),
        }
    }
    let [file, start, end] = positional.as_slice() else {
        return usage();
    };
    let (Ok(start), Ok(end)) = (start.parse::<u32>(), end.parse::<u32>()) else {
        return usage();
    };
    let file = PathBuf::from(file);
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("nlint: cannot read {}: {e}", file.display());
            return 2;
        }
    };
    let Some(snippet) = text
        .get(start as usize..end as usize)
        .filter(|_| start <= end)
    else {
        eprintln!("nlint: {start}..{end} is not a span of {}", file.display());
        return 2;
    };
    let root = root.unwrap_or_else(|| workspace_root(&file));
    let span = Span { start, end };
    println!("span: {start}..{end} {snippet:?}");

    let t0 = Instant::now();
    let mut backend = RustAnalyzer::start(&root, &options);
    if let Some((bin, version)) = backend.binary() {
        eprintln!("binary: {} ({version})", bin.display());
    }
    let readiness = backend.readiness();
    match &readiness {
        Readiness::Ready => println!("readiness: ready"),
        Readiness::Loading => println!("readiness: loading"),
        Readiness::Degraded(why) => {
            println!("readiness: degraded");
            eprintln!("degraded: {why}");
        }
        Readiness::Unavailable(why) => {
            println!("readiness: unavailable");
            eprintln!("unavailable: {why}");
        }
    }
    if let (Some(enc), Some(after)) = (backend.encoding(), backend.ready_after()) {
        eprintln!(
            "encoding: {}, quiescent after {:.2}s",
            enc.name(),
            after.as_secs_f64()
        );
    }

    let mut queries = vec![Query::TypeOf(span)];
    queries.extend(traits.iter().map(|t| Query::Implements {
        span,
        trait_path: t.clone(),
    }));
    if locations {
        queries.push(Query::TypeDefinition(span));
        queries.push(Query::Definition(span));
        queries.push(Query::Implementations(span));
    }
    let t1 = Instant::now();
    backend.open(&file, &text);
    backend.prefetch(&file, &queries);
    let prefetch_time = t1.elapsed();

    for q in &queries {
        let answer = backend.query(&file, q);
        match q {
            Query::TypeOf(_) => println!("type: {}", show(&answer)),
            Query::Implements { trait_path, .. } => {
                println!("implements {trait_path}: {}", show(&answer));
            }
            Query::TypeDefinition(_) => println!("type definition: {}", show(&answer)),
            Query::Definition(_) => println!("definition: {}", show(&answer)),
            Query::Implementations(_) => println!("implementation: {}", show(&answer)),
        }
    }
    drop(backend);
    eprintln!(
        "timing: prefetch {:.0}ms, total {:.2}s (including shutdown)",
        prefetch_time.as_secs_f64() * 1000.0,
        t0.elapsed().as_secs_f64()
    );
    0
}

fn usage() -> u8 {
    eprintln!("{USAGE}");
    2
}

fn show(answer: &Answer) -> String {
    match answer {
        Answer::Type(t) => t.clone(),
        Answer::TypeDefinition { path, location } => format!(
            "{path} at {}:{}..{}",
            location.file.display(),
            location.span.start,
            location.span.end
        ),
        Answer::Holds => "holds".to_string(),
        Answer::NotProven => "notProven".to_string(),
        Answer::Invalid => "invalid".to_string(),
        Answer::Unknown => "unknown".to_string(),
        Answer::Locations(locs) if locs.is_empty() => "none".to_string(),
        Answer::Locations(locs) => locs
            .iter()
            .map(|l| format!("{}:{}..{}", l.file.display(), l.span.start, l.span.end))
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// The nearest ancestor of `file` with a `Cargo.toml`, or the file's directory.
fn workspace_root(file: &Path) -> PathBuf {
    let file = normalize(file);
    let dir = file.parent().map_or(file.clone(), Path::to_path_buf);
    dir.ancestors()
        .find(|d| d.join("Cargo.toml").is_file())
        .map_or(dir.clone(), Path::to_path_buf)
}
