// nlint plugin host. Embedded in the nlint binary and run with Node 24.24.0 or later.
//
// The main thread speaks Content-Length framed JSON-RPC with nlint over stdin and stdout.
// Plugin code runs in one Worker. When a rule calls `ctx.types.*`, the Worker posts the query
// to the main thread and blocks on `Atomics.wait`; the main thread asks nlint, puts the answer
// on a MessagePort and wakes the Worker, which takes it with `receiveMessageOnPort`. That keeps
// `ctx.types` synchronous without a blocking read of stdin.
//
// Requests from nlint: `init`, `configure`, `lintFile`, `shutdown`.
// Requests to nlint: `types/typeOf`, `types/implements`, `types/definition`, `file/tree`,
// `pattern/matches` (once per pattern and file; `ctx.matches` answers from the result).

import {
  MessageChannel,
  Worker,
  isMainThread,
  parentPort,
  receiveMessageOnPort,
  workerData,
} from "node:worker_threads";

if (isMainThread) {
  main();
} else {
  await worker();
}

// ---------------------------------------------------------------------------------------------
// Main thread: stdio and the Worker.

function main() {
  const sab = new SharedArrayBuffer(4);
  const flag = new Int32Array(sab);
  const { port1: replies, port2 } = new MessageChannel();
  const rules = new Worker(new URL(import.meta.url), {
    workerData: { sab, replies: port2 },
    transferList: [port2],
    stdout: true,
  });
  // Plugin `console.log` must not corrupt the protocol on stdout.
  rules.stdout.on("data", (d) => process.stderr.write(d));

  let nextId = 1;
  const waiting = new Map(); // our request id -> resolve

  const send = (msg) => {
    const body = Buffer.from(JSON.stringify({ jsonrpc: "2.0", ...msg }), "utf8");
    process.stdout.write(`Content-Length: ${body.length}\r\n\r\n`);
    process.stdout.write(body);
  };

  const fail = (why) => {
    process.stderr.write(`nlint plugin host: ${why}\n`);
    process.exit(70);
  };

  rules.on("error", (e) => fail(`plugin code crashed: ${describe(e)}`));
  rules.on("exit", (code) => fail(`plugin worker exited with code ${code}`));

  rules.on("message", (m) => {
    if (m.type === "done") {
      if (m.error !== undefined) send({ id: m.id, error: { code: -32000, message: m.error } });
      else send({ id: m.id, result: m.result ?? null });
    } else if (m.type === "ask") {
      const id = nextId++;
      waiting.set(id, (answer) => {
        const transfer = [];
        if (m.method === "file/tree" && answer.result) answer.result = treeBuffers(answer.result, transfer);
        replies.postMessage(answer, transfer);
        Atomics.store(flag, 0, 1);
        Atomics.notify(flag, 0);
      });
      send({ id, method: m.method, params: m.params });
    }
  });

  const onMessage = (msg) => {
    if (msg.method === undefined) {
      const resolve = waiting.get(msg.id);
      waiting.delete(msg.id);
      if (resolve) resolve(msg.error ? { error: msg.error.message } : { result: msg.result });
      return;
    }
    if (msg.id === undefined) return; // notifications: none defined
    if (msg.method === "shutdown") {
      send({ id: msg.id, result: null });
      process.exit(0);
    }
    // The tree columns are decoded here and their buffers moved to the Worker, not copied.
    const transfer = [];
    if (msg.method === "lintFile" && msg.params?.tree) {
      msg.params.tree = treeBuffers(msg.params.tree, transfer);
    }
    if (msg.method === "lintFile" && typeof msg.params?.flows === "string") {
      msg.params.flows = treeBuffers({ flows: msg.params.flows }, transfer, ["flows"]).flows;
    }
    rules.postMessage({ id: msg.id, method: msg.method, params: msg.params }, transfer);
  };

  // Framing: the header is parsed once, body chunks are collected and concatenated once when
  // the message is complete, so reading is linear in the message size.
  let head = Buffer.alloc(0); // bytes not yet consumed while no header is parsed
  let need = -1; // body length of the current message, or -1 while reading the header
  let chunks = [];
  let have = 0;
  const takeBody = (chunk) => {
    const take = Math.min(need - have, chunk.length);
    chunks.push(take === chunk.length ? chunk : chunk.subarray(0, take));
    have += take;
    if (have < need) return null;
    const body = chunks.length === 1 ? chunks[0] : Buffer.concat(chunks, need);
    chunks = [];
    have = 0;
    need = -1;
    onMessage(JSON.parse(body.toString("utf8")));
    return chunk.subarray(take);
  };
  process.stdin.on("data", (chunk) => {
    while (chunk.length > 0) {
      if (need >= 0) {
        chunk = takeBody(chunk);
        if (chunk === null) return;
        continue;
      }
      head = head.length ? Buffer.concat([head, chunk]) : chunk;
      chunk = Buffer.alloc(0);
      const sep = head.indexOf("\r\n\r\n");
      if (sep < 0) {
        if (head.length > 64 * 1024) fail("message header too long");
        return;
      }
      const m = /content-length:\s*(\d+)/i.exec(head.toString("latin1", 0, sep));
      if (!m) fail("message without Content-Length");
      need = Number(m[1]);
      chunk = head.subarray(sep + 4);
      head = Buffer.alloc(0);
      if (need === 0) chunk = takeBody(chunk) ?? Buffer.alloc(0);
    }
  });
  // nlint went away: never outlive it.
  process.stdin.on("end", () => process.exit(0));
  process.stdin.on("error", () => process.exit(0));
}

const TREE_COLUMNS = ["kind", "parent", "firstTok", "lastTok", "subtreeEnd", "tokStart", "tokKind", "sigTok"];

// The base64 columns of a wire tree (or `keys` of `w`) as ArrayBuffers, added to `transfer`.
function treeBuffers(w, transfer, keys = TREE_COLUMNS) {
  const out = { ...w };
  for (const key of keys) {
    if (typeof w[key] !== "string") continue;
    const b = Buffer.from(w[key], "base64");
    // Small buffers share Node's pool, which must not be transferred: copy those.
    const whole = b.byteOffset === 0 && b.buffer.byteLength === b.length;
    const ab = whole ? b.buffer : b.buffer.slice(b.byteOffset, b.byteOffset + b.length);
    out[key] = ab;
    transfer.push(ab);
  }
  return out;
}

function describe(e) {
  return e instanceof Error ? `${e.name}: ${e.message}` : String(e);
}

// ---------------------------------------------------------------------------------------------
// Worker: plugins and rules.

async function worker() {
  const { registerHooks } = await import("node:module");
  const { pathToFileURL } = await import("node:url");
  const path = await import("node:path");
  const { realpathSync } = await import("node:fs");

  // `import { defineRule } from "nlint"` resolves to this tiny module.
  const api =
    "data:text/javascript,export const definePlugin=(p)=>p;export const defineRule=(r)=>r;";
  registerHooks({
    resolve(specifier, context, next) {
      if (specifier === "nlint") return { url: api, shortCircuit: true };
      return next(specifier, context);
    },
  });

  const flag = new Int32Array(workerData.sab);
  const replies = workerData.replies;

  /** Synchronous request to nlint through the main thread. */
  const ask = (method, params) => {
    Atomics.store(flag, 0, 0);
    parentPort.postMessage({ type: "ask", method, params });
    Atomics.wait(flag, 0, 0);
    const reply = receiveMessageOnPort(replies)?.message;
    if (!reply || reply.error !== undefined) {
      throw new Error(`nlint: ${method} failed: ${reply ? reply.error : "no reply"}`);
    }
    return reply.result;
  };

  /** name -> { rule, plugin, dir, options } */
  const rules = new Map();
  /** Kind value -> PascalCase name, and back. */
  let kindNames = [];
  const kindIds = new Map();
  /** Token kinds skipped before a node's first significant token, and the comments among them. */
  const COMMENTS = new Set(["Comment", "OuterDocComment", "InnerDocComment"]);
  const isComment = (k) => COMMENTS.has(kindNames[k]);
  const isTrivia = (k) => kindNames[k] === "Whitespace" || isComment(k);

  const handlers = {
    async init(params) {
      kindNames = params.kinds;
      kindNames.forEach((n, i) => kindIds.set(n, i));
      const out = [];
      const errors = [];
      for (const file of params.plugins) {
        try {
          const mod = await import(pathToFileURL(file).href);
          const plugin = mod.default;
          if (!plugin || typeof plugin !== "object" || typeof plugin.rules !== "object") {
            throw new Error("the default export must be definePlugin({ name, rules })");
          }
          const name = plugin.name ?? path.basename(file).replace(/\.[^.]*$/, "");
          if (!/^[a-z0-9][a-z0-9-]*$/.test(name) || name === "nlint") {
            throw new Error(`invalid plugin name \`${name}\` (lowercase letters, digits, \`-\`)`);
          }
          for (const [key, rule] of Object.entries(plugin.rules)) {
            const full = `${name}/${key}`;
            if (rules.has(full)) throw new Error(`rule \`${full}\` is defined twice`);
            if (!rule || typeof rule.create !== "function") {
              throw new Error(`rule \`${full}\` has no create(ctx) function`);
            }
            const meta = rule.meta ?? {};
            rules.set(full, { rule, file, dir: path.dirname(file), options: undefined });
            out.push({
              name: full,
              meta: {
                group: String(meta.group ?? "plugin"),
                fixable: meta.fixable ?? null,
                needs: { types: Boolean(meta.needs?.types), flows: Boolean(meta.needs?.flows) },
                messages: meta.messages ?? {},
                docs: String(meta.docs ?? ""),
                deprecated: Boolean(meta.deprecated),
                replacedBy: meta.replacedBy ?? null,
              },
            });
          }
        } catch (e) {
          errors.push({ plugin: file, message: oneLine(describe(e)) });
        }
      }
      return { host: process.version, rules: out, errors };
    },

    configure(params) {
      for (const [name, entry] of rules) entry.options = params.rules?.[name];
      return null;
    },

    lintFile(params) {
      return lintFile(params);
    },
  };

  parentPort.on("message", async (m) => {
    try {
      if (!Object.hasOwn(handlers, m.method)) throw new Error(`unknown method ${m.method}`);
      const result = await handlers[m.method](m.params);
      parentPort.postMessage({ type: "done", id: m.id, result });
    } catch (e) {
      parentPort.postMessage({ type: "done", id: m.id, error: describe(e) });
    }
  });

  function lintFile(params) {
    const source = Buffer.from(params.source, "utf8");
    let tree = params.tree ? decodeTree(params.tree) : null;
    const getTree = () => (tree ??= decodeTree(ask("file/tree", {})));

    // Flows, indexed on first use; see `indexFlows`.
    let flowIndex = null;
    const getFlows = () => (flowIndex ??= indexFlows(getTree(), source, params.flows));

    // `ctx.matches`: pattern text -> { vars, byNode } or { error, offset }, shared by the rules.
    const patterns = new Map();

    const diagnostics = [];
    const errors = [];
    // Recording pass: `ctx.types.*` records its queries instead of asking nlint.
    const recorded = params.recordTypes ? [] : null;
    const active = []; // { name, entry, visitor, current }
    let usesNodes = false;

    for (const name of params.rules) {
      const entry = rules.get(name);
      if (!entry) continue;
      const state = { name, entry, current: null, failed: false };
      const ctx = makeContext(state, source, getTree, getFlows, params, diagnostics, recorded, patterns);
      try {
        const visitor = entry.rule.create(ctx) ?? {};
        state.visitor = visitor;
        if (Object.keys(visitor).length > 0) usesNodes = true;
        active.push(state);
      } catch (e) {
        errors.push(ruleError(state, e));
      }
    }

    if (active.length > 0 && usesNodes) {
      const t = getTree();
      // kind -> [[state, fn]] for enter and exit; `Flow` visitors separately.
      const enter = new Map();
      const exit = new Map();
      const onFlow = [];
      for (const state of active) {
        for (const [key, fn] of Object.entries(state.visitor)) {
          if (typeof fn !== "function") continue;
          if (key === "Flow") {
            if (!state.entry.rule.meta?.needs?.flows) {
              errors.push(ruleError(state, new Error("the Flow visitor needs `meta.needs.flows: true`")));
              state.failed = true;
              continue;
            }
            onFlow.push([state, fn]);
            continue;
          }
          const isExit = key.endsWith(":exit");
          const kindName = isExit ? key.slice(0, -5) : key;
          const kind = kindIds.get(kindName);
          if (kind === undefined) {
            errors.push(ruleError(state, new Error(`unknown node kind \`${kindName}\` in visitor`)));
            state.failed = true;
            continue;
          }
          const map = isExit ? exit : enter;
          if (!map.has(kind)) map.set(kind, []);
          map.get(kind).push([state, fn]);
        }
      }
      const call = (list, id, arg) => {
        for (const [state, fn] of list) {
          if (state.failed) continue;
          const node = t.node(id);
          state.current = node;
          try {
            fn(arg ?? node);
          } catch (e) {
            state.failed = true;
            errors.push(ruleError(state, e));
          }
          state.current = null;
        }
      };
      const n = t.kind.length;
      const open = []; // ids with exit visitors whose subtree is still open
      for (let id = 0; id < n; id++) {
        while (open.length && t.subtreeEnd[open.at(-1)] <= id) {
          const done = open.pop();
          call(exit.get(t.kind[done]), done);
        }
        const k = t.kind[id];
        if (enter.has(k)) call(enter.get(k), id);
        if (onFlow.length > 0) {
          const flow = getFlows().byRoot(id);
          if (flow) call(onFlow, id, flow);
        }
        if (exit.has(k)) open.push(id);
      }
      while (open.length) {
        const done = open.pop();
        call(exit.get(t.kind[done]), done);
      }
    }

    return { diagnostics, errors, usesNodes, typeQueries: recorded ?? [] };
  }

  function ruleError(state, e) {
    const message = oneLine(describe(e));
    let at = null;
    const fileUrl = pathToFileURL(realpathSync(state.entry.file)).href;
    for (const line of String(e?.stack ?? "").split("\n")) {
      const i = line.indexOf(fileUrl);
      if (i >= 0) {
        const m = /:(\d+):(\d+)/.exec(line.slice(i + fileUrl.length));
        at = `${path.basename(state.entry.file)}${m ? `:${m[1]}:${m[2]}` : ""}`;
        break;
      }
    }
    const span = state.current ? { start: state.current.start, end: state.current.end } : null;
    return { rule: state.name, message, at, span };
  }

  function decodeTree(w) {
    // Columns arrive as ArrayBuffers moved from the main thread (base64 is still accepted).
    const bytes = (c) => {
      if (c instanceof ArrayBuffer) return c;
      const b = Buffer.from(c, "base64");
      return b.buffer.slice(b.byteOffset, b.byteOffset + b.length);
    };
    const u16 = (c) => new Uint16Array(bytes(c));
    const u32 = (c) => new Uint32Array(bytes(c));
    const t = {
      kind: u16(w.kind),
      parent: u32(w.parent),
      firstTok: u32(w.firstTok),
      lastTok: u32(w.lastTok),
      subtreeEnd: u32(w.subtreeEnd),
      tokStart: u32(w.tokStart),
      tokKind: w.tokKind ? u16(w.tokKind) : new Uint16Array(0),
      // First significant token per node (not whitespace, comments or leading doc comments).
      sigTok: w.sigTok ? u32(w.sigTok) : null,
      sourceLen: w.sourceLen,
      cache: [],
      byKind: null,
    };
    t.node = (id) => (t.cache[id] ??= new SyntaxNode(t, id));
    return t;
  }

  const STEP_KINDS = ["method", "path", "call", "try", "await"];
  // Expressions that can be a method receiver as written (postfix precedence or unambiguous;
  // rust-analyzer's `crates/syntax/src/ast/prec.rs`). Others are wrapped in parentheses.
  const RECEIVER_KINDS = new Set([
    "PathExpr",
    "Literal",
    "ParenExpr",
    "MacroExpr",
    "TupleExpr",
    "ArrayExpr",
    "CallExpr",
    "MethodCallExpr",
    "FieldExpr",
    "IndexExpr",
    "TryExpr",
    "AwaitExpr",
  ]);

  /**
   * Flows over tree `t` from the wire form (see `src/host/mod.rs`): `u32`s, flow after flow,
   * `root, subject, stepCount`, then `kind, node` per step. Names, callees, arguments, type
   * arguments and spans are read from the tree as `src/flow/mod.rs` defines them. Flow objects
   * are built when first asked for: `byRoot(id)` and `byStep(id)` return the flow or undefined.
   */
  function indexFlows(t, source, wire) {
    const words = wire ? new Uint32Array(wire instanceof ArrayBuffer ? wire : Buffer.from(wire, "base64").buffer) : new Uint32Array(0);
    // Node id -> offset of its flow in `words` + 1 (0: none), for roots and for step nodes.
    const rootAt = new Uint32Array(t.kind.length);
    const stepAt = new Uint32Array(t.kind.length);
    for (let i = 0; i < words.length; ) {
      const at = i;
      rootAt[words[i]] = at + 1;
      const n = words[i + 2];
      i += 3;
      for (let s = 0; s < n; s++, i += 2) stepAt[words[i + 1]] = at + 1;
    }
    const built = new Map();
    const kind = (name) => kindNames.indexOf(name);
    const K = {
      nameRef: kind("NameRef"),
      argList: kind("ArgList"),
      path: kind("Path"),
      segment: kind("PathSegment"),
      question: kind("Question"),
      dot: kind("Dot"),
      genericArgList: kind("GenericArgList"),
    };
    const firstChild = (id, k) => {
      for (let c = id + 1; c < t.subtreeEnd[id]; c = t.subtreeEnd[c]) if (k === undefined || t.kind[c] === k) return c;
      return -1;
    };
    const childNodes = (id) => {
      const out = [];
      if (id < 0) return out;
      for (let c = id + 1; c < t.subtreeEnd[id]; c = t.subtreeEnd[c]) out.push(t.node(c));
      return out;
    };
    const nodeOrNull = (id) => (id < 0 ? null : t.node(id));
    const tokEnd = (i) => (i + 1 < t.tokStart.length ? t.tokStart[i + 1] : t.sourceLen);
    // The full range of a node, from its first token (as `Tree::range`).
    const startOf = (id) => t.tokStart[t.firstTok[id]];
    const endOf = (id) => tokEnd(t.lastTok[id]);
    const text = (start, end) => source.toString("utf8", start, end);
    const step = (code, id) => {
      const kindName = STEP_KINDS[code];
      const node = t.node(id);
      if (kindName === "method") {
        const name = firstChild(id, K.nameRef);
        const start = startOf(name);
        const callee = text(start, endOf(name));
        const args = childNodes(firstChild(id, K.argList));
        const typeArgs = nodeOrNull(firstChild(id, K.genericArgList));
        return { kind: kindName, name: callee, callee, node, args, typeArgs, span: { start, end: endOf(id) } };
      }
      if (kindName === "path" || kindName === "call") {
        const callee = firstChild(id);
        const segment = firstChild(firstChild(callee, K.path), K.segment);
        const name = firstChild(segment, K.nameRef);
        const args = childNodes(firstChild(id, K.argList)).slice(1);
        return {
          kind: kindName,
          name: text(startOf(name), endOf(name)),
          callee: text(startOf(callee), endOf(callee)),
          node,
          args,
          // The turbofish of the last segment; `Vec::<u8>::len` has none (it is the qualifier's).
          typeArgs: nodeOrNull(firstChild(segment, K.genericArgList)),
          span: { start: startOf(id), end: endOf(id) },
        };
      }
      // `x?` and `x.await`: the operator token comes after the input.
      const name = kindName === "try" ? "?" : "await";
      const want = kindName === "try" ? K.question : K.dot;
      const input = firstChild(id);
      let tok = t.lastTok[id];
      while (tok > t.lastTok[input] && t.tokKind[tok] !== want) tok--;
      return {
        kind: kindName,
        name,
        callee: name,
        node,
        args: [],
        typeArgs: null,
        span: { start: t.tokStart[tok], end: endOf(id) },
      };
    };
    const flowAt = (at) => {
      if (at === 0) return undefined;
      let flow = built.get(at);
      if (flow) return flow;
      const i = at - 1;
      let steps = null;
      flow = { node: t.node(words[i]) };
      // The subject and the steps are built when a rule first reads them.
      Object.defineProperty(flow, "subject", { enumerable: true, get: () => t.node(words[i + 1]) });
      Object.defineProperty(flow, "steps", {
        enumerable: true,
        get() {
          if (steps === null) {
            steps = [];
            for (let s = 0, j = i + 3; s < words[i + 2]; s++, j += 2) steps.push(step(words[j], words[j + 1]));
          }
          return steps;
        },
      });
      built.set(at, flow);
      return flow;
    };
    return {
      byRoot: (id) => flowAt(rootAt[id]),
      byStep: (id) => flowAt(stepAt[id]),
    };
  }

  class SyntaxNode {
    constructor(tree, id) {
      this.id = id;
      this.kind = kindNames[tree.kind[id]] ?? `Kind${tree.kind[id]}`;
      const first = tree.firstTok[id];
      const last = tree.lastTok[id];
      const tokEnd = (i) => (i + 1 < tree.tokStart.length ? tree.tokStart[i + 1] : tree.sourceLen);
      if (tree.tokStart.length === 0 || first > last) {
        this.start = this.end = this.fullStart = tree.tokStart[first] ?? 0;
      } else {
        // An item owns the comments and doc comments above it; it is reported from its first
        // significant token (an attribute or a keyword), and `fullStart` keeps the comments.
        this.fullStart = tree.tokStart[first];
        this.start = tree.sigTok ? tree.tokStart[tree.sigTok[id]] : this.fullStart;
        this.end = tokEnd(last);
      }
      Object.defineProperty(this, "tree", { value: tree, enumerable: false });
    }
  }

  function makeContext(state, source, getTree, getFlows, params, diagnostics, recorded, patterns) {
    const entry = state.entry;
    const meta = entry.rule.meta ?? {};
    const spanOf = (target) => {
      if (target && typeof target.start === "number" && typeof target.end === "number") {
        return { start: target.start, end: target.end };
      }
      throw new TypeError("expected a node or a { start, end } span");
    };
    const message = (d) => {
      if (d.messageId !== undefined) {
        const template = meta.messages?.[d.messageId];
        if (template === undefined) throw new Error(`unknown messageId \`${d.messageId}\``);
        return template.replace(/\{\{\s*([^}\s]+)\s*\}\}/g, (all, key) =>
          d.data && key in d.data ? String(d.data[key]) : all,
        );
      }
      if (typeof d.message !== "string") throw new Error("report() needs message or messageId");
      return d.message;
    };
    const fixer = {
      replace: (t, text) => ({ span: spanOf(t), text: String(text) }),
      insertBefore: (t, text) => ({ span: { start: spanOf(t).start, end: spanOf(t).start }, text: String(text) }),
      insertAfter: (t, text) => ({ span: { start: spanOf(t).end, end: spanOf(t).end }, text: String(text) }),
      remove: (t) => ({ span: spanOf(t), text: "" }),
      replaceSteps: (flow, start, count, text) => replaceSteps(flow, start, count, String(text)),
    };
    const edits = (fix) => {
      let r = typeof fix === "function" ? fix(fixer) : fix;
      if (r == null) return null;
      if (!Array.isArray(r)) r = [r];
      return r.filter(Boolean).map((e) => ({
        span: spanOf(e.span ?? e.node ?? e),
        text: String(e.text ?? ""),
      }));
    };
    const tree = () => getTree();
    const needsTypes = () => {
      if (!meta.needs?.types) throw new Error("ctx.types needs `meta.needs.types: true`");
    };
    const kindId = (kindName) => {
      const k = kindIds.get(kindName);
      if (k === undefined) throw new Error(`unknown node kind \`${kindName}\``);
      return k;
    };
    const asNode = (node) => {
      if (!(node instanceof SyntaxNode)) throw new TypeError("expected a syntax node");
      return node;
    };
    const parentOf = (t, node) => {
      const p = t.parent[node.id];
      return p === 0xffffffff ? null : t.node(p);
    };
    const childrenOf = (t, node) => {
      const out = [];
      for (let c = node.id + 1; c < t.subtreeEnd[node.id]; c = t.subtreeEnd[c]) out.push(t.node(c));
      return out;
    };
    const tokenAt = (t, i) => {
      const start = t.tokStart[i];
      const end = i + 1 < t.tokStart.length ? t.tokStart[i + 1] : t.sourceLen;
      const kind = kindNames[t.tokKind[i]] ?? `Kind${t.tokKind[i]}`;
      return { kind, text: source.toString("utf8", start, end), start, end };
    };
    const textOf = (node) => source.toString("utf8", node.start, node.end);
    // `fixer.replaceSteps`: the input of the first replaced step, as written, followed by `text`,
    // in place of the last replaced step's node. Steps after the range contain that node, so
    // they stay as they are.
    function replaceSteps(flow, start, count, text) {
      const steps = flow?.steps;
      if (!Array.isArray(steps)) throw new TypeError("replaceSteps: expected a flow");
      const n = steps.length;
      if (!Number.isInteger(start) || !Number.isInteger(count) || start < 0 || count < 1 || start + count > n) {
        throw new RangeError(`replaceSteps: steps ${start}..${start + count} are out of range for a flow of ${n} steps`);
      }
      const first = steps[start];
      const last = steps[start + count - 1];
      const t = tree();
      const kids = childrenOf(t, first.node);
      let input;
      let wrap = false;
      if (first.kind === "path" || first.kind === "call") {
        input = childrenOf(t, kids.find((c) => c.kind === "ArgList"))[0];
        // The input becomes a receiver: below postfix precedence it needs parentheses.
        wrap = !RECEIVER_KINDS.has(input.kind);
      } else {
        input = kids.find((c) => c.kind !== "Attr");
      }
      const written = textOf(input);
      return { span: spanOf(last.node), text: (wrap ? `(${written})` : written) + text };
    }
    return {
      id: state.name,
      path: params.path,
      get options() {
        const own = params.options;
        return own && Object.hasOwn(own, state.name) ? own[state.name] : entry.options;
      },
      get source() {
        return params.source;
      },
      text(target) {
        const s = spanOf(target);
        return source.toString("utf8", s.start, s.end);
      },
      parent(node) {
        return parentOf(tree(), asNode(node));
      },
      children(node) {
        return childrenOf(tree(), asNode(node));
      },
      ancestors(node) {
        const t = tree();
        const out = [];
        for (let p = parentOf(t, asNode(node)); p; p = parentOf(t, p)) out.push(p);
        return out;
      },
      closest(node, kindName) {
        const t = tree();
        const k = kindId(kindName);
        for (let n = asNode(node); n; n = parentOf(t, n)) if (t.kind[n.id] === k) return n;
        return null;
      },
      tokens(node) {
        const t = tree();
        asNode(node);
        const out = [];
        for (let i = t.firstTok[node.id]; i <= t.lastTok[node.id] && i < t.tokStart.length; i++) {
          out.push(tokenAt(t, i));
        }
        return out;
      },
      comments(node) {
        // Comments directly before the node's first significant token: those the tree puts
        // inside the node (leading comments of items) and those before it, with only
        // whitespace and comments in between.
        const t = tree();
        asNode(node);
        // `sigTok` (nlint's significant start) skips the same tokens as this loop, but equals
        // the first token when the node has only trivia; then the run ends after the node.
        const first = t.firstTok[node.id];
        const last = t.lastTok[node.id];
        let sig = t.sigTok ? t.sigTok[node.id] : first;
        if (sig === first && node.kind !== "DocComment") {
          while (sig <= last && sig < t.tokStart.length && isTrivia(t.tokKind[sig])) sig++;
        }
        let from = sig;
        while (from > 0 && isTrivia(t.tokKind[from - 1])) from--;
        // Comments on the line of the token before (`x(); // note`) trail that token.
        if (from > 0) {
          const newline = (i) =>
            kindNames[t.tokKind[i]] === "Whitespace" && tokenAt(t, i).text.includes("\n");
          let nl = from;
          while (nl < sig && !newline(nl)) nl++;
          if (nl < sig) from = nl;
        }
        const out = [];
        for (let i = from; i < sig; i++) if (isComment(t.tokKind[i])) out.push(tokenAt(t, i));
        return out;
      },
      call(node) {
        const t = tree();
        asNode(node);
        const kids = childrenOf(t, node);
        const argList = kids.find((c) => c.kind === "ArgList");
        const args = argList ? childrenOf(t, argList) : [];
        if (node.kind === "MethodCallExpr") {
          const nameRef = kids.find((c) => c.kind === "NameRef");
          if (!nameRef || !kids[0]) return null;
          return { receiver: kids[0], callee: nameRef, name: textOf(nameRef), args };
        }
        if (node.kind === "CallExpr") {
          const callee = kids[0];
          if (!callee) return null;
          let name = null;
          if (callee.kind === "PathExpr") {
            const path = childrenOf(t, callee).find((c) => c.kind === "Path");
            const segment = path && childrenOf(t, path).findLast((c) => c.kind === "PathSegment");
            const nameRef = segment && childrenOf(t, segment).find((c) => c.kind === "NameRef");
            if (nameRef) name = textOf(nameRef);
          }
          return { receiver: null, callee, name, args };
        }
        return null;
      },
      matches(node, pattern) {
        asNode(node);
        if (typeof pattern !== "string") throw new TypeError("ctx.matches: expected a pattern string");
        let found = patterns.get(pattern);
        if (found === undefined) {
          const r = ask("pattern/matches", { pattern });
          if (r.error !== undefined) {
            found = r;
          } else {
            const byNode = new Map();
            for (const [id, caps] of r.matches) byNode.set(id, caps);
            found = { vars: r.vars, byNode };
          }
          patterns.set(pattern, found);
        }
        if (found.error !== undefined) {
          throw new Error(`ctx.matches: invalid pattern ${JSON.stringify(pattern)} at byte ${found.offset}: ${found.error}`);
        }
        const caps = found.byNode.get(node.id);
        if (caps === undefined) return null;
        const t = tree();
        // A code >= 0 is a node id; a negative code is token -(code + 1).
        const element = (c) => (c >= 0 ? t.node(c) : tokenAt(t, -(c + 1)));
        const captures = {};
        const lists = {};
        found.vars.forEach(([name, multi], i) => {
          const els = caps[i].map(element);
          if (multi) lists[name] = els;
          else if (els.length > 0) captures[name] = els[0];
        });
        return { captures, lists };
      },
      flow(node) {
        if (!meta.needs?.flows) throw new Error("ctx.flow needs `meta.needs.flows: true`");
        asNode(node);
        const flows = getFlows();
        // Parentheses around a step belong to its flow too.
        const t = tree();
        let n = node;
        while (n.kind === "ParenExpr") {
          const inner = childrenOf(t, n).find((c) => c.kind !== "Attr");
          if (!inner) break;
          n = inner;
        }
        return flows.byStep(n.id) ?? null;
      },
      ofKind(kindName) {
        const t = tree();
        const k = kindId(kindName);
        const out = [];
        for (let i = 0; i < t.kind.length; i++) if (t.kind[i] === k) out.push(t.node(i));
        return out;
      },
      report(d) {
        const span = spanOf(d.node ?? d.span);
        const out = { rule: state.name, span, message: message(d), fix: null, suggestions: [] };
        if (d.fix !== undefined) {
          if (meta.fixable !== "fix" && meta.fixable !== "dangerous") {
            throw new Error("report() with fix needs meta.fixable: \"fix\" or \"dangerous\"");
          }
          const e = edits(d.fix);
          if (e) out.fix = { message: d.fixMessage ?? out.message, edits: e, dangerous: meta.fixable === "dangerous" };
        }
        for (const s of d.suggest ?? []) {
          const e = edits(s.fix);
          if (e) out.suggestions.push({ message: message(s), edits: e });
        }
        diagnostics.push(out);
      },
      types: {
        typeOf(target) {
          needsTypes();
          const span = spanOf(target);
          if (recorded) {
            recorded.push({ method: "types/typeOf", span });
            return null;
          }
          return ask("types/typeOf", { span });
        },
        definition(target) {
          needsTypes();
          const span = spanOf(target);
          if (recorded) {
            recorded.push({ method: "types/definition", span });
            return null;
          }
          return ask("types/definition", { span });
        },
        implements(target, trait) {
          needsTypes();
          const span = spanOf(target);
          if (recorded) {
            recorded.push({ method: "types/implements", span, trait: String(trait) });
            return "unknown";
          }
          return ask("types/implements", { span, trait: String(trait) });
        },
      },
    };
  }
}

function oneLine(s) {
  return s.split("\n")[0];
}
