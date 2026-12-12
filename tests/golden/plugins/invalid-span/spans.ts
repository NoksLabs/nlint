import { definePlugin, defineRule } from "nlint";
export default definePlugin({
  rules: {
    "inside-char": defineRule({ create: (ctx) => ({ SourceFile: () => ctx.report({ span: { start: 1, end: 2 }, message: "x" }) }) }),
    "past-end": defineRule({ create: (ctx) => ({ SourceFile: () => ctx.report({ span: { start: 0, end: 999 }, message: "x" }) }) }),
    ok: defineRule({ create: (ctx) => ({ SourceFile: () => ctx.report({ span: { start: 0, end: 2 }, message: `text ${ctx.text({ start: 0, end: 2 })}` }) }) }),
  },
});
