# pi-rune Plugin System Design

> Status: **M1 + part of M2 implemented**: manifest validation and JSONL subprocess runtime, declarative right-panel UI, palette contributions, settings contributions (switch/input/select persisted under `plugins-data/<id>/settings.json`, `settings.changed`), plugin shortcut contributions (recordable in Settings › Shortcuts), host dialogs `dialog.confirm/select/input/editor`, `state.get`, `fs.read/list/write`, `net.fetch`, `clipboard.read/write`, `notify`, `storage.*`, `open.*`, `prompt.send`, plus plugin install/replace/uninstall, crash retry, logs and the example Todo plugin under `examples/plugins/example.todo/`. File-viewer contributions (`contributes.fileViewers`, matched by extension, `file.open` event → plugin JSON UI) are implemented; theme contributions (`contributes.themes`, palette token overrides in Appearance) and background contributions (`contributes.backgrounds`, WGSL in the background menu) are implemented too, along with `agent.start`/`agent.settled`/`transcript.changed` event forwarding; an in-process **PsychoScript embedded JS runtime** is also shipped (separate `plugin.toml` with `entry` + `contract`, `rune-psychoscript` VMs, OpenCode `plugin.defineWindow` bridge — see [script-plugins.md](script-plugins.md)); PsychoScript tool render hooks (`ctx.AddToolRender`), custom entry renderers (`ctx.AddCustomEntry`, plus native Markdown cards for `display: true` custom entries) and permission-gated audited `ctx.OnEvent` hooks are shipped, along with minisign signature verification, trusted-publisher store and reviewed atomic install/update. Still open: runtime theme/background validation, synchronous tool-call veto middleware and an automated signed update marketplace. It answers **how to implement plugins**, **what they can do**, and **how to write one**.
> Existing foundation: pi extensions (TypeScript, inside the `pi` process) are already supported; pi-rune already has extension points for the palette, settings centre, right-hand panels, terminal, run panel, file viewers, custom shortcuts, notices and dialogs.
> *Note: this English document is an abridged edition; the Chinese [plugins.zh-CN.md](plugins.zh-CN.md) has the full module layout and permission model details.*
> **Bundled pi extensions in pi-rune:** five extensions — `pi-rune-guard` (permission approval), `pi-rune-todos` (session todo list with `todowrite`), `pi-rune-reload` (hot `/reload`), `pi-rune-term` (shared tmux terminals for the agent) and `pi-rune-history` (post-compaction session history search/read) — are compiled into the desktop binary, materialised under `~/.config/pi-rune/extensions/`, and loaded with `pi -e`; users do not install them separately. Client plugins remain opt-in under `~/.config/pi-rune/plugins/`.
> **Bundled skills:** `pi-rune-tasks` (`.pi-rune/tasks.json` custom tasks for the Run panel) and `pi-rune-plugins` (client plugin / pi extension development) are compiled into the binary, materialised under `~/.config/pi-rune/skills/<name>/SKILL.md`, and loaded into every pi child with `--skill`; they are available as `/skill:pi-rune-tasks` and `/skill:pi-rune-plugins` and route automatically from their descriptions.


## 1. Recommendation

Build client plugins as **a declarative manifest + an out-of-process script over JSONL stdio**, with an optional embedded JS runtime (`rune-psychoscript`) later:

- `plugin.json` declares identity, permissions and UI contributions (right-panel tabs, palette items, settings rows, shortcuts, file viewers, themes/backgrounds).
- An optional child process (`main.js` or any executable) talks newline-delimited JSON to the host. The UI thread never runs plugin code and never blocks — the same model as `pi-supervisor`.
- The host renders a **declarative JSON UI tree** (row / col / text / button / input / switch / select / list / code / progress / divider / spacer) into Rune `El`, using theme tokens. Plugins stay language- and Rune-agnostic and inherit theming, zoom, focus routing and accessibility.
- **Security first**: plugins are disabled by default, enabled with a visible permission list, and all file/network/process/clipboard access goes through host APIs; filesystem/network/clipboard/external-open requests also require runtime approval (once / session / always, persisted per version). A crashing plugin is isolated.
- Do not build a full embedded VM or WASM ABI first; manifest + subprocess protocol + declarative UI covers most needs and lets plugins be written in any language. Later we can add `rune-psychoscript` (the runtime opencode-rune's `opencode-plugin-runtime` already uses) behind the same protocol.

An even cheaper route is **writing a pi extension (TypeScript)**, which already covers agent-side behaviour: custom tools/commands, tool interception, context injection, permission gates, dialogs/notices/status/widgets, session persistence and providers/MCP servers. The two routes are complementary.

## 2. Three routes

| Route | How | Best for | Limits |
|---|---|---|---|
| **A. pi extension** (available today) | TypeScript in `~/.pi/agent/extensions/` or `.pi/extensions/`, loaded by `pi` | Custom LLM tools, tool-call interception, permission gates, context/compaction hooks, `/commands`, dialogs/notify/status/widgets, providers/MCP | Runs inside `pi` with full OS permissions; in RPC mode `ctx.ui.custom()` returns undefined and TUI-only APIs are no-ops; cannot change the client's own layout/panels/themes/file viewers |
| **B. pi-rune client plugin** (recommended for UI) | Manifest + subprocess JSONL (or embedded JS later); host renders declarative UI | Right-panel tabs, palette commands, settings pages/rows, file viewer renderers, themes/backgrounds, shortcuts, notices/dialogs, reading client state, invoking host actions and driving pi | Needs the plugin manager/protocol/permissions/UI renderer; cannot import pi's in-process JS APIs directly |
| **C. External service** | Standalone process talking HTTP/WebSocket/files | Webhooks, CI, external API sync | Still needs a thin client adapter to show UI |

Use **A** for agent behaviour, **B** for client UI/appearance/panels/viewers, and bridge the two via an optional forwarding extension.

## 3. Capabilities

### 3.1 Client UI (route B)
- Palette commands (title, note, keywords).
- Right-panel tabs rendered from declarative UI.
- Settings pages/rows (switch, slider, select, input, button).
- Header/status badges and buttons.
- Toast notices with actions; confirm/select/input/editor dialogs.
- Composer `/`, `@`, `+` menu actions.
- File viewer renderers for extensions/MIME types.
- Themes and backgrounds (WGSL files validated/compiled by host).
- Customisable shortcuts registered in Settings › Shortcuts (reuses `shortcuts.rs`).
- Run panel task sources/templates; terminal link handling; Git/file context actions.

### 3.2 Session & agent bridge
- Read-only client snapshot: project path, session id/file, model/thinking, context/cost, session list, transcript summary.
- Actions: send prompt/command, switch session/project, open file/terminal, set model/thinking, compact, export session.
- Events: agent start/settle, message start/update/end, tool execution, compaction, retry, project/session/theme changes.
- Deep agent hooks (tools, interception, context, compaction, providers) stay in pi extensions.

### 3.3 Data / system (permission-gated)
- Private KV storage (`plugins-data/<id>/`).
- FS read/list/write under declared prefixes, canonicalised and confined.
- HTTP through host proxy with declared host allow-list (`ureq` + `net-trust`).
- Clipboard, open path/URL/reveal, run declared executable, user-bound secrets.

### 3.4 Boundaries
- No plugin code on the UI thread; no direct GPU; no replacing the core transcript renderer in v1.
- pi-process JS APIs are only reachable through pi extensions.
- Plugins are untrusted until enabled; no silent network or file access.

## 4. Architecture

```
~/.config/pi-rune/
  plugins/<id>/plugin.json        manifest (required)
  plugins/<id>/main.*             logic (optional; command declared in manifest)
  plugins-data/<id>/state.json    plugin-private KV (host-managed atomic writes)
  settings.json                   enabled plugins + shortcut overrides (existing file)
```

New modules under `apps/desktop/src/plugins/`:

| Module | Responsibility |
|---|---|
| `manifest.rs` | Parse/validate `plugin.json`, permissions, contributions, API version |
| `protocol.rs` | Serde types + JSONL framing with depth/size bounds |
| `supervisor.rs` | Spawn child, stdin/stdout threads, bounded queue, crash/restart policy, stderr tail |
| `registry.rs` | Discover plugins, enabled state, contribution tables (palette, panels, settings, shortcuts, viewers) |
| `ui.rs` | Declarative UI tree → Rune `El`; action events back to plugin |
| `host.rs` | Host API implementation with permission checks (`notify`, `storage`, `fs`, `net`, `clipboard`, `open`, `prompt.send`, …) |
| `mod.rs` | Public entry: `poll(state, tx)`, contribution queries, Extensions page section, diagnostics |

Integration points: `view.rs` (dynamic right-panel tabs / plugin panel), `palette.rs` (dynamic items + actions), `settings.rs` (Plugins section in Extensions page), `keys.rs`/`shortcuts.rs` (dynamic shortcuts), `state.rs` (`plugins` state), `pi.rs` (`plugins::poll`), `diagnostics.rs` (plugin logs/errors).

Lifecycle: discover in `setup`; start enabled plugins; UI thread only drains queues in `poll`; crash marks plugin `failed` with error shown in Extensions page; bounded restart backoff; `/reload` rescans/restarts; disabling stops process and keeps data until removed.

### 4.1 Manifest (v1)

```json
{
  "api": "1",
  "id": "example.todo",
  "name": "Todo Panel",
  "version": "0.1.0",
  "description": "A simple todo list in the right sidebar.",
  "main": { "command": ["python3", "main.py"] },
  "permissions": ["state.read", "notify", "panel.right", "storage", "fs.write:<project>/.pi-rune-todo"],
  "contributes": {
    "palette": [{ "id": "todo.open", "title": "Open Todo panel", "note": "Track session todos", "keywords": "todo task" }],
    "panels": { "right": [{ "id": "todo", "title": "Todo", "icon": "checklist" }] },
    "shortcuts": [{ "id": "todo.open", "label": "Open Todo panel", "default": "ctrl+alt+t" }],
    "settings": [{ "page": "extensions", "id": "todo-settings", "title": "Todo", "rows": [
      { "type": "switch", "id": "show_done", "label": "Show completed", "default": true }
    ] }]
  }
}
```

Permissions: `state.read`, `notify`, `panel.right`, `storage`, `fs.read:<prefix>`, `fs.write:<prefix>`, `net.fetch:<hosts>`, `clipboard`, `open`, `prompt.send`, `sessions.switch`, `exec`, `secrets`.

### 4.2 Protocol (JSONL over stdio)

Host → plugin: `init`, `event` (`panel.action`, `palette.action`, `session.changed`, `transcript.message`, `project.changed`, `theme.changed`), `invoke` (id/method/params), `shutdown`.

Plugin → host: `ready`, `render` (`panel` + declarative `tree`), `command` (host API call: `notify`, `storage.*`, `dialog.confirm`, `prompt.send`, `fs.*`, `net.fetch`, …), `result` (for `invoke`), `log`.

Unknown types/fields are ignored and logged; 1 MiB per line, 4096-entry bounded queues, JSON depth limit 512, 5 s invoke timeout. Errors return `{"type":"error","id":…,"code":"permission|timeout|…"}` and appear in Diagnostics.

### 4.3 Declarative UI tree

Nodes: `col`/`row` (`gap`, `padding`, `children`), `text` (`text`, `tone`, `wrap`, `maxLines`), `button` (`label`, `action`, `values`, `variant`, `enabled`), `input` (`key`, `value`, `placeholder`, `multiline`), `switch` (`key`, `checked`), `select` (`key`, `value`, `options`), `list` (`items`, `selected`, `action`), `code` (`text`, `language`), `progress` (`value`, `max`), `image` (`src` inside plugin dir only), `divider`, `spacer`.

Actions from the host arrive as `panel.action` with the action name and form `values`; the plugin responds with a fresh `render`.

### 4.4 Host API

`notify`, `dialog.confirm/select/input/editor`, `storage.get/set/delete`, `panels.render`, `palette.add`, `clipboard.read/write`, `open.path/reveal/url`, `fs.read/list/write`, `net.fetch`, `prompt.send`, `command.send`, `session.switch`, `project.switch`, `secrets.get` — each gated by manifest permissions with errors surfaced to the plugin and Diagnostics.

## 5. Milestones

- **M1 (minimal loop)**: manifest parser, process supervisor + JSONL, palette items + right-panel plugin tab, declarative UI basics, host APIs (`notify`, `storage`, `open`, `prompt.send`, `dialog.confirm`), Plugins section in Extensions page (enable/disable, permissions, status, restart, logs), permission checks + limits + tests.
- **M2**: settings/shortcut/file-viewer/theme/background contributions, plugin install/update from directory/git/zip, log/debug panel, incremental render, diagnostics integration.
- **M3**: PsychoScript runtime (**shipped**) plus `ctx.AddToolRender` (`tool.render` cards beside tool rows), `ctx.AddCustomEntry` custom entry renderers, permission-gated audited `ctx.OnEvent` event hooks (**shipped** — observation-only, cannot synchronously veto tools).
- **M4**: minisign signature verification, trusted-publisher store and permission/signature diff update review (**shipped**); remaining: marketplace/index, automated signed update feeds and permission upgrade prompts on hot reload.

## 6. Developer guide

### 6.1 Minimal Todo plugin

Directory `~/.config/pi-rune/plugins/example.todo/`: `plugin.json` as above and `main.py`:

```python
#!/usr/bin/env python3
import json, sys

items = [{"id": "1", "title": "Try pi-rune plugins", "done": False}]

def send(msg):
    sys.stdout.write(json.dumps(msg, ensure_ascii=False) + "\n")
    sys.stdout.flush()

def render():
    rows = [{"type": "list", "key": "item-" + i["id"],
             "items": [{"id": i["id"], "title": i["title"], "note": "done" if i["done"] else "open"}],
             "action": "toggle"} for i in items]
    send({"type": "render", "panel": "todo", "tree": {
        "type": "col", "padding": 12, "gap": 8, "children": [
            {"type": "text", "text": "Session todos", "tone": "text"},
            {"type": "col", "gap": 6, "children": rows},
            {"type": "row", "gap": 6, "children": [
                {"type": "input", "key": "new", "placeholder": "New task…"},
                {"type": "button", "label": "Add", "action": "add", "variant": "contrast"}
            ]}
        ]}})

for line in sys.stdin:
    try: msg = json.loads(line)
    except Exception: continue
    if msg.get("type") == "init":
        send({"type": "ready", "version": "0.1.0"}); render()
    elif msg.get("type") == "event" and msg.get("name") == "panel.action":
        action, values = msg.get("action"), msg.get("values") or {}
        if action == "add" and values.get("new", "").strip():
            items.append({"id": str(len(items) + 1), "title": values["new"].strip(), "done": False})
            send({"type": "command", "method": "notify", "title": "Todo", "body": "Added", "kind": "info"})
        elif action == "toggle":
            target = msg.get("selected") or values.get("selected")
            for item in items:
                if item["id"] == target: item["done"] = not item["done"]
        send({"type": "command", "method": "storage.set", "key": "items", "value": items})
        render()
    elif msg.get("type") == "shutdown":
        break
```

Enable it in Settings › Extensions › Plugins (or `settings.json` once implemented), refresh/restart; a **Todo** tab appears in the right panel and a palette command is available.

### 6.2 Debugging
- Test the protocol standalone: `echo '{"type":"init","api":"1","plugin_id":"example.todo"}' | python3 main.py`.
- Extensions page shows `running`/`failed`/`stopped`, stderr tail, Restart, Reveal.
- `PIRUNE_PLUGIN_DEBUG=1` logs JSONL to Diagnostics (when implemented).
- Validate manifests: unknown permission, duplicate id, missing command, incompatible `api` are rejected with a message.

### 6.3 Security checklist
Least privilege; canonicalise paths and confine to declared prefixes (reject `..`/symlink escape); network only via `net.fetch` with declared hosts; never log secrets; UI only declarative tree; users see permissions before enabling; disabling stops the process immediately.

### 6.4 Writing a pi extension today (route A)

```typescript
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

export default function (pi: ExtensionAPI) {
  pi.registerCommand("hello", {
    description: "Say hello",
    handler: async (args, ctx) => ctx.ui.notify(`Hello ${args || "world"}!`, "info"),
  });

  pi.on("tool_call", async (event, ctx) => {
    if (event.type === "tool_call" && event.toolName === "bash") {
      const cmd = String((event.input as any).command ?? "");
      if (cmd.includes("rm -rf")) {
        const ok = await ctx.ui.confirm("Dangerous command", "Allow `rm -rf`?");
        if (!ok) return { block: true, reason: "Blocked by user" };
      }
    }
  });
}
```

pi-rune already handles `confirm/select/input/editor/notify/setStatus/setWidget/setTitle/set_editor_text` from pi extensions and manages extension toggles in Settings › Extensions.

## 7. Testing & acceptance
Manifest/permission/protocol framing/depth-limit/size-limit unit tests; right-panel/settings-row geometry tests with `presented()` rects; an end-to-end example plugin scene; fault injection (instant exit, invalid JSON, oversized/deep messages, timeouts) showing only that plugin failed without affecting the window.

## 8. Next steps
M1/M2 subprocess plugins and the PsychoScript runtime (including `AddToolRender`, `AddCustomEntry`, permission-gated `OnEvent` hooks, minisign trust store and reviewed atomic install/update) are implemented. Remaining work: runtime theme/background validation, richer lifecycle hooks, and M4 marketplace/index plus automated signed update feeds.
