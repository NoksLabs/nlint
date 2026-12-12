import { definePlugin, defineRule } from "nlint";
export default definePlugin({
  rules: {
    show: defineRule({
      meta: { needs: { types: true } },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const t = ctx.types.typeOf(node);
            const i = ctx.types.implements(node, "::core::marker::Copy");
            ctx.report({ node, message: `typeOf=${JSON.stringify(t)} implements=${i}` });
          },
        };
      },
    }),
  },
});
