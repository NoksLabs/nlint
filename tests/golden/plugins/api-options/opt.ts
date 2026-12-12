import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "opt",
  rules: {
    show: defineRule<{ level: number }>({
      create(ctx) {
        return {
          SourceFile(node) {
            ctx.report({ node, message: `options ${JSON.stringify(ctx.options)}` });
          },
        };
      },
    }),
  },
});
