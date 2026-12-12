import { definePlugin, defineRule } from "nlint";
export default definePlugin({
  rules: {
    types: defineRule({
      meta: { needs: { types: true } },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const recv = ctx.children(node)[0];
            const ty = ctx.types.typeOf(recv);
            // Asked only after a real answer, so the recording pass cannot see it.
            const invalid = ty?.includes("`a`") ? ctx.types.implements(recv, "::demo::Invalid") : "-";
            const clone = ctx.types.implements(recv, "::core::clone::Clone");
            ctx.report({ node: recv, message: `type ${ty}, Invalid: ${invalid}, Clone: ${clone}` });
          },
        };
      },
    }),
    undeclared: defineRule({
      create(ctx) {
        return { MethodCallExpr: (node) => void ctx.types.typeOf(node) };
      },
    }),
  },
});
