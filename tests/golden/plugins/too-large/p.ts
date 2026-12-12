import { definePlugin, defineRule } from "nlint";
export default definePlugin({
  name: "p",
  rules: {
    every: defineRule({
      create(ctx) {
        return { SourceFile(node) { ctx.report({ node, message: `seen ${ctx.path}` }); } };
      },
    }),
  },
});
