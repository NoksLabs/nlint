import { definePlugin, defineRule } from "nlint";

export default definePlugin({
  name: "m",
  rules: {
    unwrap: defineRule({
      create(ctx) {
        return {
          MethodCallExpr(node) {
            if (ctx.call(node)?.name !== "unwrap") return;
            const mac = ctx.closest(node, "MacroCall");
            const path = mac && ctx.children(mac).find((c) => c.kind === "Path");
            ctx.report({ node, message: `unwrap in ${path ? `\`${ctx.text(path)}!\`` : "plain code"}: \`${ctx.text(node)}\` ${node.start}..${node.end}` });
          },
        };
      },
    }),
    fields: defineRule({
      create(ctx) {
        return {
          "SourceFile:exit"() {
            for (const kind of ["RecordExprField", "FormatArgsArg", "Static", "LetStmt", "BlockExpr"] as const) {
              for (const n of ctx.ofKind(kind)) {
                if (!ctx.closest(n, "MacroCall")) continue;
                const kids = ctx.children(n).map((c) => `${c.kind}\`${ctx.text(c)}\``).join(" ");
                ctx.report({ node: n, message: `${kind}: ${kids}` });
              }
            }
          },
        };
      },
    }),
  },
});
