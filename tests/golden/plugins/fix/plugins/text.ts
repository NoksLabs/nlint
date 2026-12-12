import { definePlugin, defineRule } from "nlint";

// Works on the source text only, so it runs with any parser: byte offsets come from a Buffer.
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
    dangerous: defineRule({
      meta: { fixable: "dangerous" },
      create(ctx) {
        return {
          SourceFile() {
            for (const start of find(ctx.source, "let b")) {
              const span = { start, end: start + 5 };
              ctx.report({ span, message: "rename `b`", fix: [{ span, text: "let _b" }] });
            }
          },
        };
      },
    }),
  },
});
