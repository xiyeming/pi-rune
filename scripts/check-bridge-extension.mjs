// Offline smoke test for the bundled pi-rune bridge extension (`pi-rune-bridge.js`).
// Runs it under real Node ESM with a mock `pi` host and a local throwaway HTTP server.
// Usage: node scripts/check-bridge-extension.mjs  (exits non-zero on any failure)
import fs from "node:fs";
import path from "node:path";
import http from "node:http";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const srcPath = path.join(here, "../apps/desktop/pi-extensions/pi-rune-bridge.js");
const code = fs.readFileSync(srcPath, "utf8");
const modUrl = "data:text/javascript;base64," + Buffer.from(code).toString("base64");

const state = {
  epoch: 1,
  tools: [{
    fullName: "demo_p__hello",
    pluginId: "demo.p",
    name: "demo_p__hello",
    label: "Hello",
    description: "[plugin demo.p] greets",
    parameters: { type: "object", properties: { who: { type: "string" } } },
    timeoutMs: 5000,
  }],
  guardActive: true,
  failClosedOnError: false,
};

const srv = http.createServer((req, res) => {
  let body = "";
  req.on("data", (d) => (body += d));
  req.on("end", () => {
    res.writeHead(200, { "Content-Type": "application/json" });
    if (req.url === "/bridge/tools") {
      res.end(JSON.stringify(state));
    } else if (req.url === "/bridge/tool-exec") {
      const j = JSON.parse(body);
      res.end(JSON.stringify({ ok: true, result: { content: [{ type: "text", text: "hi " + j.args.who }], details: {} } }));
    } else if (req.url === "/bridge/tool-guard") {
      const j = JSON.parse(body);
      if (j.call?.input?.command?.includes("danger")) {
        res.end(JSON.stringify({ block: true, reason: "stop-danger", terminate: true }));
      } else {
        res.end("{}");
      }
    } else {
      res.end("{}");
    }
  });
});

await new Promise((r) => srv.listen(0, "127.0.0.1", r));
const port = srv.address().port;
process.env.PI_RUNE_BRIDGE_ADDR = `http://127.0.0.1:${port}`;
process.env.PI_RUNE_BRIDGE_TOKEN = "test-token";

try {
  const { default: ext } = await import(modUrl);
  const registered = new Map();
  const handlers = {};
  const pi = {
    registerTool(def) { registered.set(def.name, def); },
    unregisterTool(name) { registered.delete(name); },
    on(ev, fn) { (handlers[ev] ||= []).push(fn); },
  };
  ext(pi);
  for (const fn of handlers.session_start || []) await fn();
  if (!registered.has("demo_p__hello")) throw new Error("tool not registered on session_start");

  const out = await registered.get("demo_p__hello").execute("tc-1", { who: "world" });
  if (out.content?.[0]?.text !== "hi world") throw new Error("unexpected tool output " + JSON.stringify(out));

  const gBlock = await handlers.tool_call[0]({ toolName: "bash", toolCallId: "1", input: { command: "danger" } });
  if (!gBlock || gBlock.block !== true || gBlock.terminate !== true || gBlock.reason !== "stop-danger") {
    throw new Error("guard block failed " + JSON.stringify(gBlock));
  }
  const gSafe = await handlers.tool_call[0]({ toolName: "bash", toolCallId: "2", input: { command: "ls" } });
  if (gSafe !== undefined) throw new Error("safe command should pass");

  // Tool removal unregisters from pi.
  state.tools = [];
  state.epoch = 2;
  for (const fn of handlers.before_agent_start || []) await fn();
  if (registered.size !== 0) throw new Error("removed tool was not unregistered");

  console.log("check-bridge-extension OK: register/unregister/execute/guard verified under Node ESM");
} finally {
  srv.close();
}
