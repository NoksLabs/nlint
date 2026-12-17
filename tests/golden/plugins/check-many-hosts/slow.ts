import { definePlugin, defineRule } from "nlint";

// Slow enough that, with NLINT_THREADS above 1, every host gets some of the files.
const sleep = (ms: number) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);

export default definePlugin({
  name: "slow",
  rules: {
    seen: defineRule({
      create(ctx) {
        return {
          SourceFile(node) {
            sleep(40);
            if (ctx.path.endsWith("f05.rs")) throw new Error("on purpose");
            ctx.report({ node, message: `seen ${ctx.path}` });
          },
        };
      },
    }),
  },
});
