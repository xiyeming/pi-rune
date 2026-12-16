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
const PERMISSION_MARKER = "pi-rune:permission:v1";

// Locale table for the permission dock. The client writes its current language into
// permissions.json (and PI_RUNE_LANG at spawn) so changing it applies live.
const TEXTS = {
  en: {
    choices: ["Allow once", "Allow for this session", "Always allow", "Deny"],
    allowShell: "Allow shell command?",
    allowShellBang: "Allow shell command (!)?",
    allowAccess: (name) => `Allow ${name} access?`,
    allowTool: (name) => `Allow tool ${name}?`,
    tool: "Tool",
    workspace: "Workspace",
    path: "Path",
    userShell: "User shell",
    outside: "The path is outside the workspace.",
    sensitive: "The path is in a sensitive location.",
    empty: "(empty)",
    deniedShell: "pi-rune guard: shell command was not approved",
    deniedAccess: (name, abs) => `pi-rune guard: ${name} was not approved for ${abs}`,
    deniedTool: (name) => `pi-rune guard: tool ${name} was not approved`,
  },
  "zh-CN": {
    choices: ["允许一次", "本次会话允许", "总是允许", "拒绝"],
    allowShell: "允许执行 Shell 命令？",
    allowShellBang: "允许执行用户 Shell 命令？",
    allowAccess: (name) => {
      if (name === "read") return "允许读取文件？";
      if (name === "write") return "允许写入文件？";
      if (name === "edit") return "允许编辑文件？";
      return `允许访问 ${name}？`;
    },
    allowTool: (name) => `允许调用工具 ${name}？`,
    tool: "工具",
    workspace: "工作区",
    path: "路径",
    userShell: "用户 Shell",
    outside: "该路径位于工作区之外。",
    sensitive: "该路径位于敏感位置。",
    empty: "（空）",
    deniedShell: "pi-rune 护栏：未批准执行 Shell 命令",
    deniedAccess: (name, abs) => `pi-rune 护栏：未批准对 ${abs} 执行 ${name}`,
    deniedTool: (name) => `pi-rune 护栏：未批准调用工具 ${name}`,
  },
};

function textsFor(language) {
  return language === "zh-CN" || language === "zh" ? TEXTS["zh-CN"] : TEXTS.en;
}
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
    const language = typeof parsed.language === "string" ? parsed.language : (process.env.PI_RUNE_LANG || "en");
    return { mode, allow, language };
  } catch {
    return { mode: "smart", allow: [], language: process.env.PI_RUNE_LANG || "en" };
  }
}

function saveAlways(key) {
  try {
    const config = loadConfig();
    if (!config.allow.includes(key)) config.allow.push(key);
    mkdirSync(dirname(CONFIG_PATH), { recursive: true });
    const body = JSON.stringify({ mode: config.mode, allow: config.allow, language: config.language }, null, 2) + "\n";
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

async function approve(ctx, config, { key, keys, question, payload }) {
  const allKeys = keys && keys.length > 0 ? keys : [key];
  if (sessionAllowed.has(key) || allowedByConfig(config, allKeys)) return true;
  if (!ctx.hasUI) return false;
  const t = textsFor(config.language);
  const title = `${question}\n${PERMISSION_MARKER}\n${JSON.stringify(payload)}`;
  const choice = await ctx.ui.select(title, t.choices, { blockedKind: "permission" });
  if (choice === t.choices[0]) return true;
  if (choice === t.choices[1]) {
    sessionAllowed.add(key);
    return true;
  }
  if (choice === t.choices[2]) {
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

function summarize(value, limit = 800, empty = "(empty)") {
  let text;
  try {
    text = typeof value === "string" ? value : JSON.stringify(value);
  } catch {
    text = String(value);
  }
  if (!text) return empty;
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
    const t = textsFor(config.language);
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
        question: t.allowShell,
        payload: {
          kind: "shell",
          tool: "bash",
          workspace: cwd,
          command: summarize(command, 16000, t.empty),
        },
      });
      if (!ok) return { block: true, reason: t.deniedShell };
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
        question: t.allowAccess(name),
        payload: {
          kind: "file",
          tool: name,
          workspace: cwd,
          path: abs,
          outside,
          sensitive,
        },
      });
      if (!ok) return { block: true, reason: t.deniedAccess(name, abs) };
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
      question: t.allowTool(name),
      payload: {
        kind: "tool",
        tool: name,
        workspace: cwd,
        input: summarize(input, 16000, t.empty),
      },
    });
    if (!ok) return { block: true, reason: t.deniedTool(name) };
    return undefined;
  });

  pi.on("user_bash", async (event, ctx) => {
    const config = loadConfig();
    if (config.mode === "off") return undefined;
    const t = textsFor(config.language);
    const command = String(event.command || "");
    if (!command) return undefined;
    const needs = config.mode === "strict" || dangerousCommand(command);
    if (!needs) return undefined;
    const key = `user_bash:${command}`;
    const ok = await approve(ctx, config, {
      key,
      question: t.allowShellBang,
      payload: {
        kind: "user_shell",
        tool: "bash",
        workspace: event.cwd || workspace(),
        command: summarize(command, 16000, t.empty),
      },
    });
    if (ok) return undefined;
    return {
      result: {
        output: `${t.deniedShell}\n`,
        exitCode: 1,
        cancelled: true,
        truncated: false,
      },
    };
  });
}
