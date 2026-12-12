import { definePlugin, defineRule } from "nlint";
export default definePlugin({
  name: "crash",
  rules: {
    exit: defineRule({
      create(ctx) {
        return {
          SourceFile() {
            if (ctx.path.endsWith("a.rs")) {
              process.exit(3);
            }
          },
        };
      },
    }),
  },
});
