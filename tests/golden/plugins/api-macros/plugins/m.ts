import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "m",
  rules: {
    unwrap: defineRule({
      create(ctx) {
        return {
          MethodCallExpr(node) {
            if (ctx.call(node)?.name !== "unwrap") return;
            const mac = ctx.closest(node, "MacroCall");
            const path = mac && ctx.children(mac).find((c) => c.kind === "Path");
            ctx.report({ node, message: `unwrap in ${path ? `\`${ctx.text(path)}!\`` : "plain code"}` });
          },
        };
      },
    }),
  },
});
