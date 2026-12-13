import { definePlugin, defineRule, type Captured } from "nlint";

const DEFAULT = "$R.unwrap_or(Default::default())";

export default definePlugin({
  name: "m",
  rules: {
    default: defineRule({
      create(ctx) {
        return {
          MethodCallExpr(node) {
            const m = ctx.matches(node, DEFAULT);
            if (m) ctx.report({ node, message: `plugin: \`${ctx.text(m.captures.R)}\`` });
          },
        };
      },
    }),
    list: defineRule({
      create(ctx) {
        return {
          CallExpr(node) {
            const m = ctx.matches(node, "foo($A, $$$REST)");
            if (!m) return;
            const rest = m.lists.REST.map((c) => `${c.kind}\`${ctx.text(c)}\``).join(" ");
            ctx.report({ node, message: `A=\`${ctx.text(m.captures.A)}\` REST=[${rest}]` });
          },
        };
      },
    }),
    tokens: defineRule({
      create(ctx) {
        const show = (c: Captured) => `${c.kind}\`${ctx.text(c)}\`${"text" in c ? " (token)" : ""}`;
        return {
          MacroExpr(node) {
            const m = ctx.matches(node, "my_macro!($A, $B)");
            if (m) ctx.report({ node, message: `A=${show(m.captures.A)} B=${show(m.captures.B)}` });
          },
        };
      },
    }),
    stmt: defineRule({
      create(ctx) {
        return {
          ExprStmt(node) {
            const inner = ctx.children(node)[0];
            if (!inner || !ctx.matches(inner, DEFAULT)) return;
            ctx.report({ node, message: `the statement itself: ${JSON.stringify(ctx.matches(node, DEFAULT))}` });
          },
        };
      },
    }),
  },
});
