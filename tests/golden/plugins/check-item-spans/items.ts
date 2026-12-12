import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "items",
  rules: {
    fn: defineRule({
      create(ctx) {
        return {
          Fn(node) {
            const head = ctx.text(node).split("\n")[0];
            const full = ctx.text({ start: node.fullStart, end: node.end }).split("\n")[0];
            const first = ctx.tokens(node)[0];
            ctx.report({
              node,
              message: `starts with \`${head}\`; fullStart: \`${full}\`; first token ${first.kind}; ${ctx.comments(node).length} comments`,
            });
          },
        };
      },
    }),
  },
});
