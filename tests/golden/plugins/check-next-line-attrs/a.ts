import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "a",
  rules: {
    // The whole item: reported at its first attribute.
    item: defineRule({
      create(ctx) {
        return {
          Fn(node) {
            ctx.report({ node, message: "item" });
          },
        };
      },
    }),
    // Inside the item: reported on the `fn` line.
    call: defineRule({
      create(ctx) {
        return {
          MethodCallExpr(node) {
            if (ctx.call(node)?.name === "expect") ctx.report({ node, message: "call" });
          },
        };
      },
    }),
    // Only the attribute: does not reach the `fn` line.
    attr: defineRule({
      create(ctx) {
        return {
          Attr(node) {
            if (ctx.text(node) === "#[cold]") ctx.report({ node, message: "attr" });
          },
        };
      },
    }),
  },
});
