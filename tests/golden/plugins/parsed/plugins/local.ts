import { definePlugin, defineRule, type SyntaxNode } from "nlint";

type Max = { max: number };

// Plugin output on stdout must not break the protocol.
console.log("local plugin loaded");

export default definePlugin({
  name: "local",
  rules: {
    "no-expect": defineRule({
      meta: {
        group: "restriction",
        fixable: "fix",
        messages: { found: "`expect({{ arg }})` on `{{ recv }}`" },
      },
      create(ctx) {
        return {
          MethodCallExpr(node: SyntaxNode) {
            const name = ctx.children(node).find((c) => c.kind === "NameRef");
            if (!name || ctx.text(name) !== "expect") return;
            const parent = ctx.parent(node);
            const text = ctx.text(node);
            const recv = text.slice(0, text.indexOf(".expect("));
            const arg = text.slice(text.indexOf("(") + 1, -1);
            ctx.report({
              node: name,
              messageId: "found",
              data: { arg, recv },
              fix: (fixer) => fixer.replace(node, `${recv}.unwrap_or_default()`),
              fixMessage: "use `unwrap_or_default()`",
              suggest: [
                { message: `parent is ${parent?.kind}`, fix: { node, text: `${recv}.unwrap()` } },
              ],
            });
          },
        };
      },
    }),
    "too-many-calls": defineRule<Max>({
      meta: { group: "style", docs: "Counts method calls per file." },
      create(ctx) {
        let entered = 0;
        return {
          MethodCallExpr() {
            entered++;
          },
          "SourceFile:exit"(file) {
            const calls = ctx.ofKind("MethodCallExpr");
            const max = ctx.options?.max ?? 10;
            if (calls.length > max) {
              ctx.report({
                span: { start: file.start, end: file.start },
                message: `${calls.length} method calls (entered ${entered}) in ${ctx.path}; max is ${max}`,
              });
            }
          },
        };
      },
    }),
    "clone-type": defineRule({
      meta: { group: "suspicious", needs: { types: true } },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const recv = ctx.children(node)[0];
            if (!recv) return;
            const ty = ctx.types.typeOf(recv);
            const clone = ctx.types.implements(recv, "::core::clone::Clone");
            ctx.report({ node: recv, message: `type ${ty}, Clone: ${clone}` });
          },
        };
      },
    }),
  },
});
