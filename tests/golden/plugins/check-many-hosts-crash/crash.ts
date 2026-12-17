import { definePlugin, defineRule } from "nlint";

const sleep = (ms: number) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);

// With NLINT_THREADS above 1, another host has linted later files, and crashed on one of them,
// before the host that is on f04.rs crashes. The report must be the one of a single host.
export default definePlugin({
  name: "crash",
  rules: {
    exit: defineRule({
      create(ctx) {
        return {
          SourceFile(node) {
            sleep(ctx.path.endsWith("f04.rs") ? 400 : 60);
            if (ctx.path.endsWith("f04.rs")) process.exit(3);
            if (ctx.path.endsWith("f07.rs")) process.exit(4);
            ctx.report({ node, message: `seen ${ctx.path}` });
          },
        };
      },
    }),
  },
});
