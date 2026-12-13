import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "t",
  rules: {
    default: defineRule({
      meta: { needs: { types: true } },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const m = ctx.matches(node, "$R.unwrap_or(Default::default())");
            if (!m) return;
            ctx.report({ node, message: `receiver ${ctx.types.typeOf(m.captures.R)}` });
          },
        };
      },
    }),
  },
});
