import { definePlugin, defineRule } from "nlint";

// `nlint fix` runs type-aware rules only on its first pass. The directive for this rule must
// survive the later passes, where the rule does not run.
export default definePlugin({
  name: "local",
  rules: {
    typed: defineRule({
      meta: { needs: { types: true } },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const recv = ctx.children(node)[0];
            ctx.report({ node, message: `unwrap on ${ctx.types.typeOf(recv)}` });
          },
        };
      },
    }),
  },
});
