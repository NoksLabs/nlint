# nlint Agent Instructions

nlint is a lightweight, type-aware linter for Rust with pattern rules and a plugin system written in TypeScript.
It is private for now and will be open-sourced. Write everything as if it were already public.

## Hard rules (STRICT)

- **Public repository.** Never name private projects, products, repositories, services, hostnames, customers or
  people in code, docs, commit messages, examples or test data. Use neutral examples. Public open-source projects
  (rustc, rust-analyzer, oxc, ast-grep, TypeScript and similar) may be named and cited.
  Do not name the application frameworks or codebases nlint is tried on: keep framework examples generic
  ("a builder-style UI framework", "an async runtime's task handle") and corpus results unnamed.
- **No crate dependencies.** `Cargo.toml` lists no third-party crates. Only the Rust standard library. Tools that
  ship with the Rust toolchain (`cargo`, `rust-analyzer`) may be run as separate processes.
- **Stable Rust only.** No nightly features.
- **Plugins are TypeScript.** Plugins run in a Node child process that the binary embeds; Node is needed only when a
  config uses plugins.
- **Distributed via curl.** One static binary per platform, installed by `install.sh` / `install.ps1` with checksum
  verification.
- **Never run destructive git commands or delete files you did not create.** Only the leader commits.

## Source of truth (STRICT)

**Before implementing or changing code that uses an external API, read that API's source code. Never rely on
memory or training data alone.** This covers protocols, data formats and behaviour as well as function
signatures. Cite the files you read (`path:line`) in your report.

Local reference sources, under `~/.local/share`:

| What | Path | Use it for |
| --- | --- | --- |
| Rust (rustc, std, clippy) | `rust-lang/rust` | Language syntax, std behaviour, editions |
| rust-analyzer | `rust-lang/rust/src/tools/rust-analyzer` | Parser and grammar ports, syntax kinds, LSP extensions (`crates/rust-analyzer/src/lsp/ext.rs`), hover and type queries |
| oxc / oxlint | `Vite/oxc` (`apps/oxlint/src-js`) | Plugin API shape (`definePlugin`, `defineRule`, context, visitors) |
| Effect language service | `Effect-TS/tsgo` | The flow model (`internal/typeparser/piping_flow.go`) |
| Large Rust codebases | Any local clones of large public Rust projects | Real code for corpus runs (read only), and the APIs that example rules refer to |

Rules:

- The `rust-lang/rust` clone must stay at the commit pinned in `scripts/fetch-ra-testdata.sh` (`RA_COMMIT`).
  Ports and goldens are compared against that commit. Moving to a newer upstream means updating the pin, the
  ported files and the goldens in one change.
- For the other clones, run `git -C <path> pull` before reading them.
- When nlint's behaviour should match an upstream tool, check it against that tool on the same input, not just
  by reading. For example, run `rust-analyzer parse < file.rs` and compare its errors with `nlint dev parse`.
- For GitHub Actions, read the `action.yml` of the pinned SHA. For Node APIs, check the documentation of the
  minimum supported version (24.24.0).
- Never write into these clones. Corpus runs are read only.

## Roles

Role files live in `.claude/agents/`. Stay in the role you were started with.

## Docs

User docs live in `README.md` and `docs/`. Change them in the same commit as the behaviour they describe.
