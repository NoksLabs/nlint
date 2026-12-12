# nlint Agent Instructions

nlint is a lightweight, type-aware linter for Rust with pattern rules and a plugin system written in TypeScript.
It is private for now and will be open-sourced. Write everything as if it were already public.

## Hard rules (STRICT)

- **Public repository.** Never name private projects, products, repositories, services, hostnames, customers or
  people in code, docs, commit messages, examples or test data. Use neutral examples. Public open-source projects
  (rustc, rust-analyzer, oxc, ast-grep, TypeScript and similar) may be named and cited.
- **No crate dependencies.** `Cargo.toml` lists no third-party crates. Only the Rust standard library. Tools that
  ship with the Rust toolchain (`cargo`, `rust-analyzer`) may be run as separate processes.
- **Stable Rust only.** No nightly features.
- **Plugins are TypeScript.** Plugins run in a Node child process that the binary embeds; Node is needed only when a
  config uses plugins.
- **Distributed via curl.** One static binary per platform, installed by `install.sh` / `install.ps1` with checksum
  verification.
- **Never run destructive git commands or delete files you did not create.** Only the leader commits.

## Roles

Role files live in `.claude/agents/`. Stay in the role you were started with.

## Docs

User docs live in `README.md` and `docs/`. Change them in the same commit as the behaviour they describe.
