import { definePlugin, defineRule } from "nlint";
const report = (name: string) =>
  defineRule({
    create: (ctx) => ({
      MethodCallExpr(node) {
        ctx.report({ node, message: `${name}: ${ctx.text(node)}` });
      },
    }),
  });
export default definePlugin({ rules: { named: report("named"), unnamed: report("unnamed") } });
