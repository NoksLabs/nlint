import { definePlugin, defineRule, type Flow } from "nlint";

export default definePlugin({
  name: "ui",
  rules: {
    // An element chain that calls `on_press` must also call `key`.
    "press-needs-key": defineRule({
      meta: { group: "correctness", needs: { flows: true } },
      create(ctx) {
        return {
          Flow(flow: Flow) {
            const press = flow.steps.find((s) => s.name === "on_press");
            if (!press || flow.steps.some((s) => s.name === "key")) return;
            ctx.report({ node: press.span, message: "`on_press` without `key` in this chain" });
          },
        };
      },
    }),
    // ctx.flow from an inner step gives the whole chain.
    "chain-of": defineRule({
      meta: { group: "style", needs: { flows: true } },
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const call = ctx.call(node);
            if (call?.name !== "label") return;
            const flow = ctx.flow(node);
            if (!flow) return;
            const steps = flow.steps.map((s) => `${s.kind}:${s.name}[${s.args.map((a) => ctx.text(a)).join(",")}]`);
            ctx.report({
              node,
              message: `subject \`${ctx.text(flow.subject)}\`, steps ${steps.join(" ")}, outermost \`${ctx.text(flow.node)}\``,
            });
            const paren = ctx.parent(node);
            if (paren?.kind === "ParenExpr") {
              ctx.report({ node: paren, message: `parenthesised step: ${ctx.flow(paren) === flow}` });
            }
          },
        };
      },
    }),
    "flow-without-meta": defineRule({
      create() {
        return { Flow() {} };
      },
    }),
    "flow-call-without-meta": defineRule({
      create(ctx) {
        return {
          SourceFile(node) {
            ctx.flow(node);
          },
        };
      },
    }),
  },
});
