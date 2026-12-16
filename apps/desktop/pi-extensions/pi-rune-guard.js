// pi-rune built-in permission guard.
//
// Loaded by pi-rune through `pi -e <path>`; it is not installed into ~/.pi/agent. Rules live in
// `$PI_RUNE_GUARD_CONFIG` (defaults to `~/.config/pi-rune/permissions.json`):
//
//   { "mode": "off" | "smart" | "strict", "allow": ["bash:git push", "write:/abs/path", ...] }
//
// Smart asks before destructive commands, writes/reads outside the workspace or into sensitive
// locations, and MCP/custom tools whose annotations look destructive or open-world. Strict asks
// before every tool call and every `!` command. Approval is a guardrail, not a sandbox; use the
// bubblewrap profile in Settings › Security for an OS boundary.

import { readFileSync, writeFileSync, renameSync, mkdirSync } from "node:fs";
import { basename, dirname, isAbsolute, relative, resolve } from "node:path";
import { homedir } from "node:os";

const CONFIG_PATH = process.env.PI_RUNE_GUARD_CONFIG || resolve(homedir(), ".config", "pi-rune", "permissions.json");
const CHOICES = ["Allow once", "Allow for this session", "Always allow", "Deny"];
const DANGEROUS = [
  /\brm\s+(-[a-zA-Z]*[rf][a-zA-Z]*|--recursive|--force)/i,
  /\bsudo\b/i,
  /\bsu\s+-?\b/i,
  /\bdoas\b/i,
  /\b(chmod|chown)\b[^\n]*777/i,
  /\bmkfs(\.|\s)/i,
  /\bdd\b[^\n]*\bof=\/dev\//i,
  /\b(curl|wget)\b[^\n]*\|\s*(ba|z|da)?sh\b/i,
  /\bgit\s+push\b[^\n]*(-f\b|--force)/i,
  /\b(shutdown|reboot|halt|poweroff)\b/i,
  /\b(pkill|killall)\b/i,
  /\b(crontab|systemctl|launchctl)\b/i,
  /:\(\)\s*\{.*\};\s*:/,
  />\s*\/dev\/sd[a-z]/i,
  // Windows / PowerShell
  /\b(remove-item|ri|del|erase|rd|rmdir)\b[^\n]*(-recurse|-r\b|\/s\b)/i,
  /\bformat\s+[a-z]:/i,
  /\b(diskpart|bcdedit|taskkill|takeown)\b/i,
  /\breg\s+delete\b/i,
  /\bnet\s+user\b/i,
  /\bicacls\b[^\n]*\/grant/i,
  /\b(iex|invoke-expression)\b/i,
  /\bstart-process\b[^\n]*-verb\s+runas/i,
  /\b(powershell|pwsh)\b[^\n]*-(enc|encodedcommand)\b/i,
  /\b(curl|wget|irm|invoke-webrequest)\b[^\n]*\|\s*(iex|invoke-expression|powershell|pwsh)\b/i,
  /\bset-executionpolicy\b/i,
];
const SENSITIVE_MENTIONS = [
  /\.ssh([\\/]|\b)/i,
  /\.aws([\\/]|\b)/i,
  /\.gnupg([\\/]|\b)/i,
  /auth\.json\b/i,
  /\.pi[\\/]agent([\\/]|\b)/i,
  /\.config[\\/]pi-rune([\\/]|\b)/i,
  /(^|[\s"'`=:])[^\s"'`]*\.env(\.[a-z0-9_-]+)?(\b|$)/i,
  /\/etc\/(shadow|sudoers|passwd)\b/i,
  /[a-z]:\\windows\\system32\\config\b/i,
  /id_(rsa|ed25519|ecdsa)\b/i,
  /appdata[\\/](roaming|local)[\\/](microsoft[\\/]credentials|google[\\/]chrome|mozilla)/i,
];
const SENSITIVE_PATHS = [
  ".ssh", ".aws", ".gnupg", ".pi", ".config/pi-rune", ".docker", ".kube", ".netrc", ".git-credentials",
];

const sessionAllowed = new Set();

function loadConfig() {
  try {
    const parsed = JSON.parse(readFileSync(CONFIG_PATH, "utf8"));
    const mode = ["off", "smart", "strict"].includes(parsed.mode) ? parsed.mode : "smart";
    const allow = Array.isArray(parsed.allow) ? parsed.allow.filter((item) => typeof item === "string") : [];
    return { mode, allow };
  } catch {
    return { mode: "smart", allow: [] };
  }
}

function saveAlways(key) {
  try {
    const config = loadConfig();
    if (!config.allow.includes(key)) config.allow.push(key);
    mkdirSync(dirname(CONFIG_PATH), { recursive: true });
    const body = JSON.stringify({ mode: config.mode, allow: config.allow }, null, 2) + "\n";
    try {
      const temp = CONFIG_PATH + ".tmp";
      writeFileSync(temp, body);
      renameSync(temp, CONFIG_PATH);
    } catch {
      // Some sandboxes allow modifying this file but not creating siblings.
      writeFileSync(CONFIG_PATH, body);
    }
  } catch {
    // A failed write only loses the persistent grant; the current call is still approved once.
  }
}

function wildcardMatch(pattern, value) {
  if (pattern === value) return true;
  if (!pattern.includes("*")) return false;
  const escaped = pattern.replace(/[.+?^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*");
  return new RegExp("^" + escaped + "$").test(value);
}

function allowedByConfig(config, keys) {
  for (const rule of config.allow) {
    for (const key of keys) {
      if (wildcardMatch(rule, key)) return true;
    }
  }
  return false;
}

async function approve(ctx, config, { key, keys, title, message }) {
  const allKeys = keys && keys.length > 0 ? keys : [key];
  if (sessionAllowed.has(key) || allowedByConfig(config, allKeys)) return true;
  if (!ctx.hasUI) return false;
  const choice = await ctx.ui.select(`${title}\n\n${message}`, CHOICES, { blockedKind: "permission" });
  if (choice === "Allow once") return true;
  if (choice === "Allow for this session") {
    sessionAllowed.add(key);
    return true;
  }
  if (choice === "Always allow") {
    sessionAllowed.add(key);
    saveAlways(allKeys[0]);
    return true;
  }
  return false;
}

function workspace() {
  return resolve(process.cwd());
}

function resolveInputPath(raw, cwd) {
  if (typeof raw !== "string" || raw.length === 0) return null;
  let expanded = raw;
  if (raw === "~") expanded = homedir();
  else if (raw.startsWith("~/")) expanded = resolve(homedir(), raw.slice(2));
  return resolve(cwd, expanded);
}

function insideWorkspace(abs, cwd) {
  const rel = relative(cwd, abs);
  return rel === "" || (!rel.startsWith("..") && !isAbsolute(rel));
}

function isUnder(abs, root) {
  const rel = relative(root, abs);
  return rel === "" || (!rel.startsWith("..") && !isAbsolute(rel));
}

function sensitivePath(abs) {
  const home = homedir();
  for (const suffix of SENSITIVE_PATHS) {
    if (isUnder(abs, resolve(home, suffix))) return true;
  }
  const base = basename(abs);
  if (/^\.env(\..+)?$/i.test(base) || /^id_(rsa|ed25519|ecdsa)$/i.test(base)) return true;
  if (/^(auth\.json|credentials(\.json)?|\.netrc|\.git-credentials)$/i.test(base)) return true;
  if (process.platform === "win32") {
    const lower = abs.toLowerCase().replace(/\//g, "\\");
    if (lower.startsWith("c:\\windows\\system32\\config") || /\\appdata\\(roaming|local)\\(microsoft\\credentials|google\\chrome|mozilla)(\\|$)/.test(lower)) {
      return true;
    }
  } else if (/^\/(etc\/(shadow|sudoers|passwd)|root\/)/.test(abs)) {
    return true;
  }
  return false;
}

function mentionsSensitive(text) {
  return SENSITIVE_MENTIONS.some((pattern) => pattern.test(text));
}

function dangerousCommand(command) {
  if (DANGEROUS.some((pattern) => pattern.test(command))) return true;
  if (mentionsSensitive(command)) return true;
  return /(^|[\s;|&])(cat|less|more|head|tail|sed|awk|grep|cp|mv|rm|vim?|nano|open|source|type|more|get-content|gc)\b/i.test(command) && /\.env(\.[a-z0-9_-]+)?(\b|$)/i.test(command);
}

function summarize(value, limit = 800) {
  let text;
  try {
    text = typeof value === "string" ? value : JSON.stringify(value);
  } catch {
    text = String(value);
  }
  if (!text) return "(empty)";
  return text.length > limit ? text.slice(0, limit) + "…" : text;
}

function toolAnnotations(pi, name) {
  try {
    const all = typeof pi.getAllTools === "function" ? pi.getAllTools() : [];
    return all.find((tool) => tool && tool.name === name)?.annotations;
  } catch {
    return undefined;
  }
}

export default function (pi) {
  pi.on("tool_call", async (event, ctx) => {
    const config = loadConfig();
    if (config.mode === "off") return undefined;
    const cwd = workspace();
    const name = String(event.toolName || "");
    const input = event.input || {};

    if (name === "bash") {
      const command = String(input.command || "");
      if (!command) return undefined;
      const needs = config.mode === "strict" || dangerousCommand(command);
      if (!needs) return undefined;
      const key = `bash:${command}`;
      const ok = await approve(ctx, config, {
        key,
        title: "Allow shell command?",
        message: `Tool: bash\nWorkspace: ${cwd}\n\n${summarize(command, 1600)}`,
      });
      if (!ok) return { block: true, reason: "pi-rune guard: shell command was not approved" };
      return undefined;
    }

    if (name === "write" || name === "edit" || name === "read") {
      const raw = input.path ?? input.file_path;
      const abs = resolveInputPath(raw, cwd);
      if (!abs) return undefined;
      const outside = !insideWorkspace(abs, cwd);
      const sensitive = sensitivePath(abs);
      const needs = config.mode === "strict" || outside || sensitive;
      if (!needs) return undefined;
      const key = `${name}:${abs}`;
      const ok = await approve(ctx, config, {
        key,
        keys: [key, `fs:${abs}`],
        title: `Allow ${name} access?`,
        message: `Tool: ${name}\nPath: ${abs}\nWorkspace: ${cwd}${outside ? "\n\nThe path is outside the workspace." : ""}${sensitive ? "\nThe path is in a sensitive location." : ""}`,
      });
      if (!ok) return { block: true, reason: `pi-rune guard: ${name} was not approved for ${abs}` };
      return undefined;
    }

    // MCP and custom tools: use the declared annotations as hints.
    const annotations = toolAnnotations(pi, name);
    const destructive = annotations?.destructiveHint;
    const readOnly = annotations?.readOnlyHint;
    const openWorld = annotations?.openWorldHint;
    const risky =
      destructive === true ||
      (!readOnly && ((destructive ?? true) || (openWorld ?? true)));
    const needs = config.mode === "strict" || (config.mode === "smart" && risky);
    if (!needs) return undefined;
    const key = `tool:${name}`;
    const ok = await approve(ctx, config, {
      key,
      keys: [key, `tool:*`],
      title: `Allow tool ${name}?`,
      message: `Tool: ${name}\nWorkspace: ${cwd}\n\n${summarize(input, 1200)}`,
    });
    if (!ok) return { block: true, reason: `pi-rune guard: tool ${name} was not approved` };
    return undefined;
  });

  pi.on("user_bash", async (event, ctx) => {
    const config = loadConfig();
    if (config.mode === "off") return undefined;
    const command = String(event.command || "");
    if (!command) return undefined;
    const needs = config.mode === "strict" || dangerousCommand(command);
    if (!needs) return undefined;
    const key = `user_bash:${command}`;
    const ok = await approve(ctx, config, {
      key,
      title: "Allow shell command (!)?",
      message: `User shell: ${event.cwd || workspace()}\n\n${summarize(command, 1600)}`,
    });
    if (ok) return undefined;
    return {
      result: {
        output: "pi-rune guard: shell command was not approved\n",
        exitCode: 1,
        cancelled: true,
        truncated: false,
      },
    };
  });
}
