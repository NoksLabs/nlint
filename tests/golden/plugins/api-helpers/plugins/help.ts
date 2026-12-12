import { definePlugin, defineRule, type SyntaxNode, type NodeKind } from "nlint";

export default definePlugin({
  name: "help",
  rules: {
    calls: defineRule({
      create(ctx) {
        const show = (node: SyntaxNode) => {
          const c = ctx.call(node);
          if (!c) return;
          const recv = c.receiver ? `\`${ctx.text(c.receiver)}\`` : "null";
          const args = c.args.map((a) => ctx.text(a)).join(" | ");
          ctx.report({
            node,
            message: `receiver=${recv} callee=${c.callee.kind} name=${c.name} args=[${args}]`,
          });
        };
        return { MethodCallExpr: show, CallExpr: show };
      },
    }),
    where: defineRule({
      create(ctx) {
        return {
          MethodCallExpr(node) {
            if (ctx.call(node)?.name !== "unwrap") return;
            const fn = ctx.closest(node, "Fn");
            const name = fn && ctx.children(fn).find((c) => c.kind === "Name");
            const self = ctx.closest(node, "MethodCallExpr") === node;
            const kinds = ctx.ancestors(node).map((a) => a.kind);
            ctx.report({
              node,
              message: `in fn ${name ? ctx.text(name) : "?"}, closest includes self: ${self}, ancestors: ${kinds.join(" < ")}`,
            });
            if (ctx.call(ctx.parent(node)!) !== null) throw new Error("ArgList is not a call");
          },
        };
      },
    }),
    "bad-kind": defineRule({
      create(ctx) {
        return {
          SourceFile(node) {
            ctx.closest(node, "Nope" as NodeKind);
          },
        };
      },
    }),
  },
});
