import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "handles",
  rules: {
    "dropped-task": defineRule({
      meta: {
        group: "correctness",
        needs: { types: true },
        messages: { dropped: "the task from `{{ name }}` is dropped ({{ path }} in {{ file }}); await, detach or store it" },
      },
      create(ctx) {
        return {
          ExprStmt(stmt) {
            const expr = ctx.children(stmt)[0];
            const call = expr && ctx.call(expr);
            if (!call || call.name !== "spawn") return;
            const def = ctx.types.definition(expr);
            if (def?.path !== "fake::spawn") return;
            ctx.report({ node: expr, messageId: "dropped", data: { name: call.name, path: def.path, file: def.file } });
          },
        };
      },
    }),
  },
});
