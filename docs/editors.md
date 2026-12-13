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

- **Type-aware rules do not run in the editor.** Your editor already runs rust-analyzer, and a second instance
  would double its memory. Their suppression comments count as not run, so they are never reported as unused.
  Run `nlint check` (with `"types": "rust-analyzer"`) for them.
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
