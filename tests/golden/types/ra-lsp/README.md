# rust-analyzer language server goldens

These cases drive `nlint lsp` in-process (`nlint dev lsp`, see `src/lsp/dev.rs`) with a real
rust-analyzer as the type backend. CI runs them in the `types` job of `.github/workflows/ci.yml`; the
other jobs cover the same server code with a fake backend in `tests/golden/lsp/` (`types*`).

Run them locally with Node 24.24.0 or later and rust-analyzer installed
(`rustup component add rust-analyzer`, or `NLINT_RUST_ANALYZER=<path>`):

```sh
cargo run -- dev lsp --golden tests/golden/types/ra-lsp
```

`unsaved` checks that type answers follow the editor's text, not the disk: a `Result` receiver of
`.unwrap()` becomes an `Option` in a change that is never saved, and the typed pass after it reports
`unwrap/option-unwrap` on that line.
