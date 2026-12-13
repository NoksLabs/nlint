//! nlint: a lightweight, type-aware linter for Rust.
//!
//! User docs: `README.md` and `docs/`.

/// `print!` for the `nlint dev` commands: a reader that stops early (`nlint dev parse --dump
/// f.rs | head`) ends the output quietly instead of panicking, and the command runs on to its
/// usual exit code, as `nlint check` does. Defined before the modules so that they all see it.
macro_rules! out {
    ($($arg:tt)*) => {
        $crate::write_stdout(format_args!($($arg)*))
    };
}

/// `println!` with the same broken-pipe handling as [`out!`].
macro_rules! outln {
    () => {
        out!("\n")
    };
    ($($arg:tt)*) => {
        out!("{}\n", format_args!($($arg)*))
    };
}

static STDOUT_CLOSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Writes `args` to stdout. After a write error the rest of the output is dropped: quietly for
/// a broken pipe, with one line on stderr for any other error (where `print!` would panic).
#[doc(hidden)]
pub fn write_stdout(args: std::fmt::Arguments<'_>) {
    use std::io::Write;
    use std::sync::atomic::Ordering;
    if STDOUT_CLOSED.load(Ordering::Relaxed) {
        return;
    }
    if let Err(e) = std::io::stdout().lock().write_fmt(args) {
        STDOUT_CLOSED.store(true, Ordering::Relaxed);
        if e.kind() != std::io::ErrorKind::BrokenPipe {
            eprintln!("nlint: cannot write to stdout: {e}");
        }
    }
}

pub mod cli;
pub mod config;
pub mod engine;
pub mod flow;
pub mod host;
pub mod json;
pub mod lsp;
pub mod pattern;
pub mod syntax;
pub mod types;
