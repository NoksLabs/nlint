import { definePlugin, defineRule } from "nlint";
export default definePlugin({
  name: "throws",
  rules: {
    boom: defineRule({
      create() {
        return {
          MethodCallExpr() {
            throw new Error("boom on purpose");
          },
        };
      },
    }),
    "bad-id": defineRule({
      meta: { messages: { a: "a" } },
      create(ctx) {
        return { MacroCall: (node) => ctx.report({ node, messageId: "b" }) };
      },
    }),
    fine: defineRule({
      create(ctx) {
        return { MethodCallExpr: (node) => ctx.report({ node, message: "still runs" }) };
      },
    }),
  },
});
