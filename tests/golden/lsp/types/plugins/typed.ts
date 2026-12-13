import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "typed",
  rules: {
    // Needs no types: every pass reports it.
    expect: defineRule({
      meta: { messages: { found: "`.expect(` call" } },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const call = ctx.call(node);
            if (call.name === "expect") ctx.report({ node: call.callee, messageId: "found" });
          },
        };
      },
    }),
    // Needs types: only the typed pass reports it, with a fix.
    call: defineRule({
      meta: { fixable: "fix", needs: { types: true } },
      create(ctx) {
        return {
          CallExpr(node) {
            const call = ctx.call(node);
            if (call.name !== "make") return;
            const type = ctx.types.typeOf(node);
            if (type === null) return;
            ctx.report({
              node,
              message: `\`make\` call of type ${type}`,
              fix: (f) => f.replace(call.callee, "make_checked"),
              fixMessage: "call `make_checked`",
            });
          },
        };
      },
    }),
  },
});
