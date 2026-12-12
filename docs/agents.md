# nlint for coding agents

This page is written for a coding agent that sets up nlint in a Rust repository or writes rules for it.
Follow the steps in order, and check each one before moving on.

nlint lints Rust. It does not replace `rustc`, `clippy` or `rustfmt`; keep them. nlint is for a project's own
conventions: framework idioms and team rules that clippy cannot know.

## 1. Install

```sh
nlint --version || curl --proto '=https' --tlsv1.2 -fsSL https://github.com/NoksLabs/nlint/releases/latest/download/install.sh | sh
```

While the repository is private, download the installer with the GitHub CLI instead:

```sh
gh release download --repo NoksLabs/nlint --pattern install.sh --output - | sh
```

It installs to `~/.local/bin`. If that is not on `PATH`, the installer prints the line to add; use the full
path `~/.local/bin/nlint` meanwhile. **Check:** `nlint --version` prints a version.

## 2. Set up the repository

Run at the repository root:

```sh
nlint init
```

This creates `nlint.json` (config, at the root), `tooling/nlint/nlint.d.ts` (plugin types) and
`tooling/nlint/plugins/` (TypeScript rules). It never overwrites `nlint.json`.

**Check:** `nlint check` exits 0 or 1, not 2. Exit 2 means a setup problem; read stderr.

## 3. Read results as JSON

```sh
nlint check --format json
```

```json
{"diagnostics":[{"file":"src/main.rs","rule":"nlint/dbg-macro","severity":"warn","message":"...",
  "span":{"start":38,"end":45,"startLine":1,"startColumn":39,"endLine":1,"endColumn":46},
  "labels":[],"fix":null,"suggestions":[...]}],
 "summary":{"errors":0,"warnings":1,"fixable":0,"fixed":0}}
```

Exit codes: **0** no errors (warnings allowed), **1** at least one error, **2** setup error (bad config,
plugin failed to load, plugin host crashed, or `--require-types` and types could not run). Notes such as
"type-aware rule skipped" go to stderr and do not change the exit code.

Apply safe fixes with `nlint fix`, then run `nlint check` again.

## 4. Choose rules

Start small and confirm with the user before turning rules into errors.

| Kind | Where | When |
|---|---|---|
| Built-in | `"rules"` in `nlint.json` | `nlint/unwrap-used`, `nlint/dbg-macro`, `nlint/todo-macro` |
| Pattern | `"patterns"` in `nlint.json` | A code shape is not allowed. No Node needed. |
| TypeScript plugin | `tooling/nlint/plugins/*.ts` | Logic: chains, options, counting, types, fixes |

Prefer a pattern rule when it is enough. Pattern rules and the plugin API are documented in
[plugins.md](plugins.md).

## 5. Write a rule

1. Write a small Rust file with code the rule must flag and code it must leave alone.
2. Find the node kinds: `nlint dev parse --dump that_file.rs`. Kinds print as `METHOD_CALL_EXPR`; in
   TypeScript they are `MethodCallExpr`.
3. Write the rule (pattern in `nlint.json`, or a plugin in `tooling/nlint/plugins/`), and enable it in
   `"rules"`. Plugin rules are off until enabled.
4. **Check:** `nlint check --format json` on the sample flags exactly the bad lines. Then run it on the whole
   repository and look at every finding: a rule with false positives is worse than no rule.
5. If the plugin is TypeScript, make sure your editor or `tsc --noEmit` sees `tooling/nlint/nlint.d.ts`; a
   misspelled node kind is a type error there.

Plugins need Node 24.24.0 or later. If `nlint check` says Node is too old, pass `--node PATH` or set
`NLINT_NODE`.

Type-aware rules (`meta.needs.types`) need rust-analyzer (`rustup component add rust-analyzer`) and
`"types": "rust-analyzer"` in `nlint.json`. When rust-analyzer is missing they are skipped with one note.

## 6. Run it in CI

```yaml
- run: nlint check
```

Add `--require-types` when the job has rust-analyzer and type-aware rules must not be skipped silently.
Keep `cargo clippy -- -D warnings` and `cargo fmt --check` next to it.

## 7. Report back

Tell the user: the rules you enabled and why, the findings in their codebase with counts, anything you
suppressed (`// nlint-disable-next-line <rule> -- <reason>`), and what you left for them to decide.

## Rules for agents

- Never suppress a finding without a reason after `--`, and never delete someone else's suppression comment.
- Do not turn on a rule as `"error"` across a codebase without asking; start with `"warn"`.
- Run `nlint init` again after upgrading nlint (`nlint upgrade`) to refresh `nlint.d.ts`.
