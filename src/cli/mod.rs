//! Command-line entry point. Argument parsing is hand-written (no crates).

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
nlint: a lightweight, type-aware linter for Rust

Usage: nlint <COMMAND> [OPTIONS]

Commands:
  check      Lint files and report diagnostics
  fix        Lint files and apply safe fixes
  init       Create nlint.json and nlint.d.ts
  upgrade    Replace this binary with the latest release
  dev        Developer tools (dev parse <file>)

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
        "dev" if args.get(1).is_some_and(|s| s == "json") => crate::json::dev::run(&args[2..]),
        "dev" if args.get(1).is_some_and(|s| s == "types") => crate::types::dev::run(&args[2..]),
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
