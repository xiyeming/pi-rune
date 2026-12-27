# pi-rune

**English** | [简体中文](README.zh-CN.md)

A native desktop client for [pi](https://pi.dev), the coding agent — written in **Rust + [Rune](https://github.com/anomalyco/rune)** (one process, no Chromium).

pi runs as a child process over its documented RPC protocol (`pi --mode rpc`, JSONL on stdio); the window is a Rune GPU surface. That keeps UI frame time independent of the agent, and keeps a crashing extension or tool from taking the window down with it.

The UI reuses OpenCode's official Rune desktop crates (now maintained in the `anomalyco/opencode` monorepo under `packages/desktop`): `session-view` (transcript timeline and composer), `opencode-pickers` (model and thinking pickers), `opencode-ui` (palette, dialogs, popups, toasts, widgets), `opencode-kit` (model types) and `rune-theme-opencode` (icons), consumed **by path** rather than re-implemented.

![pi-rune main window](docs/screenshots/main.png)

## Features

| | |
|---|---|
| **Transcript** | OpenCode's own `session-view` timeline: streamed reveal, disclosures, tool rows, compaction/retry/interrupt rows, usage footer, jump-to-latest |
| **Composer** | the reference's composer: attachment chips, path pills, `/` `@` `+` menus, `!` shell mode, model & thinking-level pickers; `@` references both workspace files and directories (plain paths per Pi 1.11, backticked when containing spaces), works at the caret in multi-line drafts, after natural CJK/punctuation text or a pill, and re-indexes the workspace in the background on open and while open so newly copied files appear; thinking levels are localised and refreshed per model capabilities after model switches (clamped by pi); while running, Enter steers and Ctrl/Cmd+Enter (or the Queue follow-up bar button) queues a Pi `follow_up`, with clickable `steeringMode`/`followUpMode` chips (`one-at-a-time` / `all`) on the queue strip and inline `Disposition` handling |
| **Todos** | built-in `pi-rune-todos` extension with OpenCode-compatible `todowrite` tool; session todo state persisted as `pi-rune-todos` custom entries (survives compaction, branch/fork aware, re-injected into the system prompt each run); right-panel Todo tab with progress, add/complete/edit/delete/clear/filter and live `/pi-rune-todo` sync |
| **Sessions** | sidebar project tree: projects expand/collapse with nested session lists and aggregated activity; sessions from every project run concurrently in independent background runtimes (lazy-started on first prompt, capped at 6 live processes, idle sleep), per-row animated Working spinner / WaitingInput pulse / Unread / Error dots, background completion toasts + OS notifications + configurable sound effects (presets or custom audio file); filter, sort, drag within project, right-click menu with **Close session** (unloads a parked background session or moves an idle active session to a fresh draft), multi-select batch remove-from-list / permanent delete (confirmed; idle parked sessions are closed automatically before deletion), hide with Undo, localised relative times and session notices |
| **Projects** | all projects live in the sidebar project tree (expand/collapse persisted); `~/.config/pi-rune/projects.json`; welcome page with recent projects when none is open; per-project workspaces (files, Git, tasks, terminals) and per-session runtimes; new sessions start lazily on first prompt and background sessions sleep after 10 minutes idle |
| **Extension UI** | `confirm`/`select`/`input`/`editor` dialogs (docks for answerable ones), plus fire-and-forget `notify` → notices, `setStatus` → header chips, `setWidget` → cards above/below the composer, `setTitle`, `set_editor_text` |
| **Notices** | the reference's toast stack: exported files open with `tx.open_path`, hidden sessions restore with Undo, background session toasts open the session, update notices open the release page; scenario notifications cover session completion (active when unfocused/hidden + background), permission/input prompts, pi faults and failed retries, extension errors, failed compaction and task finish/fail; event categories, desktop notifications and sound effects are configurable under Settings › Notifications (custom audio file supported) |
| **Command palette** | Ctrl/⌘+K（兼容 Ctrl+Shift+P）: client actions + pi's `get_commands`, ranked (prefix > word start > tight subsequence) |
| **Localisation** | English + 简体中文 (`i18n.rs`), English source strings as keys, untranslated strings fall back to English; session menus, delete/close prompts, session toasts, the close confirmation and the system tray menu are localised (the tray rebuilds its menu when the language changes) |
| **Settings** | a panel-level screen with a left page rail: General, **Security**, Prompts, Appearance, Extensions, Notifications, Shortcuts, About (diagnostics + update check); customisable window shortcuts are recorded in Shortcuts and saved to `settings.json` |
| **Appearance** | theme (System / Dark / Light); 11 background presets — **Theme / Solid / Gradient / Pulse / Aurora / Spotlight / Starfield / Warp / Fluid noise / Waves / Cyber grid** — as a dropdown, with palette pickers, star hue/saturation/lightness/speed, gradient direction, breathing speed, effect speed/intensity, dim; shader presets (Fluid noise / Waves / Cyber grid and plugin shaders) expose both **Primary / Secondary colours** plus a **Shader ground** that can follow the theme or use a custom colour; optional **image / animated GIF / video** background; panel opacity + frosted glass; session/pane surface (left sidebar, conversation column and right panel together); UI/code/terminal fonts, terminal font size and whole-window zoom; code/file viewer background, opacity and blur |
| **Files & Git panel** | resizable right rail with **Changes / Files / Search / Run / Todo** tabs: **Changes** (conflicts/staged/unstaged groups, inline commit box, `opencode-code-view::DiffViewer` diffs, git history viewer with commit file diffs, full Git menu: commit, pull/push, branches, tags, rollback, discard), **Files** (lazy workspace tree, filter, **Show hidden files** eye toggle for dotfiles/dot-directories such as `.env` / `.github` in both tree and flat list while keeping `.git`/`node_modules` noise hidden, new file/folder, rename, move to trash, copy path / relative path, add to `.gitignore`, expand/collapse all), **Search** (project content search/regex/case-sensitive/whole-word with file-type filters, per-file grouped results, previous/next match, replace current/all with confirmation and a "don't ask again this session" checkbox; dirty open files are skipped and writes are atomic), **Run**, and **Todo** (session checklist with progress, add/complete/edit/delete/clear/filter) |
| **Run panel** | task runner reading `.zed/tasks.json`, `.vscode/tasks.json` (JSONC), `Makefile` targets and custom `.pi-rune/tasks.json`: text search (also matches tags), source dropdown, tag filter dropdown and toggle pills (multi-select tags with AND semantics — a task must carry every selected tag; Clear tags clears all), clickable `#tag` pills on each task (toggle that tag in the filter), multiple tags per task in the editor / `.pi-rune/tasks.json` (comma/space separated, deduplicated), preset tag library (`tags` in `.pi-rune/tasks.json`) with a **Manage tags…** entry in the tag dropdown opening a modal to create/delete tags (deleting also strips the tag from custom tasks), task editor toggles preset tags or creates new tags directly with removable selected chips (pills wrap inside the modal; the field area scrolls while the footer stays fixed inside the card), per-task **Delete** action (confirmation; removes the entry from `.pi-rune/tasks.json`, `.zed/tasks.json`, or `.vscode/tasks.json` and reports “Task deleted”), failed tasks offer **Ask AI** to send the masked command and latest log tail (up to 160 lines / 24k chars) into the conversation for analysis without touching the composer draft, filtered-result bulk actions **Start all** and **Delete all** (delete always confirms; removes matching custom tasks from `.pi-rune/tasks.json` and matching Zed/VS Code entries from their tasks.json files, Makefile targets stay untouched; ↻ reloads all task files, tags and `.env` values from disk with a spin animation and “Tasks refreshed” toast), sort by name/source, parallel runs, per-project and per-task env vars with recursive `${workspaceFolder}` / `${env:NAME}` expansion (loads project `.env` as defaults, project env overrides `.env`, task env overrides project env; deleting a non-empty variable asks first), collapsible logs (inline log and the expanded log modal let a mouse drag select across all lines), task editor dialogs, open in terminal |
| **File viewer & tabs** | files open in a modal or as main-window tabs; underline tab strip with pinned Session tab, hover close buttons, overflow fade + horizontal scrolling + open-files dropdown, right-click close current/others/left/right/all; Markdown and CSV previews, image/SVG viewer, syntax-highlighted editable code (`Ctrl+S`), saved badge, resizable panels; Markdown reading mode is selectable/copyable, keeps code-fence syntax highlighting, and blocks pointer pass-through to panels behind the modal; code-editor clicks map accurately after scrolling (including double-click word, triple-click line and drag selection); wrapped rows stay aligned with the code padding, long unbroken tokens break inside the viewport, log files get timestamp/level/thread-tag/JSON/`key=value` syntax highlighting, huge files over 512 KiB / 5,000 lines open in a read-only virtualized line viewer (wrapped + highlighted, safe for multi-megabyte mixed-script logs), and unmodified open files reload automatically when changed on disk (agent edits appear live; dirty buffers are never overwritten); `Ctrl+F` / `Ctrl+H` in-file find/replace bar (literal/regex, `Aa`, `Ab`, highlighted matches, previous/next, replace current/all with confirmation) |
| **Terminal** | real PTY + Ghostty VT surface placed side or bottom: multi-tab with smart titles (directory or shell name, numeric suffixes, rename dialog), unread-output dots, underline tabs with hover close buttons and right-click menu (rename, close current/others/left/right/all), tab dropdown, scrollback + scrollbar, drag/word/line selection, copy/paste, per-cell colours and cursor, drag-to-resize with resize-cursor splitters |
| **Session tree & fork** | header tree button showing `get_tree` branches and the active path; `fork` from any user message (prompt restored to the composer) **or inline Fork button on user bubbles**, plus `clone`; clickable Markdown file/relative links open in pi-rune's file viewer (with line jump), and `read`/`edit`/`write` tool rows have a hover button to open their target file in pi-rune |
| **Context & cost popup** | below-composer context strip (`icon + bar + used/limit + cache hit + cost`, click to open) opens a popup with the context treemap, cache-hit row, “Added over time” bars, and Session / Setup & rules ledgers (ported from `opencode-rune/plugins/context`) |
| **System tray & closing** | tray icon (StatusNotifierItem/dbusmenu on Linux, `NSStatusBar` on macOS, notification area on Windows) with localised Show window / Quit menu and click-to-restore (including Wayland activation tokens); the window close button opens a Minimize / Close card with a persistent "Don't ask again" checkbox, also configurable in Settings › General (Ask / Minimize to tray / Quit); Minimize hides to the tray, or falls back to a normal taskbar/dock minimize on Linux desktops with no tray host (plain GNOME without an AppIndicator extension) so the window can never become unreachable; Quit stops pi and task runners cleanly |
| **Auto-compaction** | toggle plus a 50–95% threshold slider; an idle session at or above the threshold triggers `pi compact` once per crossing; manual `/compact [instructions]` is offered in the slash menu and command palette and sends pi's RPC `compact` command with optional custom instructions |
| **Diagnostics** | panel listing pi's stderr tail and client faults (including bad protocol records), with copy-all |
| **Plugins (M1/M2)** | client plugins are folders under `~/.config/pi-rune/plugins/<id>/` with a `plugin.json` manifest and JSONL subprocess: declarative right-panel tabs, palette commands, settings rows, recordable shortcuts, file-viewer renderers, theme and WGSL background contributions; host APIs `notify`, `dialog.*`, `storage.*`, `state.get`, `fs.read/list/write`, `net.fetch`, `clipboard.read/write`, `open.*`, `prompt.send`; install/replace/uninstall and status/permissions/restart/logs in Settings › Extensions; PsychoScript plugins also support an **OpenCode `plugin.defineWindow` bridge**: `ctx.AddPanel` becomes right-sidebar tabs rendered via `(view, props)`, `ctx.AddCommand` joins the `Ctrl/Cmd+K` palette (with `slash.name` and `run`), **`ctx.AddCodeBlock`** replaces Markdown fenced code cards for declared languages via `TimelineHost::markdown_code_block` (returning `null` keeps native highlighting) plus native **`ui.button`/`iconButton`/`switch`/`badge`** with JS `onPress`/`onChange(e)` callbacks, `ctx.GetService` bridges `Toast`/`Theme`/`Commands` (unknown services or `ctx.Add*` calls fall through a lenient JS Proxy and are listed as unbridged in Settings rather than crashing boot), `@opencode/ui` aliases `@rune/ui` with OpenCode semantic color tokens, and **`.psbc` bytecode caches** load by source fingerprint (stale caches fall back to source; CLI `pi-client --precompile-script-plugins [dir]` or the Settings `.psbc` button precompiles in background and shows a `.psbc` badge). Also includes (`plugin.toml` checked via `opencode-plugin-spec` contract versions, sandboxed VM `render(view)` drawing native Rune `El` in a right-panel tab, 200ms watchdog / 64MiB heap, `server-write` capability gate on `sendPrompt`, file-watch hot reload with `saveHotState`/`loadHotState`, manual Reload and a Settings › Extensions Script plugins card; bundled demo auto-materialised on first run, screenshot via `--scene script-plugin`); see [docs/plugins.md](docs/plugins.md), [docs/script-plugins.md](docs/script-plugins.md) and `examples/plugins/example.todo/` |
| **MCP / extensions / skills** | Extensions page reads global and project config (project wins), includes a **Codemode** section (enable/defaultTools, on/only mode, inline tool-declaration budget) with search, source filters, collapsible counted sections, long-description expand, origin/tool/usage/missing-path/override warnings and masked secrets; add/edit/remove MCP servers (form with Fetch/Playwright/Filesystem templates, Global/Project scope, args and env), add or remove skill/extension paths, per-row actions menu (edit, copy command/name/path/tools, reveal/open config, remove), enable/disable all with confirmation, refresh via `/reload`, copy MCP config to another project/global, and JSON snapshot import/export; MCP edits merge-preserving unmanaged fields (`oauth`, `protocol`, `exposure` etc.), project toggles write project overrides, background `pi mcp list --json` adds live connection/tool-count/error badges (Refresh status button + 30s refresh while on the page), and row menus offer native OAuth sign-in/out (`pi mcp login`/`logout` with progress banner, Cancel and Drop cleanup); supports **Command (stdio)**, **HTTP (streamable HTTP + headers)**, and **SSE** (boxed through a bundled local stdio bridge because pi rejects legacy `type: "sse"` entries) |
| **Prompt files** | edits global `AGENTS.md` / `APPEND_SYSTEM.md` / `SYSTEM.md` and the project's `.pi/` copies with atomic writes |
| **Bundled skills** | two built-in Agent Skills compiled into the client, materialised under `~/.config/pi-rune/skills/` and loaded into every pi child with `--skill`: **pi-rune-tasks** (create/edit `.pi-rune/tasks.json` custom Run-panel tasks, env vars, variable expansion, existing Zed/VS Code/Makefile task sources) and **pi-rune-plugins** (develop/debug pi-rune client plugins — manifest, JSONL protocol, declarative UI, themes/backgrounds/file viewers/permissions — and pi extensions); available as `/skill:pi-rune-tasks` and `/skill:pi-rune-plugins`, with Chinese routing keywords for automatic selection |
| **Security** | project-trust prompt (`--approve` / `trust.json` with resume-preserving restart; untrusted-project warning + review button on Extensions page) and project-scoped MCP enable overrides; bundled `pi-rune-guard` pi extension (compiled into the client, materialised under `~/.config/pi-rune/extensions/`, loaded with `-e` alongside the bundled `pi-rune-todos` extension) asks before risky shell commands, out-of-workspace/sensitive file access and risky MCP tools in Smart or Strict mode; optional OS sandbox for the pi child (bubblewrap on Linux, Seatbelt sandbox-exec on macOS, AppContainer on Windows: read-only system files, workspace + `~/.pi` writable, private temp, credential dirs masked, network toggle); client plugins ask at runtime before filesystem/network/clipboard/external-open access and remember always-allow grants per version — Settings › Security |
| **Update check** | checks `xiyeming/pi-rune` GitHub Releases at startup and every 24 h; a newer version shows an in-app notice with **Open release**, and Settings › About shows status with **Check now** |

| **Persistent shared terminals (tmux)** | optional tmux-backed terminal tabs (`settings.json` `terminal_persistent`, default on when `tmux` is installed; plain PTY fallback): closing a tab or quitting pi-client only detaches the local `tmux attach-session` client while shells, dev servers and tmux sessions keep running on the tmux server (`pirune-*` sessions); surviving sessions are auto-discovered and reattached without stealing focus, right-click menu distinguishes **Detach tab (keep running in background)** from **Terminate persistent session (kill shell)** and offers **Attach persistent terminal…**; bundled `pi-rune-term` extension gives the agent `term_list` / `term_open` / `term_send` / `term_read` / `term_kill` on those exact same `pirune-*` tmux sessions (strict session-name whitelist, argv-only tmux calls, named-key allowlist) so human and agent share one terminal |
| **Context self-recovery & Handoff** | bundled `pi-rune-history` extension provides `history_search` and `history_read` to find exact wording from the current session's full JSONL after compaction (results mark `[COMPACTED-OUT of current context]` entries summarized out of the active context window, `history_read` returns full surrounding turns by line/id); strictly reads only the current session file, plus `session="parent"` for its immediate `parentSession` header (no arbitrary path argument). Client `/handoff [focus]` (slash menu, command palette or composer) opens a linked RPC `new_session` (`parentSession` linkage) and seeds it with a deterministic handoff prompt (focus, recent user requests verbatim, latest compaction summary, recent conversation tail, recovery-tool hints) |
| **Plugin card controls & session replies** | PsychoScript native `ui.*` grows from `button`/`iconButton`/`switch`/`badge` to include **`ui.table`** (string/`{key,label,width}` columns, object/array rows, zebra rows, `onRowPress(e)` and optional row `"reply"` click-to-send), **`ui.progress`**, **`ui.checkbox`**, **`ui.textInput`** (`State`-backed buffers, `onChange(e)`/`onSubmit(e)`, `sendOnSubmit`), and **`ui.tabs`**; any `ui.button` (and table rows with `reply`) can set `reply` / `sendToSession` / `sendMessage` (string, or `true` to send the label) to send a message into the current session **only on a real user click** (`El::chain_on_press`, runs alongside plugin `onPress`, never callable by plugin code in the background) |
| **Diff line comments to AI** | both working-tree diff and commit diff `DiffViewer` instances attach `LineNotes`: hover a line number and click `+` (or drag-select a line range first to comment on the range), write a note in the inline editor (`Enter` saves) to collect notes into a basket; toolbar above the diff offers **清空批注** and **发送 N 条批注给 AI 改代码**, building a single prompt with `path`, line range, old/new side label, current code snippet (new side) and each note, then closing overlays so the agent's edits are immediately visible |
| **Collaborative Markdown docs** | right-panel **文档 (Docs)** tab manages project docs in `<project>/.pi-rune/docs/*.md` (create, list, open in native `file_viewer` Markdown preview/source editor, one-click **@ 引用** path pill into composer); version snapshots stored outside the repo under config `doc-versions/` (unchanged content deduped), history view compares any version against current in native `DiffViewer` and **rolls back safely** (auto-snapshots current content first); **批注选中** button in file viewer header (or per-doc **批注**) brings selected source text / whole-doc target to the Docs annotation composer, and **发送批注给 AI 改文档** sends quoted Markdown + notes in one prompt |
| **SSH remote sessions & terminals** | per-project SSH binding (project right-click **SSH remote…** -> `host`, remote working directory supporting `~`, remote `pi` path) persisted in `<config>/ssh-projects.json`: spawning pi in that project runs `ssh -T -o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=15 <host> cd … && exec pi --mode rpc …` (local `-e` extension paths / sandbox not passed to remote); strict host whitelist rejects leading `-` (no `-oProxyCommand` option injection) and shell characters; **Open SSH remote terminal** (or modal button) opens an interactive `ssh -tt` PTY tab where password prompts work. project context menu **Remote sessions (SSH)…** lists recent remote `.jsonl` sessions over SSH in a background task (preview, timestamp, host path) and switches the remote `pi` child to a chosen session via RPC `switch_session`. Routing rule: new drafts run on the SSH host, while clicking an existing local `.jsonl` in the sidebar runs local `pi` with `--session` (nonexistent-local-path remote session resumes also run over SSH). Requires non-interactive key auth for remote RPC sessions; remote session history is read via the SSH menu/modal rather than merged into the local `.jsonl` sidebar index |

| **Remote access (phone browser Web)** | built-in zero-new-dependency HTTP + SSE server (`remote_web.rs`) running independent `pi --mode rpc` sessions with the bundled guard extension; controllable via **Settings › Security › 远程访问** (on/off switch, bind `127.0.0.1` / `0.0.0.0`, port `4179`/`8080`, auto-generated token + regenerate/copy, one-click pairing link `http://<host>:<port>/#token=…` auto-login where `#` fragment never goes over HTTP), **in-conversation controls** (session header globe icon: left-click live connect/disconnect, right-click menu for pairing links & public tunnel; composer slash `/remote`, `/remote on`, `/remote off`, `/remote public`, `/remote stop`), **command palette** (`Ctrl+K` → toggle, copy pairing link, start public tunnel), or headless CLI **`pi-client --serve [--bind 0.0.0.0] [--port 4179] [--token …] [--dir <项目>]`**; mobile page has token login (HttpOnly SameSite=Strict cookie for SSE), session/history picker, streaming message view, composer steer/abort and clean permission cards (command block + once/session/always/deny buttons, `web_ui_resolved` broadcast syncs answered cards across tabs). Off by default; non-loopback bind refuses an empty token. **External internet via Cloudflare Tunnel**: one-click managed `cloudflared` install (uses `gh release download` or `curl` into `~/.config/pi-rune/bin/`, no sudo), one-click temporary quick tunnel (`--protocol http2`, auto-parses `*.trycloudflare.com` URL and builds the public pairing link), or named tunnel via domain + `TUNNEL_TOKEN` env for a fixed domain; Settings embeds a detailed built-in operation guide (expandable) covering both temporary-domain and custom-domain setup step by step, `config.yml` copyable templates, security notes and FAQ |

### Screenshots

| | |
|---|---|
| ![Command palette](docs/screenshots/palette.png) **Command palette** (Ctrl/⌘+K) | ![Ask dock](docs/screenshots/ask-dock.png) **Question dock** (`ask_user` multi + free text) |
| ![Session menu](docs/screenshots/session-menu.png) **Session context menu** | ![Notices](docs/screenshots/notices.png) **Notices with actions** |
| ![Extension UI](docs/screenshots/extension-ui.png) **Extension chrome** (status, widget, title) | ![Settings](docs/screenshots/settings-appearance.png) **Appearance settings** |
| ![Shortcuts](docs/screenshots/settings-shortcuts.png) **Shortcut reference** | ![About](docs/screenshots/settings-about.png) **About** (updates, diagnostics, paths) |
| ![Welcome page](docs/screenshots/home.png) **Welcome page** (recent projects) | ![Close confirm](docs/screenshots/close-confirm.png) **Close project** confirm |
| ![Terminal](docs/screenshots/terminal.png) **Terminal panel** (multi-tab, smart titles, unread dots) | ![Files panel](docs/screenshots/files.png) **Files panel** (workspace tree + filter) |
| ![Changes panel](docs/screenshots/changes.png) **Changes panel** (staged/unstaged, commit box) | ![Run panel](docs/screenshots/tasks.png) **Run panel** + task editor |
| ![File tabs](docs/screenshots/file-tabs.png) **File tabs + code editor** | ![Context & cost](docs/screenshots/usage.png) **Context & cost treemap popup** |
| ![Starfield](docs/screenshots/starfield.png) **Starfield** background | ![Warp](docs/screenshots/warp.png) **Warp** background |
| ![Fluid noise](docs/screenshots/fluid.png) **Fluid noise** WGSL shader | ![Waves](docs/screenshots/waves.png) **Waves** WGSL shader |
| ![Cyber grid](docs/screenshots/cybergrid.png) **Cyber grid** WGSL shader | ![Git history](docs/screenshots/git-history.png) **Git commit history** viewer |
| ![Extensions](docs/screenshots/extensions.png) **Extensions page** (search, filters, MCP editor, warnings) | ![Plugin panel](docs/screenshots/plugins.png) **Client plugin** (Todo panel rendered from JSON UI tree) |
| ![Security](docs/screenshots/settings-security.png) **Security settings** (approval mode, bubblewrap sandbox) | ![Permission request](docs/screenshots/plugin-approval.png) **Plugin permission request** |
| ![Project tree](docs/screenshots/project-tree.png) **Project tree** (nested sessions, background status) | ![Todo panel](docs/screenshots/todo.png) **Right-panel Todo** (progress, add, complete, filters) |
| ![Batch remove](docs/screenshots/session-batch.png) **Batch management** (select sessions) | ![Batch delete confirm](docs/screenshots/session-batch-delete.png) **Batch delete** confirmation |
| ![Notification settings](docs/screenshots/settings-notifications.png) **Notifications & sound** (presets, custom audio file) | |

## Requirements

- **Rust 1.99** (`rust-toolchain.toml` pins it; older toolchains resolve `image` to a version `rune-image` cannot build)
- **pi** on `PATH` (`pi --mode rpc` speaks the protocol this client consumes)
- A sibling checkout of [anomalyco/opencode](https://github.com/anomalyco/opencode) at `../opencode` — its Rust desktop workspace lives in `packages/desktop/`, and pi-client takes its UI crates from `packages/desktop/crates` by path. CI and Release pin `OPENCODE_REF` (`e654298e91eaaa9c7f85722807dbd5a3b9f2ac2d`) with a sparse checkout of `packages/desktop`. Rune's rev must match `packages/desktop/Cargo.toml` (`python3 scripts/check-pins.py` enforces this). To bump: pull `../opencode`, sync every `rune*` rev to `packages/desktop/Cargo.toml`, and run `python3 scripts/check-pins.py` plus `cargo test`.
- Linux (Wayland/X11) tested; macOS/Windows follow Rune itself

## Download

Prebuilt packages on both **x86_64** and **arm64** are published on [GitHub Releases](https://github.com/xiyeming/pi-rune/releases):

- **Linux**: `.deb`, `.rpm`, `.pkg.tar.zst` (Arch/Omarchy, `pacman -U`), `.AppImage`, `.tar.gz` + `PKGBUILD`
- **Windows**: NSIS `.exe` installer, `.msi` (x64), portable `.zip`
- **macOS**: `.dmg`, `.pkg`, zipped `.app`

A local `pi` installation is required at runtime. The optional sandbox uses `bubblewrap` on Linux (declared by .deb/.rpm/PKGBUILD; other Linux packages show a diagnostic when missing), `/usr/bin/sandbox-exec` on macOS, and AppContainer on Windows (Windows 8+).

## Build & run

```sh
cargo build -p pi-client-desktop
./target/debug/pi-client                    # window in the current directory
./target/debug/pi-client --dir ~/src/app    # window in another workspace
./target/debug/pi-client --selftest         # check the install + protocol, no window
```

Tooling flags (forwarded to Rune):

```sh
./target/debug/pi-client --snap /tmp/out.png --scene dock-select   # a still of one scene
./target/debug/pi-client --scene demo --size 560x760 --snap x.png  # narrow layout
XDG_CONFIG_HOME=/tmp/cfg ./target/debug/pi-client --snap s.png --scene settings  # fresh settings
```

`PI_CLIENT_PI_ARGS="-e test/fixtures/dock-demo.ts"` adds extra pi flags for one run (the fixture
demonstrates `/ui-status`, `/ui-widget`, `/ui-notify`, `/ui-title`, `/ui-clear`, the ask tools, and
a destructive-bash permission gate).

Screenshots are regenerated from the headless scenes with `scripts/screenshots.sh` (run it with `SHADER_SHOTS=1` on Hyprland to also recapture the WGSL shader backgrounds, which briefly opens three real windows).

## Tests

```sh
cargo test                       # unit + integration tests: protocol framing, supervisor, reducer, layout geometry
cargo clippy --all-targets       # clean
```

Layout is asserted by geometry (`presented()` rects: alignment within 1 pt, gaps, column edges),
not by "the text is somewhere in the tree".

## Layout

```
crates/pi-protocol    wire types + JSONL framing (LF-only, 64 MiB cap, split UTF-8, U+2028-safe)
crates/pi-supervisor  spawns pi, pumps stdout/stdin/stderr, restart ladder, bounded queue
crates/pi-adapter     persisted pi messages -> opencode-kit's model (history pages)
crates/pi-sandbox-win Windows AppContainer helper mode (FFI isolated from unsafe-forbid workspace)
apps/desktop          the Rune window: state, reducer, view, dialogs, palette, settings, backgrounds, panels
apps/desktop/pi-extensions  bundled pi extensions (pi-rune-guard, pi-rune-todos, loaded with -e)
apps/desktop/pi-skills      bundled Agent Skills (pi-rune-tasks, pi-rune-plugins, loaded with --skill)
examples/plugins      example JSONL client plugin (Todo demo)
scripts/              screenshot + RPM packaging helpers
test/fixtures         an optional pi extension used to exercise the UI paths
docs/                 pitfalls (100+ entries), reuse notes, dialog notes, memory audit, plugins, screenshots
```

Deliberate boundaries:

* **`pi-protocol` never blocks.** Anything that can be wrong about the wire is decided and tested there.
* **`pi-supervisor` owns every thread.** The UI thread only drains a queue — it never reads a pipe.
* **The reducer is pure.** `apply(state, record) -> bool`; that `bool` is exactly "repaint".
* **The view is a function.** `fn(&State, &mut Cx<State>) -> El`, no lifecycle, no local state.

## Roadmap

Done (M0–M3): protocol, supervision, timeline/composer via the reference, dialogs/docks, session
list (filter/sort/drag/menu), projects + welcome page, palette, i18n (en/zh), settings screen,
theming, panel glass and background presets/media, extension UI surfaces.

Landed since:

- **Terminal panel**, **Run panel**, **Files & Git panel**, **File viewer & tabs** and **Session tree / fork**.
- **GPU shader backgrounds** (Fluid noise / Waves / Cyber grid) with speed and intensity sliders.
- **Context & cost popup** (treemap, cache hit, ledger), **diagnostics panel**, **auto-compaction threshold**.
- **Multi-process projects** (parking, 10-minute idle sleep, background runs).
- **MCP / extensions / skills toggles** and **prompt files** (global + project).
- **Fonts & zoom** (system font scan, per-role fonts, terminal font size, whole-window zoom).
- **Resizable panels** (left sidebar, right Files/Git panel, terminal) with resize cursors.
- **GitHub release update check** and **RPM packages** for Linux x64/arm64; Node-24 GitHub Actions and cross-platform release caching.
- **Project tree + nested session lists**, per-session background runtimes with lazy start, animated working/waiting/unread/error indicators, and per-workspace panels (files, Git, tasks, terminals).
- **Session Todo list** (`pi-rune-todos` extension, `todowrite`, custom session entries, compaction/branch persistence, right-panel management).
- **Desktop notifications + configurable sound effects** (built-in presets or custom audio file) in Settings › Notifications.
- **Security settings**: bundled permission guard (`smart`/`strict`), Linux bubblewrap / macOS Seatbelt / Windows AppContainer sandbox, plugin runtime approvals with per-version grants.
- **Codemode configuration** (Settings › Extensions), per-model thinking-level refresh and localisation, batch session remove/delete, quick-configurable custom window shortcuts.
- **Plugin system M1/M2** (right-panel tabs, palette, settings rows, shortcuts, file viewers, themes/backgrounds, host APIs, install/uninstall) and **MCP/extension/skill full management**.
- **Search & replace**: layout-aware `@` workspace directory mentions, in-file find/replace, right-panel project content search with regex/whole-word/file-type filters and confirm-remember replace (atomic writes, dirty-file skip).
- **Background & reader polish**: custom **Fluid noise / Waves / Cyber grid** colour pairs and shader ground override; selectable Markdown preview with restored code highlighting; accurate code-editor caret hit-testing after scrolling.
- **System tray & close behavior**: localised tray restore/quit menu, Minimize/Close close dialog with remember choice, Linux no-tray taskbar fallback, and background mention-index refresh for `@`.
- **Session lifecycle & i18n**: parked idle sessions close automatically before deletion, explicit **Close session** menu action, localised session notices/buttons, and the todo `Open` / session `Open` translation conflict fixed.
- **CI & releases**: pinned `anomalyco/opencode` (`packages/desktop`) sparse checkout, default-branch warm release caches shared by tags, deflaked attachment-chip test, and automatic release-workflow concurrency groups.

Next:

- richer Git flows (inline blame, guided merge/rebase conflict resolution)
- timeline refinements (inline fork button on user messages, custom extension entries)
- plugin M3 (themes/backgrounds runtime validation, embedded JS runtime, signed updates)
- macOS and Windows runtime verification of the sandbox backends

## Docs

- [docs/pitfalls.md](docs/pitfalls.md) — every bug worth remembering, with its guard test (100+ entries, 中文)
- [docs/reuse.md](docs/reuse.md) · [中文](docs/reuse.zh-CN.md) — what is reused from OpenCode (Rune) and why
- [docs/dialog.md](docs/dialog.md) · [中文](docs/dialog.zh-CN.md) — the dock/dialog design
- [docs/remote-access.md](docs/remote-access.md) · [中文](docs/remote-access.zh-CN.md) — remote access & phone connections guide (LAN, Cloudflare temporary/custom domains, `--serve`, cross-platform matrix, security model) · [高速通道价格与教程](docs/high-speed-channels.zh-CN.md)（[EN](docs/high-speed-channels.md)）
- [docs/self-hosted-server.zh-CN.md](docs/self-hosted-server.zh-CN.md) — self-hosted Rust server (`pi-rune-server`): security threat model, systemd / Caddy / hardened Docker deployment and verified pricing/guides
- [docs/memory.md](docs/memory.md) — bounded containers and their guards (中文)
- [docs/plugins.md](docs/plugins.md) · [中文](docs/plugins.zh-CN.md) — plugin system design, capability list and developer guide
- [docs/projects-plan.md](docs/projects-plan.md) — project feature plan and settings centre notes
- [docs/pitfalls.md](docs/pitfalls.md) — bug diary and guard-test notes (session runtimes, todo persistence, sandbox, release, UI)

## License / 许可证

[MIT](LICENSE) © 2026 xiyeming. Reused OpenCode (Rune) crates are MIT licensed.
