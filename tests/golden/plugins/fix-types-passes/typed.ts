import { definePlugin, defineRule } from "nlint";

// The two fixes overlap, so the outer `unwrap` is fixed in the second pass. Type-aware rules run
// in every pass, on the text of that pass, so both land in one `nlint fix` run.
export default definePlugin({
  name: "local",
  rules: {
    expect: defineRule({
      meta: { fixable: "fix", needs: { types: true } },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const call = ctx.call(node);
            if (call?.name !== "unwrap" || !call.receiver) return;
            if (ctx.types.typeOf(call.receiver) === null) return;
            const recv = ctx.text(call.receiver);
            ctx.report({
              node,
              message: "unwrap",
              fix: (fixer) => fixer.replace(node, `${recv}.expect("present")`),
            });
          },
        };
      },
    }),
  },
});
