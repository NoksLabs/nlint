import { definePlugin, defineRule } from "nlint";
export default definePlugin({
  rules: {
    kinds: defineRule({
      create(ctx) {
        if (ctx.path.endsWith("a.rs")) {
          ctx.report({ span: { start: 0, end: 0 }, message: "no visitor here" });
          return;
        }
        return { MethodCallExpr: (node) => ctx.report({ node, message: `${node.kind} ${ctx.text(node)}` }) };
      },
    }),
  },
});
