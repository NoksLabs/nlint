import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "tok",
  rules: {
    "async-fn": defineRule({
      create(ctx) {
        return {
          Fn(node) {
            const toks = ctx.tokens(node);
            if (toks.some((t) => t.kind === "AsyncKw")) {
              const name = ctx.children(node).find((c) => c.kind === "Name");
              ctx.report({ node: name ?? node, message: `async fn (${toks.length} tokens, first \`${toks[0].kind}\`)` });
            }
          },
        };
      },
    }),
    comments: defineRule({
      create(ctx) {
        return {
          Fn(node) {
            const found = ctx.comments(node).map((c) => `${c.kind} ${JSON.stringify(c.text)}`);
            const name = ctx.children(node).find((c) => c.kind === "Name");
            ctx.report({ node: name ?? node, message: `comments: [${found.join(", ")}]` });
          },
        };
      },
    }),
    "mut-ref": defineRule({
      create(ctx) {
        return {
          RefExpr(node) {
            const kinds = ctx.tokens(node).map((t) => t.kind);
            ctx.report({ node, message: `${kinds.includes("MutKw") ? "&mut" : "&"}: ${kinds.join(" ")}` });
          },
        };
      },
    }),
  },
});
