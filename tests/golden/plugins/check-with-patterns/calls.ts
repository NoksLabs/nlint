import { definePlugin, defineRule } from "nlint";
const report = defineRule({
  create: (ctx) => ({
    MethodCallExpr(node) {
      ctx.report({ node, message: `plugin: ${ctx.text(node)}` });
    },
  }),
});
export default definePlugin({ rules: { all: report } });
