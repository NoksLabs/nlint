import { definePlugin, defineRule } from "nlint";

// `o.unwrap().unwrap()`: the two fixes overlap, so the outer one is made in the second fix pass,
// where rust-analyzer must answer about the text of that pass (not the file on disk).

export default definePlugin({
  name: "typed",
  rules: {
    expect: defineRule({
      meta: { group: "restriction", fixable: "fix", needs: { types: true } },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const call = ctx.call(node);
            if (call?.name !== "unwrap" || !call.receiver) return;
            const type = ctx.types.typeOf(call.receiver);
            if (!type?.startsWith("Option<")) return;
            const recv = ctx.text(call.receiver);
            ctx.report({
              node,
              message: `unwrap() on ${type}`,
              fix: (fixer) => fixer.replace(node, `${recv}.expect("present")`),
            });
          },
        };
      },
    }),
  },
});
