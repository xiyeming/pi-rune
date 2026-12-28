// pi-rune plugin bridge extension: connects local pi's tool registry and tool_call hooks to
// pi-rune's private loopback bridge (PsychoScript plugin VMs in the desktop process).
// Pure JS, zero npm dependencies. Loads via `-e` with env PI_RUNE_BRIDGE_ADDR / PI_RUNE_BRIDGE_TOKEN.

export default function (pi) {
  const BASE = (process.env.PI_RUNE_BRIDGE_ADDR || "").trim();
  const TOK = (process.env.PI_RUNE_BRIDGE_TOKEN || "").trim();
  if (!BASE || !TOK) return;

  let registered = new Map(); // fullName -> spec fingerprint string
  let lastEpoch = -1;
  let guardActive = false;
  let failClosedOnError = false;
  let syncing = null;

  const authHeaders = {
    "Content-Type": "application/json",
    Accept: "application/json",
    Authorization: "Bearer " + TOK,
  };

  function fingerprint(t) {
    try {
      return JSON.stringify([t.name, t.label, t.description, t.parameters, t.timeoutMs]);
    } catch {
      return String(t.fullName) + ":" + String(t.label);
    }
  }

  function makeToolDef(t) {
    const fullName = t.fullName;
    const pluginId = t.pluginId;
    const timeoutMs = t.timeoutMs || 30000;
    return {
      name: fullName,
      label: t.label || fullName,
      description: t.description || "",
      parameters: t.parameters && typeof t.parameters === "object" ? t.parameters : { type: "object", properties: {} },
      execute: async (toolCallId, params) => {
        try {
          const r = await fetch(BASE + "/bridge/tool-exec", {
            method: "POST",
            headers: authHeaders,
            body: JSON.stringify({
              pluginId,
              fullName,
              args: params ?? {},
              meta: { toolCallId: String(toolCallId || "") },
              timeoutMs,
            }),
            signal: AbortSignal.timeout(timeoutMs + 5000),
          });
          const j = await r.json();
          if (j && j.ok) {
            const res = j.result;
            if (typeof res === "string") {
              return { content: [{ type: "text", text: res }], details: {} };
            }
            if (res && Array.isArray(res.content)) {
              return { content: res.content, details: res.details !== undefined ? res.details : {} };
            }
            return {
              content: [{ type: "text", text: JSON.stringify(res !== undefined ? res : null) }],
              details: res && typeof res === "object" && !Array.isArray(res) ? (res.details || {}) : {},
            };
          }
          const msg = j && j.error ? String(j.error) : "plugin tool failed";
          return { content: [{ type: "text", text: "Plugin tool error: " + msg }], details: { error: msg } };
        } catch (e) {
          const msg = String((e && e.message) || e);
          return { content: [{ type: "text", text: "Plugin bridge error: " + msg }], details: { error: msg } };
        }
      },
    };
  }

  async function syncToolsInner() {
    try {
      const r = await fetch(BASE + "/bridge/tools", {
        method: "GET",
        headers: authHeaders,
        signal: AbortSignal.timeout(4000),
      });
      if (!r.ok) return;
      const data = await r.json();
      guardActive = !!data.guardActive;
      failClosedOnError = !!data.failClosedOnError;
      if (data.epoch === lastEpoch) return;
      lastEpoch = data.epoch;

      const next = new Map();
      const nextSpecs = new Map();
      for (const t of Array.isArray(data.tools) ? data.tools : []) {
        if (!t || typeof t.fullName !== "string") continue;
        next.set(t.fullName, fingerprint(t));
        nextSpecs.set(t.fullName, t);
      }
      // Unregister removed or changed tools first.
      for (const [name, fp] of registered.entries()) {
        if (next.get(name) !== fp) {
          try { pi.unregisterTool(name); } catch {}
        }
      }
      for (const [name, spec] of nextSpecs.entries()) {
        if (registered.get(name) !== next.get(name)) {
          try { pi.unregisterTool(name); } catch {}
          try { pi.registerTool(makeToolDef(spec)); } catch {}
        }
      }
      registered = next;
    } catch {
      // Bridge temporarily unavailable: keep current registered tools; tool calls will return bridge error text.
    }
  }

  function syncTools() {
    if (syncing) return syncing;
    syncing = syncToolsInner().finally(() => { syncing = null; });
    return syncing;
  }

  pi.on("session_start", async () => {
    await syncTools();
  });

  pi.on("before_agent_start", async () => {
    await syncTools();
  });

  pi.on("tool_call", async (event) => {
    if (!guardActive) return undefined; // zero IPC cost when no guard is enabled
    try {
      const r = await fetch(BASE + "/bridge/tool-guard", {
        method: "POST",
        headers: authHeaders,
        body: JSON.stringify({
          call: {
            toolName: event && event.toolName,
            toolCallId: event && event.toolCallId,
            input: (event && event.input) || {},
          },
        }),
        signal: AbortSignal.timeout(650),
      });
      if (!r.ok) throw new Error("HTTP " + r.status);
      const j = await r.json();
      if (j && j.block) {
        const out = { block: true, reason: String(j.reason || "Blocked by plugin guard") };
        if (j.terminate === true) out.terminate = true;
        return out;
      }
      return undefined;
    } catch {
      // Never throw out of a tool_call handler (pi treats extension throws as blocking execution).
      if (failClosedOnError) {
        return { block: true, reason: "Plugin guard bridge unavailable (fail-closed)" };
      }
      return undefined;
    }
  });
}
