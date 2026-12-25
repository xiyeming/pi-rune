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
| `ui.button` | `text`, `icon`, `variant` (`contrast`/`primary`/`ghost`/`outline`/`danger`/…), `size` (`small`/`normal`/`large`), `disabled`, `loading` | `onPress(e)` |
| `ui.iconButton` | `icon` (`plus`, `check`, `copy`, `close`, `code`, `eye`, `fork`, `terminal`, `arrow-up`, `chevron-down`, …), `size` (`small` 24 / `normal` 28), `disabled`, `pressed`/`active`, `color`, `title` | `onPress(e)` |
| `ui.switch` | `checked`, `disabled`, `label` (accessibility label) | `onChange(e)` — read next value from `e.checked` (fields are top-level on the JS event) |
| `ui.badge` | `text`, `tone` (`accent`/`success`/`warning`/`danger`/`neutral`/`info`) | optional `onPress(e)` |

### Precompilation & preview

- Uninstall: each row under Settings › Extensions › Script plugins has an **Uninstall** button (confirm to remove the `plugins/<folder>` directory, drop the VM instance, and close its right-sidebar tab). Folders containing only `plugin.toml` are skipped by the legacy `plugin.json` scanner.
- `.psbc` cache: `pi-client --precompile-script-plugins [dir]` or the Settings `.psbc` button; fingerprinted so source edits fall back to source automatically. Hot reload replaces old `JsFn` handles on VM `start`.
- Screenshot of the bundled `AddCodeBlock` demo replacing a ```` ```pill ```` fence while keeping a Rust fence native:
  ```bash
  XDG_CONFIG_HOME=$(mktemp -d) ./target/debug/pi-client --scene script-fence --snap /tmp/script-fence.png
  ```
