import { definePlugin, defineRule } from "nlint";
export default definePlugin({
  name: "hang",
  rules: {
    forever: defineRule({
      create() {
        for (;;) {}
      },
    }),
  },
});
