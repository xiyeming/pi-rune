// pi-rune built-in todo list.
//
// Persists the current list as a custom session entry ("pi-rune-todos") on every change, so it
// survives compaction (raw branch entries stay in the session file) and is branch-aware when the
// session tree is navigated or forked. The model uses the `todowrite` tool; the pi-rune right
// panel talks through the hidden `/pi-rune-todo` command (filtered from the slash menu in the
// client). Custom entries are not part of LLM context, so the current list is also injected into
// the system prompt before each run — after compaction the model still knows the open items.

const CUSTOM_TYPE = "pi-rune-todos";
const MAX_ITEMS = 200;
const MAX_CONTENT = 4000;
const STATUSES = ["pending", "in_progress", "completed"];
const PRIORITIES = ["high", "medium", "low"];

const emptyState = () => ({ version: 1, revision: 0, updatedAt: Date.now(), items: [] });

function cleanText(value, limit = MAX_CONTENT) {
  return String(value ?? "").replace(/\r\n?/g, "\n").trim().slice(0, limit);
}

function normalizeStatus(value) {
  const s = String(value ?? "").toLowerCase();
  if (s === "done" || s === "complete" || s === "completed") return "completed";
  if (s === "active" || s === "in_progress" || s === "in-progress" || s === "doing") return "in_progress";
  return "pending";
}

function normalizePriority(value) {
  const s = String(value ?? "").toLowerCase();
  return PRIORITIES.includes(s) ? s : "";
}

function normalizeItems(raw) {
  let list = raw;
  if (raw && !Array.isArray(raw) && typeof raw === "object") {
    list = raw.todos ?? raw.items;
  }
  if (!Array.isArray(list)) return [];
  const out = [];
  const used = new Set();
  let next = 1;
  for (const item of list.slice(0, MAX_ITEMS)) {
    if (!item || typeof item !== "object") continue;
    const content = cleanText(item.content ?? item.text ?? item.title);
    if (!content) continue;
    let id = cleanText(item.id, 64);
    if (!id || used.has(id)) {
      while (used.has(String(next))) next += 1;
      id = String(next++);
    }
    used.add(id);
    const entry = { id, content, status: normalizeStatus(item.status), priority: normalizePriority(item.priority) };
    if (item.priority === undefined && item.priority !== "") entry.priority = "";
    out.push(entry);
  }
  return out;
}

function normalizeState(raw) {
  if (!raw || typeof raw !== "object") return emptyState();
  const items = normalizeItems(raw.items ?? raw.todos);
  return {
    version: 1,
    revision: Number.isFinite(Number(raw.revision)) ? Math.max(0, Math.trunc(Number(raw.revision))) : 0,
    updatedAt: Number.isFinite(Number(raw.updatedAt)) ? Number(raw.updatedAt) : Date.now(),
    items,
  };
}

function stateFromBranch(ctx) {
  let fromCustom = null;
  let fromTool = null;
  let branch = [];
  try {
    branch = ctx.sessionManager.getBranch?.() ?? [];
  } catch {
    branch = [];
  }
  for (let i = branch.length - 1; i >= 0; i -= 1) {
    const entry = branch[i];
    if (!entry || typeof entry !== "object") continue;
    const customType = entry.customType ?? entry.custom_type ?? (entry.type === "custom" ? entry.data?.customType : undefined);
    if (
      (entry.type === "custom" || entry.type === CUSTOM_TYPE) &&
      (customType === CUSTOM_TYPE || entry.type === CUSTOM_TYPE)
    ) {
      fromCustom = normalizeState(entry.data ?? entry);
      break;
    }
    if (!fromTool && entry.type === "message" && entry.message?.role === "toolResult" && entry.message?.toolName === "todowrite") {
      const details = entry.message.details;
      if (details && (Array.isArray(details.todos) || Array.isArray(details.items))) {
        fromTool = normalizeState({ items: details.todos ?? details.items, revision: details.revision });
      }
    }
    if (fromCustom && fromTool) break;
  }
  return fromCustom ?? fromTool ?? emptyState();
}

export default function (pi) {
  let state = emptyState();

  function persist(force = false) {
    state.revision += 1;
    state.updatedAt = Date.now();
    if (typeof pi.appendEntry === "function") {
      pi.appendEntry(CUSTOM_TYPE, {
        version: 1,
        revision: state.revision,
        updatedAt: state.updatedAt,
        items: state.items.map((item) => ({ ...item })),
      });
    }
    return state;
  }

  function reload(ctx) {
    state = stateFromBranch(ctx);
    return state;
  }

  function summary(stateValue = state) {
    const done = stateValue.items.filter((t) => t.status === "completed").length;
    const active = stateValue.items.filter((t) => t.status === "in_progress").length;
    return `${stateValue.items.length} todos · ${done} completed${active ? ` · ${active} in progress` : ""}`;
  }

  function lines(stateValue = state) {
    return stateValue.items
      .map((item) => {
        const mark = item.status === "completed" ? "x" : item.status === "in_progress" ? ">" : " ";
        const pri = item.priority ? ` [${item.priority}]` : "";
        return `[${mark}] #${item.id} ${item.content}${pri}`;
      })
      .join("\n");
  }

  function find(id) {
    const key = String(id ?? "");
    return state.items.find((item) => item.id === key);
  }

  function nextId() {
    let n = 1;
    const used = new Set(state.items.map((item) => item.id));
    while (used.has(String(n))) n += 1;
    return String(n);
  }

  function applyOp(args) {
    const op = args && typeof args === "object" ? args : {};
    const kind = String(op.op ?? op.action ?? "list").toLowerCase();
    switch (kind) {
      case "list":
        return;
      case "add": {
        const content = cleanText(op.content ?? op.text);
        if (!content) throw new Error("content required");
        if (state.items.length >= MAX_ITEMS) throw new Error("todo list is full");
        state.items.push({
          id: op.id ? cleanText(op.id, 64) : nextId(),
          content,
          status: normalizeStatus(op.status),
          priority: normalizePriority(op.priority),
        });
        break;
      }
      case "update": {
        const item = find(op.id);
        if (!item) throw new Error(`unknown todo ${op.id}`);
        if (op.content !== undefined) {
          const content = cleanText(op.content);
          if (!content) throw new Error("content cannot be empty");
          item.content = content;
        }
        if (op.status !== undefined) item.status = normalizeStatus(op.status);
        if (op.priority !== undefined) item.priority = normalizePriority(op.priority);
        break;
      }
      case "toggle":
      case "complete":
      case "uncomplete": {
        const item = find(op.id);
        if (!item) throw new Error(`unknown todo ${op.id}`);
        if (kind === "complete") item.status = "completed";
        else if (kind === "uncomplete") item.status = "pending";
        else item.status = item.status === "completed" ? "pending" : "completed";
        break;
      }
      case "in_progress": {
        const item = find(op.id);
        if (!item) throw new Error(`unknown todo ${op.id}`);
        item.status = "in_progress";
        break;
      }
      case "remove": {
        const before = state.items.length;
        state.items = state.items.filter((item) => item.id !== String(op.id ?? ""));
        if (state.items.length === before) throw new Error(`unknown todo ${op.id}`);
        break;
      }
      case "clear":
        state.items = [];
        break;
      case "clear_completed":
        state.items = state.items.filter((item) => item.status !== "completed");
        break;
      case "reorder": {
        const ids = Array.isArray(op.ids) ? op.ids.map(String) : [];
        const ordered = [];
        for (const id of ids) {
          const item = state.items.find((it) => it.id === id);
          if (item && !ordered.includes(item)) ordered.push(item);
        }
        for (const item of state.items) if (!ordered.includes(item)) ordered.push(item);
        state.items = ordered;
        break;
      }
      case "replace": {
        state.items = normalizeItems(op.todos ?? op.items ?? []);
        break;
      }
      default:
        throw new Error(`unknown todo op ${kind}`);
    }
  }

  pi.on("session_start", async (_event, ctx) => reload(ctx));
  pi.on("session_tree", async (_event, ctx) => reload(ctx));
  pi.on("session_compact", async (_event, _ctx) => {
    // Checkpoint the current list after compaction, even when unchanged, so the branch always
    // has a post-compaction snapshot and the panel keeps its progress.
    persist(true);
  });

  pi.on("before_agent_start", async (event) => {
    const list = state.items.length ? `\n\n${lines()}` : "";
    const guidance =
      "## Todo list (pi-rune)\nUse the `todowrite` tool to plan multi-step work and keep it current: set one item `in_progress` before working on it and mark items `completed` immediately when done. Always send the full list." +
      (state.items.length && state.items.some((item) => item.status !== "completed")
        ? `\nCurrent todo list (${summary()}):${list}`
        : "");
    return { systemPrompt: `${event.systemPrompt ?? ""}\n\n${guidance}` };
  });

  pi.registerTool({
    name: "todowrite",
    label: "Todo",
    description:
      "Create or update the session todo list. Send the complete list every time; status is pending, in_progress, or completed.",
    promptSnippet:
      "Manage the session todo list with the full list of {id, content, status, priority} items",
    parameters: {
      type: "object",
      properties: {
        todos: {
          type: "array",
          items: {
            type: "object",
            properties: {
              id: { type: "string" },
              content: { type: "string" },
              status: { type: "string", enum: STATUSES },
              priority: { type: "string", enum: PRIORITIES },
            },
            required: ["content", "status"],
          },
        },
      },
      required: ["todos"],
    },
    async execute(_toolCallId, params) {
      const items = normalizeItems(params?.todos ?? []);
      const before = JSON.stringify(state.items);
      state.items = items;
      if (before !== JSON.stringify(items) || state.revision === 0) persist();
      return {
        content: [
          {
            type: "text",
            text: `Updated todo list (${summary()}):\n${lines() || "(empty)"}`,
          },
        ],
        details: { todos: state.items.map((item) => ({ ...item })), revision: state.revision },
      };
    },
  });

  pi.registerCommand("pi-rune-todo", {
    description: "Internal todo update channel for pi-rune",
    handler: async (args, ctx) => {
      let op;
      try {
        op = args && args.trim() ? JSON.parse(args) : { op: "list" };
      } catch (error) {
        ctx.ui.notify(`Todo: invalid request (${error?.message ?? error})`, "error");
        return;
      }
      try {
        applyOp(op);
        if (String(op.op ?? op.action ?? "list").toLowerCase() !== "list") persist();
      } catch (error) {
        ctx.ui.notify(`Todo: ${error?.message ?? error}`, "error");
      }
    },
  });

  pi.registerCommand("todos", {
    description: "Show the current todo list",
    handler: async (_args, ctx) => {
      const body = state.items.length ? `${summary()}\n${lines()}` : "No todos";
      ctx.ui.notify(body, "info");
    },
  });
}
