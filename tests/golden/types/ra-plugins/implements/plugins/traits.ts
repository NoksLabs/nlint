import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "traits",
  rules: {
    clone: defineRule({
      meta: { group: "pedantic", needs: { types: true } },
      create(ctx) {
        return {
          CallExpr(node) {
            // The argument of every `check(...)` call: its type and whether it is `Clone`.
            const call = ctx.call(node);
            const arg = call?.args[0];
            if (call?.name !== "check" || !arg) return;
            const type = ctx.types.typeOf(arg);
            const answer = ctx.types.implements(arg, "::core::clone::Clone");
            ctx.report({ node: arg, message: `${type}: ${answer}` });
          },
        };
      },
    }),
  },
});
