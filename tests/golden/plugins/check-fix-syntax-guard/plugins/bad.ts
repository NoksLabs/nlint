import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "bad",
  rules: {
    rename: defineRule({
      meta: { fixable: "fix" },
      create(ctx) {
        return {
          Name(node) {
            if (ctx.text(node) === "old") {
              ctx.report({ node, message: "rename `old`", fix: (f) => f.replace(node, "new") });
            }
          },
        };
      },
    }),
    "break-fn": defineRule({
      meta: { fixable: "fix" },
      create(ctx) {
        return {
          ParamList(node) {
            ctx.report({ node, message: "breaks the parameter list", fix: (f) => f.replace(node, "((") });
          },
        };
      },
    }),
  },
});
