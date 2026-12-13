import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "defs",
  rules: {
    // Reports where the type of every `is_some()` receiver is defined.
    receiver: defineRule({
      meta: { group: "restriction", needs: { types: true } },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const call = ctx.call(node);
            if (call?.name !== "is_some" || !call.receiver) return;
            const def = ctx.types.definition(call.receiver);
            const type = ctx.types.typeOf(call.receiver);
            ctx.report({ node: call.receiver, message: `${type}: ${def ? def.path : "no definition"}` });
          },
        };
      },
    }),
  },
});
