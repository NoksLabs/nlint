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
arguments other than the input) and a `span` (UTF-8 bytes).

| Source | Subject | Steps (kind, name, args) |
| --- | --- | --- |
| `x.iter().map(f).collect()` | `x` | `method iter ()`, `method map (f)`, `method collect ()` |
| `Iterator::map(x.iter(), f).collect()` | `x` | `method iter ()`, `path map (f)`, `method collect ()` |
| `collect(map(iter(x), f))` | `x` | `call iter ()`, `call map (f)`, `call collect ()` |
| `<I as Iterator>::map::<B, _>(it, f)` | `it` | `path map (f)` |
| `fetch(p).await?.text()` | `p` | `call fetch ()`, `await`, `try ?`, `method text ()` |
| `((a.b()).c())` | `a` | `method b ()`, `method c ()` |

- **method**: `x.f(a)`. The receiver is the input.
- **path**: `T::f(x, a)` and `Trait::f(x, a)`, any callee path with a qualifier (including `<T as Trait>::f` and
  `Self::f`). The first argument is the input, so it reads like `x.f(a)`.
- **call**: `f(x, a)` with an unqualified callee. The first argument is the input.
- **try**: `x?`. Name `?`, no args.
- **await**: `x.await`. Name `await`, no args.

Parentheses are transparent: `(x.a()).b()` is one flow. Chained and nested forms are flattened into one flow.

## Finding flows

- `flows(tree)` returns every **maximal** flow of a file in pre-order of the root. Each step node belongs to
  exactly one flow: in `a.b().c()` there is one flow of two steps, never also one for `a.b()`.
- Flows inside arguments, closures included, and inside a subject's sub-expressions (`&x.clone()` in
  `Vec::len(&x.clone())`) are flows of their own.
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
- **Field access** (`x.field`), indexing (`x[0]`), prefix operators (`&x`, `*x`, `-x`, `!x`), casts (`x as T`),
  binary and range expressions, struct and tuple literals, blocks, `if`, `match`, loops, `return`, `break`.
- **Closures** are arguments, never steps.

## Known gaps

Record new ones here.

- **No types.** `map` is matched by name: `opt.map(f)` on an `Option`, an `Iterator` or a user type is the same
  step. A typed check (is this `Iterator::map`?) needs the type backend and is out of scope until plugins and
  types meet flows. A step records no input or output type.
- **Module paths look like type paths.** `crate::util::f(x, y)` is a `path` step with subject `x`, just like
  `Vec::push(v, y)`; `drop(x)` is a `call` step and `std::mem::drop(x)` a `path` step.
- **The first argument is always the input** of a path or free call. Data-last functions and functions whose
  first argument is not "the value" (`max(a, b)`, `std::mem::replace(dest, src)`) are still decomposed that way.
- **Upper-case is a heuristic.** A function named in upper case is missed; a lower-case tuple struct is a step.
- **Macro arguments** are searched only in the merged tree (`Overlay::merged`), which the engine's node rules
  and the plugin host use; `nlint dev flow` still shows the main tree only. Other macros' arguments are token
  trees and hold no flows.
- **Prefix operators break a flow.** In `Vec::len(&x.clone())` the subject is `&x.clone()` and `x.clone()` is a
  separate flow; `&`, `&mut` and `*` are not looked through.
- A step does not record turbofish type arguments separately; they are part of `callee` (and of the method
  step's span).
- Flows are built per rule call: a file with several flow rules builds them several times. The engine could
  build them once per file when any enabled rule has `needs.flows`.
- No rewriter: there are no helpers to replace or collapse steps for fixes yet.
