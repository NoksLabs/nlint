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
  upgrade    Replace this binary with the latest release
  dev        Developer tools (dev json|glob|config|directives|check|types|parse|pattern|upgrade|plugins|flow|dts ...)

Options:
  -h, --help     Print help
  -V, --version  Print version
";

const SUBCOMMANDS: [&str; 5] = ["check", "fix", "init", "upgrade", "dev"];

/// Runs the CLI with `args` (without the program name) and returns the exit code.
pub fn run(args: impl IntoIterator<Item = String>) -> u8 {
    let args: Vec<String> = args.into_iter().collect();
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
        "dev" => run_dev(&args[1..]),
        "upgrade" => upgrade::main(&args[1..]),
        cmd if SUBCOMMANDS.contains(&cmd) => {
            eprintln!("nlint: `{cmd}` is not implemented yet");
            2
        }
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
        Some(other) => {
            eprintln!("nlint: unknown dev command `{other}`");
            2
        }
        None => {
            eprintln!(
                "usage: nlint dev <json|glob|config|directives|check|types|parse|pattern|upgrade|plugins|flow|dts> ..."
            );
            2
        }
    }
}
