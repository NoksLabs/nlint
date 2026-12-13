import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "e",
  rules: {
    invalid: defineRule({
      create(ctx) {
        return {
          CallExpr(node) {
            ctx.matches(node, "foo(");
          },
        };
      },
    }),
    span: defineRule({
      create(ctx) {
        return {
          CallExpr(node) {
            ctx.matches({ start: node.start, end: node.end } as never, "$X");
          },
        };
      },
    }),
  },
});
