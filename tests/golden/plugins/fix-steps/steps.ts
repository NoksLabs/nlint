import { definePlugin, defineRule, type Flow } from "nlint";

export default definePlugin({
  name: "steps",
  rules: {
    // `map(f)` directly followed by `unwrap_or(d)` becomes `map_or(d, f)`.
    "map-or": defineRule({
      meta: { fixable: "fix", needs: { flows: true } },
      create(ctx) {
        return {
          Flow(flow: Flow) {
            flow.steps.forEach((s, i) => {
              const next = flow.steps[i + 1];
              if (s.name !== "map" || next?.name !== "unwrap_or") return;
              if (s.kind === "call" || next.kind === "call") return;
              const [f] = s.args;
              const [d] = next.args;
              if (!f || !d) return;
              ctx.report({
                node: s.span,
                message: "`map` then `unwrap_or`",
                fix: (fixer) => fixer.replaceSteps(flow, i, 2, `.map_or(${ctx.text(d)}, ${ctx.text(f)})`),
              });
            });
          },
        };
      },
    }),
    // `clone` directly before `len` is removed.
    "no-clone": defineRule({
      meta: { fixable: "fix", needs: { flows: true } },
      create(ctx) {
        return {
          Flow(flow: Flow) {
            flow.steps.forEach((s, i) => {
              if (s.name !== "clone" || flow.steps[i + 1]?.name !== "len") return;
              ctx.report({ node: s.span, message: "`clone` before `len`", fix: (fixer) => fixer.replaceSteps(flow, i, 1, "") });
            });
          },
        };
      },
    }),
    // Out of range: throws a RangeError, reported as a plugin error.
    "bad-range": defineRule({
      meta: { fixable: "fix", needs: { flows: true } },
      create(ctx) {
        return {
          Flow(flow: Flow) {
            if (flow.steps[0]?.name !== "bad") return;
            ctx.report({ node: flow.node, message: "bad range", fix: (fixer) => fixer.replaceSteps(flow, 5, 1, "") });
          },
        };
      },
    }),
  },
});
