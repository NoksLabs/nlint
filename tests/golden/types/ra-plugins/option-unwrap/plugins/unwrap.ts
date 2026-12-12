import { definePlugin, defineRule, type Context, type SyntaxNode } from "nlint";

const unwrapCall = (ctx: Context, node: SyntaxNode) => {
  const kids = ctx.children(node);
  const name = kids.find((k) => k.kind === "NameRef");
  return name && ctx.text(name) === "unwrap" ? { name, recv: kids[0] } : null;
};

export default definePlugin({
  name: "unwrap",
  rules: {
    // Type-aware: only `Option::unwrap`, not `Result::unwrap`.
    "option-unwrap": defineRule({
      meta: {
        group: "restriction",
        needs: { types: true },
        messages: { option: "`unwrap()` on `{{ type }}`; handle `None` or use `expect`" },
      },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const hit = unwrapCall(ctx, node);
            if (!hit || !hit.recv) return;
            const type = ctx.types.typeOf(hit.recv);
            if (type !== null && /^((core|std)::option::)?Option</.test(type)) {
              ctx.report({ node: hit.name, messageId: "option", data: { type } });
            }
          },
        };
      },
    }),
    // Syntax only: every `.unwrap()`.
    "any-unwrap": defineRule({
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const hit = unwrapCall(ctx, node);
            if (hit) ctx.report({ node: hit.name, message: "`unwrap()` call" });
          },
        };
      },
    }),
  },
});
