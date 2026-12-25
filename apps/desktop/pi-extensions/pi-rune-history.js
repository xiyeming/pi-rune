// pi-rune context self-inspection: find exact words after compaction (and read full turns).
//
// Scope is deliberately strict: `session: "current"` reads only `ctx.sessionManager.getSessionFile()`;
// `session: "parent"` reads only the `parentSession` recorded in that file's header (the immediate
// handoff parent). There is NO arbitrary-path parameter, so the model cannot use these tools to
// read unrelated sessions from other projects. All JSONL parsing/matching functions are exported
// pure functions so they can be tested directly with Node on fixture files.

import { readFileSync, existsSync } from "node:fs";

export function parseJsonl(text) {
  const out = [];
  const lines = String(text ?? "").split("\n");
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!line) continue;
    try {
      const obj = JSON.parse(line);
      if (obj && typeof obj === "object") out.push({ obj, line: i + 1 });
    } catch {
      // Tolerate a partially written last line while pi is appending.
    }
  }
  return out;
}

export function sessionHeader(entries) {
  const found = entries.find((e) => e.obj?.type === "session");
  return found ? found.obj : null;
}

export function branchIdsFor(entries) {
  const byId = new Map();
  for (const { obj } of entries) {
    if (obj && obj.id) byId.set(obj.id, obj);
  }
  let leaf = null;
  for (const { obj } of entries) {
    if (obj && obj.id) leaf = obj;
  }
  const ids = new Set();
  let cur = leaf;
  let guard = 0;
  while (cur && guard++ < 200000) {
    if (ids.has(cur.id)) break;
    ids.add(cur.id);
    cur = cur.parentId ? byId.get(cur.parentId) : null;
  }
  return ids;
}

export function contextIdsFor(entries, branchIds) {
  const ordered = entries.filter((e) => branchIds.has(e.obj?.id));
  const compactIdx = (() => {
    for (let i = ordered.length - 1; i >= 0; i--) {
      if (ordered[i].obj?.type === "compaction") return i;
    }
    return -1;
  })();
  if (compactIdx < 0) return new Set(branchIds);
  const last = ordered[compactIdx].obj;
  const keepFrom = last.firstKeptEntryId;
  const keepIdx = keepFrom ? ordered.findIndex((e) => e.obj.id === keepFrom) : -1;
  const ids = new Set([last.id]);
  for (let i = compactIdx + 1; i < ordered.length; i++) ids.add(ordered[i].obj.id);
  if (keepIdx >= 0 && keepIdx < compactIdx) {
    for (let i = keepIdx; i < compactIdx; i++) ids.add(ordered[i].obj.id);
  }
  return ids;
}

function blocksText(content, { includeThinking = false, includeTools = true } = {}) {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  const parts = [];
  for (const b of content) {
    if (!b || typeof b !== "object") continue;
    if (b.type === "text" && typeof b.text === "string") parts.push(b.text);
    else if (b.type === "thinking" && includeThinking && typeof b.thinking === "string") parts.push(`[thinking] ${b.thinking}`);
    else if (b.type === "toolCall" && includeTools) {
      let args = "";
      try { args = JSON.stringify(b.arguments ?? {}); } catch { args = String(b.arguments ?? ""); }
      if (args.length > 600) args = args.slice(0, 600) + "…";
      parts.push(`[tool ${b.name}] ${args}`);
    }
  }
  return parts.join("\n");
}

export function entryText(entry, opts = {}) {
  const includeThinking = opts.includeThinking === true;
  const includeTools = opts.includeTools !== false;
  switch (entry.type) {
    case "message": {
      const m = entry.message || {};
      const role = m.role;
      if (role === "system") {
        return opts.role === "system" ? blocksText(m.content, { includeThinking: false, includeTools: false }) : "";
      }
      if (role === "user") {
        if (opts.role && opts.role !== "all" && opts.role !== "user") return "";
        return blocksText(m.content, { includeTools: false });
      }
      if (role === "assistant") {
        if (opts.role && opts.role !== "all" && opts.role !== "assistant") return "";
        return blocksText(m.content, { includeThinking, includeTools });
      }
      if (role === "toolResult") {
        if (opts.role && opts.role !== "all" && opts.role !== "tool" && opts.role !== "toolResult") return "";
        return blocksText(m.content, { includeTools: false });
      }
      return "";
    }
    case "compaction":
    case "branch_summary":
      if (opts.role && opts.role !== "all" && opts.role !== "summary") return "";
      return typeof entry.summary === "string" ? `[summary] ${entry.summary}` : "";
    case "custom_message":
      if (opts.role && opts.role !== "all" && opts.role !== "custom") return "";
      return typeof entry.content === "string" ? entry.content : blocksText(entry.content, { includeTools: false });
    default:
      return "";
  }
}

function roleLabel(entry) {
  if (entry.type === "message") return entry.message?.role || "message";
  if (entry.type === "compaction" || entry.type === "branch_summary") return "summary";
  if (entry.type === "custom_message") return "custom";
  return entry.type || "entry";
}

function excerptAround(text, queryLower, rawQueryLower, maxLen = 360) {
  const lower = text.toLowerCase();
  let idx = lower.indexOf(rawQueryLower);
  let matchLen = rawQueryLower.length;
  if (idx < 0) {
    // Multi-token AND match: center on first matching token.
    for (const tok of queryLower.split(/\s+/).filter(Boolean)) {
      const p = lower.indexOf(tok);
      if (p >= 0) { idx = p; matchLen = tok.length; break; }
    }
  }
  if (idx < 0) idx = 0;
  const half = Math.max(40, Math.floor((maxLen - matchLen) / 2));
  const start = Math.max(0, idx - half);
  const end = Math.min(text.length, idx + matchLen + half);
  return (start > 0 ? "…" : "") + text.slice(start, end).replace(/\s+/g, " ").trim() + (end < text.length ? "…" : "");
}

export function searchEntries(entries, opts = {}) {
  const query = String(opts.query ?? "").trim();
  if (!query) throw new Error("query must not be empty");
  const caseSensitive = opts.caseSensitive === true;
  const rawQuery = caseSensitive ? query : query.toLowerCase();
  const tokens = caseSensitive ? query.split(/\s+/).filter(Boolean) : query.toLowerCase().split(/\s+/).filter(Boolean);
  const limit = Math.max(1, Math.min(50, Math.floor(Number(opts.limit) || 12)));
  const branchIds = opts.branchIds instanceof Set ? opts.branchIds : branchIdsFor(entries);
  const contextIds = opts.contextIds instanceof Set ? opts.contextIds : null;
  const scope = opts.scope === "all" ? "all" : "branch";
  const hits = [];
  for (const { obj, line } of entries) {
    if (scope === "branch" && !branchIds.has(obj.id)) continue;
    const text = entryText(obj, opts);
    if (!text) continue;
    const hay = caseSensitive ? text : text.toLowerCase();
    const matched = rawQuery && (hay.includes(rawQuery) || tokens.every((t) => hay.includes(t)));
    if (!matched) continue;
    const role = roleLabel(obj);
    hits.push({
      line,
      id: obj.id || "",
      role,
      timestamp: obj.timestamp || obj.message?.timestamp || null,
      onBranch: branchIds.has(obj.id),
      compactedOut: contextIds ? contextIds.size > 0 && !contextIds.has(obj.id) : false,
      excerpt: excerptAround(text, query.toLowerCase(), rawQuery),
      fullLen: text.length,
    });
  }
  // Most recent hits first is most useful after compaction.
  hits.reverse();
  const total = hits.length;
  const shown = hits.slice(0, limit);
  const compactedCount = hits.filter((h) => h.compactedOut).length;
  const lines = shown.map((h) =>
    `- line=${h.line} id=${h.id || "-"} [${h.role}]${h.compactedOut ? " [COMPACTED-OUT of current context]" : ""} (chars=${h.fullLen}): ${h.excerpt}`,
  );
  const summary = total
    ? `Found ${total} matching ${scope === "all" ? "session-file" : "current-branch"} entries (${shown.length} shown${limit < total ? ", increase limit for more" : ""}; ${compactedCount} outside current context window due to compaction). Use history_read({ line }) to read full surrounding turns.`
    : `No matches for "${query}" in ${scope === "all" ? "the session file" : "the current branch"} (role=${opts.role || "all"}). Try shorter/different keywords or scope="all".`;
  return { summary, matches: shown, total, text: `${summary}\n${lines.join("\n")}`.trim() };
}

export function readAround(entries, opts = {}) {
  const branchIds = opts.branchIds instanceof Set ? opts.branchIds : branchIdsFor(entries);
  const readable = entries.filter((e) => {
    const t = entryText(e.obj, { role: "all", includeThinking: false, includeTools: true });
    return t && (opts.scope === "all" || branchIds.has(e.obj.id) || e.obj.id === opts.entryId);
  });
  let pos = -1;
  if (opts.line != null) {
    const lineNum = Number(opts.line);
    pos = readable.findIndex((r) => r.line === lineNum);
    if (pos < 0) {
      // Line exists in file but outside default role filter: find raw index.
      const rawPos = entries.findIndex((r) => r.line === lineNum);
      if (rawPos >= 0) {
        // Build readable view including that exact target line.
        const targetObj = entries[rawPos];
        pos = readable.push(targetObj) - 1;
      }
    }
  } else if (opts.entryId) {
    pos = readable.findIndex((r) => r.obj.id === String(opts.entryId));
  }
  if (pos < 0) {
    return { text: `Entry not found (line=${opts.line ?? "-"} entryId=${opts.entryId ?? "-"}). Use history_search first to get valid line numbers.`, found: false };
  }
  const before = Math.max(0, Math.min(10, Math.floor(Number(opts.before) || 0)));
  const after = Math.max(0, Math.min(20, opts.after != null ? Math.floor(Number(opts.after)) : 3));
  const start = Math.max(0, pos - before);
  const end = Math.min(readable.length, pos + after + 1);
  const maxChars = Math.max(2000, Math.min(60000, Math.floor(Number(opts.maxChars) || 18000)));
  const perEntryCap = Math.min(8000, maxChars);
  const out = [];
  let used = 0;
  let truncated = false;
  for (let i = start; i < end; i++) {
    const { obj, line } = readable[i];
    let body = entryText(obj, { role: "all", includeThinking: false, includeTools: true });
    if (body.length > perEntryCap) body = body.slice(0, perEntryCap) + `\n…[truncated ${body.length - perEntryCap} chars]`;
    const block = `[line ${line} | id=${obj.id || "-"} | ${roleLabel(obj)}${line === Number(opts.line) ? " ← target" : ""}]\n${body}`;
    if (used + block.length > maxChars && out.length) { truncated = true; break; }
    out.push(block);
    used += block.length;
  }
  const header = `Context lines ${start + 1}–${end} around target (session scope, pre-compaction messages included):`;
  const footer = end < readable.length || truncated ? "\n(更多上下文请调大 after/before 或 maxChars，或用 history_search 精确定位)" : "";
  return { text: `${header}\n\n${out.join("\n\n")}${footer}`, found: true, shown: out.length };
}

function readSessionFileFor(ctx, sessionOpt) {
  const target = sessionOpt === "parent" ? "parent" : "current";
  const curFile = ctx?.sessionManager?.getSessionFile?.();
  if (!curFile) throw new Error("session is ephemeral (not saved to a file yet); nothing on disk to search");
  let file = curFile;
  if (target === "parent") {
    const curEntries = parseJsonl(readFileSync(curFile, "utf8"));
    const parent = sessionHeader(curEntries)?.parentSession;
    if (!parent || typeof parent !== "string" || !parent.endsWith(".jsonl")) {
      throw new Error("current session has no recorded parentSession (it was not created by handoff)");
    }
    file = parent;
  }
  if (!existsSync(file)) throw new Error(`session file not found: ${file}`);
  const raw = readFileSync(file, "utf8");
  const entries = parseJsonl(raw);
  let branchIds = null;
  let contextIds = null;
  if (target === "current") {
    const br = ctx?.sessionManager?.getBranch?.();
    if (Array.isArray(br) && br.length) branchIds = new Set(br.map((e) => e.id).filter(Boolean));
    const ctxEntries = ctx?.sessionManager?.buildContextEntries?.();
    if (Array.isArray(ctxEntries) && ctxEntries.length) contextIds = new Set(ctxEntries.map((e) => e.id).filter(Boolean));
  }
  return { file, entries, branchIds, contextIds, target };
}

function okText(text, details = {}) {
  return { content: [{ type: "text", text }], details };
}

export default function (pi) {
  pi.registerTool({
    name: "history_search",
    label: "Search session history",
    description:
      "Search exact wording in this session's full history (including messages summarized out by compaction that are no longer in your context window). Results are marked [COMPACTED-OUT of current context] when compaction removed them from context. Use history_read with a result's line number to read the full message. Only reads the current session file (or its immediate handoff parent with session='parent').",
    promptSnippet: "Search pre-compaction exact words in this session (or its handoff parent)",
    parameters: {
      type: "object",
      properties: {
        query: { type: "string", description: "Exact phrase or keywords (space-separated words are AND-matched)" },
        role: { type: "string", enum: ["all", "user", "assistant", "tool", "summary"], description: "Filter by role (default all; skips system prompts)" },
        scope: { type: "string", enum: ["branch", "all"], description: "branch = current active branch (default), all = all branches in session file" },
        session: { type: "string", enum: ["current", "parent"], description: "current session (default) or immediate handoff parent session" },
        limit: { type: "number", description: "Max matches to return (default 12, max 50)" },
        includeTools: { type: "boolean", description: "Include assistant tool call names/args in matching (default true)" },
      },
      required: ["query"],
    },
    async execute(_id, params, _signal, _onUpdate, ctx) {
      const { file, entries, branchIds, contextIds } = readSessionFileFor(ctx, params?.session);
      const branch = branchIds || branchIdsFor(entries);
      const ctxIds = contextIds || contextIdsFor(entries, branch);
      const res = searchEntries(entries, {
        query: params?.query,
        role: params?.role || "all",
        scope: params?.scope || "branch",
        limit: params?.limit,
        includeTools: params?.includeTools !== false,
        branchIds: branch,
        contextIds: ctxIds,
      });
      return okText(`${res.text}\n(session: ${file})`, { total: res.total, matches: res.matches });
    },
  });

  pi.registerTool({
    name: "history_read",
    label: "Read session turns",
    description:
      "Read full verbatim messages around a line/entry found via history_search (or read from the tail by omitting line to get recent turns). Useful to recover exact user requirements or code snippets lost to compaction. session='parent' reads the immediate handoff parent session.",
    promptSnippet: "Read full messages around a history_search line result",
    parameters: {
      type: "object",
      properties: {
        line: { type: "number", description: "JSONL line number from a history_search result" },
        entryId: { type: "string", description: "Alternative: session entry id from history_search" },
        before: { type: "number", description: "Number of messages before target to include (default 0)" },
        after: { type: "number", description: "Number of messages after target to include (default 3)" },
        maxChars: { type: "number", description: "Total character budget (default 18000, max 60000)" },
        session: { type: "string", enum: ["current", "parent"], description: "current session (default) or immediate handoff parent session" },
      },
    },
    async execute(_id, params, _signal, _onUpdate, ctx) {
      const { file, entries, branchIds } = readSessionFileFor(ctx, params?.session);
      // With no target specified, read the most recent N messages.
      if (params?.line == null && !params?.entryId) {
        const branch = branchIds || branchIdsFor(entries);
        const tail = entries.filter((e) => branch.has(e.obj.id) && entryText(e.obj, { role: "all" })).slice(-8);
        const lines = tail.map((e) => `[line ${e.line} | ${roleLabel(e.obj)}]\n${entryText(e.obj, { role: "all" }).slice(0, 3000)}`).join("\n\n");
        return okText(`Recent session messages:\n\n${lines || "(none yet)"}`, {});
      }
      const res = readAround(entries, {
        line: params?.line,
        entryId: params?.entryId,
        before: params?.before,
        after: params?.after,
        maxChars: params?.maxChars,
        scope: "all",
        branchIds,
      });
      return okText(`${res.text}\n(session: ${file})`, { found: res.found });
    },
  });
}
