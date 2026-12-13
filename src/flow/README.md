# Flows

A **flow** is nlint's single shape for "a value passed through calls", however the source spells it: a
**subject** followed by ordered **steps**. A rule that matches a flow catches every spelling at once; a rule that
matches one tree shape catches only that spelling. The model is the piping flow of the Effect language service
(`docs/agents/piping-flows.md` and `internal/typeparser/piping_flow.go` in the public
[Effect-TS/tsgo](https://github.com/Effect-TS/tsgo) repository, not in this one), cut down to what Rust
syntax alone can tell.

API: `src/flow/mod.rs`. Try a snippet with `nlint dev flow <file>`; goldens are in `tests/golden/flow/`.

## Normalisation by kind

Each `Step` has a `kind`, a `name` (the last identifier of the callee), the `callee` as written, `args` (the
arguments other than the input), `type_args` (the turbofish of the method or function name, `::<T>`, if any) and
a `span` (UTF-8 bytes).

| Source | Subject | Steps (kind, name, args) |
| --- | --- | --- |
| `x.iter().map(f).collect()` | `x` | `method iter ()`, `method map (f)`, `method collect ()` |
| `Iterator::map(x.iter(), f).collect()` | `x` | `method iter ()`, `path map (f)`, `method collect ()` |
| `collect(map(iter(x), f))` | `x` | `call iter ()`, `call map (f)`, `call collect ()` |
| `<I as Iterator>::map::<B, _>(it, f)` | `it` | `path map (f)`, type args `::<B, _>` |
| `fetch(p).await?.text()` | `p` | `call fetch ()`, `await`, `try ?`, `method text ()` |
| `((a.b()).c())` | `a` | `method b ()`, `method c ()` |
| `Vec::len(&x.clone())` | `x` | `method clone ()`, `path len ()` |
| `mem::replace(a, b)` | `a` | `call replace (b)` |

- **method**: `x.f(a)`. The receiver is the input.
- **path**: `T::f(x, a)` and `Trait::f(x, a)`, a call through a type or trait: the qualifier's last segment is
  `Self`, a `<T as Trait>` anchor, a primitive type (`u8::from`, `str::len`) or starts with an upper-case letter
  (`alloc::vec::Vec::push`, `Vec::<u8>::push`). The first argument is the input, so it reads like `x.f(a)`.
- **call**: `f(x, a)` with an unqualified callee, or a callee qualified by a module path (`mem::drop(x)`,
  `crate::util::f(x)`, `self::g(x)`). The first argument is the input. So `drop(x)` and `std::mem::drop(x)` are
  the same kind, whatever is imported.
- **try**: `x?`. Name `?`, no args.
- **await**: `x.await`. Name `await`, no args.

Parentheses, `&`, `&mut`, `&raw` and `*` on an input are transparent: `(x.a()).b()`, `Vec::len(&x.clone())` and
`(*m.lock().unwrap()).pow(2)` are one flow each, and the subject has them removed (`Vec::len(&v)` has subject
`v`). Chained and nested forms are flattened into one flow.

The turbofish of the method or function name is `type_args`; type arguments of the qualifier belong to the type
(`Vec::<u8>::len(&v)` has none). `nlint dev flow` shows it as ``types `::<u32>` ``.

## Finding flows

- `flows(tree)` returns every **maximal** flow of a file in pre-order of the root. Each step node belongs to
  exactly one flow: in `a.b().c()` there is one flow of two steps, never also one for `a.b()`.
- Flows inside arguments, closures included, and inside a subject's sub-expressions (`a.pow(2)` in
  `(-a.pow(2)).abs()`) are flows of their own.
- `flow_at(tree, node)` returns the maximal flow rooted at `node`, or `None` when `node` is the input of an
  enclosing step. `longest_flow_at(tree, node)` returns the flow ending at `node` even then (Effect's
  `LongestPipingFlowAt`).

## Matching

- `matches_prefix(subject, &[steps...])`: the subject predicate and the first steps match; more may follow.
- `matches_exactly(subject, &[steps...])`: the same, with no extra steps.
- `find_sequences(&[steps...])`: every run of consecutive matching steps, overlaps included, as `Sequence { start,
  len }`; `sequence_steps(seq)` gives the steps.
- Predicates: `named("map")` (any kind) and `of_kind(StepKind::Try)`, or any `Fn(&Step) -> bool`.

Match on `name`, not on `kind`, so that every spelling is caught. `nlint/flow-demo-map-unwrap`
(`src/engine/flow_rules.rs`, off by default) is the short example: `find_sequences(&[&named("map"),
&named("unwrap")])`.

## What never becomes a step

These end a flow; where they hold a value they are the subject.

- Free and path calls with **zero arguments** (`now()`, `Vec::new()`, `T::default()`): there is no subject.
  Method calls with zero arguments are steps (`x.iter()`), because the receiver is the subject.
- **Constructors by naming convention**: a call whose last callee segment starts with an upper-case letter
  (`Some(x)`, `Ok::<_, E>(x)`, `Wrapper(x)`, `Shape::Circle(x)`).
- Calls whose callee is not a path: **curried** calls `make()(x)`, closures called in place `(|v| v)(x)`, field
  calls `(self.f)(x)`.
- **Macro calls** (`vec![x]`, `format!(..)`). Their arguments are searched only for the macros nlint parses
  (the std list and the macros listed under `macros`), when flows are built over the merged tree.
- **Field access** (`x.field`), indexing (`x[0]`), `-x` and `!x` (which compute a new value), casts (`x as T`),
  binary and range expressions, struct and tuple literals, blocks, `if`, `match`, loops, `return`, `break`.
- **Closures** are arguments, never steps.

## Known gaps

Record new ones here.

- **Types.** The Rust model has none; native flow rules are syntax-only. Typed flow rules are plugin rules
  (`docs/plugins.md`, "Typed flows").
- **`path` or `call` is decided by naming convention.** A lower-case type alias used as a qualifier reads as a
  module.
- **The first argument is the input** of every path and free call, including `T::new(a, b)` and `max(a, b)`.
  Rules about method chains should match `kind == Method`, or stop at the first step of another kind.
- **Upper-case is a heuristic.** FFI functions named in CamelCase (`CloseHandle(h)`) are read as constructors; a
  lower-case tuple struct is a step.
- **`nlint dev flow` uses the std macro list.** Macros from `macros.exprArgs` are seen by rules only.
- **`-` and `!` end a flow.**
- **Flows are built per rule call.** Cache them per file when a second native flow rule exists.
- **Fixes:** `fixer.replaceSteps` in the plugin API; no native rewriter.
