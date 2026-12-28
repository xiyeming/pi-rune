---
name: pi-rune-plugins
description: Develop, modify, debug, and explain pi-rune client plugins (plugin.json manifest, JSONL subprocess protocol, declarative UI tree, right-panel tabs, palette/settings/shortcuts, file viewers, themes, WGSL backgrounds, permissions and host APIs) and pi extensions (agent tools, commands, hooks). Use when the user asks to create or fix a pi-rune plugin, add a plugin panel/palette item/settings row/theme/background/file viewer, install a plugin, or write a pi extension tool/command/hook. 当用户要求开发、修改、调试 pi-rune 插件（面板、命令、设置项、快捷键、文件查看器、主题、背景、权限/宿主 API），或编写 pi 扩展工具/命令/钩子时使用。
---

# pi-rune plugin and extension development

There are two complementary integration routes:

- **pi-rune client plugin** (for UI/layout/appearance): manifest + optional subprocess speaking JSONL over stdio. Use for right-panel tabs, palette commands, settings rows, shortcuts, file viewers, themes, and WGSL backgrounds.
- **pi extension** (for agent behavior): JavaScript/TypeScript running inside `pi`, loaded from `~/.pi/agent/extensions/` or `.pi/extensions/` (or installed paths). Use for custom tools, commands, tool-call interception, context/compaction hooks, and dialogs/notify/status/widgets. pi-rune already ships two bundled extensions (permission guard and `todowrite`); don't duplicate them.

## A. pi-rune client plugins

### Location and enablement

- Installed plugin directory: `~/.config/pi-rune/plugins/<id>/` containing `plugin.json` and the subprocess entry file (e.g. `main.py`, `main.js`, or any executable).
- Plugins are **disabled by default**. Enable in **Settings › Extensions › Plugins** (or install via the Extensions page's install-from-folder action). Runtime file/network/clipboard/prompt actions also ask for approval; always-allow grants are saved per plugin version in `~/.config/pi-rune/plugins-data/<id>/grants.json`. Plugin settings persist in `plugins-data/<id>/settings.json`.
- A plugin runs as a child process: the host launches `main.command` with the plugin directory as working directory, writes one JSON object per line to stdin, and reads one JSON object per line from stdout. Never print non-JSON text to stdout (use `log` messages or stderr).

### `plugin.json` (api v1)

```json
{
  "api": "1",
  "id": "example.todo",
  "name": "Todo",
  "version": "0.1.0",
  "description": "A minimal todo list panel for pi-rune.",
  "author": "you",
  "main": { "command": ["python3", "main.py"] },
  "permissions": ["notify", "storage", "panel.right", "state.read"],
  "contributes": {
    "palette": [
      { "id": "todo.open", "title": "Open Todo panel", "note": "Track session todos", "panel": "todo" }
    ],
    "panels": {
      "right": [{ "id": "todo", "title": "Todo", "icon": "checklist" }]
    },
    "settings": [
      { "page": "extensions", "title": "Todo", "rows": [
        { "type": "switch", "id": "show_done", "label": "Show completed", "description": "Hide finished todos", "default": true },
        { "type": "input", "id": "heading", "label": "Heading", "default": "Session todos" },
        { "type": "select", "id": "density", "label": "Density", "default": "cozy",
          "options": [{ "value": "cozy", "label": "Cozy" }, { "value": "compact", "label": "Compact" }] }
      ] }
    ],
    "shortcuts": [
      { "id": "todo.toggle", "label": "Open Todo panel", "default": "ctrl+alt+t", "panel": "todo" }
    ],
    "fileViewers": [
      { "id": "todo", "title": "Todo file", "extensions": ["todo"] }
    ],
    "themes": [
      { "id": "todo-ocean", "label": "Todo Ocean", "tokens": { "accent": "#7aa2f7", "bg_base": "#101720" } }
    ],
    "backgrounds": [
      { "id": "todo-grid", "label": "Todo Grid", "wgsl": "grid.wgsl" }
    ]
  }
}
```

Validation rules (a bad manifest shows an error in Extensions instead of loading):

- `api` must be `"1"`. `id` is required and may contain only lowercase ASCII letters, digits, `.`, `-`, `_`. `name` is required.
- `main.command` is required and non-empty; relative entry files live inside the plugin directory.
- `permissions` must be declared from: `state.read`, `notify`, `panel.right`, `storage`, `clipboard`, `open`, `prompt.send`, `sessions.switch`, `exec`, `secrets`, or scoped `fs.read:<prefix>`, `fs.write:<prefix>`, `net.fetch:<hosts>`. Request only what you use.
- IDs must be unique within each contribution list.
- `shortcuts[].default` must be a valid chord with a modifier (e.g. `ctrl+alt+t`, `mod+shift+p`).
- `settings[].rows[].type` is `switch`, `input`, or `select`.
- `fileViewers[].extensions` entries match file extensions (`.log` and `log` are both accepted).
- `themes[].tokens` are hex colors and may only override these tokens: `bg_base`, `bg_deep`, `layer1`, `layer2`, `layer3`, `contrast`, `text`, `muted`, `faint`, `accent`, `icon`, `icon_muted`, `icon_faint`, `border`, `border_muted`, `hover`, `row_active`, `success`, `danger`, `warning`, `info`, `bg_accent`, `scrim`, `selection`, `inline_code_bg`, `search_bg`.
- `backgrounds[].wgsl` is a path inside the plugin folder (no `..`, no leading `/`).

### JSONL protocol

Host → plugin:

```json
{"type":"init","api":"1","plugin_id":"example.todo","settings":{"show_done":true}}
{"type":"event","name":"panel.action","panel":"todo","action":"add","values":{"new":"Buy milk"}}
{"type":"event","name":"palette.action","id":"todo.open"}
{"type":"event","name":"file.open","key":"file:...","name":"a.todo","content":"..."}
{"type":"event","name":"settings.changed","values":{"show_done":false}}
{"type":"event","name":"storage.value","id":"boot","value":[{"id":"1","title":"x"}]}
{"type":"event","name":"dialog.result","id":"d1","value":true}
{"type":"invoke","id":"i1","method":"panel.action","params":{}}
{"type":"shutdown"}
```

Events also include session/project/theme changes and agent lifecycle (`agent.start`, `agent.settled`, `transcript.changed`). Unknown message types/fields are ignored; a line over 1 MiB or JSON depth > 512 is rejected.

Plugin → host:

```json
{"type":"ready","version":"0.1.0"}
{"type":"render","panel":"todo","tree":{"type":"col","gap":8,"children":[
  {"type":"text","text":"Session todos"},
  {"type":"list","key":"items","items":[{"id":"1","title":"Buy milk","note":"open"}],"selected":"","action":"toggle"},
  {"type":"row","gap":6,"children":[
    {"type":"input","key":"new","placeholder":"New task…"},
    {"type":"button","label":"Add","action":"add","variant":"contrast"}
  ]}
]}}
{"type":"command","method":"storage.get","key":"items","id":"boot"}
{"type":"command","method":"storage.set","key":"items","value":[...]}
{"type":"command","method":"notify","title":"Todo","body":"Added","kind":"info"}
{"type":"log","message":"debug text"}
```

Declarative UI tree nodes (host renders them with the app theme, zoom and accessibility):

- Containers: `col`, `row` (`gap`, `padding`, `children`; `row` centers vertically).
- `text` (`text`, `tone`: `text|muted|faint|accent|danger|success|warning|info`, `wrap`, `maxLines`, `mono`).
- `button` (`label`, `action`, `variant`: `ghost|contrast|neutral|danger`, `enabled`). Pressing sends `panel.action` with `action` and current form `values`; for `list` rows, `selected` carries the clicked item id.
- `input` (`key`, `value`, `placeholder`, `multiline`), `switch` (`key`, `checked`), `select` (`key`, `value`, `options:[{value,label}]`). Form changes send `panel.action` with action `"change"` and the key/value; the plugin re-renders from its own state.
- `list` (`items:[{id,title,note}]`, `selected`, `action`, `key`), `code` (`text`), `progress` (`value`, `max`), `image` (`src` relative path inside the plugin dir only), `divider`, `spacer`.
- Return a fresh `render` after handling `panel.action`/`settings.changed`/storage data.

Commands supported by the host (each gated by manifest permission and may require runtime approval):

- `notify` (`title`, `body`, `kind`)
- `storage.get` / `storage.set` / `storage.delete` (`key`, `value`; `storage.get` replies with event `storage.value` carrying `id`)
- `open.path` / `open.reveal` / `open.url`
- `clipboard.read` / `clipboard.write`
- `prompt.send` (`text`; queued to the active pi session)
- `state.get` (client snapshot: project/cwd, session/model/thinking, etc.)
- `dialog.confirm` / `dialog.select` / `dialog.input` / `dialog.editor` (reply arrives as event `dialog.result` with `id`, `value`)
- `fs.read` / `fs.list` / `fs.write` (paths must fit the declared `fs.*:<prefix>` permissions; `<project>` expands to the current workspace)
- `net.fetch` (`url`, `method`, `headers`, `body`; only declared `net.fetch:<hosts>` hosts, via host proxy)

A minimal working Python plugin is in `examples/plugins/example.todo/` in the pi-rune repository. A robust loop looks like:

```python
import json, sys

def send(msg):
    sys.stdout.write(json.dumps(msg, ensure_ascii=False) + "\n")
    sys.stdout.flush()

settings = {}
items = []

def render():
    send({"type": "render", "panel": "todo", "tree": {
        "type": "col", "padding": 12, "gap": 8, "children": [
            {"type": "text", "text": settings.get("heading", "Session todos")},
            {"type": "list", "key": "items", "action": "toggle", "selected": "",
             "items": [{"id": i["id"], "title": i["title"], "note": "done" if i["done"] else "open"} for i in items]},
            {"type": "row", "gap": 6, "children": [
                {"type": "input", "key": "new", "placeholder": "New task…"},
                {"type": "button", "label": "Add", "action": "add", "variant": "contrast"},
            ]},
        ],
    }})

for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    kind = msg.get("type")
    if kind == "init":
        settings.update(msg.get("settings") or {})
        send({"type": "ready", "version": "0.1.0"})
        send({"type": "command", "method": "storage.get", "key": "items", "id": "boot"})
    elif kind == "event" and msg.get("name") == "storage.value":
        items = msg.get("value") if isinstance(msg.get("value"), list) else []
        render()
    elif kind == "event" and msg.get("name") == "panel.action":
        action, values = msg.get("action"), msg.get("values") or {}
        if action == "add" and str(values.get("new", "")).strip():
            items.append({"id": str(len(items) + 1), "title": str(values["new"]).strip(), "done": False})
        elif action == "toggle":
            for i in items:
                if i["id"] == (msg.get("selected") or values.get("selected")):
                    i["done"] = not i["done"]
        send({"type": "command", "method": "storage.set", "key": "items", "value": items})
        render()
    elif kind == "shutdown":
        break
```

### Install, test and debug

1. Write `~/.config/pi-rune/plugins/<id>/plugin.json` and entry script. Validate JSON and ensure the entry command works (`python3 main.py`, `node main.js`, etc.).
2. Protocol smoke test without the UI: `printf '%s\n' '{"type":"init","api":"1","plugin_id":"<id>"}' '{"type":"shutdown"}' | python3 main.py` must emit `ready` and exit cleanly; stdout must contain only JSON lines.
3. In pi-rune open **Settings › Extensions**, find the plugin under Plugins, enable it, approve any requested permissions, and use Restart/Logs if needed. Disabling stops the process immediately; uninstalling removes the plugin folder.
4. If the plugin crashes or a host call is denied, check the Extensions page status/logs and Diagnostics; fix the manifest permission or protocol error rather than disabling safety checks.

## B. pi extensions (agent-side)

Use a pi extension when the feature belongs inside the agent: a new tool, a slash command, a `tool_call` guard, prompt/context injection, or `ctx.ui` interactions. A plain JS extension (no npm deps) looks like:

```js
// ~/.pi/agent/extensions/my-extension/index.js (or project .pi/extensions/my-extension.js)
export default function (pi) {
  pi.registerCommand("hello", {
    description: "Say hello",
    handler: async (args, ctx) => ctx.ui.notify(`Hello ${args || "world"}!`, "info"),
  });
  pi.on("tool_call", async (event, ctx) => {
    if (event.type === "tool_call" && event.toolName === "bash") {
      // inspect event.input; return { block: true, reason } to stop it
    }
  });
}
```

Tool registration uses `pi.registerTool({ name, label, description, parameters, execute })` (JSON schema parameters, return `{ content: [...], details }`). Session persistence uses `pi.appendEntry(type, data)` and `ctx.sessionManager.getEntries()`; custom entries are not model context unless injected via `before_agent_start` or a tool (see the bundled `todowrite` extension). In pi-rune RPC mode `ctx.ui.custom()` returns undefined and TUI-only APIs are no-ops; supported UI methods are `confirm/select/input/editor/notify/setStatus/setWidget/setTitle/set_editor_text` (the client renders these natively). Avoid blocking; `tool_call` handlers must return quickly and should not run shell commands unless the extension is deliberately trusted.

## C. In-process PsychoScript script plugins (`plugin.toml`) & M4-A model tools

Native in-process plugins live in `~/.config/pi-rune/plugins/<folder>/` with `plugin.toml` (`id`, `name`, `version`, `contract = "1.0"`, `entry`, `capabilities`, optional `host_capabilities`/`fs_scope`/`fs_write_scope`/`net_hosts`) and a JS entry. They run in PsychoScript VMs (200 ms time limit, 64 MiB heap) rendering native Rust `ui.*` elements (no WebView). Entry shapes:
- Plain CommonJS: `module.exports = { render(view) { ... } }` (top-level bridge calls via `const m4 = require("@pi-rune/m4")`).
- `defineWindow`: `module.exports = require("@opencode/plugin").defineWindow((ctx) => { ... return { render(view) {...} }; })` (`ctx.*` bridge methods).

Bridged contributions: `AddPanel({id,title,render(view,props)})`, `AddCommand`, `AddCodeBlock({languages,render})`, `AddToolRender({tools,render})` (card appended below native tool row), `AddCustomEntry({customTypes,render})`, and read-only `OnEvent` (`Hooks` switch, observation only — cannot block tools).

**M4-A extensions (all default-deny until declared in `host_capabilities` AND enabled in Settings › Extensions › Script plugins):**
- Data Promise APIs (settled via background `Completer`s, never block UI): `m4.storage.get/set/delete` (`kv`), `m4.fs.read/list/exists/write` (`fs-read`/`fs-write` + `fs_scope`/`fs_write_scope` allowlisted canonical paths, no `..`/symlink escapes), `m4.net.fetch` (`net` + `net_hosts` domain allowlist, no `*` or link-local metadata IPs, redirects disabled), sync `m4.host.getState()` (`state-read`), and Promise `m4.ui.confirm/select/input` (`dialog`). Errors reject Promise `Error`s.
- Model tools `m4.AddTool({ name, label, description, parameters, execute })` (`agent-tools` capability + grant): only for local `pi` subprocesses; model-facing name is namespaced `<plugin_ns>__<name>` so built-ins cannot be shadowed. `execute(args, meta)` can be sync or async (`await`), returning a string, `{content:[...], details}`, or JSON object. Disable/unload automatically calls `pi.unregisterTool` via the bundled `pi-rune-bridge.js` extension over a private loopback bridge.
- Tool guards `m4.OnToolCall({ tools?, failClosed?, handler })` (`tool-guard` + separate `Guard` switch): synchronous `handler({toolName, toolCallId, input})` returning `{block: true, reason, terminate?}` or `undefined`. pi only honours `block`/`reason`/`terminate` (no input rewriting). `failClosed: false` (default) allows on timeout/error; `true` blocks. Never throw out of handlers.

When the user asks for a pi-rune plugin, prefer route A; when they need agent tools/interception or access to pi's in-process APIs, use route B. Both can be combined: a client plugin can call `prompt.send` and a pi extension can persist/drive agent state.
