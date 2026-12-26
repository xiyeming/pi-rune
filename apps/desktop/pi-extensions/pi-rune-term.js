// pi-rune shared persistent terminals (tmux-backed).
//
// Human terminal tabs in pi-client attach to `pirune-*` tmux sessions; these tools let the agent
// open, type into, read and stop those SAME sessions. Sessions are restricted by a strict name
// prefix + character whitelist, and every tmux call uses an argv array (no shell string eval).

import { execFileSync } from "node:child_process";
import { statSync } from "node:fs";

const PREFIX = "pirune-";
const VALID_SESSION = /^pirune-[A-Za-z0-9_-]{1,48}$/;
const VALID_KEY = /^(Enter|C-[A-Za-z]|C-Space|M-[A-Za-z]|Tab|BTab|Escape|Space|Up|Down|Left|Right|Home|End|BSpace|DC|F([1-9]|1[0-2])|[A-Za-z0-9])$/;

function sleep(ms) {
  return new Promise((r) => setTimeout(r, Math.max(0, Math.min(20000, ms))));
}

function tmux(args, allowError = false) {
  try {
    return execFileSync("tmux", args, {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
      timeout: 10000,
      maxBuffer: 4 * 1024 * 1024,
    });
  } catch (error) {
    if (allowError) return String(error?.stdout ?? "") || String(error?.stderr ?? "") || "";
    const raw = String(error?.stderr ?? error?.message ?? error).slice(0, 400);
    if (error?.code === "ENOENT" || /ENOENT|not found/i.test(raw)) {
      throw new Error("tmux is not installed on this host. Shared persistent terminals need tmux (Linux/macOS or WSL on Windows); use the standard bash tool or local terminal instead.");
    }
    throw new Error(`tmux failed: ${raw}`);
  }
}

function requireSession(value) {
  const name = String(value ?? "");
  if (!VALID_SESSION.test(name)) {
    throw new Error(`invalid pi-rune terminal session name (expected pirune-…): ${name}`);
  }
  return name;
}

function listInfo() {
  const out = tmux(["list-sessions", "-F", "#{session_name}\t#{session_attached}\t#{session_windows}"], true);
  const paneOut = tmux(["list-panes", "-a", "-F", "#{session_name}\t#{pane_current_path}\t#{pane_current_command}"], true);
  const panes = new Map();
  for (const line of paneOut.split("\n")) {
    const parts = line.split("\t");
    if (parts.length >= 3 && !panes.has(parts[0])) panes.set(parts[0], { cwd: parts[1], cmd: parts[2] });
  }
  const rows = [];
  for (const line of out.split("\n")) {
    if (!line.trim()) continue;
    const [name, attached, windows] = line.split("\t");
    if (!VALID_SESSION.test(name)) continue;
    const p = panes.get(name) || { cwd: "", cmd: "" };
    rows.push({ session: name, attached: Number(attached) || 0, windows: Number(windows) || 1, cwd: p.cwd, command: p.cmd });
  }
  return rows;
}

function capture(session, lines) {
  const n = Math.max(10, Math.min(2000, Math.floor(Number(lines) || 120)));
  const raw = tmux(["capture-pane", "-p", "-t", session, "-S", `-${n}`], true);
  const out = raw.replace(/\r/g, "").split("\n");
  while (out.length && out[out.length - 1].trim() === "") out.pop();
  return out.join("\n");
}

function textResult(text, details = {}) {
  return { content: [{ type: "text", text }], details };
}

export default function (pi) {
  pi.registerTool({
    name: "term_list",
    label: "Terminals (shared)",
    description:
      "List persistent shared terminal sessions (tmux sessions named pirune-*) shared between you and the user in pi-rune. Sessions with attached > 0 are visible in the user's terminal panel. Requires tmux on the host running pi.",
    promptSnippet: "List shared tmux terminals (pirune-*) visible to both you and the user",
    parameters: { type: "object", properties: {} },
    async execute() {
      const rows = listInfo();
      if (!rows.length) return textResult("No shared terminals open yet. Use term_open to start one.");
      const body = rows.map((r) => `${r.session}  attached=${r.attached}  cwd=${r.cwd}  running=${r.command}`).join("\n");
      return textResult(body, { sessions: rows });
    },
  });

  pi.registerTool({
    name: "term_open",
    label: "Open shared terminal",
    description:
      "Create (or attach to) a persistent shared terminal session (tmux) visible in the user's pi-rune terminal panel, optionally typing an initial command. Survives client UI detaches. Returns the session id for term_send/term_read.",
    promptSnippet: "Open a shared persistent terminal (pirune-*) for long-running dev servers or interactive programs",
    parameters: {
      type: "object",
      properties: {
        name: { type: "string", description: "Optional short slug (letters/digits/dash/underscore); prefixed with pirune- automatically" },
        cwd: { type: "string", description: "Working directory for the new session (defaults to session cwd)" },
        command: { type: "string", description: "Optional command to type and press Enter into the terminal after opening" },
        waitMs: { type: "number", description: "How long to wait after command before capturing output (default 1200ms)" },
      },
    },
    async execute(_id, params, _signal, _onUpdate, ctx) {
      const slug = String(params?.name ?? "").replace(/[^A-Za-z0-9_-]/g, "").slice(0, 28);
      const session = slug ? `${PREFIX}${slug}` : `${PREFIX}agent-${Math.random().toString(36).slice(2, 8)}`;
      if (!VALID_SESSION.test(session)) throw new Error(`invalid session name ${session}`);
      let cwd = String(params?.cwd ?? "").trim();
      if (!cwd) cwd = ctx?.cwd || ctx?.sessionManager?.getCwd?.() || process.cwd();
      try {
        if (!statSync(cwd).isDirectory()) throw new Error("not a directory");
      } catch {
        throw new Error(`cwd is not a directory: ${cwd}`);
      }
      const existed = execHas(session);
      if (!execHas(session)) {
        tmux(["new-session", "-d", "-s", session, "-x", "120", "-y", "32", "-c", cwd]);
      }
      const target = `${session}:0`;
      tmux(["set-option", "-t", target, "status", "off"], true);
      tmux(["set-option", "-t", target, "history-limit", "5000"], true);
      const cmd = String(params?.command ?? "").trim();
      if (cmd) {
        tmux(["send-keys", "-t", session, "-l", cmd]);
        tmux(["send-keys", "-t", session, "Enter"]);
      }
      await sleep(Number(params?.waitMs) || (cmd ? 1200 : 300));
      const snap = capture(session, 80);
      return textResult(
        `${existed ? "Attached existing" : "Created"} shared terminal ${session} (cwd ${cwd}). It appears as a terminal tab in pi-rune.\n--- screen ---\n${snap || "(empty)"}`,
        { session, cwd, created: !existed },
      );
    },
  });

  pi.registerTool({
    name: "term_send",
    label: "Send to shared terminal",
    description:
      "Type literal text and/or tmux key names (Enter, C-c, Tab, Escape, Up…) into a shared pirune-* terminal and return the updated screen. Use text for typing a command and enter=true (or keys=['Enter']) to submit it.",
    promptSnippet: "Send keys/text to a shared terminal and read the resulting screen",
    parameters: {
      type: "object",
      properties: {
        session: { type: "string", description: "Shared terminal session name from term_open or term_list (pirune-…)" },
        text: { type: "string", description: "Literal text to type (not auto-submitted unless enter=true)" },
        keys: { type: "array", items: { type: "string" }, description: "Special keys, e.g. ['Enter'] or ['C-c'] or ['Up', 'Enter']" },
        enter: { type: "boolean", description: "Press Enter after sending text" },
        waitMs: { type: "number", description: "Wait after sending before reading screen (default 800ms)" },
      },
      required: ["session"],
    },
    async execute(_id, params) {
      const session = requireSession(params?.session);
      if (!execHas(session)) throw new Error(`shared terminal ${session} does not exist`);
      const text = params?.text != null ? String(params.text) : "";
      if (text) tmux(["send-keys", "-t", session, "-l", text]);
      const keys = Array.isArray(params?.keys) ? params.keys.map(String) : [];
      for (const k of keys) {
        if (!VALID_KEY.test(k)) throw new Error(`unsupported key name: ${k}`);
      }
      if (keys.length) tmux(["send-keys", "-t", session, ...keys]);
      if (params?.enter) tmux(["send-keys", "-t", session, "Enter"]);
      await sleep(Number(params?.waitMs) || 800);
      const snap = capture(session, 100);
      return textResult(`--- ${session} screen ---\n${snap}`, { session });
    },
  });

  pi.registerTool({
    name: "term_read",
    label: "Read shared terminal",
    description: "Capture the current plain-text screen (plus recent scrollback lines) of a shared pirune-* terminal without sending anything.",
    promptSnippet: "Read the current screen of a shared terminal",
    parameters: {
      type: "object",
      properties: {
        session: { type: "string" },
        lines: { type: "number", description: "Lines of scrollback+screen to capture (default 120, max 2000)" },
      },
      required: ["session"],
    },
    async execute(_id, params) {
      const session = requireSession(params?.session);
      if (!execHas(session)) throw new Error(`shared terminal ${session} does not exist`);
      const snap = capture(session, params?.lines);
      return textResult(snap || "(empty screen)", { session });
    },
  });

  pi.registerTool({
    name: "term_kill",
    label: "Stop shared terminal",
    description: "Terminate a shared pirune-* terminal session completely (kills the shell/program inside). Use only when finished with it; closing a tab by the user only detaches it.",
    parameters: {
      type: "object",
      properties: { session: { type: "string" } },
      required: ["session"],
    },
    async execute(_id, params) {
      const session = requireSession(params?.session);
      tmux(["kill-session", "-t", session], true);
      return textResult(`Stopped shared terminal ${session}.`, { session });
    },
  });
}

function execHas(session) {
  try {
    execFileSync("tmux", ["has-session", "-t", session], { stdio: ["ignore", "pipe", "pipe"], timeout: 5000 });
    return true;
  } catch {
    return false;
  }
}
