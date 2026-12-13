import { definePlugin, defineRule } from "nlint";

// Reports a call only when its type is known. In the file where the backend stops answering,
// every type is unknown: the rule did not really run there, so its directive must stay.
export default definePlugin({
  name: "t",
  rules: {
    typed: defineRule({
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
