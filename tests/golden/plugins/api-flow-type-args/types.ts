import { definePlugin, defineRule, type Flow } from "nlint";

export default definePlugin({
  name: "types",
  rules: {
    turbofish: defineRule({
      meta: { needs: { flows: true } },
      create(ctx) {
        return {
          Flow(flow: Flow) {
            const steps = flow.steps.map((s) => `${s.name}${s.typeArgs ? ` ${s.typeArgs.kind} \`${ctx.text(s.typeArgs)}\`` : ""}`);
            ctx.report({ node: flow.node, message: steps.join(", ") });
          },
        };
      },
    }),
  },
});
