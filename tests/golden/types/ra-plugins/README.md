# rust-analyzer plugin goldens

These cases need a working rust-analyzer. CI runs them in the `types` job of
`.github/workflows/ci.yml`, which installs it with rustup; the other jobs cover the same code paths
with fake and missing backends in `tests/golden/plugins/` (`types-*`, `check-types-*`).

Run them locally with Node 24.24.0 or later and rust-analyzer installed
(`rustup component add rust-analyzer`):

```sh
cargo run -- dev plugins --golden tests/golden/types/ra-plugins
```

Use `--rust-analyzer <path>` in a case's `args`, or `NLINT_RUST_ANALYZER=<path>`, to pick another
binary. `option-unwrap` is the end-to-end type check: a TypeScript rule that reports `.unwrap()` only when the
receiver is an `Option` (not a `Result`), next to a syntax-only rule that reports every `.unwrap()`; it covers
receivers inside `assert!`, `println!`, `vec!` and `assert_eq!` arguments too.
`task-handle` checks `ctx.types.definition`: a rule reports a `spawn(...)` call that is a statement of its own
only when its type is defined at `handles::exec::task::Task`, not for another type named `Task`, nor for a
tuple, array or closure that contains a `Task`.
`flow-types` checks typed flows: a rule with `needs: { flows: true, types: true }` reports `map` then `unwrap`
only when the input of `map` is an `Option` (by `ctx.types.definition`), in the method and the path spelling and
inside `assert!`; not for a slice iterator, a user type with its own `map`, nor inside `vec![...]` where the input
is not a single name.
