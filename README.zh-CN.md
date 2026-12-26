# pi-rune

[English](README.md) | **简体中文**

[pi](https://pi.dev) 编码代理的原生桌面客户端，用 **Rust + [Rune](https://github.com/anomalyco/rune)** 写成（单进程，无 Chromium）。

pi 作为子进程运行在其文档化的 RPC 协议上（`pi --mode rpc`，stdio 上的 JSONL）；窗口是一块 Rune 的 GPU 表面。这样 UI 帧时间与代理解耦，扩展或工具崩溃也不会把窗口带下去。

界面复用 OpenCode 官方 Rune 桌面组件（现已合入 `anomalyco/opencode` 主仓的 `packages/desktop`）：`session-view`（会话时间线与输入框）、`opencode-pickers`（模型与思考档选择器）、`opencode-ui`（调色板、对话框、弹层、通知、控件）、`opencode-kit`（模型类型）与 `rune-theme-opencode`（图标）都以 **path 依赖**复用，而不是重写一份。

![pi-rune 主界面](docs/screenshots/main.png)

## 功能

| | |
|---|---|
| **会话时间线** | 复用 OpenCode 自己的 `session-view`：流式排字、折叠、工具行、压缩/重试/中断行、用量脚注、跳到底部 |
| **输入框** | 参考实现的 composer：附件 chip、路径 pill、`/` `@` `+` 菜单、`!` shell 模式、模型与推理档选择器；`@` 同时引用工作区文件与目录（按 Pi 1.11 约定发送普通路径，含空格/U+3000 等空白时加反引号），支持多行草稿中按光标位置触发、中文/标点或 pill 后直接输入，并在打开时及保持打开期间后台重新索引工作区，新复制的文件会及时出现；思考等级已汉化，切换模型后按模型能力重新刷新（并跟随 pi 的 clamp）；流式运行中 Enter 立即 steer，Ctrl/Cmd+Enter 或上方「排队追问」按钮排队为 Pi `follow_up`（轮次结束后发送），队列条带上有 `steeringMode`/`followUpMode`（`逐条` / `全部`）切换 chip，并处理 `prompt`/`steer` 的 `Disposition: handled` 即时刷新 |
| **待办 Todo** | 内置 `pi-rune-todos` 扩展，提供兼容 OpenCode 的 `todowrite` 工具；会话待办以 `pi-rune-todos` custom entry 持久化（压缩不丢、fork/分支各自独立、每轮自动注入系统提示词）；右侧 Todo 面板支持进度、追加/完成/编辑/删除/清除/筛选，并通过隐藏命令与扩展实时同步 |
| **会话列表** | 侧栏项目树：项目可展开/折叠，下挂会话列表并聚合活动状态；多项目多会话各自独立后台运行（首次发送消息才懒启动，最多 6 个 live 进程，空闲休眠），行内动态显示工作中 spinner / 等待输入脉冲 / 未读 / 错误状态点，后台完成有 toast、系统桌面通知与可配置音效（预设或自定义音频文件）；筛选、排序、项目内拖动、右键菜单新增**关闭会话**（停止并卸载后台会话，或把空闲的活动会话切到新草稿）、批量「列表删除/永久删除」（确认；空闲的后台会话会先自动关闭再删除）、隐藏 Undo、中文相对时间与会话提示 |
| **项目** | 所有项目都在侧栏项目树中（展开/折叠状态持久化）；列表存 `~/.config/pi-rune/projects.json`；没有项目时是欢迎页并列出最近项目；每个项目独立工作区（文件、Git、任务、终端），会话各自独立运行时；新会话首次发送消息才懒启动，空闲 10 分钟自动休眠 |
| **扩展 UI** | `confirm`/`select`/`input`/`editor` 对话框（可用按钮回答的进 dock），以及 fire-and-forget 的 `notify` → 通知、`setStatus` → 表头 chip、`setWidget` → 输入框上下卡片、`setTitle`、`set_editor_text` |
| **通知** | 参考实现的通知栈：打开导出文件、Undo 恢复隐藏会话、后台会话通知可一键打开会话、更新提示打开发布页；场景通知覆盖会话完成（窗口失焦/隐藏时的当前会话 + 后台会话）、权限/输入等待、pi 进程故障与模型重试失败、扩展错误、压缩失败以及任务完成/失败；可在 设置 → 通知 按场景开关、配置系统桌面通知与提示音（支持自定义音频文件） |
| **命令面板** | Ctrl/⌘+K（兼容 Ctrl+Shift+P）：客户端动作 + pi 的 `get_commands`，带排序（前缀 > 词首 > 紧凑子序列） |
| **多语言** | English + 简体中文（`i18n.rs`），以英文原文作键，未翻译回落英文；会话菜单、删除/关闭提示、会话通知、关闭确认弹窗与系统托盘菜单均已汉化（切换语言时托盘菜单即时重建） |
| **设置** | 带左侧页面栏的面板级设置页：通用、**安全**、提示词、外观、扩展、通知、快捷键、关于（诊断 + 检查更新）；快捷键页可点击录制自定义窗口快捷键并保存到 `settings.json` |
| **外观** | 主题（系统/深色/浅色）；11 种背景预设——**主题 / 纯色 / 渐变 / 呼吸 / 极光 / 聚光 / 星空 / 星际穿越 / 流体噪声 / 波浪 / 赛博网格**——以下拉框选择，含调色、星空色相/饱和/亮度/缩放速度、渐变方向、呼吸速度、动效速度/强度、背景压暗；着色器预设（流体噪声 / 波浪 / 赛博网格及插件着色器）显示**主色 / 辅色**两个选择器，并新增**着色器底色**（可跟随主题或自定义颜色）；可选**图片 / 动图 GIF / 视频**背景；面板透明度 + 毛玻璃；左栏/会话区/右栏统一面板底色（纯色同时作用于左右面板）；界面/代码/终端字体、终端字号与全局缩放；代码/文件查看器背景、透明度与毛玻璃 |
| **文件与 Git 面板** | 可调宽的右侧栏 **变更 / 文件 / 搜索 / 运行 / 待办** 五个标签页：**变更**（冲突/已暂存/未暂存分组、内联提交框、`opencode-code-view::DiffViewer` 语法高亮 diff、提交历史查看器与提交文件 diff、完整 Git 菜单：提交、拉取/推送、分支、标签、回滚、放弃改动）、**文件**（懒加载工作区树、过滤、**显示隐藏文件**眼睛按钮：树视图与平铺列表都会显示 `.env` / `.github` 等隐藏文件与隐藏目录，同时继续跳过 `.git` / `node_modules` 等噪声目录，新建文件/文件夹、重命名、移到回收站、复制路径/相对路径、加入 `.gitignore`、展开/折叠全部）、**搜索**（项目文件内容搜索/正则/区分大小写/全词、指定文件类型过滤、按文件分组结果、上一个/下一个匹配、替换当前/全部替换，全部替换带确认与「本次会话不再提示」勾选；跳过未保存的已打开文件并原子写盘）和**运行**；**待办** 展示并管理当前会话 todo（进度、追加/完成/编辑/删除/清除/筛选，见「待办 Todo」） |
| **运行面板** | 任务运行器，读取 `.zed/tasks.json`、`.vscode/tasks.json`（JSONC）、`Makefile` 目标与自定义 `.pi-rune/tasks.json`：文本搜索（同时匹配标签）、来源下拉、标签筛选下拉与多选标签筛选 pill（可同时选多个标签，**AND 语义：任务必须同时具备全部所选标签**，清除标签一键清空），每个任务下方可点击的 `#标签` chip（点击切换该标签是否参与筛选），编辑弹窗与 `.pi-rune/tasks.json` 支持每任务多个标签（逗号/空格分隔、自动去重），预设标签库（`.pi-rune/tasks.json` 的 `tags`）与标签下拉里的「标签管理…」弹窗（可创建/删除标签，删除同时从自定义任务移除该标签），任务编辑弹窗可勾选预设标签或直接输入新标签并单独移除任务上的标签（标签 pill 自动换行、字段区在弹窗内滚动且底部按钮固定在卡片内不溢出），每个自定义 / Zed / VS Code 任务行都有**删除**按钮（单独删除，弹出确认；从 `.pi-rune/tasks.json`、`.zed/tasks.json` 或 `.vscode/tasks.json` 移除对应条目，成功后提示「任务已删除」），失败任务提供**AI 分析**按钮，一键把脱敏后的命令与最新日志尾部（最多 160 行 / 2.4 万字符）发送到当前对话让 AI 分析，不覆盖输入框草稿，筛选结果栏提供**全部启动**与**全部删除**（删除前始终确认；同时删除匹配的自定义任务与 Zed/VS Code 条目，Makefile 目标保持不变；↻ 刷新会重新读取磁盘上的全部任务文件、标签与 `.env` 值，带旋转动画与「任务已刷新」toast），按名称/来源排序、并行运行、项目级与任务级环境变量支持 `${workspaceFolder}` / `${env:NAME}` 递归展开（读取项目根 `.env` 作为默认值，项目 env 覆盖 `.env`，任务 env 覆盖项目 env；删除非空变量会确认）、可折叠日志（内联日志与展开的日志弹窗均支持鼠标跨多行连续选择）、任务编辑弹窗、在终端打开 |
| **文件查看器与标签** | 文件可在弹窗或主窗口标签页打开：下划线标签条 + 固定「会话」标签、hover 显示关闭按钮、溢出渐隐 + 横向滚动 + 已打开文件下拉、右键关闭当前/其他/左边/右边/全部；Markdown 与 CSV 预览、图片/SVG 查看、语法高亮可编辑代码（`Ctrl+S`）、已保存徽标、面板可调宽；Markdown 阅读模式支持选中复制、恢复代码块语法高亮，并阻止鼠标指针穿透到弹窗后的面板；代码编辑器滚动后点击落点准确（含双击选词、三击选行与拖拽选区）；自动换行与代码内边距对齐（修复换行续行左移/选区左侧缺失），超长无空格 token 也会在视口内折行；`.log` 日志支持时间戳、日志级别、线程标签、JSON 与 `key=value` 语法高亮；超过 512 KiB / 5000 行的大文件自动进入只读虚拟化行视图（保留自动换行与高亮，数 MB 中英混合日志也不会闪退）；未编辑的已打开文件在磁盘变化时自动刷新（AI 改动可实时看到，有未保存编辑时不会覆盖）；`Ctrl+F` / `Ctrl+H` 打开文件内查找/替换浮层（普通/正则、`Aa`、`Ab`、匹配高亮、上一个/下一个、替换当前/全部替换并确认） |
| **终端** | 真实 PTY + Ghostty VT 表面，侧边或底部放置：多标签智能标题（目录名或 shell 名，重名自动编号，支持重命名弹窗）、后台输出未读圆点、下划线标签 + hover 关闭按钮 + 右键菜单（重命名、关闭当前/其他/左边/右边/全部）、标签下拉、滚轮回滚与滚动条、拖选/双击选词/三击选行、复制粘贴、逐格颜色与光标、带调整光标的拖拽边框 |
| **会话树与分叉** | 表头「会话树」按钮查看 `get_tree` 分支结构与活跃路径；可从任意用户消息 `fork`（原文回到输入框）或 **用户气泡上的行内「分叉」按钮**，或 `clone` 克隆分支；回复内链接/相对文件链接在内建查看器打开并跳行，`read`/`edit`/`write` 工具行悬停按钮可直接在内建页打开目标文件 |
| **上下文与费用弹窗** | 输入框下方的上下文状态条（图标 + 进度条 + `用量/上限` + 缓存命中率 + 费用，点击打开弹窗；不再占表头位置）打开弹窗：上下文 Treemap、缓存命中行、「Added over time」柱状图，以及 Session / Setup & rules 账本（移植自 `opencode-rune/plugins/context`） |
| **系统托盘与关闭** | 托盘图标（Linux 走 StatusNotifierItem/dbusmenu，macOS 走 `NSStatusBar`，Windows 走通知区域），菜单含本地化的「显示窗口 / 退出 pi-rune」，左键点击恢复窗口（支持 Wayland activation token）；窗口关闭按钮弹出「最小化 / 关闭」确认卡并带「不再提示」勾选项，也可在 设置 → 通用 中选择 每次询问 / 最小化到托盘 / 直接退出；最小化隐藏到托盘，在无托盘宿主的 Linux 桌面（未装 AppIndicator 扩展的 GNOME 等）自动回退为普通最小化到任务栏/程序坞，避免窗口失联；退出会干净停止 pi 与任务子进程 |
| **自动压缩** | 开关 + 50%–95% 阈值滑块；空闲会话上下文达到阈值时自动触发一次 `pi compact`，回落后解锁；`/` 菜单与命令面板也提供手动 `/compact [说明]`，直接发送 pi RPC 的 `compact` 命令，可附带自定义压缩说明 |
| **诊断** | 面板列出 pi stderr 尾部与客户端故障（含坏协议记录），支持一键复制全部 |
| **插件（M1/M2）** | 客户端插件放在 `~/.config/pi-rune/plugins/<id>/`：`plugin.json` 清单 + JSONL 子进程；支持声明式 JSON UI 树渲染的右侧栏页签、命令面板项、设置贡献行、可录制快捷键、文件查看器、主题与 WGSL 背景；宿主 API 包括 `notify`、`dialog.*`、`storage.*`、`state.get`、`fs.read/list/write`、`net.fetch`、`clipboard.read/write`、`open.*`、`prompt.send`；扩展页支持安装/替换/卸载与状态、权限、重启、日志；PsychoScript 插件支持升级为 **OpenCode `plugin.defineWindow` 桥**：支持 `ctx.AddPanel`（自动映射为右侧栏标签页，带 `(view, props)` 参数渲染）、`ctx.AddCommand`（自动进入 `Ctrl/Cmd+K` 命令面板，支持 `slash.name` 与 `run`）、**`ctx.AddCodeBlock`**（自定义回复 Markdown 中指定语言代码围栏的卡片，桥接 `TimelineHost::markdown_code_block` 等钩子，返回 `null` 回退原生高亮卡），并新增原生 **`ui.button`/`iconButton`/`switch`/`badge`**（直接传 JS `onPress`/`onChange(e)` 回调，开关新值在 `e.checked`）、`ctx.GetService`（已桥接 `Toast`/`Theme`/`Commands`，其余服务与 `ctx.Add*` 经宽松 JS Proxy 兜底并在设置卡标注「未桥接」项），`@opencode/ui` 别名 `@rune/ui` 并内置 OpenCode 语义颜色 token（`bg-base`/`text-weak`/`status-danger` 等）解析。另支持 **`.psbc` 字节码预编译缓存**（源文件 FNV 指纹校验、过期自动回退源码，CLI `pi-client --precompile-script-plugins [目录]` 或设置卡 `.psbc` 按钮后台预编译并显示 `.psbc` 命中标记）。另内置（`plugin.toml` 经 `opencode-plugin-spec` 校验 contract 版本、`init.js` 在进程内沙箱 VM 运行并直接渲染右栏原生 Rune UI、200ms 看门狗与 64MiB 堆上限、`server-write` 能力门控 `sendPrompt`、文件监听热重载与 `saveHotState`/`loadHotState`、面板手动 Reload 及扩展页 Script plugins 管理卡；启动释放示例，可用 `--scene script-plugin` 截图）；详见 [docs/plugins.zh-CN.md](docs/plugins.zh-CN.md)、[docs/script-plugins.zh-CN.md](docs/script-plugins.zh-CN.md)（脚本插件开发指南）与 `examples/plugins/example.todo/` |
| **MCP / 扩展 / 技能** | 「扩展」页读取全局与项目配置（项目优先），含 **Codemode** 分区（开关 / defaultTools、on/only 模式、内联工具声明预算），支持搜索、来源筛选、带计数的可折叠分区、长描述展开，展示来源/已发现工具/使用次数/路径缺失/覆盖全局警告并遮罩敏感参数；可表单增删改 MCP 服务器（Fetch/Playwright/Filesystem 模板、全局/项目作用域、参数与环境变量），添加或移除扩展/技能路径，每行操作菜单（编辑、复制命令/名称/路径/工具、显示或打开配置、移除），带确认的全部启用/禁用，`/reload` 刷新，复制 MCP 配置到其他项目或全局，以及 JSON 快照导入/导出；MCP 表单合并且保留未编辑字段（`oauth`、`protocol`、`exposure` 等），项目内开关写项目覆盖而不动全局文件；通过后台 `pi mcp list --json` 显示实时连接状态/工具数/失败原因（可手动刷新或 30s 间隔自动刷新），行菜单支持原生 `pi mcp login` / `pi mcp logout` OAuth 登录/退出（带进度横幅与取消，关窗自动清理子进程）；MCP 增改支持 **命令（stdio）**、**HTTP（streamable HTTP + 请求头）** 与 **SSE**（因 pi 拒绝旧版 `type: "sse"`，由内置本地 stdio 桥接进程接入） |
| **提示词文件** | 直接编辑全局 `AGENTS.md` / `APPEND_SYSTEM.md` / `SYSTEM.md` 与项目 `.pi/` 同名文件，原子写入并热重载 |
| **内置技能** | 两个内置 Agent Skill 编译进客户端，释放到 `~/.config/pi-rune/skills/`，通过 `--skill` 自动加载到每个 pi 子进程：**pi-rune-tasks**（创建/修改 `.pi-rune/tasks.json` 运行面板自定义任务、环境变量、变量展开，兼容 Zed/VS Code/Makefile 任务源）与 **pi-rune-plugins**（开发/调试 pi-rune 客户端插件——清单、JSONL 协议、声明式 UI、主题/背景/文件查看器/权限——以及 pi 扩展）；可用 `/skill:pi-rune-tasks`、`/skill:pi-rune-plugins` 或由模型按中英文描述自动选用 |
| **安全** | 项目信任确认弹窗（`--approve` / `trust.json`、保留会话重启加载；扩展页提示未信任跳过）+ 内置 `pi-rune-guard` pi 扩展（编译进客户端，释放到 `~/.config/pi-rune/extensions/`，与内置 `pi-rune-todos` 一起通过 `-e` 加载），智能/严格模式下在高风险 shell 命令、工作区外或敏感文件访问与高风险 MCP 工具前询问；可选系统沙箱运行 pi 子进程（Linux 用 bubblewrap、macOS 用 Seatbelt sandbox-exec、Windows 用 AppContainer：系统文件只读、仅工作区与 `~/.pi` 可写、临时目录私有、屏蔽凭据目录、联网开关）；客户端插件在文件、网络、剪贴板和外部打开前运行时询问，并按版本记住总是允许的授权 —— 设置 → 安全 |
| **更新检查** | 启动时以及之后每 24 小时检查 `xiyeming/pi-rune` GitHub Releases；发现新版本时弹出应用内通知并带「打开发布页」，设置 → 关于显示状态与「立即检查」 |

| **持久共享终端（tmux）** | 可选 tmux 持久终端标签（`settings.json` `terminal_persistent`，默认开启，未安装 `tmux` 自动回退本地 PTY）：关闭标签或退出客户端只断开本地 `tmux attach-session` 客户端，shell 和后台服务在 tmux 服务端继续运行（统一 `pirune-*` 会话）；客户端重启或打开终端面板时自动发现并后台恢复附加（不抢焦点，手动关闭过的本次运行内不自动重弹）；标签右键区分「关闭/分离标签（保留后台运行）」与「终止持久会话（杀掉 shell）」，并提供「附加持久终端…」。内置 `pi-rune-term` 扩展给 AI 提供 `term_list` / `term_open` / `term_send` / `term_read` / `term_kill`，与人操作**同一批** `pirune-*` tmux 会话（严格会话名白名单、纯数组参数调用 tmux、命名键白名单） |
| **上下文自查与 Handoff** | 内置 `pi-rune-history` 扩展提供 `history_search` 和 `history_read`：压缩后仍能从当前会话完整 JSONL 找回原话（被压缩摘要移出当前上下文窗口的结果标注 `[COMPACTED-OUT of current context]`，`history_read` 按行号/id 读完整上下文原话）；只读当前会话文件，或通过 `session="parent"` 读当前文件 header 记录的直接父会话（不提供任意路径参数）。客户端支持 `/handoff [附加说明]`（`/` 菜单、命令面板或直接输入）：通过 RPC `new_session` 创建带 `parentSession` 链接的新会话，并自动发送交接提示（用户 focus、近期原话、最近压缩摘要、对话尾部和自查工具提示）立即继续工作 |
| **插件卡片控件扩充与回传会话** | PsychoScript 原生 `ui.*` 在 `button`/`iconButton`/`switch`/`badge` 基础上新增 **`ui.table`**（字符串或 `{key,label,width}` 列定义、对象/数组行、斑马纹、`onRowPress(e)`、行 `"reply"` 点击回传）、**`ui.progress`**、**`ui.checkbox`**、**`ui.textInput`**（挂在 `State` 的输入缓冲，支持 `onChange(e)`/`onSubmit(e)`、`sendOnSubmit`）、**`ui.tabs`**；任何 `ui.button` 以及带 `reply` 的表格行可设置 `reply` / `sendToSession` / `sendMessage`（字符串，或 `true` 发送按钮文字），**仅在用户真实点击时**通过 `El::chain_on_press` 与插件自身 `onPress` 并存地把消息发进当前会话（插件代码无法在后台自行触发） |
| **Diff 行批注一键改代码** | 工作区 diff 与提交 diff 的原生 `DiffViewer` 均接入 `LineNotes`：悬停行号点 `+`（或先拖选多行再点 `+` 对区间批注）在行间内联编辑器写批注（`Enter` 保存，可单条删除）进入批注篮；diff 上方工具栏提供「清空批注」和「发送 N 条批注给 AI 改代码」，把文件路径、行区间、新旧侧标签、新侧当前代码片段和每条意见组装成一条 prompt 发给 AI，并自动关闭弹窗让 AI 修改实时可见 |
| **轻量协作 Markdown 文档** | 右侧栏新增 **「文档」** 标签页管理 `<project>/.pi-rune/docs/*.md`：新建、列表、在内置 `file_viewer`（Markdown 预览/源码编辑）打开、一键 **@ 引用** 插入路径 pill 到输入框；版本快照存放在 config `doc-versions/`（内容不变自动去重，不污染 git 工作区），历史视图支持在原生 `DiffViewer` 里**对比当前**和**安全回滚**（回滚前自动把当前内容备份为新快照）；文件查看器头部新增「批注选中」（或每篇文档的「批注」按钮）把选中源码文字/整篇目标带进文档批注框，「发送 N 条批注给 AI 改文档」把引用 Markdown 原文 + 修改意见一次发给 AI 落盘修改 |
| **SSH 远端会话与远程终端** | 项目右键菜单「SSH 远端主机…」可为项目绑定 SSH 目标（主机、远端工作目录支持 `~`、远端 `pi` 可执行路径），保存在 `<config>/ssh-projects.json`：该项目启动 pi 时改为执行 `ssh -T -o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=15 <host> cd … && exec pi --mode rpc …`（不把本机 `-e` 扩展路径与本地沙箱套到远端）；严格 host 白名单拒绝 `-` 开头（防 `-oProxyCommand` 选项注入）与 shell 特殊字符；「打开 SSH 远程终端」（或弹窗按钮）打开交互式 `ssh -tt` PTY 标签页，支持在终端里输入密码，也可自行在远端跑 tmux。项目右键新增「远端历史会话（SSH）…」弹窗：后台通过 SSH 列出远端最近 `.jsonl` 会话（首条用户消息预览、时间、文件名）并可用 RPC `switch_session` 把远端 `pi` 切到选中会话。路由规则清晰分离：该项目的新草稿会话走 SSH 远端，点击侧栏里**本机已存在**的 `.jsonl` 会话文件则启动本机 `pi` 恢复，重启本机不存在的远端会话路径也走 SSH 带 `--session` 恢复。远程 RPC 会话需预先配好免密密钥登录；远端会话通过右键菜单/弹窗浏览切换，不混入本地 `.jsonl` 侧栏索引 |

| **远程访问（手机浏览器 Web）** | 内置零新增重依赖 HTTP + SSE 服务（`remote_web.rs`），为远程会话独立拉起带内置 guard 扩展的 `pi --mode rpc` 子进程；支持三种控制方式：**UI**（设置 → 安全 → 远程访问：开关、监听地址 `127.0.0.1`/`0.0.0.0`、端口 `4179`/`8080`、自动生成令牌与重生成/复制、一键配对链接 `http://<host>:<port>/#token=…` 点开自动登录，`#` 片段不经网络传输）、**对话内实时控制**（会话表头地球图标左键即连/即关、右键复制配对链接与公网隧道菜单；输入框斜杠 `/remote`、`/remote on`、`/remote off`、`/remote public` 公网隧道、`/remote stop`）、**命令面板**（`Ctrl+K` 搜「远程访问」一键开关、复制配对链接到剪贴板、开启公网隧道）以及**命令行无窗口模式**（`pi-client --serve [--bind 0.0.0.0] [--port 4179] [--token …] [--dir <目录>]`）；手机网页支持令牌登录（Cookie 供 SSE 自动携带）、活动会话/最近历史会话选择、流式消息查看、输入发送/插队/停止，以及干净的权限卡片（命令块 + 允许一次/本次会话/总是/拒绝按钮，回复后通过 `web_ui_resolved` 同步关闭其它标签页的同一张卡片）。默认关闭，非回环监听拒绝空令牌。**外网（Cloudflare Tunnel）集成**：设置页可直接一键「下载安装 cloudflared」（优先 `gh release download`，备选 `curl` 自动检测本机代理，装到 `~/.config/pi-rune/bin/` 免 sudo）、一键「启动临时隧道」（cloudflared 快速隧道 `--protocol http2`，自动生成 `https://….trycloudflare.com` 外网配对链接）或填自有域名 + Tunnel Token「启动命名隧道」（Token 经环境变量 `TUNNEL_TOKEN` 传递不进进程参数）得到固定公网链接；内置可展开《远程外网访问操作手册》完整覆盖**临时域名**与**自有域名**控制台分步流程、CLI `config.yml` 模板（带一键复制）、安全须知与 FAQ |

### 截图

| | |
|---|---|
| ![命令面板](docs/screenshots/palette.png) **命令面板**（Ctrl/⌘+K） | ![提问 dock](docs/screenshots/ask-dock.png) **提问 dock**（`ask_user` 多选 + 补充） |
| ![会话右键菜单](docs/screenshots/session-menu.png) **会话右键菜单** | ![通知](docs/screenshots/notices.png) **带动作的通知** |
| ![扩展 UI](docs/screenshots/extension-ui.png) **扩展 chrome**（状态、widget、标题） | ![设置](docs/screenshots/settings-appearance.png) **外观设置** |
| ![快捷键](docs/screenshots/settings-shortcuts.png) **快捷键一览** | ![关于](docs/screenshots/settings-about.png) **关于**（更新、诊断、路径） |
| ![欢迎页](docs/screenshots/home.png) **欢迎页**（最近项目） | ![关闭确认](docs/screenshots/close-confirm.png) **关闭项目确认** |
| ![终端](docs/screenshots/terminal.png) **终端面板**（多标签、智能标题、未读点） | ![文件面板](docs/screenshots/files.png) **文件面板**（工作区树 + 过滤） |
| ![变更面板](docs/screenshots/changes.png) **变更面板**（暂存/未暂存、提交框） | ![运行面板](docs/screenshots/tasks.png) **运行面板** + 任务编辑 |
| ![文件标签](docs/screenshots/file-tabs.png) **文件标签 + 代码编辑器** | ![上下文与费用](docs/screenshots/usage.png) **上下文与费用 Treemap 弹窗** |
| ![星空](docs/screenshots/starfield.png) **星空**背景 | ![星际穿越](docs/screenshots/warp.png) **星际穿越**背景 |
| ![流体噪声](docs/screenshots/fluid.png) **流体噪声** WGSL 着色器 | ![波浪](docs/screenshots/waves.png) **波浪** WGSL 着色器 |
| ![赛博网格](docs/screenshots/cybergrid.png) **赛博网格** WGSL 着色器 | ![提交历史](docs/screenshots/git-history.png) **Git 提交历史**查看器 |
| ![扩展](docs/screenshots/extensions.png) **扩展页**（搜索、筛选、MCP 编辑、警告） | ![插件面板](docs/screenshots/plugins.png) **客户端插件**（JSON UI 树渲染的 Todo 面板） |
| ![安全](docs/screenshots/settings-security.png) **安全设置**（审批模式、bubblewrap 沙箱） | ![权限请求](docs/screenshots/plugin-approval.png) **插件权限请求** |
| ![项目树](docs/screenshots/project-tree.png) **项目树**（嵌套会话、后台状态） | ![待办面板](docs/screenshots/todo.png) **右侧待办面板**（进度、追加、完成、筛选） |
| ![批量管理](docs/screenshots/session-batch.png) **批量管理**（多选会话） | ![批量删除确认](docs/screenshots/session-batch-delete.png) **批量永久删除**确认 |
| ![通知设置](docs/screenshots/settings-notifications.png) **通知与音效**（预设、自定义音频文件） | |

## 环境要求

- **Rust 1.99**（`rust-toolchain.toml` 已钉住；更老的工具链会把 `image` 解析到 `rune-image` 编译不过的版本）
- `PATH` 上有 **pi**（`pi --mode rpc` 说的就是这个客户端消费的协议）
- 在 `../opencode` 有一份 [anomalyco/opencode](https://github.com/anomalyco/opencode) 的同级 checkout —— 其 Rust 桌面工作区在 `packages/desktop/`，桌面 crate 以 path 依赖它的 `packages/desktop/crates`。CI 与 Release 用 `sparse-checkout: packages/desktop` 固定 `OPENCODE_REF`（`e654298e91eaaa9c7f85722807dbd5a3b9f2ac2d`）。Rune rev 必须与 `packages/desktop/Cargo.toml` 一致（`python3 scripts/check-pins.py` 强制检查）；升级时拉取 `../opencode`、同步所有 `rune*` rev 后跑该脚本和 `cargo test`。
- 在 Linux（Wayland/X11）测过；macOS/Windows 跟随 Rune 本身

## 下载

[GitHub Releases](https://github.com/xiyeming/pi-rune/releases) 提供 **x86_64** 与 **arm64** 两种架构的预构建包：

- **Linux**：`.deb`、`.rpm`、`.pkg.tar.zst`（Arch/Omarchy，可直接 `pacman -U`）、`.AppImage`、`.tar.gz` + `PKGBUILD`
- **Windows**：NSIS `.exe` 安装包、`.msi`（x64）、便携 `.zip`
- **macOS**：`.dmg`、`.pkg`、压缩的 `.app`

运行时需要本机已安装 `pi`。可选沙箱在 Linux 需要 `bubblewrap`（`bwrap`，deb/rpm/PKGBUILD 已声明依赖，其他包缺少时会给出诊断），macOS 使用系统自带的 `/usr/bin/sandbox-exec`，Windows 使用 AppContainer（Windows 8+）。

## 构建与运行

```sh
cargo build -p pi-client-desktop
./target/debug/pi-client                    # 在当前目录开窗口
./target/debug/pi-client --dir ~/src/app    # 在别的工作区开窗口
./target/debug/pi-client --selftest         # 检查安装与协议，不开窗口
```

工具参数（原样转发给 Rune）：

```sh
./target/debug/pi-client --snap /tmp/out.png --scene dock-select   # 单场景静帧
./target/debug/pi-client --scene demo --size 560x760 --snap x.png  # 窄窗布局
XDG_CONFIG_HOME=/tmp/cfg ./target/debug/pi-client --snap s.png --scene settings  # 全新的设置
```

`PI_CLIENT_PI_ARGS="-e test/fixtures/dock-demo.ts"` 为单次运行追加 pi 参数（这个 fixture 演示
`/ui-status`、`/ui-widget`、`/ui-notify`、`/ui-title`、`/ui-clear`，ask 工具，以及一条危险命令的权限门）。

截图可用 `scripts/screenshots.sh` 从无头场景重新生成（如需重拍 WGSL 着色器背景，在 Hyprland 上以 `SHADER_SHOTS=1` 运行，它会短暂打开三个真实窗口抓图）。

## 测试

```sh
cargo test                       # 单元与集成测试：协议分帧、进程监护、reducer、布局几何
cargo clippy --all-targets       # 0 warning
```

布局用几何断言（`presented()` 的 rect：1pt 内对齐、间距、列边缘），不是"树里能找到这段文字"。

## 目录结构

```
crates/pi-protocol    线上类型 + JSONL 分帧（只按 LF、64 MiB 上限、跨块 UTF-8、U+2028 安全）
crates/pi-supervisor  起 pi、泵 stdout/stdin/stderr、重启阶梯、有界队列
crates/pi-adapter     持久化的 pi 消息 -> opencode-kit 模型（历史页）
crates/pi-sandbox-win Windows AppContainer 辅助模式（FFI 与 workspace forbid-unsafe 隔离）
apps/desktop          Rune 窗口：状态、reducer、视图、对话框、命令面板、设置、背景、面板
apps/desktop/pi-extensions  内置 pi 扩展（pi-rune-guard、pi-rune-todos，通过 -e 加载）
apps/desktop/pi-skills      内置 Agent Skill（pi-rune-tasks、pi-rune-plugins，通过 --skill 加载）
examples/plugins      示例 JSONL 客户端插件（Todo demo）
scripts/              截图与 RPM 打包辅助脚本
test/fixtures         一个可选的 pi 扩展，用来走通 UI 各条路径
docs/                 踩坑记录（100+ 条）、复用说明、对话框说明、内存审计、截图
```

刻意的边界：

* **`pi-protocol` 从不阻塞。** 凡是线上可能出错的地方都在这层判定并测试。
* **`pi-supervisor` 拥有所有线程。** UI 线程只消费队列——从不读管道。
* **reducer 是纯函数。** `apply(state, record) -> bool`；这个 `bool` 就是"要不要重画"。
* **视图是函数。** `fn(&State, &mut Cx<State>) -> El`，没有生命周期、没有局部状态。

## 路线图

已完成（M0–M3）：协议、进程监护、复用参考的时间线与输入框、对话框/dock、会话列表（筛选/排序/拖动/右键）、项目与欢迎页、命令面板、多语言（en/zh）、设置页、主题、面板玻璃与背景预设/媒体、扩展 UI 各面。

之后完成：

- **终端面板**、**运行面板**、**文件与 Git 面板**、**文件查看器与标签**、**会话树与 fork / clone**。
- **GPU 着色器背景**（流体噪声 / 波浪 / 赛博网格），带速度与强度滑块。
- **上下文与费用弹窗**（Treemap、缓存命中、账本）、**诊断面板**、**自动压缩阈值**。
- **多进程多项目**（停泊、空闲 10 分钟休眠、后台运行）。
- **MCP / 扩展 / 技能开关**与**提示词文件**（全局 + 项目）。
- **字体与缩放**（系统字体扫描、分角色字体、终端独立字号、全局缩放）。
- **可调宽面板**（左侧会话栏、右侧文件/Git 面板、终端），分割条显示调整光标。
- **GitHub 发布更新检查**与 Linux x64/arm64 的 **RPM 安装包**；Node 24 GitHub Actions 与跨平台发布缓存。
- **项目树 + 嵌套会话列表**、会话级后台运行时与懒启动、工作中/等待输入/未读/错误动态状态图标、项目级工作区（文件/Git/任务/终端）。
- **会话 Todo 列表**（`pi-rune-todos` 扩展、`todowrite`、custom session entry、压缩/分支持久化、右侧面板管理）。
- **系统桌面通知 + 可配置音效**（内置预设或自定义音频文件）——设置 → 通知。
- **安全设置**：内置审批护栏（智能/严格）、Linux bubblewrap / macOS Seatbelt / Windows AppContainer 沙箱、插件运行时审批与按版本授权。
- **Codemode 配置**（设置 → 扩展）、按模型刷新并汉化思考等级、会话批量列表删除/永久删除、可录制自定义窗口快捷键。
- **插件系统 M1/M2**（右侧页签、命令面板、设置贡献、快捷键、文件查看器、主题/背景、宿主 API、安装/卸载）与 **MCP/扩展/技能完整管理**。
- **搜索与替换**：`@` 目录引用、文件内查找/替换、右侧项目内容搜索（正则/全词/文件类型过滤）与确认后全部替换（原子写盘、跳过未保存文件）。
- **背景与阅读器打磨**：流体噪声 / 波浪 / 赛博网格主色/辅色自定义与着色器底色；Markdown 阅读模式可选中复制并保留代码高亮；修复代码编辑器滚动后点击偏移。
- **系统托盘与关闭行为**：托盘恢复/退出、最小化/关闭确认与记住选择、Linux 无托盘回退、`@` 菜单后台实时刷新文件索引。
- **会话生命周期与多语言**：切换走的空闲后台会话自动关闭后再删除，右键增加「关闭会话」；补齐会话提示/按钮翻译，修复 `Open` 在待办与会话菜单间的翻译冲突。
- **CI 与发布**：固定 `anomalyco/opencode`（`packages/desktop`）稀疏检出提交、main 预热 release 缓存供 tag 复用、修复偶发附件测试、发布工作流并发分组。

接下来：

- 更丰富的 Git 流程（行内 blame、Merge/Rebase 冲突引导）
- 时间线细节（用户消息行内分叉按钮、扩展自定义条目渲染）
- 插件 M3（主题/背景运行时校验、内嵌 JS 运行时、签名更新）
- macOS / Windows 沙箱后端的真机验证

## 文档

- [docs/pitfalls.md](docs/pitfalls.md) —— 每个值得记住的 bug，连同它的守卫测试（100+ 条）
- [docs/reuse.md](docs/reuse.md) · [中文](docs/reuse.zh-CN.md) —— 复用 OpenCode (Rune) 的哪些部分，为什么
- [docs/dialog.md](docs/dialog.md) · [中文](docs/dialog.zh-CN.md) —— dock 与对话框的设计
- [docs/remote-access.zh-CN.md](docs/remote-access.zh-CN.md) · [EN](docs/remote-access.md) —— 远程访问与手机连接完整指南（局域网、Cloudflare 临时/自有域名、`--serve`、跨平台矩阵与安全模型）
- [docs/memory.md](docs/memory.md) —— 有界容器与它们的守卫
- [docs/plugins.md](docs/plugins.md) · [中文](docs/plugins.zh-CN.md) —— 插件系统设计、能力清单与开发指南
- [docs/projects-plan.md](docs/projects-plan.md) —— 项目功能的设计草图与后续设置中心计划

## License / 许可证

[MIT](LICENSE) © 2026 xiyeming. Reused OpenCode (Rune) crates are MIT licensed.
