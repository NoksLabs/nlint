import { definePlugin, defineRule, type Flow } from "nlint";

export default definePlugin({
  name: "steps",
  rules: {
    dump: defineRule({
      meta: { needs: { flows: true } },
      create(ctx) {
        return {
          Flow(flow: Flow) {
            const steps = flow.steps.map((s) => `${s.kind}:${s.name}`).join(" ");
            ctx.report({ node: flow.node, message: `subject \`${ctx.text(flow.subject)}\`, steps ${steps}` });
          },
        };
      },
    }),
  },
});
