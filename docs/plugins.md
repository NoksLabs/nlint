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
`IfExpr`, `LetStmt`, `ClosureExpr`, `TryExpr`, `AwaitExpr`, `PathExpr`.

## The rule API

```ts
defineRule({
  meta: { ... },
  create(ctx) {
    return {
      MethodCallExpr(node) { ... },       // on entering each node of that kind
      "Fn:exit"(node) { ... },            // on leaving it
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
| `needs` | `{ types: true }` for rules that call `ctx.types` (see below). |
| `docs`, `deprecated`, `replacedBy` | Documentation and deprecation. |

### `ctx`

| Member | Meaning |
|---|---|
| `ctx.id` | The full rule name, `local/no-expect`. |
| `ctx.path` | The file, relative to `nlint.json`, `/`-separated. |
| `ctx.options` | The options from `["warn", { ... }]` in `nlint.json`. |
| `ctx.text(node)` | The source text of a node or span. |
| `ctx.parent(node)`, `ctx.children(node)` | Walk the tree. |
| `ctx.ofKind(kind)` | Every node of a kind in the file, in source order. |
| `ctx.report(report)` | Report a problem (below). |
| `ctx.source` | The whole file. Offsets are UTF-8 bytes, so use `ctx.text` rather than slicing it. |
| `ctx.types` | Type queries, for rules with `meta.needs.types`. |

Nodes are `{ id, kind, start, end }`, with `start` and `end` as UTF-8 byte offsets.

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

Options are read from the top-level `rules` only; options given under `overrides` do not reach `ctx.options`
yet.

## Fixes

Set `meta.fixable: "fix"` and pass `fix` in the report. `nlint fix` (or `nlint check --fix`) applies it.

```ts
"unwrap-or-default": defineRule({
  meta: { group: "style", fixable: "fix", messages: { found: "use `unwrap_or_default()`" } },
  create(ctx) {
    return {
      MethodCallExpr(node) {
        const text = ctx.text(node);
        if (!text.endsWith(".unwrap_or(Default::default())")) return;
        ctx.report({
          node,
          messageId: "found",
          fix: (fixer) =>
            fixer.replace(node, text.replace(/\.unwrap_or\(Default::default\(\)\)$/, ".unwrap_or_default()")),
        });
      },
    };
  },
}),
```

The fixer has `replace`, `insertBefore`, `insertAfter` and `remove`. A fix may return one edit or a list.
When two fixes overlap or touch, nlint applies the first and re-lints, so the other is retried in the next
pass (up to 10 passes). Use `suggest: [{ messageId, fix }]` for changes that should never be applied
automatically.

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
  the answer is `null`, not the type of the enclosing call.
- `ctx.types.implements(node, "::core::clone::Clone")` returns `"holds"`, `"notProven"` or `"unknown"`.
  Never read `"unknown"` as "does not implement". It is `"unknown"` whenever rust-analyzer cannot evaluate the
  question, for example for a type the file does not import (`Duration` without `use std::time::Duration`),
  a closure or an `impl Trait` type.
- A rule must set `meta.needs.types: true` to use `ctx.types`; without it, the call throws.
- rust-analyzer starts only when an enabled rule needs types. If loading the workspace takes more than two
  seconds, nlint prints a line on stderr saying that it is waiting. When rust-analyzer cannot run (not
  installed, or the workspace fails to load) or stops during the run, type-aware rules are skipped from then on
  with one note per run and the exit code does not change. Type questions that rust-analyzer does not answer
  in time are answered as `null` / `"unknown"` and counted in the same note. Pass `--require-types` to make
  either case an error (exit 2), for CI.
- Type-aware rules may run twice per file: a first pass records every type question so that nlint can ask
  rust-analyzer all of them at once, then the real pass answers them. Keep `create` and visitors free of
  side effects.

## Plugin errors

- A plugin that fails to load (a syntax error, a missing file, a rule name that clashes) stops the run with
  exit 2.
- A rule that throws, or reports a span outside the file, is reported as a `plugin-error` diagnostic for that
  file; other rules still run.
- A plugin host that crashes (for example a plugin calls `process.exit`) or stops answering for 60 seconds is
  not a lint finding: nlint prints an `error:` line on stderr, skips plugin rules for the rest of the run, and
  exits with 2. No suppression comment or `plugin-error` severity hides it.
- Files larger than 8 MiB are not linted by plugin rules; one note on stderr lists them. Built-in and pattern
  rules still lint them.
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

Use a TypeScript rule when you need logic: options, counting, comparing nodes, types or fixes.
