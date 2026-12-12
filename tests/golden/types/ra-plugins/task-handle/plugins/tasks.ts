import { definePlugin, defineRule } from "nlint";

type Options = { types?: string[] };

export default definePlugin({
  name: "tasks",
  rules: {
    "no-dropped-task": defineRule<Options>({
      meta: {
        group: "correctness",
        needs: { types: true },
        messages: { dropped: "this `{{ type }}` is dropped, which cancels it; await, detach or store it" },
      },
      create(ctx) {
        const handles = ctx.options?.types ?? [];
        return {
          ExprStmt(stmt) {
            // `spawn(...);` as a statement of its own: the value is dropped.
            const expr = ctx.children(stmt)[0];
            if (!expr || ctx.call(expr)?.name !== "spawn") return;
            const def = ctx.types.definition(expr);
            if (def && handles.includes(def.path)) {
              ctx.report({ node: expr, messageId: "dropped", data: { type: def.path } });
            }
          },
        };
      },
    }),
  },
});
