import { definePlugin, defineRule, type Flow } from "nlint";

export default definePlugin({
  name: "typed",
  rules: {
    // `map` then `unwrap` only when the input of `map` is an `Option`, however it is spelled.
    "option-map-unwrap": defineRule({
      meta: { group: "style", needs: { flows: true, types: true } },
      create(ctx) {
        return {
          Flow(flow: Flow) {
            flow.steps.forEach((s, i) => {
              if (s.name !== "map" || flow.steps[i + 1]?.name !== "unwrap") return;
              const input = i === 0 ? flow.subject : flow.steps[i - 1].node;
              if (ctx.types.definition(input)?.path === "core::option::Option") {
                ctx.report({ node: s.span, message: `\`Option::map\` then \`unwrap\` (${s.kind})` });
              }
            });
          },
        };
      },
    }),
  },
});
