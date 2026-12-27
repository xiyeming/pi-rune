# pi-rune 插件系统设计

> 状态：**M1 + 部分 M2 已实现**：清单解析与子进程 JSONL 运行时、声明式右侧面板、Palette 贡献、设置贡献行（switch/input/select，持久化到 `plugins-data/<id>/settings.json` 并推送 `settings.changed`）、插件快捷键贡献（接入设置→快捷键可录制/重置）、宿主对话框 `dialog.confirm/select/input/editor`、`state.get`、`fs.read/list/write`、`net.fetch`、`clipboard.read/write`、`notify`、`storage.*`、`open.*`、`prompt.send`，以及插件安装/替换/卸载、崩溃重试、日志和示例 Todo 插件 `examples/plugins/example.todo/`。文件查看器贡献 `contributes.fileViewers` 已实现（按扩展名匹配，打开文件时发 `file.open` 事件并渲染插件返回的 JSON UI，示例见 `examples/plugins/example.todo/`）。主题贡献 `contributes.themes`（按 token 覆盖调色板，出现在 Appearance 配色方案）与背景贡献 `contributes.backgrounds`（WGSL 文件，出现在背景下拉菜单）也已实现；同时转发 `agent.start`/`agent.settled`/`transcript.changed` 事件。已另行落地：进程内 PsychoScript 内嵌 JS 运行时（独立 `plugin.toml` 清单 `entry`/`contract`，见 [script-plugins.zh-CN.md](script-plugins.zh-CN.md)）；已落地工具渲染钩子 `ctx.AddToolRender`、自定义条目渲染 `ctx.AddCustomEntry`（另为未匹配插件的 `display:true` 自定义条目提供原生 Markdown 卡片）、带运行时权限开关与审计日志的 `ctx.OnEvent` 事件钩子，以及 minisign 签名校验、发布者信任库与安装/更新差异审查；尚未实现运行时主题/背景校验、同步拦截否决工具执行的中间件与自动签名更新市场。本文回答三个问题：**如何实现**、**能实现哪些能力**、**插件怎么写**。
> 现有基础：pi 扩展（TypeScript，运行在 `pi` 进程内）已经可用；`pi-rune` 客户端已有命令面板、设置中心、右侧面板、终端、运行面板、文件查看器、自定义快捷键、通知等可挂载点。
> **pi-rune 内置 pi 扩展：** `pi-rune-guard`（权限审批）、`pi-rune-todos`（会话 Todo 列表 / `todowrite`）、`pi-rune-reload`（`/reload` 热重载）、`pi-rune-term`（共享 tmux 终端工具）与 `pi-rune-history`（压缩后历史原话检索/读取）共 5 个扩展编译进桌面二进制，释放到 `~/.config/pi-rune/extensions/`，通过 `pi -e` 自动加载，用户无需单独安装。客户端插件仍为可选项，放在 `~/.config/pi-rune/plugins/`。
> **内置技能：** `pi-rune-tasks`（运行面板 `.pi-rune/tasks.json` 自定义任务）与 `pi-rune-plugins`（客户端插件 / pi 扩展开发）同样编译进二进制，释放到 `~/.config/pi-rune/skills/<name>/SKILL.md`，通过 `--skill` 自动加载到每个 pi 子进程，可直接用 `/skill:pi-rune-tasks`、`/skill:pi-rune-plugins` 调用，也会按中英文描述自动路由。


## 1. 总体结论（推荐路线）

客户端插件建议做成 **「声明式清单 + 外部脚本进程（JSONL over stdio）」** 为主、**可选嵌入式 JS（`rune-psychoscript`）** 为辅：

- **清单（`plugin.json`）** 声明插件身份、权限、UI 贡献（右侧面板页签、命令面板项、设置页/行、状态栏按钮、快捷键等）。
- **逻辑（可选 `main.js` / 任意可执行程序）** 作为子进程运行，与客户端通过换行分隔的 JSON 通信；UI 线程永远不阻塞、不执行插件代码——和现有 `pi-supervisor` 的线程/队列模型一致。
- **UI 渲染**由宿主完成：插件返回声明式 JSON UI 树（row / col / text / button / input / switch / select / list / code / divider …），宿主把它映射成 Rune `El` 并套用当前主题色。这样插件无需了解 Rune API，主题/缩放/多语言/焦点路由/无障碍都能自动一致。
- **安全**：插件默认不启用；安装/启用时展示权限清单；文件、网络、进程、剪贴板全部走宿主白名单，且文件/网络/剪贴板/外部打开在运行时还会弹出审批（允许一次/本次会话/总是允许，按插件版本持久化）；崩溃不影响主窗口。
- 不建议第一阶段自研完整的嵌入式脚本引擎或 WASM ABI；先把清单 + 子进程协议 + 声明式 UI 做好，语言无关（JS / Python / Shell / Go 都能写插件）。后续如需更低启动延迟，再接入 `rune-psychoscript`（Rune 仓库现有依赖，opencode-rune 的 `opencode-plugin-runtime` 已使用同一运行时，可参考其清单/贡献/UI 节点设计，但它绑定 OpenCode 的宿主服务，不能直接原样复用）。

还有一条低成本路线：**直接写 pi 扩展（TypeScript）**。它已经能覆盖大量“代理行为”类需求（自定义工具、命令、权限拦截、生命周期事件、注入上下文、UI 对话框/通知/状态/组件），本文第 3 节与第 8 节给出它已经能做/不能做的事，第 2 节做路线对比。

## 2. 三条技术路线对比

| 路线 | 实现方式 | 擅长的能力 | 局限 |
|---|---|---|---|
| **A. pi 扩展**（今天即可用） | 写 TypeScript，放 `~/.pi/agent/extensions/` 或 `.pi/extensions/`，由 pi 进程加载 | 给 LLM 加工具；拦截/修改工具调用、上下文、压缩；注册 `/命令`；权限门；通过 `ctx.ui` 弹 confirm/select/input/editor、notify、状态、widget；会话持久化；注册 provider/MCP server | 运行在 pi 进程内、**与用户同权限**；RPC 模式下 `ctx.ui.custom()` 返回 `undefined`，TUI 专用能力（`setHeader`/`setFooter`/`setEditorComponent`/`setTheme` 等）不可用；**无法改变客户端自身的 UI 布局/面板/主题/文件查看器** |
| **B. pi-rune 客户端插件（推荐）** | 清单 + 子进程（JSONL）或内嵌 JS；声明式 UI 树由宿主渲染 | 客户端 UI 扩展：右侧面板页签、命令面板命令、设置页/行、文件查看器渲染器、主题/背景、快捷键、通知/对话框、读取客户端状态、调用宿主动作；也可通过宿主发 `prompt`/`command` 驱动 pi | 需要实现插件管理器/协议/权限/UI 渲染；不能直接调用 pi 进程内部 JS API（要借助 pi 扩展或宿主 RPC） |
| **C. 外部服务集成** | 插件独立进程，通过 HTTP/WebSocket/文件与 pi-rune 交互（宿主插件也可作为桥） | Webhook、CI、外部 API 同步、远程监控 | 仍需要一个薄客户端适配层才能展示 UI；纯服务侧交互可以完全放在 pi 扩展里 |

**推荐**：代理行为、工具、权限门、拦截类做 **pi 扩展（A）**；客户端界面/外观/面板/查看器/命令入口做 **客户端插件（B）**；两者通过一个可选的「桥接扩展」互通（例如 pi 扩展收到事件后发 `extension_ui_request`，客户端插件监听该事件）。

## 3. 能实现哪些能力（能力清单）

### 3.1 客户端 UI 能力（路线 B）
- **命令面板条目**：在 `Ctrl+Shift+P` 注册命令（标题、副标题、关键词、动作 id），支持分组与搜索。
- **右侧面板页签**：新增自定义页签（如图表、Todo、PR 检查、日志流），由宿主渲染声明式 UI，支持交互事件回传。
- **设置页 / 设置行**：注册独立设置页或往现有页面插入设置行（开关、滑块、下拉、输入框、按钮），值自动持久化到插件自己的存储。
- **头部 / 状态区**：状态点文案、徽标、顶部操作按钮（带自定义动作）。
- **通知 / 对话框**：带按钮的 toast、确认框、单选/多选、输入框、多行编辑器（宿主已有通知与对话框体系）。
- **Composer 菜单项**：`/`、`@`、`+` 菜单里的插件动作（例如插入提示词模板、附加文件）。
- **文件查看器渲染器**：为特定扩展名/类型提供只读/可编辑视图（声明式 UI 或调用宿主内置 Code/Markdown 组件）。
- **主题与背景**：注册额外主题色板/背景动画（WGSL 片段或声明式参数）；遵循设置里的明暗/缩放/无障碍。
- **快捷键**：注册动作并出现在「设置 → 快捷键」，复用现有可录制自定义机制（`shortcuts.rs`）。
- **终端 / 运行面板**：自定义任务来源、任务模板、环境变量注入、终端输出链接处理（打开 URL/文件）。
- **Git / 文件**：文件树/变更列表右键动作、自定义状态徽标、提交信息模板、只读检查器。

### 3.2 会话与代理交互能力（宿主桥接 + pi RPC）
- 读取当前只读状态：项目路径、当前会话 id/文件、模型/推理档、上下文用量、费用、会话列表、转录摘要。
- 发送动作：向 pi 发 `prompt`/斜杠命令、切换会话/项目、打开文件/终端、设置模型/推理档、触发压缩、导出会话。
- 监听事件：`agent_start/end/settle`、`message_start/update/end`、`tool_execution_*`、`compaction_*`、`auto_retry_*`、项目/会话切换、设置变更、主题变更。
- 代理侧深度能力（工具定义、拦截工具调用、注入上下文、自定义压缩、provider/MCP 注册）走 **pi 扩展**；客户端插件可通过宿主 API 发送消息或调用 pi 命令间接驱动。

### 3.3 数据、网络与系统能力（按权限授予）
- 插件私有 KV 存储（`~/.config/pi-rune/plugins-data/<id>/`）。
- 文件读写/列目录（权限声明为具体目录前缀，如 `fs.read:~/notes`、`fs.write:<project>`）。
- 网络请求（`net.fetch` 权限，限定域名列表）。
- 剪贴板读写 `clipboard.*`（需 `clipboard` 权限）。
- 打开外部文件/URL、在文件管理器中显示。
- 运行外部命令（`exec` 权限，仅插件自己的子进程或白名单命令）。
- 环境变量/密钥读取默认不可见；需要 `secrets` 权限并由用户选择绑定哪个键。

### 3.4 不能做 / 明确边界
- 不能在 UI 线程内直接运行插件代码，不能阻塞帧。
- 插件不能绕过宿主直接绘制 GPU（背景着色器必须提交 WGSL 并经宿主校验/编译）；不能替换核心聊天渲染器（后续可开放受控的 tool 渲染钩子）。
- `pi` 进程内部 JS API 只有 pi 扩展能访问；客户端插件不能直接 import `@earendil-works/pi-coding-agent`。
- 插件安装不等于可信：默认禁用，启用时展示权限；不静默联网/写文件。

## 4. 架构设计

```
~/.config/pi-rune/
  plugins/
    example.todo/
      plugin.json         ← 清单（必需）
      main.py             ← 逻辑（可选；也可在清单内联 command）
      assets/icon.svg     ← 可选资源（仅允许清单列出的相对路径）
  plugins-data/
    example.todo/state.json   ← 插件私有存储（宿主管理原子写）
  plugins.json             ← 用户启用/禁用/配置持久化（客户端已有 settings.json 可存放）
```

### 4.1 模块划分（新增代码位置）

| 新文件 / 模块 | 职责 |
|---|---|
| `apps/desktop/src/plugins/manifest.rs` | 解析/校验 `plugin.json`、权限列表、贡献声明、版本兼容（`api: "1"`） |
| `apps/desktop/src/plugins/supervisor.rs` | 插件进程生命周期：spawn、stdin/stdout JSONL 读写线程、有界队列、重启/崩溃状态；可复用 `pi-supervisor` 模式（不共享其协议类型） |
| `apps/desktop/src/plugins/protocol.rs` | 清单、宿主→插件事件、插件→宿主消息（serde 枚举 + JSONL 分帧）；带 `serde_json` 递归深度保护 |
| `apps/desktop/src/plugins/registry.rs` | 发现 `~/.config/pi-rune/plugins/*`、启用状态、贡献注册表（palette 项/右栏页签/设置行/快捷键/文件渲染器） |
| `apps/desktop/src/plugins/ui.rs` | 声明式 UI 树 → Rune `El` 渲染；事件命中回传 `panel.action`；主题 token 映射 |
| `apps/desktop/src/plugins/host.rs` | 宿主 API：通知、对话框、读写文件（权限校验）、KV、发 prompt/命令、打开路径、剪贴板、网络（权限校验） |
| `apps/desktop/src/plugins/mod.rs` | 对外入口：`poll(state, tx)`、贡献查询、设置页段、错误上报到诊断 |
| `state.rs` / `view.rs` / `palette.rs` / `git_panel.rs` / `keys.rs` / `settings.rs` | 接入：动态页签/命令项、渲染面板、快捷键分发、扩展设置页的插件列表、诊断日志 |

### 4.2 生命周期与线程模型

```
UI 线程（Rune）
  view() ──读取──▶ plugins registry（只读快照）
  key/press ──写入──▶ command queue（有界 4096）
  pi::poll() 每帧 drain ├── stdout 解析结果 -> state.plugins 更新、changed=true
                          └── 定时器/重启检查（不阻塞）

插件进程（每插件一个）
  stdin  ◀── {type:"init"|"event"|"invoke"|"shutdown"} JSONL（宿主写线程）
  stdout ──▶ {type:"command"|"render"|"notify"|"storage"|...} JSONL（宿主读线程）
  stderr ──▶ 保留尾部 N 行进入诊断（类似 pi-supervisor stderr_tail）
```

- 启动：`setup()` 发现清单、按 `plugins.json` 只启动启用项；`plugins.poll(state, tx)` 在主循环里 drain 队列。
- 崩溃：进程退出 → 该插件状态 `failed`（在扩展页显示错误 + 重启按钮）；输入防抖自动重启最多 3 次（退避 0.5/2/5s），避免死循环。
- `/reload` 或设置页「刷新」：重新扫描清单并重启有变化的插件。
- 卸载/禁用：停止进程（TERM→KILL 超时兜底），保留 `plugins-data` 直到用户明确删除。

### 4.3 清单 `plugin.json` 规范（v1）

```json
{
  "api": "1",
  "id": "example.todo",
  "name": "Todo Panel",
  "version": "0.1.0",
  "description": "A simple todo list in the right sidebar.",
  "author": "you",
  "homepage": "https://github.com/you/pi-rune-todo",
  "main": { "command": ["python3", "main.py"] },
  "permissions": ["state.read", "notify", "panel.right", "storage", "fs.write:<project>/.pi-rune-todo"],
  "contributes": {
    "palette": [
      { "id": "todo.open", "title": "Open Todo panel", "note": "Track session todos", "keywords": "todo task list" }
    ],
    "panels": {
      "right": [
        { "id": "todo", "title": "Todo", "icon": "checklist", "default": false }
      ]
    },
    "shortcuts": [
      { "id": "todo.open", "label": "Open Todo panel", "default": "ctrl+alt+t" }
    ],
    "settings": [
      {
        "page": "extensions",
        "id": "todo-settings",
        "title": "Todo",
        "rows": [
          { "type": "switch", "id": "show_done", "label": "Show completed", "default": true },
          { "type": "input", "id": "file", "label": "Storage file", "placeholder": ".pi-rune-todo/items.json" }
        ]
      }
    ]
  }
}
```

字段说明：

| 字段 | 说明 |
|---|---|
| `api` | 协议大版本，目前 `"1"`；宿主拒绝不兼容版本并在扩展页提示 |
| `id` | 反向域名式唯一 id（小写字母、数字、`-`、`_`、`.`） |
| `main` | `{ "command": ["可执行文件", "参数"...], "cwd"?: 相对插件目录 }`；省略表示纯声明式插件（无进程、只有清单贡献） |
| `permissions` | 权限字符串数组，见 4.4；未声明的 API 调用直接拒绝并回错误 |
| `contributes.palette[]` | 命令面板项：`id` + `title` + `note` + `keywords`；触发时给插件发 `palette.action` |
| `contributes.panels.right[]` | 右侧栏页签：`id`/`title`/`icon`（`rune_theme_opencode::icons` 名称）+ `default`（是否默认显示） |
| `contributes.settings[]` | 设置贡献：在 `extensions`（扩展页）或独立页嵌入行；行值存插件 KV |
| `contributes.shortcuts[]` | 注册到「设置 → 快捷键」的可自定义动作（复用 `shortcuts.rs`，保存到 `settings.json`） |
| `contributes.fileViewers[]` | 文件查看器：`extensions: ["csv","tsv"]` / `mime` + 对应渲染逻辑 id |
| `contributes.backgrounds[]` | 背景预设：`id`/`label`/`wgsl`（相对文件，宿主编译失败会回退并报错） |
| `contributes.themes[]` | 额外色板（token → 颜色值） |

### 4.4 权限模型

| 权限 | 含义 |
|---|---|
| `state.read` | 读取只读的客户端快照（项目、会话、模型、用量、主题、设置） |
| `notify` | `ui.notify` / `ui.dialog.*` |
| `panel.right` | 注册右侧栏页签并渲染 UI 树 |
| `storage` | 插件私有 KV 读写 |
| `fs.read:<前缀>` / `fs.write:<前缀>` | 读取/写入指定目录（含 `<project>`、`~` 占位符；路径规范化后检查，拒绝 `..` 越界） |
| `net.fetch:<hosts>` | 通过宿主代理发 HTTP 请求（只允许列出的域名，禁止携带宿主环境变量/密钥） |
| `clipboard` | 读写剪贴板 |
| `open` | 打开路径/URL/在文件管理器中显示 |
| `prompt.send` | 向 pi 发送 prompt 或命令（等价于用户输入，需在界面显示来源） |
| `sessions.switch` | 切换会话/项目 |
| `exec` | 运行插件自己的子命令（宿主只允许 `main.command` 声明的程序，不开放任意 shell） |
| `secrets` | 读取用户显式绑定的密钥（默认拒绝） |

### 4.5 宿主 ↔ 插件协议（JSONL，UTF-8，按 `\n` 分帧）

宿主 → 插件：

```json
{"type":"init","api":"1","plugin_id":"example.todo","project":"/home/u/src/app","theme":"dark","settings":{"show_done":true,"file":".pi-rune-todo/items.json"}}
{"type":"event","name":"panel.action","panel":"todo","action":"add","values":{"text":"buy milk"}}
{"type":"event","name":"palette.action","id":"todo.open"}
{"type":"event","name":"session.changed","session_id":"01a...","title":"Fix reconnect"}
{"type":"event","name":"transcript.message","role":"assistant","preview":"..."}
{"type":"event","name":"theme.changed","theme":"light"}
{"type":"event","name":"project.changed","path":"/home/u/src/other"}
{"type":"invoke","id":"call-42","method":"panels.render","params":{"panel":"todo"}}
{"type":"shutdown"}
```

插件 → 宿主：

```json
{"type":"ready","version":"0.1.0"}
{"type":"render","panel":"todo","tree":{ "type":"col", "gap":8, "children":[] }}
{"type":"command","method":"notify","title":"Todo","body":"Saved 3 items","kind":"info"}
{"type":"command","method":"storage.set","key":"items","value":[{"done":false,"text":"buy milk"}]}
{"type":"command","method":"dialog.confirm","id":"ask-1","title":"Delete item?","message":"...","buttons":["Cancel","Delete"]}
{"type":"action","method":"prompt.send","text":"Summarise my todo list"}
{"type":"log","level":"debug","message":"..."}
```

- 每条消息必须带 `type`；未知 `type`/字段被忽略并记日志，不崩宿主。
- `invoke` 带 `id`，插件以 `{"type":"result","id":"call-42","ok":true,"value":...}` 回应（宿主超时 5s 可取消）。
- 大 payload 限制（例如 1 MiB/条、插件 stderr 尾部 64 KiB、队列 4096 条），超限丢弃并报错——沿用 `pi-protocol` 的分帧/有界思想。
- JSON 嵌套深度上限 512（复用/同 `pi-protocol` 的防护，避免栈溢出）。

### 4.6 声明式 UI 树

宿主提供最小但够用的组件集（每帧从插件最新 `render` 树构建 Rune `El`；状态由插件自己保存并在动作后重新渲染）：

| 节点 `type` | 字段 | 说明 |
|---|---|---|
| `col` / `row` | `gap`, `padding`, `children` | 纵向/横向布局 |
| `text` | `text`, `tone` (`text`/`muted`/`faint`/`accent`/`danger`/`success`/`warning`), `wrap`, `maxLines` | 文本 |
| `button` | `label`, `action`, `values`, `variant` (`ghost`/`contrast`/`danger`), `enabled` | 点击回传 `panel.action` |
| `input` | `key`, `value`, `placeholder`, `multiline` | 变更随动作回传 `values`（或 `input.change` 事件） |
| `switch` | `key`, `checked` | 同上 |
| `select` | `key`, `value`, `options: [{value,label}]` | 下拉 |
| `list` | `items: [{id, title, note?, leading?, trailing?}]`, `selected`, `action` | 可点击列表（如 todo 行） |
| `code` | `text`, `language?` | 等宽/语法高亮文本块 |
| `progress` | `value`, `max` | 进度条 |
| `image` | `src`（仅插件目录内相对路径，经权限检查） | 图片 |
| `divider` / `spacer` | — | 分隔/弹性空间 |

约定：所有颜色走主题 token（`tone`），不暴露任意 RGB；尺寸/间距用点数；文本自动走 `i18n` 之外由插件自己负责文案（可在 `init` 里拿到 `language`）。

### 4.7 宿主 API（插件命令）

| `method` | 参数 | 权限 | 行为 |
|---|---|---|---|
| `notify` | `title, body, kind` | `notify` | toast 通知 |
| `dialog.confirm` / `dialog.select` / `dialog.input` / `dialog.editor` | 见宿主对话框；带 `id` | `notify` | 通过现有 `dialog` 层显示，结果以 `event` 回传 |
| `storage.get/set/delete` | `key`, `value` | `storage` | 原子写 `plugins-data/<id>/state.json` |
| `panels.render` | 响应式 `render` 树 | `panel.right` | 更新右侧栏页签 UI |
| `palette.add` | 也可以仅用清单；运行时增删需 `panel.right`/`notify`? | 一般免权限 | 动态命令面板项（可选 v2） |
| `clipboard.read/write` | — / `text` | `clipboard` | 经 `Tx::read_clipboard` / `tx.copy` |
| `open.path` / `open.reveal` / `open.url` | 路径/URL | `open` | 走系统打开 |
| `fs.read/list/write` | 路径、内容 | `fs.read:*` / `fs.write:*` | 权限校验后执行 |
| `net.fetch` | `url, method, headers?, body?` | `net.fetch:<hosts>` | 宿主网络线程请求（`ureq` + `net-trust`），超时 10s |
| `prompt.send` / `command.send` | `text` | `prompt.send` | 向 pi 发送输入（带插件来源标记通知） |
| `session.switch` / `project.switch` | `path` | `sessions.switch` | 切换 |
| `secrets.get` | `name` | `secrets` | 读取用户在设置页绑定的值 |

所有 API 调用失败返回 `{"type":"error","id":...,"code":"permission|timeout|...","message":"..."}`，同时记录到诊断面板（`state.note_fault`），不会静默失败。

### 4.8 与 pi 扩展（路线 A）的关系

- **pi 扩展**继续负责：工具注册、事件拦截、上下文注入、压缩策略、provider/MCP 注册、TUI/RPC 对话框。
- 客户端插件通过宿主 API 发送 `/command` 或 prompt，可触发 pi 扩展注册的命令/工具。
- 反向：pi 扩展的 `ctx.ui.notify/setStatus/setWidget/dialog` 已由客户端接收；可另加一个「扩展事件转发」开关，把 `transcript.message`/`tool_execution` 等推给客户端插件（需 pi RPC 事件已有数据，无需改 pi）。
- 长期可以在设置 → 扩展页统一展示：`Plugins` 区块（客户端插件，带启停/权限/错误/日志/重启）+ 现有 MCP/扩展/技能三块。

## 5. 实现里程碑（建议按此顺序开发）

### M1：可用的最小闭环（客户端插件）
1. `plugins/manifest.rs`：清单解析 + 校验 + 拒绝不兼容 `api`。
2. `plugins/supervisor.rs`：子进程 + JSONL 读线程 + 有界队列 + `drain` 接入 `pi::poll`。
3. 贡献注册：右侧栏新增「插件」页签或动态页签（先固定一个 `Plugins` 页展示插件面板选择器亦可），命令面板动态项。
4. 声明式 UI：`col/row/text/button/list/input/switch/divider/spacer`；动作回传 `panel.action`。
5. 宿主 API：`notify`、`storage.*`、`open.*`、`prompt.send`、`dialog.confirm`。
6. 设置 → 扩展页新增 **Plugins** 区块：列出发现插件、启用开关（写 `settings.json`）、权限展示、状态/重启/打开目录/日志。
7. 安全：权限白名单、默认禁用、超过队列/大小/超时处理；诊断面板显示插件错误。
8. 测试：清单校验单测、协议分帧/深度防护、几何测试（面板渲染位置）、场景图。

### M2：完整 UI 贡献与生态化
- 设置页贡献、快捷键贡献、通知/对话框全量、文件查看器渲染器、背景/主题贡献。
- 插件安装/卸载/更新：从本地目录、git 仓库、zip 包导入；`pi-rune plugin validate/test` 或设置页「安装插件」按钮。
- 插件日志面板/调试模式（`PIRUNE_PLUGIN_DEBUG=1` 打印 JSONL 收发）。
- `render` 增量优化：只有 `panels.render` 的 panel 重绘，按键事件只上报命中动作。

### M3：嵌入式运行时与钩子
- ~~内嵌 JS 运行时~~：**已落地**为独立的进程内 PsychoScript 运行时（独立 `plugin.toml` 清单，`entry` + `contract`），见 [script-plugins.zh-CN.md](script-plugins.zh-CN.md)。
- 工具渲染钩子 `ctx.AddToolRender`（在原工具行下方渲染原生 `ui.*` 卡片，返回 `null` 不影响原生行）：**已落地**（利用 `TimelineHost::code_block` 既有接缝桥接，未 fork `session-view`）。
- 自定义条目渲染 `ctx.AddCustomEntry` 与非内部 `display:true` 自定义条目卡片：**已落地**。
- 事件钩子 `ctx.OnEvent`（工具执行前 `tool_call`、执行后 `tool_result`、消息结束 `message`）：**已落地**为默认关闭、按插件授权并记录审计日志的**观察型异步钩子**（不能同步否决工具执行，受 200ms VM 看门狗保护）。同步拦截中间件属未实现的未来项。

### M4：插件市场与签名
- minisign（Ed25519 prehashed）签名校验、信任发布者库（`trusted-publishers.json` 0600）、文件/权限/capability 差异审查与原子替换安装：**已落地**。
- 剩余未做：中心化插件市场/索引、自动签名更新源与热重载时的权限升级弹窗。

## 6. 插件开发实现文档（开发者指南）

### 6.1 创建你的第一个插件（Todo 面板示例）

目录：`~/.config/pi-rune/plugins/example.todo/`

`plugin.json`：

```json
{
  "api": "1",
  "id": "example.todo",
  "name": "Todo",
  "version": "0.1.0",
  "description": "Minimal todo list panel",
  "main": { "command": ["python3", "main.py"] },
  "permissions": ["notify", "storage", "panel.right", "state.read"],
  "contributes": {
    "palette": [
      { "id": "todo.open", "title": "Open Todo panel", "note": "Track tasks", "keywords": "todo task" }
    ],
    "panels": {
      "right": [ { "id": "todo", "title": "Todo", "icon": "checklist" } ]
    }
  }
}
```

`main.py`（任意语言均可，只需读 stdin 写 stdout 的 JSONL）：

```python
#!/usr/bin/env python3
import json, sys

items = [{"id": "1", "title": "Try pi-rune plugins", "done": False}]
selected_panel = False

def send(msg):
    sys.stdout.write(json.dumps(msg, ensure_ascii=False) + "\n")
    sys.stdout.flush()

def render():
    rows = []
    for item in items:
        rows.append({
            "type": "list",
            "key": "item-" + item["id"],
            "items": [{"id": item["id"], "title": item["title"], "note": "done" if item["done"] else "open"}],
            "selected": item["id"],
            "action": "toggle"
        })
    tree = {
        "type": "col", "padding": 12, "gap": 8, "children": [
            {"type": "text", "text": "Session todos", "tone": "text"},
            {"type": "col", "gap": 6, "children": rows},
            {"type": "row", "gap": 6, "children": [
                {"type": "input", "key": "new", "placeholder": "New task…"},
                {"type": "button", "label": "Add", "action": "add", "variant": "contrast"}
            ]}
        ]
    }
    send({"type": "render", "panel": "todo", "tree": tree})

for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    kind = msg.get("type")
    if kind == "init":
        send({"type": "ready", "version": "0.1.0"})
        render()
    elif kind == "event" and msg.get("name") == "panel.action":
        action = msg.get("action")
        values = msg.get("values") or {}
        if action == "add" and values.get("new", "").strip():
            items.append({"id": str(len(items) + 1), "title": values["new"].strip(), "done": False})
            send({"type": "command", "method": "notify", "title": "Todo", "body": "Added", "kind": "info"})
        elif action == "toggle":
            item_id = msg.get("selected") or values.get("selected")
            for item in items:
                if item["id"] == item_id:
                    item["done"] = not item["done"]
        send({"type": "command", "method": "storage.set", "key": "items", "value": items})
        render()
    elif kind == "shutdown":
        break
```

启用插件：设置 → 扩展 → Plugins 区块打开开关，或编辑 `~/.config/pi-rune/settings.json`（实现 M1 后为 `"plugins": { "example.todo": true }`），随后刷新/重启；右侧栏出现 **Todo** 页签，命令面板出现 **Open Todo panel**。

### 6.2 调试流程

1. 在插件目录单独运行验证协议：`echo '{"type":"init","api":"1","plugin_id":"example.todo"}' | python3 main.py` 应输出 `ready` 与 `render` 行。
2. 设置页 Plugins 区块可查看状态（`running`/`failed`/`stopped`）、stderr 尾部与「重启」「在文件管理器中显示」。
3. 环境变量 `PIRUNE_PLUGIN_DEBUG=1` 会把收发 JSONL 打到诊断面板（实现时加）。
4. 校验与测试：清单错误显示在状态里（未知权限、重复 id、缺少 `main.command`、API 不兼容）；不要依赖未声明的权限。
5. 版本升级：保持 `api` 不变时向后兼容增加字段；破坏性变更升 `api` 为 `"2"`，宿主拒绝旧插件时提示原因。

### 6.3 权限与安全清单
- 最小权限：默认不要声明 `fs.write`、`exec`、`secrets`。
- 文件路径必须做规范化和目录前缀校验（`<project>` 指当前项目根，`~` 指家目录）；拒绝符号链接逃逸。
- 网络只通过 `net.fetch` 声明域名；不要在日志/错误里打印 token 与完整文件内容。
- 插件进程 stderr 会被截断保留；禁止把密钥写入 stderr/stdout。
- 插件 UI 只能渲染声明式树，不允许注入 HTML/WGSL 任意代码（`backgrounds.wgsl` 由宿主编译校验，失败回退）。
- 安装第三方插件前提示权限列表；禁用插件后立即停止进程。

### 6.4 pi 扩展现有能力的写法（路线 A，今天即可用）

写 `~/.pi/agent/extensions/review-guard.ts`：

```typescript
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

export default function (pi: ExtensionAPI) {
  pi.registerCommand("hello", {
    description: "Say hello",
    handler: async (args, ctx) => {
      ctx.ui.notify(`Hello ${args || "world"}!`, "info");
    },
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

`pi-rune` 已支持它通过 `ctx.ui.confirm/select/input/editor/notify/setStatus/setWidget/setTitle/set_editor_text` 发来的请求，并在设置 → 扩展页管理扩展开关。

### 6.5 常见问题

- **Q: 为什么不用 pi 扩展做所有事？**  
  A: pi 扩展运行在 `pi` 进程，无法改动客户端窗口布局/面板/主题/文件查看器，且 RPC 模式下部分 TUI 专属 API 不可用；客户端插件填补 UI 侧。
- **Q: 为什么插件是独立进程而不是内嵌 JS？**  
  A: 不阻塞 UI、崩溃隔离、语言无关、实现量小；协议与清单保持 `main.script` 可扩展，未来可无缝切换 `rune-psychoscript`。
- **Q: 插件能直接画任意自定义控件吗？**  
  A: v1 只允许声明式组件树（保证主题、无障碍、缩放一致）；如果确实需要新控件，优先提交给宿主内置组件。
- **Q: 插件能访问 pi 的会话文件/密钥吗？**  
  A: 只能通过宿主 API 按权限读取；不得直接绕过宿主访问（宿主也不为插件提供文件系统以外的隐式访问）。

## 7. 验收与测试策略

- 清单解析/权限校验/协议分帧/深度限制/大消息截断单测。
- 右侧面板与设置行几何断言（`presented()` rect：面板位置、页签宽度、滚动区域）。
- 端到端场景：内置示例插件（Todo）在 `--scene plugins` 静帧验证布局；在 `tests/session.rs` 断言面板标题/按钮/动作回传。
- 故障注入：插件进程立即退出、输出非法 JSON、超长行、超深 JSON、超时响应——宿主必须只标记该插件失败并在扩展页/诊断显示原因，不影响主窗口与其他插件。

## 8. 与现有代码的衔接清单

以下为 M1 前的衔接规划（**已全部落地**，右侧栏现支持动态页签，另有 PsychoScript 进程内插件路径）：
- `view.rs` 右侧栏支持按贡献动态追加页签；插件页签渲染 `plugins::panel(state, p, id)`。
- `palette.rs` 的 `items()` 合并 `plugins::palette_items(state)`，在 `run()` 里处理插件动作。
- `settings.rs` 的 `Page::Extensions` 增加 Plugins 区块（列出插件清单、开关、权限、状态、重启、打开目录）。
- `keys.rs` 把插件注册的快捷键接入自定义快捷键分发（`shortcuts.rs` AKTIONS 改为动态集合 + 默认值）。
- `state.rs` 增加 `plugins: PluginsState`（注册表快照、渲染树缓存、运行状态）。
- `pi.rs` 的 `poll` 调用 `plugins::poll(state, tx)`；事件从 `apply.rs`（apply_response/event）转发给 `plugins`。
- `diagnostics.rs` 显示插件日志/错误尾部。
- 新增 `docs/plugins.md`（英文）与本文件（中文）并加入 README 文档链接。

## 9. 下一步

M1/M2 子进程插件、PsychoScript 工具/自定义条目渲染钩子、带权限与审计的事件钩子、minisign 签名信任与安装/更新审查均已落地。后续重点：主题/背景运行时校验，以及 M4 插件市场索引与自动签名更新源。
