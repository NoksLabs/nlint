import { definePlugin, defineRule } from "nlint";
export default definePlugin({
  name: "t",
  rules: {
    "type-of-call": defineRule({
      meta: { needs: { types: true } },
      create(ctx) {
        return {
          CallExpr(node) {
            const type = ctx.types.typeOf(node);
            if (type !== null) ctx.report({ node, message: `call of type ${type}` });
          },
        };
      },
    }),
  },
});
