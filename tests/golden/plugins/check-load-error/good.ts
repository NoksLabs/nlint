import { definePlugin, defineRule } from "nlint";
export default definePlugin({
  rules: { ok: defineRule({ create: (ctx) => ({ SourceFile: (n) => ctx.report({ span: { start: 0, end: 2 }, message: "good still loads" }) }) }) },
});
