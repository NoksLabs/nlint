//! Command-line entry point. Argument parsing is hand-written (no crates).

pub(crate) mod check;
mod dev;
mod upgrade;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
nlint: a lightweight, type-aware linter for Rust

Usage: nlint <COMMAND> [OPTIONS]

Commands:
  check      Lint files and report diagnostics (check [PATHS] [--fix] [--format text|json] [--config FILE])
  fix        Lint files and apply safe fixes (same as check --fix)
  init       Create nlint.json, tooling/nlint/nlint.d.ts and tooling/nlint/plugins/
  lsp        Run the language server on stdio, for editors (see docs/editors.md)
  upgrade    Replace this binary with the latest release
  dev        Developer tools (dev json|glob|config|directives|check|types|parse|pattern|upgrade|plugins|flow|dts|lsp ...)

Options:
  -h, --help     Print help
  -V, --version  Print version
";

/// Stack size of the thread that runs every command. The parser and the tree walks recurse
/// with the nesting depth of the input (bounded by the grammar's depth limit); a fixed stack
/// makes that limit safe on every platform (Windows gives the main thread only 1 MB).
pub(crate) const STACK_SIZE: usize = 64 * 1024 * 1024;

/// Runs the CLI with `args` (without the program name) and returns the exit code.
pub fn run(args: impl IntoIterator<Item = String>) -> u8 {
    let args: Vec<String> = args.into_iter().collect();
    let worker = std::thread::Builder::new()
        .name("nlint".to_string())
        .stack_size(STACK_SIZE);
    match worker.spawn(move || dispatch(args)) {
        // A panic has already been printed by the panic hook; 101 is Rust's exit code for it.
        Ok(handle) => handle.join().unwrap_or(101),
        Err(e) => {
            eprintln!("nlint: cannot start the worker thread: {e}");
            2
        }
    }
}

fn dispatch(args: Vec<String>) -> u8 {
    let Some(first) = args.first() else {
        eprint!("{HELP}");
        return 2;
    };
    match first.as_str() {
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            0
        }
        "-V" | "--version" => {
            println!("nlint {VERSION}");
            0
        }
        "check" => check::main(&args[1..], false),
        "fix" => check::main(&args[1..], true),
        "init" => crate::host::init_main(&args[1..]),
        "lsp" => crate::lsp::server::main(&args[1..]),
        "dev" => run_dev(&args[1..]),
        "upgrade" => upgrade::main(&args[1..]),
        other => {
            eprintln!("nlint: unknown command `{other}`\n\nRun `nlint --help` for usage.");
            2
        }
    }
}

/// `nlint dev <name> ...`: one arm per developer command.
fn run_dev(args: &[String]) -> u8 {
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("json") => crate::json::dev::run(rest),
        Some("glob") => dev::glob(rest),
        Some("config") => dev::config(rest),
        Some("directives") => dev::directives(rest),
        Some("check") => dev::check(rest),
        Some("types") => crate::types::dev::run(rest),
        Some("upgrade") => upgrade::dev(rest),
        Some("parse") => crate::syntax::dev::run(rest),
        Some("pattern") => crate::pattern::dev::run(rest),
        Some("plugins") => crate::host::dev::run(rest),
        Some("dts") => crate::host::dev::dts(rest),
        Some("flow") => crate::flow::dev::run(rest),
        Some("lsp") => crate::lsp::dev::run(rest),
        Some(other) => {
            eprintln!("nlint: unknown dev command `{other}`");
            2
        }
        None => {
            eprintln!(
                "usage: nlint dev <json|glob|config|directives|check|types|parse|pattern|upgrade|plugins|flow|dts|lsp> ..."
            );
            2
        }
    }
}
