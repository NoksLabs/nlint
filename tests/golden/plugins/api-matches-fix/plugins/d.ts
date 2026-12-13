import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "d",
  rules: {
    default: defineRule({
      meta: { fixable: "fix", messages: { found: "use `unwrap_or_default()`" } },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const m = ctx.matches(node, "$R.unwrap_or(Default::default())");
            if (!m) return;
            ctx.report({
              node,
              messageId: "found",
              fix: (f) => f.replace(node, `${ctx.text(m.captures.R)}.unwrap_or_default()`),
            });
          },
        };
      },
    }),
  },
});
