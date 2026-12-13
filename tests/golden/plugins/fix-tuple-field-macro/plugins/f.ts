import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "f",
  rules: {
    first: defineRule({
      meta: { fixable: "fix" },
      create(ctx) {
        return {
          // `x.0` where `x` is a plain path: the innermost field expression of a chain.
          FieldExpr(node) {
            const [base] = ctx.children(node);
            if (base?.kind !== "PathExpr" || !ctx.text(node).endsWith(".0")) return;
            ctx.report({
              node,
              message: `\`${ctx.text(node)}\` at ${node.start}..${node.end}`,
              fix: (f) => f.replace(node, `first(${ctx.text(base)})`),
            });
          },
        };
      },
    }),
  },
});
