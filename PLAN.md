# nlint plan

nlint is a lightweight, type-aware linter for Rust. It has its own parser, ast-grep-style pattern rules, rules
over normalised call chains ("flows"), and plugins written in TypeScript. It ships as one binary per platform,
installed with curl.

Status: **M0–M7 implemented on `main`.** About 20,600 lines of Rust plus 600 of JS/TS, golden-tested in CI on
Linux, macOS and Windows. No release has been published yet; the first one needs a version bump and a `v*` tag.

## Decisions made during the build

- Plugin rules are **off** until enabled in `rules`. A plugin that fails to load is a setup error (exit 2).
  Plugin stderr is forwarded by default; `NLINT_PLUGIN_STDERR=0` silences it.
- `types` is `"rust-analyzer"` or `"none"` (the default). rust-analyzer starts lazily, only when an enabled rule
  declares `meta.needs.types`. When it cannot run, type-aware rules are skipped with one note per run; exit
  code unchanged unless `--require-types`.
- `implements` answers `Invalid` as `"unknown"`. Rules must never read `"unknown"` as "does not implement".
- Type queries are batched per file by a recording pass, so type-aware rules must be free of side effects.
- Each file is parsed with its crate's edition (nearest `Cargo.toml`); files outside a crate use 2024.
- Pattern rules match inside the arguments of a fixed set of std macros (the overlay). `field` relations,
  `all`/`any`/`regex`/`fix` and skipping visibility are not supported yet.
- `tests/golden/types/ra-plugins` needs a local rust-analyzer and is not run in CI.

## Known gaps

- Rule options from `overrides[].rules` do not reach plugin `ctx.options`.
- Type-query prefetch is per file; rust-analyzer starts after the syntax pass, not during it.
- Flow steps are matched by name only; typed flow checks are not built.
- `install.ps1` and `nlint upgrade` have not run on a real Windows machine; shellcheck and actionlint have not
  been run.

## Goals

- Lint any stable-Rust workspace fast, with syntax rules that need nothing but the binary.
- Type-aware rules when `rust-analyzer` is available. They are skipped, with a note, when it is not.
- Pattern rules such as `$X.unwrap()` with `inside` / `has` / `not`.
- Plugins in TypeScript with an ESLint-like API.
- `curl -fsSL …/install.sh | sh` and `irm …/install.ps1 | iex`.

## Non-goals (v1)

- Macro expansion beyond a fixed list of std macros. `macro_rules!` bodies are never parsed.
- An incremental parser, a daemon or an editor/LSP server.
- Attribute-based suppression (`#[allow(nlint::…)]`). On stable Rust, unknown tool attributes fail to compile.
- Signed releases and macOS notarization. These are listed as open decisions.

## Hard constraints

From `AGENTS.md`: no crate dependencies, stable Rust only, a public repo with no private names, TS plugins in an
embedded Node host, and curl distribution.

## Architecture

```text
nlint (one binary, std only)
 ├─ syntax/     lexer → event parser → flat lossless CST; NodeIndex; macro overlay
 ├─ pattern/    $X / $$$X patterns compiled to tree matchers; inside / has / not / stopBy
 ├─ flow/       method chains, path calls, nested calls, `?`, `.await` → subject + ordered steps
 ├─ types/      TypeBackend trait; RustAnalyzer (LSP over stdio) | NoTypes
 ├─ engine/     rule registry, dispatch by node kind, directives, severity, fixer, output
 ├─ config/     nlint.json (JSONC), overrides, globs
 ├─ host/       embedded host.mjs + nlint.d.ts; Node child process; plugin protocol
 ├─ json/ lsp/  shared JSON value + parser/writer; Content-Length framing (used by both RA and Node)
 └─ cli/        check, fix, init, upgrade, dev parse
```

### Seams (fixed in M0 so that agents can work in parallel)

| Seam | Owner | Shape |
|---|---|---|
| `syntax::Tree` | parser | Tokens are `kind: Vec<u16>` and `start: Vec<u32>`. Nodes are stored in pre-order as `kind u16, parent u32, first_tok u32, last_tok u32, subtree_end u32`. `NodeId(u32)` and `Kind(u16)` use rust-analyzer kind names. |
| `syntax::NodeIndex` | parser | `of_kind(Kind) -> &[NodeId]` by counting sort, and a `present` kind bitset |
| `engine::Diagnostic` | engine | `rule, span (UTF-8 bytes), message, labels, fix, suggestions`. Neutral, with adapters for text, JSON and fix output. |
| `json::Value` + `lsp::Framing` | types | Shared by the rust-analyzer client and the plugin host |
| `types::TypeBackend` | types | `readiness()`, `prefetch(file, queries)`, `query(file, q) -> Answer` |

## Design decisions (proposed)

### Syntax
- **Port rust-analyzer's parser** (MIT/Apache-2.0, with a NOTICE): `event.rs`, `parser.rs` (Marker, `precede`,
  `err_recover`, step limit), `token_set.rs`, the trivia attachment from `shortcuts.rs`, and the about 4,000-line
  grammar. **Write our own** lexer (rust-analyzer uses `rustc_lexer`, which is a crate dependency), kind table, CST
  and typed accessors.
- **Kind names are exactly rust-analyzer's.** That lets us diff against its `test_data/*.rast` files and
  against `rust-analyzer parse` without translating names. Plugin visitor keys use the PascalCase forms
  (`MethodCallExpr`).
- **Lossless, flat CST** (about 18 bytes per node, no `Arc`). Comments and whitespace are tokens. Joint bits on
  tokens let the parser glue `>>`. Keywords depend on the edition, which is read per crate from `Cargo.toml`.
- **Identifiers:** a generated Unicode XID table (about 300 lines, made by a script from Unicode data and
  checked in), not `char::is_alphanumeric`.
- **Macro overlay:** for a fixed set (`assert*!`, `debug_assert*!`, `vec!`, `matches!`, `dbg!`, `write*!`, and
  format-style macros), re-parse the arguments as expressions into a side tree that shares the token arrays. The
  main tree stays identical to rust-analyzer's. The API says explicitly which tree a node is in.

### Engine
- **A rule is metadata plus a function** (the Effect language service model):
  `RuleMeta { name, group, default_severity, fix: None|Fix|Suggestion|Dangerous, needs: {types, flows}, kinds,
  replaced_by, docs }`. Rules return diagnostics. The engine applies directives and severity.
- **Dispatch** through `NodeIndex::of_kind` for each rule's declared `kinds`. A rule is skipped when none of its
  kinds are present (as in oxc).
- **Fixer:** sort the fixes, skip any that overlap or touch, and run up to 10 passes.
- **Directives:** `// nlint-disable-next-line a, b -- reason`, `-line`, `nlint-disable`/`nlint-enable`,
  `nlint-disable-file`. Built-in reports: `unused-directive` (with a safe fix), `unknown-rule` and
  `deprecated-rule`.
- **Config:** `nlint.json` read as JSONC by the shared JSON parser. It holds `plugins`, `types`, `rules`,
  `overrides[{files, rules}]` and `ignore`.

### Patterns
- Patterns are Rust code with `$X` (one node), `$$$X` (zero or more), `$_` (not captured). `$IDENT` is lexed as a
  placeholder token.
- Matching uses ast-grep's "smart" level: trivia is ignored, and a repeated name must match the same content.
  Relations are `inside`, `has`, `not`, plus `stopBy: neighbor | end | rule`.
- Patterns are matched in Rust. Plugins only receive the matches.

### Flows
- **v1 normalises:** method chains (`x.a().b()`), path calls (`Iterator::map(x, f)` is treated like
  `x.map(f)`), nested calls (`g(f(x))`), `?` and `.await` as steps. Closures are arguments, not steps.
- Helpers are `matches_prefix`, `matches_exactly` and `find_sequences`, plus a written list of what never becomes
  a step and a known-gaps log (the piping-flow model from the Effect language service).

### Types
- **Backend:** rust-analyzer over LSP. It is found through `--rust-analyzer`, then `NLINT_RUST_ANALYZER`, then
  `rustup which rust-analyzer`, then `PATH`.
  - `typeOf` uses hover with a range, as plain text.
  - `definition` and `implementations` use the standard requests.
  - `implements` uses `rust-analyzer/evaluatePredicate` (holds / notProven / invalid). It needs a
    rust-analyzer from June 2026 or later; on older versions, `MethodNotFound` turns into `Unknown`.
- **Readiness:** wait for `experimental/serverStatus` `quiescent:true`. **Never trust a `null` that arrived
  before ready.** `health:error` means degraded.
- **Batching:** syntax rules run first. Type-aware rules register the queries they need for their candidate
  nodes, those queries are sent pipelined in one `prefetch`, and then the rules are evaluated. Answers are
  cached in memory per run.
- **When types are missing:** type-aware rules are skipped with one note. `--require-types` turns this into a
  failure.
- **No** `cargo check` and **no** daemon in v1.
- **Document** that rust-analyzer runs the project's build scripts and proc macros.

### Plugin host
- `host.mjs` and `nlint.d.ts` are embedded with `include_str!`. `host.mjs` is written to a cache directory keyed
  by its hash and run with `node`. `nlint init` writes `nlint.json` at the repo root, and
  `nlint.d.ts` and an empty `plugins/` folder into `tooling/nlint/`.
- **Protocol:** Content-Length JSON over stdio.
  - At startup, `init` returns the rules and their metadata, then `configure` sends the rule options.
  - For each file, `lintFile` carries the source, the matches and flows, and a columnar node table (base64
    typed arrays, sent only if a rule visits node kinds). It returns diagnostics and timings.
- **API:** `definePlugin`, `defineRule({meta, patterns, create(ctx)})`. Visitor keys are node kinds,
  `Kind:exit`, `pattern:<key>` and `flow`. `ctx` offers `ofKind`, `pattern`, `flows`, `text`, `parent`,
  `children`, `options`, `types.typeOf`, `types.implements` and `report` (with `messageId`, `data`, `fix`
  and `suggest`). `create` is called once per file, as in ESLint.
- **Synchronous `ctx.types`:** rule code runs in a Worker and blocks on `Atomics.wait` while the main thread
  does the I/O with nlint. A blocking `fs.readSync(0)` is not used because it is unreliable on Windows.
  This gets a spike at the start of M5.
- **Offsets:** UTF-8 bytes everywhere. `ctx.text(node)` slices a `Buffer`, so plugin authors never slice JS
  strings by byte offsets.
- **Node:** 24.24.0 or later (see Decisions). Type stripping is on by default there. Plugins must use erasable TS
  syntax only (no `enum` or `namespace`).

### Distribution
- **Release workflow:** pushing a `v*` tag runs `release.yml` with this matrix:

  | Target | Runner |
  |---|---|
  | `aarch64-apple-darwin` | macos-15 |
  | `x86_64-apple-darwin` | macos-15-intel |
  | `x86_64-unknown-linux-musl` | ubuntu-24.04 |
  | `aarch64-unknown-linux-musl` | ubuntu-24.04-arm |
  | `x86_64-pc-windows-msvc` | windows-2025, with `+crt-static` |

  Each target runs `cargo build --release --locked`, then a smoke test. The release uploads raw binaries plus
  `SHA256SUMS`.
- **`install.sh`** (POSIX sh):
  - It detects the platform with uname, checks Rosetta through `sysctl hw.optional.arm64`, and always uses the
    musl build on Linux.
  - The version comes from `NLINT_VERSION` or an argument, otherwise the latest release.
  - It downloads with `curl --proto '=https' --tlsv1.2 -fsSL` and verifies `SHA256SUMS`, aborting on a
    mismatch.
  - The install directory is `NLINT_INSTALL_DIR`, then `XDG_BIN_HOME`, then `~/.local/bin`. It prints PATH
    advice and never edits rc files unless asked.
- **`install.ps1`:** TLS 1.2, `Get-FileHash`, `%LOCALAPPDATA%\nlint\bin`, and the user PATH.
- **`nlint upgrade`:** calls `curl` (or PowerShell on Windows), checks the hash, and swaps in the new binary
  (on Windows by renaming the old one aside).

## Milestones

Each milestone ends in a check that can be run. Line counts are estimates from the research.

| # | Milestone | Check | Lines |
|---|---|---|---|
| M0 | Workspace skeleton, the seams above as stub types, CI (fmt, clippy `-D warnings`, build, no-deps check), LICENSE, NOTICE | `cargo build` succeeds and `Cargo.toml` has no dependencies | 300 |
| M1 | Lexer, parser port, CST, NodeIndex, macro overlay, `nlint dev parse` | rust-analyzer `.rast` goldens match; a public corpus ([Rune](https://github.com/anomalyco/rune), 7,610 files) has zero parse errors outside `vendor/`; lossless round-trip; at least 50 MB/s single-threaded | 8,200 |
| M2 | Engine, config, directives, fixer, text/JSON output, 3 built-in rules | Seeded violations are reported, and an unused directive is flagged and fixed | 2,200 |
| M3 | Pattern compiler and matcher with relations, pattern rules in `nlint.json` | `$X.unwrap()` inside `fn main` fires and does not fire elsewhere; repeated names must match the same content | 900 |
| M4 | Release workflow, `install.sh`, `install.ps1`, `nlint upgrade` | A curl install on clean macOS and a Linux container, then `nlint --version` and a lint run | 680 |
| M5 | Plugin host, protocol, `nlint.d.ts`, `nlint init` | A TS rule fires on the corpus; the Worker plus `Atomics` round-trip works on macOS, Linux and Windows | 1,800 |
| M6 | JSON/LSP client, rust-analyzer backend, `ctx.types` | One rule that only fires on `Option::unwrap` (not `Result`); a missing rust-analyzer gives a note, not a failure | 1,650 |
| M7 | Flow builder and helpers | One rule catches `x.iter().map(f)`, `Iterator::map(x.iter(), f)` and the nested form | 500 |

Total: about 16,000 lines including tests. M1 is the largest and the riskiest.

### Parallel work

After M0, three implementers can work at once, each owning separate files:
- **A:** `syntax/` (M1).
- **B:** `engine/`, `config/` and the CLI (M2), built against the M0 stub tree.
- **C:** `json/`, `lsp/` and `types/` (M6), tested against a real rust-analyzer.

M3 and M7 follow A. M5 follows B and C. M4 can start any time after M0.

## Risks

- **Lexer edge cases:** raw strings, `1.0.foo()` vs `1..2`, `'a'` vs `'a`, and the 2024 reserved prefixes.
- **Grammar drift** from rust-analyzer. Mitigation: pin the commit and add a diff-upstream script.
- **rust-analyzer behaviour:** `evaluatePredicate` is undocumented and new. Hover output isn't a contract. Large
  workspaces have high cold-start time and memory use.
- **Our own JSONC parser and glob matcher** are a source of bugs.
- **macOS:** the binaries link libSystem and are unsigned.

## Decisions

| # | Topic | Decision |
|---|---|---|
| 1 | License | **MIT.** The ported rust-analyzer code is dual MIT/Apache-2.0; we take it under MIT and keep its copyright notice in `NOTICE`. |
| 2 | Tests | **Golden tests only**, as oxlint does with snapshots: input files plus expected output, compared exactly, for the parser and for rule diagnostics. No hand-written test functions. |
| 3 | rust-analyzer `test_data` | **Fetched at a pinned commit** by a script and cached in CI. It is not vendored. |
| 4 | rust-analyzer locally | Installed (`rustup component add rust-analyzer`, 1.99.1 of 2026-10-13). Used as the parse oracle in M1 and the type backend in M6. |
| 5 | GitHub repo | `https://github.com/NoksLabs/nlint`, **private for now**. It is written as if public (see `AGENTS.md`). While it is private, `install.sh` downloads with a GitHub token (`GH_TOKEN` or `gh auth token`). Once the repo is public, no token is needed. |
| 6 | Install URL | **GitHub Releases** (`releases/latest/download/…`). A custom domain can later redirect to the same files. |
| 7 | Signing, notarization | **Later.** |
| 8 | Minimum Node | **24.24.0**, the patched 24 LTS release from the 2026-12-09 security release. The host warns and refuses to start on an older Node. The minimum is raised on each Node 24 security release. |

## Sources

rust-analyzer (`crates/parser`, `crates/syntax`, `crates/rust-analyzer/src/lsp`), the oxc linter
(`crates/oxc_linter`, `apps/oxlint/src-js`), the Effect language service (rules, `node_index`, piping flows,
runner), ast-grep (pattern syntax, relational rules, match algorithm), and the rustup, bun, deno and uv
installers.
