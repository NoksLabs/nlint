// Types for nlint plugins. Written by `nlint init`; do not edit, it is rewritten on upgrade.
//
// A plugin is a TypeScript (or JavaScript) module whose default export is `definePlugin(...)`.
// It runs on Node 24.24.0 or later with type stripping, so use erasable syntax only (no `enum`,
// no `namespace`, no parameter properties).
//
//   import { definePlugin, defineRule } from "nlint";
//
//   export default definePlugin({
//     name: "local",
//     rules: {
//       "no-expect": defineRule({
//         meta: { group: "restriction", messages: { found: "`expect` on {{ recv }}" } },
//         create(ctx) {
//           return {
//             MethodCallExpr(node) {
//               if (ctx.text(node).includes(".expect(")) {
//                 ctx.report({ node, messageId: "found", data: { recv: ctx.text(node) } });
//               }
//             },
//           };
//         },
//       }),
//     },
//   });
//
// Rules are named `<plugin name>/<rule key>` in nlint.json and in directives. They are off until
// nlint.json enables them ("warn", "error" or ["warn", options]). Plugin console output goes to
// stderr; set NLINT_PLUGIN_STDERR=0 to silence it.

declare module "nlint" {
  /** A byte range in the UTF-8 source: `start..end`. */
  export interface Span {
    readonly start: number;
    readonly end: number;
  }

  /** A syntax node. Kinds are rust-analyzer kind names in PascalCase (`MethodCallExpr`). */
  export interface SyntaxNode extends Span {
    readonly id: number;
    readonly kind: string;
  }

  /** One edit: replace `span` (or the node's span) with `text`. */
  export type Edit = { span: Span; text: string } | { node: SyntaxNode; text: string };

  export interface Fixer {
    replace(target: Span, text: string): Edit;
    insertBefore(target: Span, text: string): Edit;
    insertAfter(target: Span, text: string): Edit;
    remove(target: Span): Edit;
  }

  export type FixInput = Edit | Edit[] | ((fixer: Fixer) => Edit | Edit[] | null | undefined);

  export type Message =
    | { messageId: string; data?: Record<string, unknown> }
    | { message: string };

  export type Report = ({ node: Span } | { span: Span }) &
    Message & {
      /** A safe fix applied by `nlint fix`. Needs `meta.fixable: "fix"` (or `"dangerous"`). */
      fix?: FixInput;
      /** Shown with the fix in output; defaults to the diagnostic message. */
      fixMessage?: string;
      /** Alternatives that are never applied automatically. */
      suggest?: Array<Message & { fix: FixInput }>;
    };

  /**
   * Answer of `ctx.types.implements`. `"unknown"` covers a missing backend and a predicate
   * that could not be evaluated: never read it as "does not implement".
   */
  export type Implements = "holds" | "notProven" | "unknown";

  export interface Types {
    /** The type of the expression at `target`, as rust-analyzer prints it, or null if unknown. */
    typeOf(target: Span): string | null;
    /** Whether the type at `target` implements the trait at `traitPath` (`::core::clone::Clone`). */
    implements(target: Span, traitPath: string): Implements;
  }

  export interface Context<Options = unknown> {
    /** The full rule name, `<plugin>/<rule>`. */
    readonly id: string;
    /** The file being linted, relative to the config directory, `/`-separated. */
    readonly path: string;
    /** The second element of `["warn", options]` in nlint.json, if any. */
    readonly options: Options | undefined;
    /** The whole source. Do not slice it with byte offsets; use `ctx.text`. */
    readonly source: string;
    /** The source text of a node or span (UTF-8 byte offsets). */
    text(target: Span): string;
    parent(node: SyntaxNode): SyntaxNode | null;
    children(node: SyntaxNode): SyntaxNode[];
    /** All nodes of a kind, in source order. */
    ofKind(kind: string): SyntaxNode[];
    report(report: Report): void;
    /**
     * Synchronous type queries, for rules with `meta.needs.types`. Such rules run only when
     * types are available (`"types": "rust-analyzer"` in nlint.json); otherwise they are
     * skipped with one note. A rule may run twice per file: first in a recording pass where
     * every query answers null / "unknown" and its reports are dropped, so that all queries
     * can be sent to rust-analyzer at once; keep `create` and visitors free of side effects.
     */
    readonly types: Types;
  }

  /** Keys are node kinds (`MethodCallExpr`) or `<Kind>:exit`. */
  export type Visitor = Record<string, (node: SyntaxNode) => void>;

  export interface RuleMeta {
    /** Group, such as "correctness", "suspicious", "style" or "restriction". */
    group?: string;
    fixable?: "fix" | "suggestion" | "dangerous";
    needs?: { types?: boolean; flows?: boolean };
    /** Message templates; `{{ key }}` is replaced from `data`. */
    messages?: Record<string, string>;
    docs?: string;
    deprecated?: boolean;
    replacedBy?: string;
  }

  export interface Rule<Options = unknown> {
    meta?: RuleMeta;
    /** Called once per file. */
    create(ctx: Context<Options>): Visitor | void;
  }

  export interface Plugin {
    /** Rule prefix. Defaults to the file name without extension. */
    name?: string;
    rules: Record<string, Rule<any>>;
  }

  export function defineRule<Options = unknown>(rule: Rule<Options>): Rule<Options>;
  export function definePlugin(plugin: Plugin): Plugin;
}
