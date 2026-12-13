import { definePlugin, defineRule } from "nlint";

// Byte offsets come from a Buffer: the source is UTF-8.
const find = (source: string, needle: string): number[] => {
  const buf = Buffer.from(source, "utf8");
  const out: number[] = [];
  for (let i = buf.indexOf(needle); i >= 0; i = buf.indexOf(needle, i + 1)) out.push(i);
  return out;
};

export default definePlugin({
  name: "text",
  rules: {
    expect: defineRule({
      meta: { fixable: "fix", messages: { found: "`.expect(` call" } },
      create(ctx) {
        return {
          SourceFile() {
            for (const start of find(ctx.source, ".expect(")) {
              const span = { start: start + 1, end: start + 7 };
              ctx.report({
                span,
                messageId: "found",
                fix: (f) => f.replace(span, "unwrap_or"),
                fixMessage: "use `unwrap_or`",
              });
            }
          },
        };
      },
    }),
    // Needs types, which this config leaves off: its directive is not reported as unused.
    typed: defineRule({
      meta: { needs: { types: true } },
      create(ctx) {
        return {
          CallExpr(node) {
            const type = ctx.types.typeOf(node);
            if (type !== null) ctx.report({ node, message: `call of type ${type}` });
          },
        };
      },
    }),
  },
});
