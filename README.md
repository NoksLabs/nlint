# nlint

A lightweight, type-aware linter for Rust. Write your project's conventions as rules: code patterns in JSON,
or custom rules in TypeScript.

**Status: early.** The config format and the plugin API may change before 1.0.

- **One binary, no setup.** Its own lossless Rust parser; no crate dependencies, no build step.
- **Pattern rules** such as `$X.unwrap()`, with `inside`, `has` and `not`, written in `nlint.json`.
- **TypeScript rules** with the same API shape as oxlint's JS plugins: visitors keyed by Rust node kinds,
  call chains, options and fixes. Needs Node 24.24+ only when a config uses plugins.
- **Type-aware rules** backed by `rust-analyzer` when it is installed, skipped with a note when it is not.
- **Macro arguments are linted too**: `assert!`, `println!`, `vec!` and similar std macros, plus macros you list.

## Install

macOS and Linux:

```sh
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/NoksLabs/nlint/releases/latest/download/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/NoksLabs/nlint/releases/latest/download/install.ps1 | iex
```

Update with `nlint upgrade`. More options are under [Install details](#install-details).

## Quick start

```sh
nlint init     # creates nlint.json, tooling/nlint/nlint.d.ts and tooling/nlint/plugins/
nlint check    # lints every .rs file under the current directory
nlint fix      # applies safe fixes
```

A pattern rule in `nlint.json`:

```jsonc
{
  "rules": { "nlint/dbg-macro": "error" },
  "patterns": [
    {
      "id": "local/no-unwrap",
      "pattern": "$X.unwrap()",
      "message": "handle `$X` instead of unwrapping",
      "not": { "inside": { "pattern": "fn main() { $$$ }", "stopBy": "end" } }
    }
  ]
}
```

```text
src/main.rs:2:5: warning[local/no-unwrap]: handle `s.parse()` instead of unwrapping
```

When a pattern is not enough, write the rule in TypeScript: [docs/plugins.md](docs/plugins.md).

In your editor, `nlint lsp` gives live diagnostics and quick fixes next to rust-analyzer, type-aware rules
included (Neovim, Helix): [docs/editors.md](docs/editors.md).

## Set it up with your agent

nlint is built to be set up and extended by coding agents. Give your agent this prompt:

> Set up nlint (github.com/NoksLabs/nlint) in this repository. Follow docs/agents.md in that repository:
> install it, run `nlint init`, check the codebase with `nlint check --format json`, propose a small set of rules
> for our conventions, and report what you found before turning any rule into an error.

[docs/agents.md](docs/agents.md) is the guide the agent follows: setup, JSON output and exit codes, writing
rules, CI, and what to report back.

## Configuration

- **Config file.** `nlint check` uses `--config FILE`, else the nearest `nlint.json` in the current directory or
  a parent (the search stops at the directory that holds `.git`), else the defaults.
- **Globs.** Globs in `ignore` and `overrides[].files` are relative to the config's directory. A glob without `/`
  matches at any depth; a leading `/` or `./` anchors it to the config directory.
- **Editions.** Each file is parsed with the edition of its crate's `Cargo.toml`.
- **Parse errors.** A file that does not parse gets one `parse-error` warning, and rules still run on the
  recovered tree. Set `"parse-error"` to `"error"` or `"off"` in `rules` to change it.
- **Threads.** Files are linted in parallel, one thread per CPU. Set `NLINT_THREADS=N` (1 to 256) to choose the
  number. Output and exit codes do not depend on it. Runs with plugins use fewer threads: see
  [Parallel runs](docs/plugins.md#parallel-runs).

## Install details

Release builds are static binaries for macOS (Apple silicon and Intel), Linux (x86_64 and aarch64, musl) and
Windows (x86_64). The installers check every download against the release's `SHA256SUMS`, and run the new
binary once before it replaces an installed one.

To pick a version, pass it to the script (`| sh -s -- v0.4.0`, or `.\install.ps1 -Version v0.4.0`) or set
`NLINT_VERSION`. `nlint upgrade --version v0.4.0` does the same for an installed binary.

| Variable | Meaning |
|---|---|
| `NLINT_INSTALL_DIR` | Install directory. Default: `$XDG_BIN_HOME`, else `~/.local/bin`; on Windows `%LOCALAPPDATA%\nlint\bin`. |
| `NLINT_DOWNLOAD_BASE` | Base URL of a mirror that holds the release files. Must be `https` (or `http` on localhost). |
| `GH_TOKEN` | GitHub token, for a private fork or mirror. |
| `NLINT_NO_MODIFY_PATH` | Windows only: `1` leaves the user `PATH` alone. |

`install.sh` never edits shell startup files; if the install directory is not on `PATH`, it prints the line to
add. `install.ps1` adds the directory to the user `PATH`.

Releases from v0.4.1 on carry a
[build provenance attestation](https://docs.github.com/en/actions/security-for-github-actions/using-artifact-attestations)
for each binary and installer. Check one with the [GitHub CLI](https://cli.github.com):

```sh
gh attestation verify nlint-x86_64-unknown-linux-musl --repo NoksLabs/nlint
```

## License

MIT License, copyright NoksLabs LTD; see [LICENSE](LICENSE). Code ported from rust-analyzer is credited
in [NOTICE](NOTICE).
