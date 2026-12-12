# nlint

A lightweight, type-aware linter for Rust.

**Status: early.** The config format and the plugin API may still change before 1.0.

- Its own lossless Rust parser, so syntax rules need nothing but the binary.
- Pattern rules such as `$X.unwrap()` with `inside` / `has` / `not`, in `nlint.json`.
- Rules look inside the arguments of `assert!`, `println!`, `vec!` and similar std macros, and of the macros you
  list under `"macros": { "exprArgs": [...] }` in `nlint.json`.
- Custom rules for Rust written in TypeScript, with the same API shape as oxlint's JS plugins (needs Node
  24.24.0+ only when a config uses plugins). See [docs/plugins.md](docs/plugins.md).
- Type-aware rules backed by `rust-analyzer` when it is installed, skipped with a note when it is not.
- One static binary per platform, installed with `curl` (or PowerShell on Windows), no crate dependencies.

## Use

```sh
nlint init     # nlint.json at the repo root; tooling/nlint/nlint.d.ts and tooling/nlint/plugins/
nlint check    # lint every .rs file under the current directory
nlint fix      # apply safe fixes
```

## Install

Release builds are single static binaries for macOS (Apple silicon and Intel), Linux (x86_64 and aarch64, musl)
and Windows (x86_64). The installers check each download against the release's `SHA256SUMS` and refuse to
install on a mismatch.

macOS and Linux:

```sh
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/NoksLabs/nlint/releases/latest/download/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/NoksLabs/nlint/releases/latest/download/install.ps1 | iex
```

To pick a version, pass it to the script (`| sh -s -- v0.2.0`, or `.\install.ps1 -Version v0.2.0`) or set
`NLINT_VERSION`. Other settings:

| Variable | Meaning |
|---|---|
| `NLINT_INSTALL_DIR` | Install directory. Default: `$XDG_BIN_HOME`, else `~/.local/bin`; on Windows `%LOCALAPPDATA%\nlint\bin`. |
| `NLINT_DOWNLOAD_BASE` | Base URL of a directory that holds the release files (a mirror). Must be `https`, or `http` on loopback. |
| `GH_TOKEN` | GitHub token for a private repository, used when `gh` is not installed or not logged in. |
| `NLINT_NO_MODIFY_PATH` | Windows only: set to `1` to leave the user `PATH` alone. |

`install.sh` never edits shell startup files. If the install directory is not on `PATH`, it prints the line to
add. `install.ps1` adds the directory to the user `PATH`.

While the repository is private, the installers download with `gh release download` when the
[GitHub CLI](https://cli.github.com) is logged in, or through the GitHub API with `GH_TOKEN`. In that case, get
the script itself with `gh` too:

```sh
gh release download --repo NoksLabs/nlint --pattern install.sh --output - | sh
```

To update an installed binary in place:

```sh
nlint upgrade                    # latest release
nlint upgrade --version v0.2.0   # a specific version
```

`nlint upgrade` downloads the same way, checks the hash and swaps the binary. On Windows the running
`nlint.exe` is renamed to `nlint.exe.old` first, and that file is removed by the next upgrade.

## License

MIT, see [LICENSE](LICENSE). Code ported from rust-analyzer is credited in [NOTICE](NOTICE).
