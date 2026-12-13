import { definePlugin, defineRule } from "nlint";

// `nlint fix` runs type-aware rules in every pass, on the text of that pass. The directive for
// this rule must survive the pass that removes the unused one, and still suppress the report in
// the pass after it.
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
