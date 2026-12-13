import { definePlugin, defineRule, type Flow } from "nlint";

export default definePlugin({
  name: "typed",
  rules: {
    "map-unwrap": defineRule({
      meta: { needs: { flows: true, types: true } },
      create(ctx) {
        return {
          Flow(flow: Flow) {
            flow.steps.forEach((s, i) => {
              if (s.name !== "map") return;
              const input = i === 0 ? flow.subject : flow.steps[i - 1].node;
              ctx.report({
                node: s.span,
                message: `input ${ctx.types.typeOf(input)}, output ${ctx.types.typeOf(s.node)}`,
              });
            });
          },
        };
      },
    }),
  },
});
