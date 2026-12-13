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
inside `assert!` and `vec![...]` (where the input of `map` is the call `opt.or(None)`); not for a slice
iterator nor a user type with its own `map`.
`implements` checks `ctx.types.implements` for `Clone` on the argument of each `check(...)` call: references
and elided lifetimes (`&str`, `&mut Vec<u8>`, `Iter<'_, u8>`), a named lifetime, `HashMap` (whose displayed
`RandomState` is not in scope), a type the file does not import (`Duration`) and a closure, which stay
`invalid`.
`fix-passes` checks that type-aware fixes land in one `nlint fix` run: in `o.unwrap().unwrap()` the two fixes
overlap, so the outer one is made in the second pass, where rust-analyzer must answer about the text of that
pass, not the file on disk.
`sorted-targets` checks `ctx.types.definition` inside `assert!` arguments, where the answer comes from a
position hover whose go-to-type targets rust-analyzer sorts by path: the crate is named `abc`, so `abc::Task`
comes before `core::option::Option` for an `Option<Task>`, and the target must still be the outer type
(`core::option::Option`), not the first one listed. For `Option<other::Option>` both targets are named
`Option`, which is ambiguous there, so there is no definition.
`macro-calls` checks types of calls inside macro arguments, asked by position over a parenthesis of the call's
argument list and confirmed with a selection range: `v.first()`, `first(v)`, `v.iter().max().copied()` and
`Some(name.len())` are answered; `name.parse::<u8>().ok()` (a turbofish) and `Option::Some(1u8)` (a
path-qualified callee) stay unknown, because the call's extent cannot be confirmed.
