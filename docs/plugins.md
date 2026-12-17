# Custom rules in TypeScript

nlint checks Rust code. Its own rules are written in Rust, and you can add your own in TypeScript. A plugin
is a TypeScript file whose default export is `definePlugin(...)`. The API has the same shape as oxlint's JS
plugins and ESLint rules (`definePlugin`, `defineRule`, `meta`, `create(ctx)` returning a visitor,
`ctx.report`). The difference is the tree: visitors are keyed by **Rust syntax kinds** such as
`MethodCallExpr` and `MacroCall`, not by JavaScript AST nodes.

Plugins run on Node 24.24.0 or later, and only when a config lists plugins. Node runs the `.ts` file
directly with type stripping, so use erasable syntax only: no `enum`, no `namespace`, no parameter
properties. There is no build step.

## Set up

```sh
nlint init
```

`nlint init` creates:

```text
nlint.json                    config, at the repo root
tooling/nlint/nlint.d.ts      types for `import ... from "nlint"`, rewritten by later `nlint init` runs
tooling/nlint/plugins/        your plugin files
```

Run `nlint init` again after upgrading nlint to refresh `nlint.d.ts`. It never overwrites `nlint.json`.

For editor types, make sure your `tsconfig.json` includes `tooling/nlint`:

```json
{ "compilerOptions": { "noEmit": true }, "include": ["tooling/nlint"] }
```

## A first rule

`tooling/nlint/plugins/local.ts`:

```ts
import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "local",
  rules: {
    "no-expect": defineRule({
      meta: {
        group: "restriction",
        messages: { found: "`expect` on `{{ recv }}`: return an error instead" },
      },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const name = ctx.children(node).find((c) => c.kind === "NameRef");
            if (!name || ctx.text(name) !== "expect") return;
            const recv = ctx.children(node)[0];
            ctx.report({ node, messageId: "found", data: { recv: ctx.text(recv) } });
          },
        };
      },
    }),
  },
});
```

Enable it in `nlint.json`. Plugin rules are **off** until enabled:

```jsonc
{
  "plugins": ["./tooling/nlint/plugins/local.ts"],
  "rules": {
    "local/no-expect": "error"
  }
}
```

```console
$ nlint check
src/main.rs:6:15: error[local/no-expect]: `expect` on `std::fs::read_to_string("cfg")`: return an error instead
1 problem (1 error, 0 warnings)
```

A rule's full name is `<plugin name>/<rule key>`. `name` defaults to the file name without its extension.
Use the full name in `nlint.json`, in `overrides`, and in suppression comments:

```rust
// nlint-disable-next-line local/no-expect -- startup only
let key = std::env::var("KEY").expect("KEY");
```

## Finding the node kinds

Kinds are rust-analyzer's syntax kinds, written in PascalCase: `METHOD_CALL_EXPR` is `MethodCallExpr`,
`MACRO_CALL` is `MacroCall`, `FN` is `Fn`. To see the tree of a file:

```sh
nlint dev parse --dump src/main.rs
```

```text
EXPR_STMT
  METHOD_CALL_EXPR          → MethodCallExpr
    PATH_EXPR               → the receiver, ctx.children(node)[0]
      ...
    DOT "."
    NAME_REF                → the method name
      IDENT "expect"
    ARG_LIST
```

Common kinds: `Fn`, `Impl`, `Struct`, `Enum`, `Use`, `CallExpr`, `MethodCallExpr`, `MacroCall`, `MatchExpr`,
`IfExpr`, `LetStmt`, `ExprStmt`, `ClosureExpr`, `TryExpr`, `AwaitExpr`, `PathExpr`.

`nlint.d.ts` lists every kind in the `NodeKind` type, so a misspelled visitor key or `ofKind` argument is an
error in the editor, not at run time.

### Spans of items

An item node (`Fn`, `Struct`, `Enum`, `Impl`, `Trait`, `Mod`, `Use`, `Const`, `Static`, `TypeAlias`, macro
definitions, fields and variants) owns the comments and doc comments above it, as in rust-analyzer. A node
has two starts:

- `node.start` is its first significant token: not whitespace, not a comment and not a leading doc comment.
  For an item that is its first attribute (`#[inline]`) or, without one, its first keyword (`pub`, `fn`).
  `ctx.report({ node })`, `ctx.text(node)` and the fixer use `start..end`, as do built-in and pattern rules.
- `node.fullStart` includes the leading comments and doc comments: `/// Docs` starts there.
  `ctx.tokens(node)` returns the tokens from `fullStart`.

For nodes that are not items the two are the same. So `fixer.remove(fnNode)` leaves the function's doc
comments behind; to remove them too, remove `{ start: node.fullStart, end: node.end }`. To read the comments,
use `ctx.comments(node)`.

### Macros

A macro's body is a token tree for the parser. nlint parses the bodies of known macros a second time and
hangs the result under the `MacroCall` as its last child. Known macros are:

- `assert!`, `assert_eq!`, `assert_ne!`, their `debug_` forms, `dbg!`, `print!`, `println!`, `eprint!`,
  `eprintln!`, `format!`, `format_args!`, `write!`, `writeln!`, `panic!`, `todo!`, `unimplemented!`,
  `unreachable!` (an argument list), `vec!` (an array), `matches!` and `thread_local!` (items), written bare
  or with a `std::`, `core::` or `alloc::` prefix;
- the macros listed under `macros` in `nlint.json`, by the shape of their body:

```jsonc
"macros": {
  "exprArgs": ["anyhow::anyhow", "anyhow::bail"],
  "logArgs": ["log::info", "log::warn", "tracing::debug", "tracing::info_span"],
  "json": ["serde_json::json"],
  "message": ["objc2::msg_send"],
  "items": ["my_crate::declare"],
  "stmts": ["scopeguard::defer"],
  "holes": ["html"]
}
```

| Key | Body | Example | Nodes |
| --- | --- | --- | --- |
| `exprArgs` | A list of expressions | `bail!("no {}", x.name())` | `ArgList`; `name = value` is a `FormatArgsArg` |
| `logArgs` | Expressions plus `label: expr`, `key = value`, `?x`, `%x`, `;` | `info!(target: "db", id = ?id, "took {}", t.elapsed())` | `ArgList`; `label: expr` is a `RecordExprField` (`NameRef`, value), `key = value`, `key:? = value` and `key:%` are a `FormatArgsArg` (key: a `Name`, `a.b.c` included, or a `Literal`); a `?` or `%` sigil is a token before its expression |
| `json` | One JSON-like value | `json!({ "id": id.unwrap(), "tags": [a, null] })` | `ArgList` holding the value; `{..}` is a `RecordExprFieldList` of `RecordExprField`s (key expression, value), `[..]` an `ArrayExpr`, `null` a `Literal` |
| `message` | A receiver, then selector parts | `msg_send![view, setFrame: rect, display: true]` | `ArgList`; `part: arg` is a `RecordExprField`, a selector without arguments a `NameRef`; commas between parts are optional |
| `items` | Items | `declare! { struct S; fn f() {} }` | `MacroItems` holding the items |
| `stmts` | The statements of a block | `defer! { let g = lock.lock(); drop(g) }` | `MacroStmts` holding the statements |
| `holes` | Any tokens with `{ expr }` groups | `html! { <p class={cls()}>{ name.to_string() }</p> }` | `TokenTree` holding the body's tokens, and a `BlockExpr` for each outermost `{ .. }` group that parses as a block |

A configured path matches the call written with any ending of it: `log::info` matches `info!(...)`,
`log::info!(...)` and `::log::info!(...)`, but not `other::info!(...)`. Paths are not resolved, so `info!`
matches whichever `info` macro is in scope, and one call can match paths under several keys (or the same path
can be listed under several keys). Then the shapes are tried in the order of the table above and the first
one that parses the whole body wins. The std list comes first and cannot be overridden.

Visitors, `ctx.ofKind`, flows, built-in rules and pattern rules all see those nodes. Their spans are real
source spans, so reports inside `assert!(x.unwrap() > 0)` land on `x.unwrap()`. Pattern rules are parsed with
the same shapes, so `json!({ $$$A, "id": $V, $$$B })` and `log::info!(target: $T, $$$A)` match. The limits:

- Any other macro's body stays a `TokenTree`: there is no expansion, and `macro_rules!` bodies are never
  parsed as code. A body that no tried shape parses gets no second parse, silently.
- A body that parses under a listed shape is trusted: nlint does not check that the macro reads it that way.
- `logArgs`: tracing's braced field groups (`info!({ a = 1 }, "msg")`) are not parsed, and log's `key:err`
  without `= value` reads as `label: expr` (it cannot be told from `target: SOME_CONST` without resolving
  names).
- `items` and `stmts` follow the Rust grammar: `thread_local!(static X: u8 = 1)` without the final `;` gets no
  second parse. With `(` or `[` delimiters, a final expression without `;` in `stmts` is an `ExprStmt`; with
  `{` it is a direct child, as in a block.
- `holes`: only `{ .. }` groups that parse as a block are seen; any other group is skipped silently, and the
  groups nested in it are tried. Other splices (such as parenthesised ones) are not seen.
- Not supported: `select!` arms as such, `sql!`, `bitflags!`, `cfg_if!` conditions, selector lists such as
  `sel!(a:b:)`, wildcard macro paths.
- In a `holes` macro call the second parse is itself a `TokenTree` covering the same tokens as the call's own,
  so the call has two `TokenTree` children.
- `null` in a `json` body is a `Literal` whose only token is an identifier.
- Inside a second parse, a nested macro call has its own `TokenTree` node as well as the main tree's, so a
  `TokenTree` visitor can see the same brackets twice, and `ctx.ofKind("TokenTree")` lists the second copy
  after the main tree's token trees that follow it in the source. Every other kind is in source order.
- Type questions about these nodes answer only for a variable, parameter, `const` or `static` (a single name
  or path, such as `x` in `assert!(x.unwrap() > 0)`) and for function and method calls whose callee or
  receiver has no `::` (such as `v.first()` in `assert!(v.first().unwrap() > &0)`); any other expression
  inside a macro body is `null` / `"unknown"`. See [Type-aware rules](#type-aware-rules).

## The rule API

```ts
defineRule({
  meta: { ... },
  create(ctx) {
    return {
      MethodCallExpr(node) { ... },       // on entering each node of that kind
      "Fn:exit"(node) { ... },            // on leaving it
      Flow(flow) { ... },                 // once per call chain (needs meta.needs.flows)
    };
  },
});
```

`create` runs once per file. It may return nothing to skip the file.

### `meta`

| Field | Meaning |
|---|---|
| `messages` | Message templates; `{{ key }}` is filled from `data` in the report. |
| `group` | A label such as `"correctness"`, `"suspicious"`, `"style"` or `"restriction"`. |
| `fixable` | `"fix"` to allow `fix` in reports; `"suggestion"` for suggestions only; `"dangerous"` for unsafe fixes. |
| `needs` | `{ types: true }` for rules that call `ctx.types`, `{ flows: true }` for `ctx.flow` and the `Flow` visitor (see below). |
| `docs`, `deprecated`, `replacedBy` | Documentation and deprecation. |

### `ctx`

| Member | Meaning |
|---|---|
| `ctx.id` | The full rule name, `local/no-expect`. |
| `ctx.path` | The file, relative to `nlint.json`, `/`-separated. |
| `ctx.options` | The options from `["warn", { ... }]` in `nlint.json`, with matching `overrides` applied. |
| `ctx.text(node)` | The source text of a node or span. |
| `ctx.parent(node)`, `ctx.children(node)` | Walk the tree. |
| `ctx.ancestors(node)` | Parent, grandparent, ... up to the `SourceFile`. |
| `ctx.closest(node, kind)` | `node` itself or its nearest ancestor of `kind`, or `null`. |
| `ctx.ofKind(kind)` | Every node of a kind in the file, in tree order: source order, except for `TokenTree` (see [Macros](#macros)). |
| `ctx.call(node)` | `{ receiver, callee, name, args }` of a `MethodCallExpr` or `CallExpr`, else `null` (below). |
| `ctx.matches(node, pattern)` | `{ captures, lists }` when `node` matches a pattern such as `$R.unwrap_or($D)`, else `null` (below). |
| `ctx.tokens(node)` | The node's tokens from `fullStart`, whitespace and comments included (below). |
| `ctx.comments(node)` | The comments right before the node (below). |
| `ctx.flow(node)` | The call chain that `node` is a step of, for rules with `meta.needs.flows` (below). |
| `ctx.report(report)` | Report a problem (below). |
| `ctx.source` | The whole file. Offsets are UTF-8 bytes, so use `ctx.text` rather than slicing it. |
| `ctx.types` | Type queries, for rules with `meta.needs.types`. |

Nodes are `{ id, kind, start, end, fullStart }`, with UTF-8 byte offsets. `start` skips an item's leading
comments; `fullStart` does not (see [Spans of items](#spans-of-items)).

### Calls

The tree has no field names, so `ctx.call` names the parts of a call:

| Call | `receiver` | `callee` | `name` | `args` |
|---|---|---|---|---|
| `items.push(x)` | `items` | the `NameRef` `push` | `"push"` | `[x]` |
| `exec::spawn(f)` | `null` | the `PathExpr` `exec::spawn` | `"spawn"` | `[f]` |
| `(make())(2, 3)` | `null` | the `ParenExpr` | `null` | `[2, 3]` |

`Some(x)` and other tuple constructors are `CallExpr`s too, so `ctx.call` returns `name: "Some"` for them.

### Patterns in rules

`ctx.matches(node, pattern)` matches `node` against a pattern, with the same language and matcher as the
[pattern rules](#before-writing-a-plugin-rule) of `nlint.json`. It returns `null` when the node does not match.
Otherwise it returns what the metavariables captured: `captures.X` for each `$X`, and `lists.X`, an array, for
each `$$$X`.

```ts
CallExpr(node) {
  const m = ctx.matches(node, "spawn($F, $$$REST)");
  if (m && m.lists.REST.length > 0) {
    ctx.report({ node: m.captures.F, message: `spawn of ${ctx.text(m.captures.F)} with extra arguments` });
  }
},
```

- The node itself must match: an `ExprStmt` that holds a matching call does not.
- Whitespace, comments and commas outside macro token trees are ignored, so rustfmt's multi-line form of a call
  matches too.
- Nodes inside parsed macro bodies match, as in the tree (see [Macros](#macros)). In a macro that nlint does not
  parse, the body is a `TokenTree`. A metavariable there captures a token (`{ kind, text, start, end }`) rather
  than a node. `ctx.text` takes both.
- A pattern that does not compile throws, and the rule reports a `plugin-error`.
- Each pattern is matched against the whole file once, the first time a rule uses it in that file. Later calls are
  lookups.

### Tokens and comments

`ctx.tokens(node)` returns `{ kind, text, start, end }` for every token of the node, in order. Kinds are
PascalCase token kinds (`TokenKind` in `nlint.d.ts`): `AsyncKw`, `MutKw`, `MoveKw`, `Amp`, `Plus`, `Ident`,
`Whitespace`, `Comment`, `OuterDocComment`. Use them for what the tree does not name:

```ts
Fn(node) {
  const isAsync = ctx.tokens(node).some((t) => t.kind === "AsyncKw");
},
RefExpr(node) {
  const isMut = ctx.tokens(node).some((t) => t.kind === "MutKw");      // `&mut x` vs `&x`
},
```

`ctx.comments(node)` returns the comment tokens (plain and doc) directly before the node's first significant
token, in order, with only whitespace between them. That covers the comments an item holds before its
`fn` or `#[...]` and comments that come before the node. A comment that ends the previous line of code, as in
`foo(); // note`, belongs to that line and is left out.

### Flows: call chains

A flow is a value passed through calls: a **subject** plus ordered **steps**. Builder chains are flows:

```rust
button().label("Open").on_press(open).key("open")
//  subject: button()     steps: label, on_press, key
```

nlint normalises the spellings, so `x.iter().map(f)`, `Iterator::map(x.iter(), f)` and `map(iter(x), f)` are
all subject `x` with steps `iter`, `map`. A step is

```ts
{ kind: "method" | "path" | "call" | "try" | "await", name, callee, node, args, typeArgs, span }
```

`name` is the method or function name (`?` and `await` for those operators), `callee` is the callee as
written (`Iterator::map`), `node` is the step's expression, `args` are the arguments other than the input,
`typeArgs` is the turbofish of the method or function name (the `GenericArgList` `::<Vec<u8>>` in
`it.collect::<Vec<u8>>()`, or `null`; in `Vec::<u8>::len(&v)` the type arguments belong to the type, so it is
`null`), and `span` runs from the method name to the end of the call (`on_press(open)`), which is a good place
to report. A flow is `{ subject, steps, node }`, where `node` is the outermost expression.

The kinds:

- `method` is `x.f(a)`; the receiver is the input.
- `path` is a call through a type or trait: `T::f(x, a)`, `Self::f(x)`, `<T as Trait>::f(x)`, `u8::from(x)`.
  Whether the qualifier names a type is decided by naming convention: its last segment is `Self`, a `<T>`
  anchor, a primitive type or starts with an upper-case letter.
- `call` is a free function: `f(x, a)`, and also `mem::drop(x)` or `crate::util::f(x)`, whose qualifier names
  a module. So `drop(x)` and `std::mem::drop(x)` are the same kind, whatever the file imports.
- `try` is `x?` and `await` is `x.await`.

For `path` and `call` the first argument is the input, for every function: `T::new(a, b)` and `max(a, b)` are
steps with input `a`, though `a` may not be "the value". A rule about method chains should check
`kind === "method"`, or stop at the first step of another kind.

`&`, `&mut`, `&raw` and `*` on an input are looked through, as parentheses are: `Vec::len(&x.clone())` is one
flow with subject `x` and steps `clone`, `len`, and `Vec::len(&v)` has subject `v`. `-x` and `!x` compute a new
value, so they end a flow.

Two ways to get flows, both needing `meta.needs.flows: true`:

- the `Flow` visitor key, called once per maximal flow, when the walk reaches the flow's outermost node;
- `ctx.flow(node)`, which returns the maximal flow that `node` is a step of (or the flow of the expression
  inside parentheses), or `null`. Any step works: `ctx.flow` of the `label(...)` call above gives the whole
  chain.

What is not a step: closures (they are arguments, and chains inside them are separate flows), calls of
upper-case names such as `Some(x)` and `Wrapper(x)` (read as constructors, which also catches FFI functions
named in CamelCase, such as `CloseHandle(h)`), and calls without arguments (`button()` is the subject). A plain call with arguments is a step whose input is its first argument, so `icon("x").on_press(f)`
has subject `"x"` and steps `icon`, `on_press`.

### Reporting

```ts
ctx.report({ node, messageId: "found", data: { recv: "x" } });
ctx.report({ node, message: "plain text, no template" });
ctx.report({ span: { start, end }, messageId: "found" });
```

## Options

Options are the second element of a rule's entry in `nlint.json`. Type them with `defineRule<Options>`:

```ts
type Options = { allowIn?: string[] };

defineRule<Options>({
  meta: { messages: { found: "..." } },
  create(ctx) {
    const allowIn = ctx.options?.allowIn ?? [];
    if (allowIn.some((dir) => ctx.path.startsWith(dir))) return;
    return { /* visitors */ };
  },
});
```

```jsonc
"rules": { "local/no-expect": ["error", { "allowIn": ["src/bin/"] }] }
```

Options under `overrides` apply to the files they match, after the top-level `rules`; the last matching
override wins. As in ESLint, an override that gives only a severity keeps the options set before it:

```jsonc
"rules": { "local/no-expect": ["warn", { "allowIn": [] }] },
"overrides": [
  { "files": ["src/bin/**"], "rules": { "local/no-expect": ["error", { "allowIn": ["src/bin/"] }] } },
  { "files": ["tests/**"], "rules": { "local/no-expect": "off" } }
]
```

## Fixes

Set `meta.fixable: "fix"` and pass `fix` in the report. `nlint fix` (or `nlint check --fix`) applies it.

```ts
"unwrap-or-default": defineRule({
  meta: { group: "style", fixable: "fix", messages: { found: "use `unwrap_or_default()`" } },
  create(ctx) {
    return {
      MethodCallExpr(node) {
        const m = ctx.matches(node, "$R.unwrap_or(Default::default())");
        if (!m) return;
        ctx.report({
          node,
          messageId: "found",
          fix: (fixer) => fixer.replace(node, `${ctx.text(m.captures.R)}.unwrap_or_default()`),
        });
      },
    };
  },
}),
```

The pattern also matches the multi-line form rustfmt writes for a long receiver, with a trailing comma after
`Default::default()`, and calls inside `assert!` or `vec!`.

The fixer has `replace`, `insertBefore`, `insertAfter`, `remove` and `replaceSteps`. A fix may return one edit
or a list.

`fixer.replaceSteps(flow, start, count, text)` replaces `count` consecutive steps of a flow, from index
`start`, with `text`: a method-chain suffix such as `".map_or(0, f)"`, or `""` to remove the steps. The input of
the first replaced step is kept as written, and put in parentheses when it becomes a receiver that needs them,
so `Option::map(-x, f).unwrap_or(0)` becomes `(-x).map_or(0, f)`, not `-x.map_or(0, f)`. Steps after the range
are left as they are. It throws a `RangeError` when the steps are out of range.

```ts
"map-or": defineRule({
  meta: { group: "style", fixable: "fix", needs: { flows: true } },
  create(ctx) {
    return {
      Flow(flow) {
        flow.steps.forEach((s, i) => {
          const next = flow.steps[i + 1];
          if (s.name !== "map" || next?.name !== "unwrap_or") return;
          // The replacement is a method call: skip free functions named `map`.
          if (s.kind === "call" || next.kind === "call") return;
          const [f] = s.args;
          const [d] = next.args;
          if (!f || !d) return;
          ctx.report({
            node: s.span,
            message: "use `map_or`",
            fix: (fixer) => fixer.replaceSteps(flow, i, 2, `.map_or(${ctx.text(d)}, ${ctx.text(f)})`),
          });
        });
      },
    };
  },
}),
```

That fix turns `opt.map(f).unwrap_or(0)`, `Option::map(opt, f).unwrap_or(0)` and
`Option::unwrap_or(Option::map(opt, f), 0)` into `opt.map_or(0, f)`. The text is written as a method call, so
the rule must know the steps are methods on the input: check the kind, as above, or the type (see
[Typed flows](#typed-flows)). Comments inside the replaced steps are dropped. To replace the subject and the
first `n` steps, no helper is needed: `fixer.replace(flow.steps[n - 1].node, text)`.
When two fixes overlap or touch, nlint applies the first and re-lints, so the other is retried in the next
pass (up to 10 passes). Use `suggest: [{ messageId, fix }]` for changes that should never be applied
automatically.

After each pass, nlint parses the result. If it has more syntax errors than the text before the pass, the
whole pass is dropped, fixing stops for that file, and nlint says so on stderr:

```console
nlint: src/lib.rs: 1 fix from `local/rename` was not applied: the result has 3 more syntax errors
```

Type-aware rules (below) run in every pass, on the text of that pass: nlint gives rust-analyzer the text being
fixed, not the file on disk. So their fixes land in one `nlint fix` run, even when one fix is only possible
after another.

## Type-aware rules

With `"types": "rust-analyzer"` in `nlint.json` (or `--types rust-analyzer`), rules can ask rust-analyzer
for types. Install it with `rustup component add rust-analyzer`.

```ts
"option-unwrap": defineRule({
  meta: { group: "suspicious", needs: { types: true }, messages: { found: "`unwrap()` on `{{ type }}`" } },
  create(ctx) {
    return {
      MethodCallExpr(node) {
        const name = ctx.children(node).find((c) => c.kind === "NameRef");
        if (!name || ctx.text(name) !== "unwrap") return;
        const type = ctx.types.typeOf(ctx.children(node)[0]);
        if (type?.startsWith("Option<")) ctx.report({ node, messageId: "found", data: { type } });
      },
    };
  },
}),
```

```console
src/main.rs:4:13: warning[local/option-unwrap]: `unwrap()` on `Option<u16>`
```

That rule flags `port.unwrap()` on an `Option<u16>`, and leaves `"7".parse::<u32>().unwrap()` (a `Result`)
alone.

- `ctx.types.typeOf(node)` returns the type as rust-analyzer prints it, or `null` when it is unknown. Ask
  about an expression: for a node that is not one (the name `len` in `v.iter().len()`, or its argument list),
  the answer is `null`, not the type of the enclosing call. Types are display strings, not canonical names:
  default type arguments are printed (`Vec<Option<u8>, Global>`, `HashMap<K, V, RandomState>`), names are
  not qualified, and two crates' `Task` types print the same. Match on a prefix
  (`type?.startsWith("Option<")`) or use `definition`.
- `ctx.types.definition(node)` returns where the expression's type is defined: `{ path, file, start, end }`,
  or `null`. `path` is the defining module plus the name, as rust-analyzer gives it
  (`alloc::vec::Vec`, `core::option::Option`, `my_crate::task::Task`), so it tells same-named types apart.
  It is the named type the expression's type is, after references and pointers (`Vec` for
  `&Vec<Task<()>>`). Tuples, arrays, slices, closures and `impl`/`dyn` types have no definition (`null`),
  even when they contain a named type: `(Task, u8)` and `|| Task` are not `Task`. `file` is relative to
  `nlint.json` when the type is in your project, and absolute otherwise (for the standard library and
  dependencies). Primitive types have no definition (`null`), and, as for `typeOf`, a node that is not an
  expression has none either.
- `ctx.types.implements(node, "::core::clone::Clone")` returns `"holds"`, `"notProven"`, `"invalid"` or
  `"unknown"`. It answers for references and lifetimes (`&str`, `&mut Vec<u8>`, `Iter<'_, u8>`) and for
  `HashMap` and `HashSet`. Lifetimes are not checked: `&'a str` and `&'static str` get the same answer.
  `"invalid"` means rust-analyzer could not resolve the question at that point: a type the file does not
  import (`Duration` without `use std::time::Duration`), a closure, an `impl Trait` type, or a trait path
  that does not exist (then every answer is `"invalid"`). `"unknown"` means no answer: no backend, or a
  timeout. Never read either as "does not implement". For an `impl Trait` type, match on the text instead:
  `ctx.types.typeOf(node)?.startsWith("impl Future")`.
- A rule must set `meta.needs.types: true` to use `ctx.types`; without it, the call throws.
- rust-analyzer starts only when an enabled rule needs types. If loading the workspace takes more than two
  seconds, nlint prints a line on stderr saying that it is waiting. When rust-analyzer cannot run (not
  installed, or the workspace fails to load) or stops during the run, type-aware rules are skipped from then on
  with one note per run and the exit code does not change. A rust-analyzer that stops answering counts as
  stopped: when a batch of type questions gets no answer for 30 seconds, those questions are answered as
  `null` / `"unknown"`, counted in the note, and type-aware rules are skipped for the remaining files.
  `--types-timeout <seconds>` changes that limit, and the limit for loading the workspace to four times it
  (the default is 120 seconds); raise it for a large workspace, where the first answer can take long. In the
  file where rust-analyzer stops, type-aware rules count as not run, so their suppression comments there are
  not reported as unused. When rust-analyzer starts loading the workspace again during the run (a manifest
  changed), nlint waits for it again, as at startup. If that reload fails (a broken `Cargo.toml`),
  rust-analyzer keeps answering from the workspace it loaded before, and nlint keeps using it. Pass
  `--require-types` to make a skipped rule or a question that timed out an error (exit 2), for CI. In the
  editor, `nlint lsp` runs type-aware rules too, with its own rust-analyzer: see
  [docs/editors.md](editors.md).
- Inside macro bodies (see [Macros](#macros)) rust-analyzer does not map a question about a range into the
  expansion, so nlint asks by position, and answers only two kinds of node:
  - a variable, parameter, `const` or `static` written as a single name or path: in
    `assert!(x.unwrap() > 0)`, `typeOf(x)` is `Option<u8>`, so `option-unwrap` above reports there. nlint asks
    about the name's declaration. For a `const` or `static`, the type is printed as its declaration writes it
    (`std::option::Option<u8>` if spelled that way), so match with `definition` or on the last path segment;
  - a function or method call that ends with its argument list and whose callee or receiver has no `::`:
    `v.first()` in `assert!(v.first().unwrap() > &0)` is `Option<&u8>`, `first(v)` and `Some(name.len())`
    inside `println!` are answered too. nlint asks about a parenthesis of the argument list and keeps the
    answer only when rust-analyzer confirms that the call in the expansion covers exactly the node's text
    and has one type.

  Everything else there is `null`: path-qualified callees (`Option::Some(1)`, `String::from("a")`), calls
  with a turbofish anywhere in the node (`name.parse::<u8>().ok()`), a call directly followed by `)`, `]` or
  `?` when no other position works, a call that a macro expands more than once with different types, and
  every expression that is not a call or a name (`x?`, `.await`, operators, fields, closures, literals).
- Type-aware rules may run twice per file: a first pass records every type question so that nlint can ask
  rust-analyzer all of them at once, then the real pass answers them. Keep `create` and visitors free of
  side effects.

### Typed flows

Flows are matched by name, so `map` on an `Option`, an iterator and a user type is the same step. A rule with
both needs can ask the type of a step's input to tell them apart, in every spelling:

```ts
meta: { needs: { flows: true, types: true } },
create(ctx) {
  return {
    Flow(flow) {
      flow.steps.forEach((s, i) => {
        if (s.name !== "map") return;
        const input = i === 0 ? flow.subject : flow.steps[i - 1].node;
        if (ctx.types.definition(input)?.path === "core::option::Option") { /* Option::map */ }
      });
    },
  };
},
```

- The input of step `i` is the subject for the first step and the previous step's `node` otherwise.
  `typeOf(s.node)` is the step's output type.
- A trait method is recognised by the definition of its output: `Iterator::map` gives
  `core::iter::adapters::map::Map`. `implements(input, "::core::iter::Iterator")` is `"unknown"` for
  `Iter<'_, u8>` today, so do not rely on it for iterators.
- Inside macro arguments an input answers when it is a name or a call without `::` (see above): in
  `assert!(opt.map(f).unwrap() > 0)` the input `opt` has a type, and in `vec![opt.or(None).map(f).unwrap()]`
  so does `opt.or(None)`; in `vec![Option::Some(1).map(f).unwrap()]` the input has none.
- Native rules have no type access: flows in Rust rules are syntax-only.

## Worked examples

Both patterns come from builder-style UI frameworks and async runtimes. The names are generic; adapt them to
your framework.

### A builder-chain rule: `on_press` needs `key`

Elements are built with chained calls, and an element that handles presses must carry a stable key:

```rust
vec![
    button().label("Save").on_press(save).key("save"),
    button().label("Open").on_press(open),            // no key
]
```

```ts
"press-needs-key": defineRule({
  meta: {
    group: "correctness",
    needs: { flows: true },
    messages: { missing: "an element with `on_press` needs a `key`" },
  },
  create(ctx) {
    return {
      Flow(flow) {
        const at = flow.steps.findIndex((s) => s.kind === "method" && s.name === "on_press");
        if (at < 0) return;
        // The element is the run of method steps around `on_press`.
        let first = at;
        let last = at;
        while (first > 0 && flow.steps[first - 1].kind === "method") first--;
        while (last + 1 < flow.steps.length && flow.steps[last + 1].kind === "method") last++;
        if (flow.steps.slice(first, last + 1).some((s) => s.name === "key")) return;
        ctx.report({ node: flow.steps[at].span, messageId: "missing" });
      },
    };
  },
}),
```

```console
src/lib.rs:10:32: error[ui/press-needs-key]: an element with `on_press` needs a `key`
```

The rule looks for `key` only among the method steps around `on_press`. A path or free call starts another
value: in `Wrap::new(button().on_press(f), style).key("k")`, `Wrap::new` is a step whose input is the button,
and the `key` that follows is the wrapper's, not the button's. The second chain is
inside `vec![...]`, which nlint parses (see [Macros](#macros)). A chain inside a closure
argument (`.on_press(|_| row().on_press(f))`) is a flow of its own and is checked on its own.

### A handle rule: a spawned task that is dropped

In many async frameworks, `spawn` returns a task handle, and dropping the handle cancels the task. A call to
`spawn` that is a statement on its own drops its result at once:

```rust
exec::spawn(async { save().await });              // dropped: the task is cancelled
let task = exec::spawn(async { load().await });   // kept
exec::spawn(async { log().await }).detach();      // detached
```

The rule must not confuse the framework's `Task` with another type of the same name, so it compares the
type's definition path, given in the options:

```ts
type Options = { types?: string[] };

"no-dropped-task": defineRule<Options>({
  meta: {
    group: "correctness",
    needs: { types: true },
    messages: { dropped: "this `{{ type }}` is dropped, which cancels it; await, detach or store it" },
  },
  create(ctx) {
    const handles = ctx.options?.types ?? [];
    return {
      ExprStmt(stmt) {
        // `spawn(...);` as a statement of its own: the value is dropped.
        const expr = ctx.children(stmt)[0];
        if (!expr || ctx.call(expr)?.name !== "spawn") return;
        const def = ctx.types.definition(expr);
        if (def && handles.includes(def.path)) {
          ctx.report({ node: expr, messageId: "dropped", data: { type: def.path } });
        }
      },
    };
  },
}),
```

```jsonc
"types": "rust-analyzer",
"rules": { "tasks/no-dropped-task": ["error", { "types": ["my_app::exec::task::Task"] }] }
```

```console
src/lib.rs:15:5: error[tasks/no-dropped-task]: this `my_app::exec::task::Task` is dropped, which cancels it; await, detach or store it
```

`.detach()` makes the statement a `MethodCallExpr` named `detach`, so it is not reported; `let task = ...` is
a `LetStmt`. Find the path to put in the options with `ctx.types.definition` in a scratch rule, or with
`nlint dev types <file> <start> <end> --locations`.

## Suppression comments

`// nlint-disable-next-line <rule>` applies to the next line of the file, as in ESLint, with one difference:
lines that hold only attributes or only comments are skipped, so it reaches the first line with code. Put it
anywhere in the attributes and comments above an item; both placements below suppress a report on the whole
item (which starts at its first attribute, see [Spans of items](#spans-of-items)) and a report inside it on the
`fn` line:

```rust
// nlint-disable-next-line local/item-rule, local/no-expect -- startup only
#[inline]
fn key() -> String { std::env::var("KEY").expect("KEY") }

#[inline]
// nlint-disable-next-line local/item-rule, local/no-expect -- startup only
fn key() -> String { std::env::var("KEY").expect("KEY") }
```

A report that starts on an attribute or comment line and reaches the next line with code counts for all of
those lines, so a report on the whole item is covered by a directive below its attribute. A report on the
attribute alone is not: put the directive above the attribute. A blank line is not skipped: a directive
followed by a blank line suppresses nothing, is reported as `unused-directive`, and `nlint fix` removes it.

A directive that names a rule which did not run on the file is never reported unused or removed, because
nothing is known about what it suppresses: a type-aware rule without types (or in the later passes of
`nlint fix`), plugin rules after a host failure, or a rule that threw.

## Parallel runs

On large code bases, `nlint check` starts several plugin hosts (Node processes) and lints files on all of them at
once: one more host for every 2 MiB of Rust source, up to one per CPU and at most 8. `NLINT_THREADS=N` chooses the
number instead, still at most 8; `NLINT_THREADS=1` uses a single host.

- Each host loads your plugins once and lints some of the files, in no fixed order. Do not collect data across
  files in module-level variables: a host sees only its own files. A module-level cache is fine.
- The report is in file order and does not depend on the number of hosts.
- `nlint fix`, `nlint lsp` and runs where a type-aware rule is enabled use a single host.

## Trust

Plugins run in Node with your full user permissions: they can read and write files, start processes and use
the network. There is no sandbox. Treat a plugin like any build dependency, and review plugins you did not
write.

## Plugin errors

- A plugin that fails to load (a syntax error, a missing file, a rule name that clashes) stops the run with
  exit 2.
- A rule that throws, or reports a span outside the file, is reported as a `plugin-error` diagnostic for that
  file; other rules still run.
- A plugin host that crashes (for example a plugin calls `process.exit`) or stops answering for 60 seconds is
  not a lint finding: nlint prints an `error:` line on stderr, skips plugin rules for the files after that one,
  and exits with 2. No suppression comment or `plugin-error` severity hides it.
- Files larger than 8 MiB are not linted by plugin rules; one note on stderr lists them. Built-in and pattern
  rules still lint them.
- The plugin host needs about 60 MB of memory per MB of the file being linted for ordinary code, and more for
  generated code with very short tokens; the 8 MiB limit bounds it. This is per host in [parallel runs](#parallel-runs).
- `console.log` output from plugins goes to stderr. Set `NLINT_PLUGIN_STDERR=0` to silence it.
- Set `NLINT_NODE` to choose the Node binary. By default, `node` is taken from `PATH`.

## Before writing a plugin rule

For a rule that is only "this shape of code is not allowed", a **pattern rule** in `nlint.json` is shorter and
needs no Node:

```jsonc
"patterns": [{
  "id": "local/no-unwrap-outside-main",
  "pattern": "$X.unwrap()",
  "not": { "inside": { "pattern": "fn main() { $$$ }", "stopBy": "end" } },
  "message": "`$X.unwrap()` outside main"
}]
```

The keys of a pattern rule:

| Key | Meaning |
| --- | --- |
| `id` | Required. The name used in `rules`, overrides and suppression comments. Not `nlint/...`. |
| `pattern` | Rust code with metavariables: `$X` matches one node and captures it, `$$$X` zero or more siblings, `$_` and `$$$` the same without capturing. Names are uppercase. Whitespace, comments and commas outside macro token trees are ignored. |
| `kind` | A node kind in rust-analyzer's upper-case form (`METHOD_CALL_EXPR`, `FN`, `MACRO_CALL`). A rule needs `pattern`, `kind` or both. |
| `inside` | A rule that an ancestor must match. |
| `has` | A rule that a descendant must match. |
| `not` | A rule the node must not match. |
| `stopBy` | In `inside` and `has`: how far to search. `"neighbor"` (the default) checks only the parent or the children, `"end"` goes all the way, and a rule object stops at the first node that matches it, after checking that node. |
| `files` | Globs relative to the config directory. By default, all files. |
| `severity` | `"off"`, `"warn"` (the default) or `"error"`. |
| `message` | The finding's text. `$NAME` and `$$$NAME` are replaced by the captured code; any other `$` stays as written. By default, `` matches `<pattern>` ``, or the `id` for a rule without a pattern. |

`inside`, `has` and `not` take `pattern`, `kind`, `inside`, `has` and `not`, so rules nest.

ast-grep's `field` key is not supported, and is not planned: nlint's tree has no field names. Narrow the relation
with `kind` and a `stopBy` rule instead. This rule finds `unwrap()` in the condition of an `if` or `else if`, and
not in its branches: the search upwards stops at a block whose parent is an `IF_EXPR`, which is a branch.

```jsonc
{
  "id": "local/no-unwrap-in-condition",
  "pattern": "$X.unwrap()",
  "inside": {
    "kind": "IF_EXPR",
    "stopBy": { "kind": "BLOCK_EXPR", "inside": { "kind": "IF_EXPR" } }
  }
}
```

A case this cannot express, such as "in the left operand of a `BIN_EXPR`" when both sides have the same kind, needs
a TypeScript rule with `ctx.children`.

Use a TypeScript rule when you need logic: options, counting, comparing nodes, types or fixes. A TypeScript rule
can still use a pattern with `ctx.matches` (see [Patterns in rules](#patterns-in-rules)).
