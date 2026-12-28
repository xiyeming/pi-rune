# In-process PsychoScript plugin guide

pi-client runs OpenCode-style JavaScript plugins in-process in `rune-psychoscript` VMs, drawing native Rune `El` trees directly (no WebView, no external JSONL subprocess). They coexist with the legacy subprocess plugins under `~/.config/pi-rune/plugins/` (`plugin.json`).

See the Chinese version for the full walkthrough and screenshots; key surface:

- **Location & manifest**: `~/.config/pi-rune/plugins/<folder>/` (same root as subprocess plugins, distinguished by `plugin.toml` instead of `plugin.json`) with `plugin.toml` (`id`, `name`, `version`, `contract = "1.0"`, `entry`, `capabilities`). Contract versions unsupported by `ContractVersion::HOST` show an error in Settings and never boot. `sendPrompt` is default-deny unless `capabilities` includes `"server-write"`.
- **Entry shapes**: either CommonJS `module.exports = { render(view) { ... } }` or OpenCode `module.exports = plugin.defineWindow((ctx) => { ... })` from `require("@opencode/plugin")`. `@opencode/ui` aliases `@rune/ui` with OpenCode semantic color token resolution.

### Bridged `ctx` contributions and services

- **`ctx.AddPanel({ id, title, order?, render(view, props) })`**: right-sidebar tab rendered via `script.render_fn`; `props` has `pluginId` and `sessionId`.
- **`ctx.AddCommand({ id, title, slash?, run })`**: command-palette entry (`<pluginId>.<id>`).
- **`ctx.AddCodeBlock({ id, languages, render(view, props) })`**: replaces native Markdown fenced code cards for the declared languages through `TimelineHost::markdown_code_block` and the static code-block hooks (`enter_code_blocks`, `has_markdown_code_blocks`, `may_match_markdown_code_block`, `code_blocks_version`, `active_code_blocks_version`).
  - `props` contains `{ code, language, streaming, sessionId? }`.
  - Returning `null` / `undefined` keeps the native highlighted code card; render errors also fall back safely.
  - Only declared languages match (case-insensitive); buttons/switches inside the card can run JS handlers and trigger timeline re-renders via `code_blocks_version`.
- **`ctx.GetService(name)`**: bridges `"Toast"` (`Info`/`Success`/`Error`/`Show`), `"Theme"` (`IsDark`/`Resolve`) and `"Commands"` (`Run`). Unknown services or unbridged `ctx.Add*` calls are swallowed by a lenient JS Proxy and listed transparently as unbridged in Settings › Extensions.

### Native `ui.*` controls with JS callbacks

Registered on `@rune/ui` (and inherited by `@opencode/ui`), wired via `NodeArgs::on_press*`:

| Component | Props | Callback |
| --- | --- | --- |
| `ui.button` | `text`, `icon`, `variant` (`contrast`/`primary`/`ghost`/`outline`/`danger`/…), `size` (`small`/`normal`/`large`), `disabled`, `loading`, `reply` | `onPress(e)`; optional session reply |
| `ui.table` | `columns` (`"key"` or `{key,label,width}`), `rows` (objects or arrays, max 200), `striped` (default `true`), `compact`, `replyField` (default `"reply"`) | `onRowPress(e)` with `e.index` and `e.row` |
| `ui.progress` | `value`, `max` (default 100), `label`, `tone` (`success`/`warning`/`danger`/`muted`), `color`, `showValue` (default `true`) | — |
| `ui.checkbox` | `checked`, `disabled`, `label` | `onChange(e)` — next value in `e.checked` |
| `ui.textInput` | `id`/`name` (or `label`) buffer key, `value`, `placeholder`, `label`, `disabled`, `sendOnSubmit` | `onChange(e)` / `onSubmit(e)` with `e.value` and `e.text`; `sendOnSubmit: true` also sends non-blank Enter input to the current session |
| `ui.tabs` | `tabs` (`"label"` or `{label, value}`), `active` (value, label, or index) | `onChange(e)` (or `onPress`) with `e.index`, `e.value`, `e.label` |
| `ui.iconButton` | `icon` (`plus`, `check`, `copy`, `close`, `code`, `eye`, `fork`, `terminal`, `arrow-up`, `chevron-down`, …), `size` (`small` 24 / `normal` 28), `disabled`, `pressed`/`active`, `color`, `title` | `onPress(e)` |
| `ui.switch` | `checked`, `disabled`, `label` (accessibility label) | `onChange(e)` — read next value from `e.checked` (fields are top-level on the JS event) |
| `ui.badge` | `text`, `tone` (`accent`/`success`/`warning`/`danger`/`neutral`/`info`) | optional `onPress(e)` |

**Sending a message to the current session (user clicks only):** a `ui.button` with `reply` / `sendToSession` / `sendMessage` (a non-empty string, or `true` to use the button text) — and a `ui.table` row whose `replyField` entry is a non-empty string — sends that text into the current session **only on a real user click**, via `El::chain_on_press` alongside `onPress`/`onRowPress`. Plugin JS cannot trigger it from the background.

### Precompilation & preview

- Uninstall: each row under Settings › Extensions › Script plugins has an **Uninstall** button (confirm to remove the `plugins/<folder>` directory, drop the VM instance, and close its right-sidebar tab). Folders containing only `plugin.toml` are skipped by the legacy `plugin.json` scanner.
- `.psbc` cache: `pi-client --precompile-script-plugins [dir]` (recognised at any CLI argument position; the optional directory argument must not start with `-`) or the Settings `.psbc` button; fingerprinted so source edits fall back to source automatically. Hot reload replaces old `JsFn` handles on VM `start`.
- Screenshot of the bundled `AddCodeBlock` demo replacing a ```` ```pill ```` fence while keeping a Rust fence native:
  ```bash
  XDG_CONFIG_HOME=$(mktemp -d) ./target/debug/pi-client --scene script-fence --snap /tmp/script-fence.png
  ```


### Tool render & custom entry hooks (`ctx.AddToolRender`, `ctx.AddCustomEntry`)

Plugins can render native `ui.*` cards for tool calls and custom extension entries directly inside the timeline — bridged through `TimelineHost`'s existing `code_block` seam (pi-rune does **not** fork `session-view`):

- **`ctx.AddToolRender({ id?, tools: ["bash"] | "bash", render(view, props) })`**: for each `Tool` part whose tool name is listed, pi-rune places a tiny single-line JSON payload fence (`pi-rune-tool`) immediately after it (kept fresh by `ensure_tool_hook_parts`; idempotent). Props passed to `render`:
  - `toolName` (string), `toolId` (string), `status` (string such as `"Completed"`), `input` (parsed JSON value when it fits the size cap, else JSON string), `output` (string, capped at 8,000 chars).
  - Return an `El` (`ui.*` tree) to draw a card right below the native tool row; return `null` (or let it throw — error is logged in the plugin's Settings log tooltip) to fall back to native rendering.
- **`ctx.AddCustomEntry({ id?, customTypes: ["my-type"] | customType: "my-type", render(view, props) })`**: custom session messages (`role == "custom"`) with `display: true` render your native card via a `pi-rune-custom-entry` fence. Props: `{ customType, content, details }`. Without a matching plugin hook, non-internal `display: true` custom entries still render a titled Markdown card instead of silently disappearing. `customType: "pi-rune-todos"` and `display: false` entries always stay hidden.
- Both registrations live on `JsFn` handles cleared on hot-reload `start` and version `code_blocks_version` so timeline memo rows refresh.

### Event hooks (`ctx.OnEvent` / alias `ctx.AddEventHook`)

- Signature: `ctx.OnEvent({ events: ["tool_call", "tool_result", "message"], handler(e) })` (also accepts `"tool_execution_start"` / `"tool_execution_end"` / `"message_end"` aliases and `run` instead of `handler`).
- Mapping: `tool_call` = before tool execution (`tool_execution_start`), `tool_result` = after tool execution (`tool_execution_end`), `message` = `message_end`. `e` is the native pi event object plus `e.eventName`.
- **Runtime permission (default off)**: declaring hooks never enables them by itself. Under **Settings › Extensions › Script plugins**, a plugin with hooks shows a **`Hooks: OFF / ON`** toggle. Allowed plugin ids persist in `<config>/script-plugin-hooks.json` and take effect immediately without reloading the VM.
- **Observation-only + sandboxed**: handlers run via `script.spawn_fn(..., tx: None)` inside the VM's 200 ms watchdog / 64 MiB heap. Hooks **cannot synchronously veto or rewrite** a tool call. JS exceptions never break the reducer or timeline.
- **Audit log**: every permitted dispatch records one line (event name, `ok`/`ERR`, elapsed ms, plugin id) into a bounded 100-entry per-plugin audit buffer. Settings shows hook count + audit count; hover that line for the latest 15 entries (JS errors also appear in the row's log tooltip).

### Minisign signatures, publisher trust & reviewed updates

- **What is signed**: `canonical_package_bytes(dir)` — regular files sorted by `/`-separated relative path, each encoded as `u32_le path_len || path_bytes || u64_le file_len || file_bytes`. Excluded from hashing: directories `.psbc`, `.git`, `data`, `plugin-data` and files `plugin.minisig`, `plugin.minisig.pub`, `signature.json`, `state.json`, `*.psbc` (so caches and runtime state never break signatures). Symlinks are rejected. Limits: ≤256 files, ≤8 MiB/file, ≤16 MiB total.
- **Signature format**: detached minisign **prehashed** signature (`ED`, Ed25519 over Blake2b-512 — `minisign -H -Sm …`; legacy `"Ed"` is rejected) stored at `<plugin>/plugin.minisig`. Because minisign `.minisig` files do not embed the full public key, key resolution is, in order:
  1. Embedded `key=<base64_pub>` token on line 1 untrusted comment (or a `public key: <base64>` line after line 4), with matching 8-byte `key_id`;
  2. `<plugin>/plugin.minisig.pub` alongside `plugin.minisig`;
  3. Trying publisher keys already in your TrustStore (standard external `minisign` output works once the publisher is trusted).
- **Trust decisions**: verification only proves *cryptographic validity* for a key. `ValidTrusted` requires that exact canonical public key in `<config>/trusted-publishers.json` (atomic save, mode `0600`). Settings shows per-row badges: `unsigned` / `INVALID` (red) / `valid (untrusted key)` (amber, with display fingerprint) / `trusted` (green, with fingerprint). **Trust signer key** is offered only for cryptographically valid signatures and shows the key fingerprint in its tooltip so you can verify it out-of-band before trusting.
- **Install / update review flow**: **Settings › Extensions › Script plugins › Install / update…** picks a source folder containing `plugin.toml`:
  1. Computes `review_update(existing_dir_for_id_or_target, source_dir)` against your TrustStore: version change, added/modified/removed file counts, added/removed `plugin.json` permissions and `plugin.toml` capabilities, before/after signature status, and `requires_reapproval` caution. New folders also get a full review card.
  2. On **Confirm**, the client re-hashes `canonical_package_bytes` (FNV-1a source fingerprint). If any source file changed during review, the review refreshes and you must confirm a **second** time.
  3. Files copy to a staging sibling (symlinks rejected, `.git`/`.psbc` skipped, ≤512 files / ≤64 MiB), then swap atomically by rename (old folder moved to `.bak` and restored on failure), then rescan/reload the VM.

---

## M4-A: Host data APIs, model tools & tool guards (in-process plugin capabilities)

Declared in `plugin.toml` via custom top-level keys (default-deny AND user-granted in Settings › Extensions › Script plugins › **Host perms**):

```toml
host_capabilities = ["kv", "fs-read", "fs-write", "net", "state-read", "dialog", "agent-tools", "tool-guard"]
fs_scope = ["<project>"]            # required allowlist prefixes for fs-read (<project> supported)
fs_write_scope = ["<project>/data"] # separate prefixes for fs-write
net_hosts = ["api.example.com", "*.example.org"] # domain allowlist for net.fetch (bare "*" rejected)
```

- **API access**: `ctx.*` inside `defineWindow(ctx => ...)` AND `require("@pi-rune/m4")` at top level or inside plain CommonJS render plugins (`module.exports = { render }`). Both share the same implementation with hot-reload cleanup by registration origin.
- **Data Promise APIs** (native `async_fn` Promises settled on background workers via thread-safe `Completer`s — never block the UI thread): `storage.get/set/delete` (per-plugin `kv.json` under `plugins-data/<id>/`), `fs.read/list/exists/write` (canonical path confined to declared scopes, `..` and symlink escapes rejected, ≤512 KiB atomic write), `net.fetch` (allowlisted hosts only, no link-local metadata IPs, `max_redirects(0)` to prevent allowlist bypass via redirects, 4xx/5xx returned as normal `{status}` responses, ≤2 MiB body), `host.getState()` (sync whitelist snapshot, never tokens/secrets), and `ui.confirm/select/input` (native modal cards resolving Promises).
- **Model tools `AddTool({ name, label, description, parameters, timeoutMs?, execute })`** (`agent-tools` capability + user grant): published to **local `pi` subprocesses only** through a bundled bridge extension (`pi-rune-bridge.js`) over a private loopback HTTP bridge (random `127.0.0.1` port + per-run random Bearer token passed via subprocess env only). Model-facing names are always namespaced `<plugin_ns>__<name>` (cannot shadow `bash`/`edit`/`read`). `execute(args, meta)` may return a value or a Promise; removing/disabling a plugin syncs `pi.unregisterTool` on the next sync.
- **Tool guards `OnToolCall({ tools?, failClosed?, handler })`** (`tool-guard` capability AND the independent `Guard` switch, both default OFF): synchronous `handler({ toolName, toolCallId, input })` returning `{ block: true, reason, terminate? }` or `undefined`. pi only consumes `block`/`reason`/`terminate` (no input rewriting). `failClosed` (default false) controls timeout/error behavior; exceptions are caught in the JS shim so pi never treats a bridge failure as an unexpected extension throw. Decisions are recorded in the bounded 100-entry per-plugin audit buffer.
- Offline checks: `node scripts/check-bridge-extension.mjs` runs the bundled bridge extension under real Node ESM against a throwaway HTTP server to verify register/unregister/execute/guard behaviour.

