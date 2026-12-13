import { definePlugin, defineRule } from "nlint";
export default definePlugin({
  name: "crash",
  rules: {
    exit: defineRule({
      create(ctx) {
        return {
          SourceFile() {
            if (ctx.source.includes("CRASH")) process.exit(3);
            ctx.report({ span: { start: 0, end: 2 }, message: "plugin ran" });
          },
        };
      },
    }),
  },
});
