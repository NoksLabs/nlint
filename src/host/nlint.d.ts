// Types for nlint plugins. Written by `nlint init`; do not edit, it is rewritten on upgrade.
//
// A plugin is a TypeScript (or JavaScript) module whose default export is `definePlugin(...)`.
// It runs on Node 24.24.0 or later with type stripping, so use erasable syntax only (no `enum`,
// no `namespace`, no parameter properties).
//
//   import { definePlugin, defineRule } from "nlint";
//
//   export default definePlugin({
//     name: "local",
//     rules: {
//       "no-expect": defineRule({
//         meta: { group: "restriction", messages: { found: "`expect` on {{ recv }}" } },
//         create(ctx) {
//           return {
//             MethodCallExpr(node) {
//               if (ctx.text(node).includes(".expect(")) {
//                 ctx.report({ node, messageId: "found", data: { recv: ctx.text(node) } });
//               }
//             },
//           };
//         },
//       }),
//     },
//   });
//
// Rules are named `<plugin name>/<rule key>` in nlint.json and in directives. They are off until
// nlint.json enables them ("warn", "error" or ["warn", options]). Plugin console output goes to
// stderr; set NLINT_PLUGIN_STDERR=0 to silence it.

declare module "nlint" {
  /** A byte range in the UTF-8 source: `start..end`. */
  export interface Span {
    readonly start: number;
    readonly end: number;
  }

  /**
   * A syntax node. Kinds are rust-analyzer kind names in PascalCase (`MethodCallExpr`).
   * The tree includes the parsed bodies of known macros (`assert!`, `println!`, `vec!`, and the
   * macros listed under `macros` in nlint.json) as the last child of their `MacroCall`.
   */
  export interface SyntaxNode extends Span {
    readonly id: number;
    readonly kind: NodeKind;
    /**
     * `start` is the node's first significant token: an item (`Fn`, `Struct`, ...) owns the
     * comments and doc comments above it, and starts at its first attribute or keyword.
     * `fullStart` includes those comments; it equals `start` for most other nodes.
     */
    readonly fullStart: number;
  }

  /** A token, trivia included. */
  export interface Token extends Span {
    readonly kind: TokenKind;
    readonly text: string;
  }

  /** What a pattern metavariable captured: a node, or a token inside an unparsed token tree. */
  export type Captured = SyntaxNode | Token;

  /** `ctx.matches(node, pattern)`: what the metavariables of a matching pattern captured. */
  export interface PatternMatch {
    /** By name, what each `$NAME` captured. */
    readonly captures: { readonly [name: string]: Captured };
    /** By name, what each `$$$NAME` captured, in order (commas outside token trees left out). */
    readonly lists: { readonly [name: string]: Captured[] };
  }

  /** One step of a flow. */
  export interface Step {
    /**
     * How the step is spelled: `x.f(a)` (method), `T::f(x, a)` through a type or trait (path),
     * `f(x, a)` or `mem::f(x, a)` (call), `x?` (try) or `x.await` (await). For path and call the
     * first argument is the input.
     */
    readonly kind: "method" | "path" | "call" | "try" | "await";
    /** The function name (last path segment), `?` or `await`. */
    readonly name: string;
    /** The callee as written: `map`, `Iterator::map`; `?` and `await` for the operators. */
    readonly callee: string;
    /** The step's expression node (`MethodCallExpr`, `CallExpr`, `TryExpr`, `AwaitExpr`). */
    readonly node: SyntaxNode;
    /** The arguments other than the input, in order. */
    readonly args: SyntaxNode[];
    /** The turbofish (`::<T>`) of the method or function name, a `GenericArgList`, or null. */
    readonly typeArgs: SyntaxNode | null;
    /** From the method name to the end of the call (`on_press(f)` in `x.on_press(f)`). */
    readonly span: Span;
  }

  /**
   * A value passed through calls: a subject plus ordered steps. `button().on_press(f).key(k)`
   * has subject `button()` and steps `on_press`, `key`; `Iterator::map(x.iter(), f)` has
   * subject `x` and steps `iter`, `map`. Closures in arguments are separate flows.
   */
  export interface Flow {
    /** The outermost expression: the last step's node. */
    readonly node: SyntaxNode;
    /** The expression the steps start from, with parentheses, `&`, `&mut` and `*` removed. */
    readonly subject: SyntaxNode;
    /** Steps in the order they apply to the subject. */
    readonly steps: Step[];
  }

  /** `ctx.call(node)`: the parts of a `MethodCallExpr` or `CallExpr`. */
  export interface Call {
    /** `x` in `x.f(a)`; null for a plain call `f(a)`. */
    readonly receiver: SyntaxNode | null;
    /** The method's `NameRef`, or the callee expression of a plain call. */
    readonly callee: SyntaxNode;
    /** The method name, or the last segment of a path callee; null for other callees. */
    readonly name: string | null;
    readonly args: SyntaxNode[];
  }

  /** `ctx.types.definition(node)`: where the type of an expression is defined. */
  export interface TypeDefinition extends Span {
    /** Module path and name of the type, as rust-analyzer gives it (`alloc::vec::Vec`). */
    readonly path: string;
    /** Relative to the config directory when inside it (`/`-separated), else absolute. */
    readonly file: string;
  }

  /** One edit: replace `span` (or the node's span) with `text`. */
  export type Edit = { span: Span; text: string } | { node: SyntaxNode; text: string };

  export interface Fixer {
    replace(target: Span, text: string): Edit;
    insertBefore(target: Span, text: string): Edit;
    insertAfter(target: Span, text: string): Edit;
    remove(target: Span): Edit;
    /**
     * Replaces `count` consecutive steps of `flow`, from index `start`, with `text`: a method-chain
     * suffix such as ".map_or(0, f)", or "" to remove the steps. The input of the first replaced
     * step is kept as written, in parentheses where a receiver needs them. Throws RangeError when
     * the steps are out of range.
     */
    replaceSteps(flow: Flow, start: number, count: number, text: string): Edit;
  }

  export type FixInput = Edit | Edit[] | ((fixer: Fixer) => Edit | Edit[] | null | undefined);

  export type Message =
    | { messageId: string; data?: Record<string, unknown> }
    | { message: string };

  export type Report = ({ node: Span } | { span: Span }) &
    Message & {
      /** A safe fix applied by `nlint fix`. Needs `meta.fixable: "fix"` (or `"dangerous"`). */
      fix?: FixInput;
      /** Shown with the fix in output; defaults to the diagnostic message. */
      fixMessage?: string;
      /** Alternatives that are never applied automatically. */
      suggest?: Array<Message & { fix: FixInput }>;
    };

  /**
   * Answer of `ctx.types.implements`. `"invalid"`: rust-analyzer could not resolve the question
   * (a type it cannot name at this point, such as a closure or a type the file does not import,
   * or a wrong trait path). `"unknown"`: no answer (no backend, or a timeout). Neither means
   * "does not implement".
   */
  export type Implements = "holds" | "notProven" | "invalid" | "unknown";

  export interface Types {
    /**
     * The type of the expression at `target`, as rust-analyzer prints it, or null if unknown.
     * Default type arguments are printed too: `Vec<u8, Global>`.
     */
    typeOf(target: Span): string | null;
    /**
     * Where the type of the expression at `target` is defined, with its path, or null. It is
     * the named type the expression's type is, after references and pointers (`Vec` for
     * `&Vec<Task<()>>`); tuples, arrays, slices, closures and `impl`/`dyn` types have none, even
     * when they contain a named type. Compare `path` to tell types with the same name apart.
     */
    definition(target: Span): TypeDefinition | null;
    /** Whether the type at `target` implements the trait at `traitPath` (`::core::clone::Clone`). */
    implements(target: Span, traitPath: string): Implements;
  }

  export interface Context<Options = unknown> {
    /** The full rule name, `<plugin>/<rule>`. */
    readonly id: string;
    /** The file being linted, relative to the config directory, `/`-separated. */
    readonly path: string;
    /**
     * The second element of `["warn", options]` in nlint.json, if any. `overrides` that match
     * the file take precedence over the top-level `rules`.
     */
    readonly options: Options | undefined;
    /** The whole source. Do not slice it with byte offsets; use `ctx.text`. */
    readonly source: string;
    /** The source text of a node or span (UTF-8 byte offsets). */
    text(target: Span): string;
    parent(node: SyntaxNode): SyntaxNode | null;
    children(node: SyntaxNode): SyntaxNode[];
    /** Parent, grandparent, ... up to the root. */
    ancestors(node: SyntaxNode): SyntaxNode[];
    /** `node` itself or its nearest ancestor of `kind`, or null. */
    closest(node: SyntaxNode, kind: NodeKind): SyntaxNode | null;
    /**
     * All nodes of a kind, in tree order: source order, except that a `TokenTree` inside macro
     * arguments can be listed twice, the second time after nodes that follow it in the source.
     */
    ofKind(kind: NodeKind): SyntaxNode[];
    /** The node's tokens in order, whitespace and comments included. */
    tokens(node: SyntaxNode): Token[];
    /**
     * The comments (plain and doc) directly before the node's first significant token, in
     * order, with only whitespace between them. Covers comments the tree puts inside an item
     * and comments before the node; a comment that ends the previous code line is left out.
     */
    comments(node: SyntaxNode): Token[];
    /** Receiver, name and arguments of a `MethodCallExpr` or `CallExpr`; null for others. */
    call(node: SyntaxNode): Call | null;
    /**
     * Whether `node` itself matches `pattern`, with what its metavariables captured, or null.
     * The pattern language and matching are those of `patterns` in nlint.json
     * (`$R.unwrap_or(Default::default())`, `foo($A, $$$REST)`); nodes inside parsed macro
     * bodies match too. Throws on a pattern that does not compile.
     */
    matches(node: SyntaxNode, pattern: string): PatternMatch | null;
    /**
     * The maximal flow that has `node` (or the expression inside its parentheses) as a step,
     * or null. Needs `meta.needs.flows`.
     */
    flow(node: SyntaxNode): Flow | null;
    report(report: Report): void;
    /**
     * Synchronous type queries, for rules with `meta.needs.types`. Such rules run only when
     * types are available (`"types": "rust-analyzer"` in nlint.json); otherwise they are
     * skipped with one note. A rule may run twice per file: first in a recording pass where
     * every query answers null / "unknown" and its reports are dropped, so that all queries
     * can be sent to rust-analyzer at once; keep `create` and visitors free of side effects.
     */
    readonly types: Types;
  }

  /**
   * Keys are node kinds (`MethodCallExpr`), `<Kind>:exit`, or `Flow`, which is called once per
   * maximal flow (needs `meta.needs.flows`), when the walk reaches the flow's outermost node.
   */
  export type Visitor = { [K in NodeKind]?: (node: SyntaxNode) => void } & {
    [K in `${NodeKind}:exit`]?: (node: SyntaxNode) => void;
  } & { Flow?: (flow: Flow) => void };

  export interface RuleMeta {
    /** Group, such as "correctness", "suspicious", "style" or "restriction". */
    group?: string;
    fixable?: "fix" | "suggestion" | "dangerous";
    /** `types`: `ctx.types` (rule skipped without types). `flows`: `ctx.flow` and `Flow`. */
    needs?: { types?: boolean; flows?: boolean };
    /** Message templates; `{{ key }}` is replaced from `data`. */
    messages?: Record<string, string>;
    docs?: string;
    deprecated?: boolean;
    replacedBy?: string;
  }

  export interface Rule<Options = unknown> {
    meta?: RuleMeta;
    /** Called once per file. */
    create(ctx: Context<Options>): Visitor | void;
  }

  export interface Plugin {
    /** Rule prefix. Defaults to the file name without extension. */
    name?: string;
    rules: Record<string, Rule<any>>;
  }

  export function defineRule<Options = unknown>(rule: Rule<Options>): Rule<Options>;
  export function definePlugin(plugin: Plugin): Plugin;

  // BEGIN GENERATED KINDS
  // Generated from the kind table by `nlint dev dts --write`; do not edit.
  /** Node kinds: `SyntaxNode.kind`, visitor keys, `ofKind` and `closest`. */
  export type NodeKind =
    | "Abi"
    | "ArgList"
    | "ArrayExpr"
    | "ArrayType"
    | "AsmClobberAbi"
    | "AsmConst"
    | "AsmDirSpec"
    | "AsmExpr"
    | "AsmLabel"
    | "AsmOperandExpr"
    | "AsmOperandNamed"
    | "AsmOption"
    | "AsmOptions"
    | "AsmRegOperand"
    | "AsmRegSpec"
    | "AsmSym"
    | "AssocItemList"
    | "AssocTypeArg"
    | "Attr"
    | "AwaitExpr"
    | "BecomeExpr"
    | "BinExpr"
    | "BlockExpr"
    | "BoxPat"
    | "BreakExpr"
    | "CallExpr"
    | "CastExpr"
    | "CfgAtom"
    | "CfgAttrMeta"
    | "CfgComposite"
    | "CfgMeta"
    | "CfgPredExpr"
    | "CfgPredPat"
    | "ClosureExpr"
    | "Const"
    | "ConstArg"
    | "ConstBlockPat"
    | "ConstParam"
    | "ContinueExpr"
    | "DerefPat"
    | "DocComment"
    | "DynTraitType"
    | "Enum"
    | "ExprStmt"
    | "ExternBlock"
    | "ExternCrate"
    | "ExternItemList"
    | "FieldExpr"
    | "Fn"
    | "FnPtrType"
    | "FormatArgsArg"
    | "FormatArgsExpr"
    | "ForBinder"
    | "ForExpr"
    | "ForType"
    | "GenericArgList"
    | "GenericParamList"
    | "IdentPat"
    | "IfExpr"
    | "Impl"
    | "ImplRestriction"
    | "ImplTraitType"
    | "IncludeBytesExpr"
    | "IndexExpr"
    | "InferType"
    | "ItemList"
    | "KeyValueMeta"
    | "Label"
    | "LetElse"
    | "LetExpr"
    | "LetStmt"
    | "Lifetime"
    | "LifetimeArg"
    | "LifetimeParam"
    | "Literal"
    | "LiteralPat"
    | "LoopExpr"
    | "MacroCall"
    | "MacroDef"
    | "MacroExpr"
    | "MacroItems"
    | "MacroPat"
    | "MacroRules"
    | "MacroStmts"
    | "MacroType"
    | "MatchArm"
    | "MatchArmList"
    | "MatchExpr"
    | "MatchGuard"
    | "MethodCallExpr"
    | "Module"
    | "MutRestriction"
    | "Name"
    | "NameRef"
    | "NeverType"
    | "NotNull"
    | "OffsetOfExpr"
    | "OrPat"
    | "Param"
    | "ParamList"
    | "ParenthesizedArgList"
    | "ParenExpr"
    | "ParenPat"
    | "ParenType"
    | "Path"
    | "PathExpr"
    | "PathMeta"
    | "PathPat"
    | "PathSegment"
    | "PathType"
    | "PatternType"
    | "PrefixExpr"
    | "PtrType"
    | "RangeExpr"
    | "RangePat"
    | "RecordExpr"
    | "RecordExprField"
    | "RecordExprFieldList"
    | "RecordField"
    | "RecordFieldList"
    | "RecordPat"
    | "RecordPatField"
    | "RecordPatFieldList"
    | "RefExpr"
    | "RefPat"
    | "RefType"
    | "Rename"
    | "RestPat"
    | "ReturnExpr"
    | "ReturnTypeSyntax"
    | "RetType"
    | "SelfParam"
    | "SlicePat"
    | "SliceType"
    | "SourceFile"
    | "Static"
    | "StmtList"
    | "Struct"
    | "TokenTree"
    | "TokenTreeMeta"
    | "Trait"
    | "TryBlockModifier"
    | "TryExpr"
    | "TupleExpr"
    | "TupleField"
    | "TupleFieldList"
    | "TuplePat"
    | "TupleStructPat"
    | "TupleType"
    | "TypeAlias"
    | "TypeAnchor"
    | "TypeArg"
    | "TypeBound"
    | "TypeBoundList"
    | "TypeParam"
    | "UnderscoreExpr"
    | "Union"
    | "UnsafeMeta"
    | "Use"
    | "UseBoundGenericArgs"
    | "UseTree"
    | "UseTreeList"
    | "Variant"
    | "VariantList"
    | "Visibility"
    | "VisibilityInner"
    | "WhereClause"
    | "WherePred"
    | "WhileExpr"
    | "WildcardPat"
    | "YeetExpr"
    | "YieldExpr";
  /** Token kinds: `Token.kind`. */
  export type TokenKind =
    | "Dollar"
    | "Semicolon"
    | "Comma"
    | "LParen"
    | "RParen"
    | "LCurly"
    | "RCurly"
    | "LBrack"
    | "RBrack"
    | "LAngle"
    | "RAngle"
    | "At"
    | "Pound"
    | "Tilde"
    | "Question"
    | "Amp"
    | "Pipe"
    | "Plus"
    | "Star"
    | "Slash"
    | "Caret"
    | "Percent"
    | "Underscore"
    | "Dot"
    | "Dot2"
    | "Dot3"
    | "Dot2eq"
    | "Colon"
    | "Colon2"
    | "Eq"
    | "Eq2"
    | "FatArrow"
    | "Bang"
    | "Neq"
    | "Minus"
    | "ThinArrow"
    | "Lteq"
    | "Gteq"
    | "Pluseq"
    | "Minuseq"
    | "Pipeeq"
    | "Ampeq"
    | "Careteq"
    | "Slasheq"
    | "Stareq"
    | "Percenteq"
    | "Amp2"
    | "Pipe2"
    | "Shl"
    | "Shr"
    | "Shleq"
    | "Shreq"
    | "SelfTypeKw"
    | "AbstractKw"
    | "AsKw"
    | "BecomeKw"
    | "BoxKw"
    | "BreakKw"
    | "ConstKw"
    | "ContinueKw"
    | "CrateKw"
    | "DoKw"
    | "ElseKw"
    | "EnumKw"
    | "ExternKw"
    | "FalseKw"
    | "FinalKw"
    | "FnKw"
    | "ForKw"
    | "IfKw"
    | "ImplKw"
    | "InKw"
    | "LetKw"
    | "LoopKw"
    | "MacroKw"
    | "MatchKw"
    | "ModKw"
    | "MoveKw"
    | "MutKw"
    | "OverrideKw"
    | "PrivKw"
    | "PubKw"
    | "RefKw"
    | "ReturnKw"
    | "SelfKw"
    | "StaticKw"
    | "StructKw"
    | "SuperKw"
    | "TraitKw"
    | "TrueKw"
    | "TypeKw"
    | "TypeofKw"
    | "UnsafeKw"
    | "UnsizedKw"
    | "UseKw"
    | "VirtualKw"
    | "WhereKw"
    | "WhileKw"
    | "YieldKw"
    | "AsmKw"
    | "AsyncKw"
    | "AttSyntaxKw"
    | "AutoKw"
    | "AwaitKw"
    | "BikeshedKw"
    | "BuiltinKw"
    | "CfgAttrKw"
    | "CfgKw"
    | "ClobberAbiKw"
    | "DefaultKw"
    | "DerefKw"
    | "DynKw"
    | "FormatArgsKw"
    | "GenKw"
    | "GlobalAsmKw"
    | "IncludeBytesKw"
    | "InlateoutKw"
    | "InoutKw"
    | "IsKw"
    | "LabelKw"
    | "LateoutKw"
    | "MacroRulesKw"
    | "MayUnwindKw"
    | "NakedAsmKw"
    | "NomemKw"
    | "NoreturnKw"
    | "NostackKw"
    | "NullKw"
    | "OffsetOfKw"
    | "OptionsKw"
    | "OutKw"
    | "PatternTypeKw"
    | "PreservesFlagsKw"
    | "PureKw"
    | "RawKw"
    | "ReadonlyKw"
    | "SafeKw"
    | "SymKw"
    | "TryKw"
    | "UnionKw"
    | "YeetKw"
    | "Byte"
    | "ByteString"
    | "Char"
    | "CString"
    | "FloatNumber"
    | "IntNumber"
    | "String"
    | "Comment"
    | "Error"
    | "Frontmatter"
    | "Ident"
    | "InnerDocComment"
    | "LifetimeIdent"
    | "Newline"
    | "OuterDocComment"
    | "Shebang"
    | "Whitespace";
  // END GENERATED KINDS
}
