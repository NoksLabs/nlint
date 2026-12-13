# nlint in your editor

`nlint lsp` is a language server built into the binary. It talks LSP over stdin and stdout, and it runs next to
rust-analyzer, not in place of it. Editors that take a server command from your own config can use it: Neovim
and Helix are shown below. VS Code and some other editors start servers only from an extension, and there is no nlint extension
for them yet.

## What it does

- **Live diagnostics.** The server lints the editor's text when a file is opened, on every change and on save,
  so findings follow what you type without saving first. Each diagnostic carries the rule name as its `code`
  and `nlint` as its `source`.
- **Quick fixes.** A code action on a diagnostic offers the rule's fix (marked preferred) and its suggestions.
  Suppression comments are not offered as actions.
- **Built-in, pattern and TypeScript rules.** The config is the nearest `nlint.json` at or above the file, as
  for `nlint check`, and files under its `ignore` get no diagnostics.
- **Type-aware rules.** They follow the same switch as `nlint check`: `"types": "rust-analyzer"` in `nlint.json`
  turns them on. The server then starts its own rust-analyzer for the workspace (the nearest directory with a
  `Cargo.toml` that declares `[workspace]`, else the config's directory) when an open file first needs it, and
  keeps it running; configs in one Cargo workspace share it. `NLINT_RUST_ANALYZER` picks the binary, as for
  `nlint check`.
  - Every lint publishes twice. The other diagnostics come at once; type-aware ones follow once rust-analyzer
    has loaded the workspace, and then about 0.2 seconds after you stop typing. Until then, the type-aware
    findings of the last typed lint stay in place, moved with the text around them; a finding on a line you
    are editing disappears until the next typed lint. Quick fixes are offered for the latest typed lint only.
  - Answers follow unsaved text: before each typed lint the server gives rust-analyzer the text of every open
    Rust file of that workspace.
  - A suppression comment for a type-aware rule is reported as unused only by a typed lint, as in
    `nlint check`.
  - This is a second rust-analyzer next to your editor's, with about the same memory again. Measured on macOS
    (resident memory, first type-aware findings after opening a file): a small crate, 0.6 GB after 3 seconds;
    workspaces of 40 and 1,500 files, 0.8 to 1 GB after 13 to 20 seconds; one of 2,600 files, 2 GB after 94
    seconds. After that, a typed lint took under 0.4 seconds.
  - Failures are shown as editor messages, once each. When rust-analyzer cannot start (not installed, or a
    wrong `NLINT_RUST_ANALYZER`) or the workspace does not load, type-aware rules are off until `nlint.json`
    or a plugin file changes. When it stops or gets no answer for 30 seconds, it is started again at the next
    lint; if that happens again before a typed lint completes, type-aware rules are off until `nlint.json` or
    a plugin file changes. Changing one of those files is how you retry; the other rules keep reporting
    throughout.
- **Config and plugin changes apply at the next lint.** Before each lint the server compares `nlint.json` and
  the plugin files it lists with what it loaded. When one changed, it loads the config again, restarts the
  plugin host and lints every open file under that config again. A file that a plugin imports is not watched:
  save the plugin file itself, or restart the server.
- **Errors appear as editor messages.** A config or plugin that does not load is shown once as a message, and
  its files get no diagnostics until it loads. A plugin host that crashes is also shown as a message: built-in
  and pattern rules keep reporting, and the host is started again at the next lint. If it crashes again before
  a lint completes, plugin rules stay off until `nlint.json` or a plugin file changes. Plugin `console.*` output
  goes to the server's stderr, which most editors keep in their LSP log.

## What it does not do

- No workspace-wide diagnostics: only open files are linted. Run `nlint check` for the whole tree.
- No hover, formatting, "fix all" action or suppression-comment actions.
- A plugin call that takes longer than 10 seconds counts as hung: the host is stopped and treated as a crash.

Positions use UTF-8 when the editor offers it (Neovim does), else UTF-16.

## Neovim (0.11 and later)

Put this in your config, for example `~/.config/nvim/init.lua`. `nlint` must be on your `PATH`.

```lua
-- nlint as a second language server for Rust (Neovim 0.11+).
vim.lsp.config('nlint', {
  cmd = { 'nlint', 'lsp' },
  filetypes = { 'rust' },
  root_markers = { 'nlint.json', 'Cargo.toml', '.git' },
})
vim.lsp.enable('nlint')
```

Diagnostics show up with the others (`vim.diagnostic`), and quick fixes through `vim.lsp.buf.code_action()`
(`gra` by default). To apply the preferred fix under the cursor without a menu:

```lua
vim.lsp.buf.code_action({ apply = true, filter = function(a) return a.isPreferred end })
```

## Helix

Add nlint to `languages.toml` (in your config directory, or `.helix/languages.toml` in the project). Listing
the servers for `rust` replaces Helix's default list, so keep `rust-analyzer` in it:

```toml
[language-server.nlint]
command = "nlint"
args = ["lsp"]

[[language]]
name = "rust"
language-servers = ["rust-analyzer", "nlint"]
```

Quick fixes are under the code action picker (`space a`). This setup follows Helix's documentation and has not
been run in Helix by the nlint test suite.

## Other editors

Any editor that can start a language server from a command works the same way: run `nlint lsp` (the
`--stdio` flag is accepted and changes nothing) for Rust files.
