---
name: pi-rune-tasks
description: Create, edit, or explain custom tasks for the pi-rune desktop Run panel in .pi-rune/tasks.json (label, command, args, cwd, tags, project and per-task env vars, variable expansion), and use existing .zed/tasks.json, .vscode/tasks.json, or Makefile targets when present. Use when the user asks to add a task, build/test/dev/run script, run configuration, or modify .pi-rune/tasks.json. 当用户要求创建或修改 pi-rune 运行面板的自定义任务、添加构建/测试/启动脚本、给任务加标签或按标签筛选、调整任务环境变量或编辑 .pi-rune/tasks.json 时使用。
---

# Creating pi-rune Run-panel tasks

pi-rune's right-panel **Run** tab discovers tasks from four places in the project root:

1. `.pi-rune/tasks.json` — the client-managed custom tasks (editable in the Run tab; **prefer this** for new tasks).
2. `.zed/tasks.json`
3. `.vscode/tasks.json` (JSONC comments/trailing commas accepted)
4. `Makefile` targets (non-indented targets; `.PHONY`, patterns, and built-in specials skipped)

## `.pi-rune/tasks.json` format

```json
{
  "tags": ["backend", "java", "test"],
  "env": {
    "SPRING_PROFILES_ACTIVE": "dev"
  },
  "tasks": [
    {
      "label": "Backend: run",
      "command": "./mvnw",
      "args": ["spring-boot:run"],
      "cwd": "backend/depot-server",
      "tags": ["backend", "java"],
      "env": {
        "DEBUG": "1"
      }
    },
    {
      "label": "Frontend: test",
      "command": "npm",
      "args": ["test"],
      "cwd": "web",
      "env": {}
    }
  ]
}
```

Fields:

- Top-level `tags` (optional, string[]): the preset tag library shown in the task editor and tag manager. Tags used by custom tasks are merged into it automatically; deleting a preset tag in the tag manager also removes it from this project's custom tasks.
- Top-level `env`: `object<string,string>`, applied to every custom task in this project.
- `tasks`: array of objects. Each task:
  - `label` (required, string): display name; task id is `custom:<label>`. Keep labels unique and stable.
  - `command` (required, string): executable or shell command (e.g. `"cargo"`, `"npm"`, `"./gradlew"`, `"./mvnw"`).
  - `args` (optional, string[]): arguments appended to the command.
  - `cwd` (optional, string): working directory, relative to the project root or absolute; must exist.
  - `tags` (optional, string[] or comma-separated string): multiple free-form tags (e.g. `["backend", "test"]`), trimmed, leading `#` stripped, deduplicated case-insensitively, max 16. In the task editor you can toggle preset tags or type new ones directly (new tags join the preset library); selected task tags are removable chips. Tags render as `#tag` pills under each task; the tag filter row above the task list exposes every tag as a toggle pill for **multi-select filtering**. Multiple selected tags use **AND semantics**: a task must carry every selected tag to appear. Clicking a task's tag pill toggles that tag in the filter, clicking a selected filter pill again removes it, and the Clear tags pill clears all tag filters. The tag dropdown shows the active-tag summary and also lists the same toggles plus Manage tags…; text search matches tags too.
  - `env` (optional, object<string,string>): per-task variables; override the top-level `env`.
- JSON is parsed with JSONC stripping, but write clean JSON with 2-space indentation.
- `${workspaceFolder}`, `${workspaceRoot}`, `${workspaceFolderBasename}`, `${userHome}`, and `${env:NAME}` are expanded in `command`, `args`, `cwd`, and **all env values** (both top-level `env` and per-task `env`). `${env:NAME}` is resolved recursively against the merged task/project/top-level `.env`/process environment: `.env` in the project root (`KEY=VALUE`, comments, optional `export`/quotes) supplies missing variables, project `env` overrides `.env`, task `env` overrides project `env`, and env entries can reference other entries (e.g. `"PATH": "${env:JAVA_HOME}/bin:${env:PATH}"` or `"COPY": "${env:PROJECT_DIR}/logs"`). Unresolved names fall back to the process environment (or empty if still missing).
- On macOS/Linux the client runs `sh -c "<command> <quoted args>"`; on Windows it runs `cmd /C ...`. Normal commands with arguments work directly; for shell pipelines use a shell explicitly (e.g. `command: "bash"`, `args: ["-c", "..."]`).
- On Unix, if `./mvnw`/`./gradlew` is not executable, either run it via `command: "sh", args: ["-c", "./mvnw ..."]` or fix the executable bit. For cross-platform tasks prefer a wrapper already in the repo or a `sh`/`bash` task where appropriate.
- Never put secrets or passwords in `.pi-rune/tasks.json`; it is a plain project file.

## Workflow

1. Inspect the project first (`pom.xml`/`build.gradle`/`package.json`/`Cargo.toml`/existing tasks) so commands match the project's real toolchain.
2. Read any existing `.pi-rune/tasks.json` and **preserve** its other tasks and env entries; add or update only what the user asked for. Do not create duplicate tasks that already exist in `.zed/tasks.json`, `.vscode/tasks.json`, or the Makefile unless the user wants a custom override.
3. Write `.pi-rune/tasks.json` (create `.pi-rune/` if needed) with valid JSON.
4. Verify the JSON parses and referenced paths/tools exist. Tell the user to open/refresh the Run tab (right panel) and click the task; runs support parallel tasks, stop/restart, history output, and “open in terminal”. Every custom / Zed / VS Code task row also has a **Delete** action that asks for confirmation and removes just that entry from its definition file (`.pi-rune/tasks.json`, `.zed/tasks.json`, or `.vscode/tasks.json`); the success toast says “Task deleted”. The Run panel's tag filter/source/text filters produce a visible result list with **Start all** and **Delete all** bulk actions: Start all launches every matching task (skipping already-running ones); Delete all always asks for confirmation and removes matching custom entries from `.pi-rune/tasks.json` plus matching Zed/VS Code entries from `.zed/tasks.json` / `.vscode/tasks.json` (Makefile targets stay untouched). The ↻ refresh button reloads all task files (and `.env` values used on the next run) from disk, spins for a short animation, and shows a “Tasks refreshed” toast with the task count. Open tag management from the tag dropdown's 「Manage tags…」 entry to create/delete preset tags.
