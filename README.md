# pi-rune

**English** | [简体中文](README.zh-CN.md)

A native desktop client for [pi](https://pi.dev), the coding agent — written in **Rust + [Rune](https://github.com/anomalyco/rune)** (one process, no Chromium).

pi runs as a child process over its documented RPC protocol (`pi --mode rpc`, JSONL on stdio); the window is a Rune GPU surface. That keeps UI frame time independent of the agent, and keeps a crashing extension or tool from taking the window down with it.

The UI is built on the reference implementation of OpenCode Desktop for Rune: `session-view` (the transcript timeline, composer, model picker), `opencode-ui` (palette, dialogs, popups, toasts, widgets), `opencode-kit` (model types) and `rune-theme-opencode` (icons) are consumed **by path** rather than re-implemented.

![pi client](docs/screenshots/main.png)

## Features

| | |
|---|---|
| **Transcript** | OpenCode's own `session-view` timeline: streamed reveal, disclosures, tool rows, compaction/retry/interrupt rows, usage footer, jump-to-latest |
| **Composer** | the reference's composer: attachment chips, path pills, `/` and `@` and `+` menus, `!` shell mode, model & thinking-level pickers |
| **Sessions** | swimlane over `~/.pi/agent/sessions/--<cwd>--`: filter, sort (updated / created / name × ascent), drag to reorder, right-click menu (open, rename, export HTML, copy path, hide, delete), hide with Undo |
| **Projects** | the `pi` child's `cwd` is the project; switch restarts the child; list remembered in `~/.config/pi-rune/projects.json`; welcome page when none is open |
| **Extension UI** | `confirm`/`select`/`input`/`editor` dialogs (docks for answerable ones), plus fire-and-forget `notify` → notices, `setStatus` → header chips, `setWidget` → cards above/below the composer, `setTitle`, `set_editor_text` |
| **Notices** | the reference's toast stack, with notice buttons that open exported files (`tx.open_path`) and restore hidden rows |
| **Command palette** | ⌘K / ⇧⌘P: client actions + pi's `get_commands`, ranked (prefix > word start > tight subsequence) |
| **Localisation** | English + 简体中文 (`i18n.rs`), English source strings as keys, untranslated strings fall back to English |
| **Settings** | a panel-level screen in the reference's grammar: General, Appearance, Projects, Extensions, Notifications, Shortcuts, About |
| **Appearance** | theme (System/Dark/Light), panel opacity + frosted glass, background presets (**Theme / Solid / Gradient / Pulse / Aurora / Spotlight / Starfield / Warp**) with hue/saturation/lightness, direction and speed, optional **image / animated GIF / video** background, and a background dim slider |
| **Extensions page** | what this project's pi can load: skills and extensions from `get_commands`, MCP servers seen in the transcript |

### Screenshots

| | |
|---|---|
| ![Command palette](docs/screenshots/palette.png) **Command palette** (⇧⌘P) | ![Ask dock](docs/screenshots/ask-dock.png) **Question dock** (`ask_user` multi + free text) |
| ![Session menu](docs/screenshots/session-menu.png) **Session context menu** | ![Notices](docs/screenshots/notices.png) **Notices with actions** |
| ![Extension UI](docs/screenshots/extension-ui.png) **Extension chrome** (status, widget, title) | ![Settings](docs/screenshots/settings-appearance.png) **Appearance settings** |
| ![Welcome page](docs/screenshots/home.png) **Welcome page** (no project) | ![Close confirm](docs/screenshots/close-confirm.png) **Close project** confirm |
| ![Starfield](docs/screenshots/starfield.png) **Starfield** background | ![Warp](docs/screenshots/warp.png) **Warp** background |

## Requirements

- **Rust 1.99** (`rust-toolchain.toml` pins it; older toolchains resolve `image` to a version `rune-image` cannot build)
- **pi** on `PATH` (`pi --mode rpc` speaks the protocol this client consumes)
- A sibling checkout of [opencode-rune](https://github.com/anomalyco/opencode-rune) at `../opencode-rune` — the desktop crate takes its UI crates by path
- Linux (Wayland/X11) tested; macOS/Windows follow Rune itself

## Download

Prebuilt packages for **Linux** (`.deb`, `.AppImage`, `.pkg.tar.zst`), **Windows** (`.exe` / `.msi` / portable `.zip`) and **macOS** (`.dmg` / `.pkg`), on both **x86_64** and **arm64**, are published on [GitHub Releases](https://github.com/xiyeming/pi-rune/releases). Note that a local `pi` installation is required at runtime.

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

## Tests

```sh
cargo test                       # 258 tests: protocol framing, supervisor, reducer, layout geometry
cargo clippy --all-targets       # clean (the one deprecation warning is a dependency's)
```

Layout is asserted by geometry (`presented()` rects: alignment within 1 pt, gaps, column edges),
not by "the text is somewhere in the tree".

## Layout

```
crates/pi-protocol    wire types + JSONL framing (LF-only, 64 MiB cap, split UTF-8, U+2028-safe)
crates/pi-supervisor  spawns pi, pumps stdout/stdin/stderr, restart ladder, bounded queue
crates/pi-adapter     persisted pi messages -> opencode-kit's model (history pages)
apps/desktop          the Rune window: state, reducer, view, dialogs, palette, settings, backgrounds
test/fixtures         an optional pi extension used to exercise the UI paths
docs/                 pitfalls (100+ entries), reuse notes, dialog notes, memory audit, screenshots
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

Recently landed:

- **Terminal panel** — a real PTY + VT surface placed side or bottom, with drag-to-resize width/height,
  per-cell colours and cursor, scrollback & scrollbar, drag/word selection with copy/paste, focus-aware keyboard routing, and waker-driven immediate echo.
- **Run panel** — task runner tab reading `.zed/tasks.json`, `.vscode/tasks.json` (JSONC), `Makefile` targets and custom `.pi-rune/tasks.json`, with filtering, project + per-task env vars, parallel task runs, live output log, and confirmed stop/delete.
- **Files & Git panel** — right-hand lazy workspace tree and `git status` changes (`Ctrl+Shift+G`), with syntax-highlighted diffs via `opencode-code-view::DiffViewer`, plus a commit history viewer and Git operation menus (commit, pull/push, branch/tag management, rollback).
- **GPU shader backgrounds** — WGSL fragment-shader presets (fluid noise, waves, cyber grid) plus speed and intensity sliders for every animated preset.
- **Multi-process projects** — switching projects parks the `pi` child and full view state (draft, terminal, file tabs), so returning is instant and background turns keep running; idle children sleep after 10 min and resume their last session.
- **Session tree & fork** — header tree button showing `get_tree` branches and the active path, with `fork` from any user message (original prompt restored to the composer) and `clone`.
- **Configurable auto-compaction** — toggle auto-compaction and set the context threshold slider (50–95%); idle sessions at or above the threshold trigger `pi compact` automatically.
- **MCP / extensions / skills toggles** — reads global and project config (project wins), writes pi's
  own files and calls `/reload` for instant effect.
- **Prompt files** — edits global `AGENTS.md` / `APPEND_SYSTEM.md` / `SYSTEM.md` and the project's
  `.pi/` files directly, with atomic writes and hot reload.
- **Fonts & zoom** — system font scan with a searchable picker (UI / code / terminal), independent
  terminal font size, and whole-window zoom (`cx.zoom`).

Next:


## Docs

- [docs/pitfalls.md](docs/pitfalls.md) — every bug worth remembering, with its guard test (100+ entries, 中文)
- [docs/reuse.md](docs/reuse.md) · [中文](docs/reuse.zh-CN.md) — what is reused from opencode-rune and why
- [docs/dialog.md](docs/dialog.md) · [中文](docs/dialog.zh-CN.md) — the dock/dialog design
- [docs/memory.md](docs/memory.md) — bounded containers and their guards (中文)

## License / 许可证

[MIT](LICENSE) © 2026 xiyeming. Reused `opencode-rune` crates are MIT licensed.
