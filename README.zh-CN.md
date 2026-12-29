# pi-rune

[English](README.md) | **简体中文**

[pi](https://pi.dev) 编码代理的原生桌面客户端，用 **Rust + [Rune](https://github.com/anomalyco/rune)** 写成（单进程，无 Chromium）。

pi 作为子进程运行在其文档化的 RPC 协议上（`pi --mode rpc`，stdio 上的 JSONL）；窗口是一块 Rune 的 GPU 表面。这样 UI 帧时间与代理解耦，扩展或工具崩溃也不会把窗口带下去。

界面复用 OpenCode 官方 Rune 桌面组件：`session-view`（会话时间线与输入框）、`opencode-pickers`（模型与思考档选择器）、`opencode-ui`（调色板、对话框、弹层、通知、控件）、`opencode-kit`（模型类型）与 `rune-theme-opencode`（图标）。这 15 个传递闭包 crate 已 **vendor 内置在本仓 `vendor/opencode/` 目录**（来自 `anomalyco/opencode` 提交 `a8fe7684`，对应 Rune `1b03928e`），通过本地 **path 依赖**复用——日常开发、CI、Release 和 Docker 构建都不再需要拉取外部 `anomalyco/opencode` 仓库。当前跟踪的 OpenCode 和 Rune commit 统一记录在 `vendor/UPSTREAM.json`（由 `scripts/check-pins.py` 在 CI 强制校验一致）；用 `python3 scripts/upstream-changes.py` 查看上游新增提交方便跟踪合并，用 `python3 scripts/check-pins.py --set-rune <sha>` 一键同步升级全仓 Rune 版本（合并流程见 `vendor/README.md`）。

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
| **安全** | 项目信任确认弹窗（`--approve` / `trust.json`、保留会话重启加载；扩展页提示未信任跳过）+ 内置 `pi-rune-guard` pi 扩展（编译进客户端，释放到 `~/.config/pi-rune/extensions/`，与内置 `pi-rune-todos`、`pi-rune-reload`、`pi-rune-term`、`pi-rune-history` 共 5 个内置扩展一起通过 `-e` 加载），智能/严格模式下在高风险 shell 命令、工作区外或敏感文件访问与高风险 MCP 工具前询问；可选系统沙箱运行 pi 子进程（Linux 用 bubblewrap、macOS 用 Seatbelt sandbox-exec、Windows 用 AppContainer：系统文件只读、仅工作区与 `~/.pi` 可写、临时目录私有、屏蔽凭据目录、联网开关）；客户端插件在文件、网络、剪贴板和外部打开前运行时询问，并按版本记住总是允许的授权 —— 设置 → 安全 |
| **更新检查** | 启动时以及之后每 24 小时检查 `xiyeming/pi-rune` GitHub Releases；发现新版本时弹出应用内通知并带「打开发布页」，设置 → 关于显示状态与「立即检查」 |
| **持久共享终端（tmux）** | 可选 tmux 持久终端标签（`settings.json` `terminal_persistent`，默认开启，未安装 `tmux` 自动回退本地 PTY）：关闭标签或退出客户端只断开本地 `tmux attach-session` 客户端，shell 和后台服务在 tmux 服务端继续运行（统一 `pirune-*` 会话）；客户端重启或打开终端面板时自动发现并后台恢复附加（不抢焦点，手动关闭过的本次运行内不自动重弹）；标签右键区分「关闭/分离标签（保留后台运行）」与「终止持久会话（杀掉 shell）」，并提供「附加持久终端…」。内置 `pi-rune-term` 扩展给 AI 提供 `term_list` / `term_open` / `term_send` / `term_read` / `term_kill`，与人操作**同一批** `pirune-*` tmux 会话（严格会话名白名单、纯数组参数调用 tmux、命名键白名单） |
| **上下文自查与 Handoff** | 内置 `pi-rune-history` 扩展提供 `history_search` 和 `history_read`：压缩后仍能从当前会话完整 JSONL 找回原话（被压缩摘要移出当前上下文窗口的结果标注 `[COMPACTED-OUT of current context]`，`history_read` 按行号/id 读完整上下文原话）；只读当前会话文件，或通过 `session="parent"` 读当前文件 header 记录的直接父会话（不提供任意路径参数）。客户端支持 `/handoff [附加说明]`（`/` 菜单、命令面板或直接输入）：通过 RPC `new_session` 创建带 `parentSession` 链接的新会话，并自动发送交接提示（用户 focus、近期原话、最近压缩摘要、对话尾部和自查工具提示）立即继续工作 |
| **插件卡片控件扩充与回传会话** | PsychoScript 原生 `ui.*` 在 `button`/`iconButton`/`switch`/`badge` 基础上新增 **`ui.table`**（字符串或 `{key,label,width}` 列定义、对象/数组行、斑马纹、`onRowPress(e)`、行 `"reply"` 点击回传）、**`ui.progress`**、**`ui.checkbox`**、**`ui.textInput`**（挂在 `State` 的输入缓冲，支持 `onChange(e)`/`onSubmit(e)`、`sendOnSubmit`）、**`ui.tabs`**；任何 `ui.button` 以及带 `reply` 的表格行可设置 `reply` / `sendToSession` / `sendMessage`（字符串，或 `true` 发送按钮文字），**仅在用户真实点击时**通过 `El::chain_on_press` 与插件自身 `onPress` 并存地把消息发进当前会话（插件代码无法在后台自行触发） |
| **插件 M3 渲染/事件钩子与签名更新** | PsychoScript `ctx.AddToolRender` 在匹配工具行下方渲染原生 `ui.*` 卡片、`ctx.AddCustomEntry` 渲染自定义扩展条目（未匹配钩子的非内部 `display: true` 自定义消息也会显示为带标题的原生 Markdown 卡片而不再消失）；`ctx.OnEvent` / `AddEventHook` 支持 `tool_call`（执行前）、`tool_result`（执行后）、`message` 观察钩子，默认关闭、需在设置 → 扩展按插件授权，运行在 200ms VM 看门狗内（不能同步否决工具）并写入上限 100 条审计缓冲在设置卡查看；支持 minisign 预哈希（`ED`）签名校验（嵌入公钥 / `plugin.minisig.pub` / 已信任公钥回退，排除缓存与运行时状态的规范化文件清单）、`trusted-publishers.json`（`0600`）信任库与悬停核对指纹后的「信任签名密钥」按钮，以及「安装 / 更新…」目录审查卡（文件/权限/capability 差异与签名前后状态，审查中源文件变动自动刷新并要求二次确认，staging + 原子 rename 替换带 `.bak` 回滚） |
| **Diff 行批注一键改代码** | 工作区 diff 与提交 diff 的原生 `DiffViewer` 均接入 `LineNotes`：悬停行号点 `+`（或先拖选多行再点 `+` 对区间批注）在行间内联编辑器写批注（`Enter` 保存，可单条删除）进入批注篮；diff 上方工具栏提供「清空批注」和「发送 N 条批注给 AI 改代码」，把文件路径、行区间、新旧侧标签、新侧当前代码片段和每条意见组装成一条 prompt 发给 AI，并自动关闭弹窗让 AI 修改实时可见 |
| **行内 Git Blame 与引导式冲突解决** | 文件查看器头部 **Blame（追溯）** 开关在编辑器上方显示当前光标行 blame 条（后台线程跑 `git blame --line-porcelain` + 按文件 mtime 键控的 256 区间 `BlameCache`，不阻塞 UI；点击复制提交哈希，自动处理光标在末尾换行处）；编辑器检测到冲突标记时自动在上方弹出引导式冲突卡片（Changes 冲突文件行另有「解决冲突」小按钮和右键「引导式解决冲突…」菜单）：逐块 **Ours（当前）/ Theirs（传入）/ 双向合并顺序** 附双方片段预览与行区间、上/下一块与跳转定位、**全部 Ours / 全部 Theirs**、**AI 解决当前块 / AI 解决全部冲突**（先把脏缓冲落盘，再按块发送 ours/base/theirs 提示给 AI 落盘修改）与 **保存并 git add**（原子写盘 + 后台 `git add`，只要仍有冲突标记就拒绝暂存） |
| **轻量协作 Markdown 文档** | 右侧栏新增 **「文档」** 标签页管理 `<project>/.pi-rune/docs/*.md`：新建、列表、在内置 `file_viewer`（Markdown 预览/源码编辑）打开、一键 **@ 引用** 插入路径 pill 到输入框；版本快照存放在 config `doc-versions/`（内容不变自动去重，不污染 git 工作区），历史视图支持在原生 `DiffViewer` 里**对比当前**和**安全回滚**（回滚前自动把当前内容备份为新快照）；文件查看器头部新增「批注选中」（或每篇文档的「批注」按钮）把选中源码文字/整篇目标带进文档批注框，「发送 N 条批注给 AI 改文档」把引用 Markdown 原文 + 修改意见一次发给 AI 落盘修改 |
| **SSH 远端会话与远程终端** | 项目右键菜单「SSH 远端主机…」可为项目绑定 SSH 目标（主机、远端工作目录支持 `~`、远端 `pi` 可执行路径），保存在 `<config>/ssh-projects.json`：该项目启动 pi 时改为执行 `ssh -T -o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=15 <host> cd … && exec pi --mode rpc …`（不把本机 `-e` 扩展路径与本地沙箱套到远端）；严格 host 白名单拒绝 `-` 开头（防 `-oProxyCommand` 选项注入）与 shell 特殊字符；「打开 SSH 远程终端」（或弹窗按钮）打开交互式 `ssh -tt` PTY 标签页，支持在终端里输入密码，也可自行在远端跑 tmux。项目右键新增「远端历史会话（SSH）…」弹窗：后台通过 SSH 列出远端最近 `.jsonl` 会话（首条用户消息预览、时间、文件名）并可用 RPC `switch_session` 把远端 `pi` 切到选中会话。路由规则清晰分离：该项目的新草稿会话走 SSH 远端，点击侧栏里**本机已存在**的 `.jsonl` 会话文件则启动本机 `pi` 恢复，重启本机不存在的远端会话路径也走 SSH 带 `--session` 恢复。远程 RPC 会话需预先配好免密密钥登录；远端会话通过右键菜单/弹窗浏览切换，不混入本地 `.jsonl` 侧栏索引 |
| **远程访问（手机浏览器 Web）** | 内置零新增重依赖 HTTP + SSE 服务（`remote_web.rs`），为远程会话独立拉起带内置 guard 扩展的 `pi --mode rpc` 子进程；支持三种控制方式：**UI**（设置 → 安全 → 远程访问：开关、监听地址 `127.0.0.1`/`0.0.0.0`、端口 `4179`/`8080`、自动生成令牌与重生成/复制、一键配对链接 `http://<host>:<port>/#token=…` 点开自动登录，`#` 片段不经网络传输）、**对话内实时控制**（会话表头地球图标左键即连/即关、右键复制配对链接与公网隧道菜单；输入框斜杠 `/remote`、`/remote on`、`/remote off`、`/remote public` 公网隧道、`/remote stop`）、**命令面板**（`Ctrl+K` 搜「远程访问」一键开关、复制配对链接到剪贴板、开启公网隧道）以及**命令行无窗口模式**（`pi-client --serve [--bind 0.0.0.0] [--port 4179] [--token …] [--dir <目录>]`）；手机网页支持令牌登录（Cookie 供 SSE 自动携带）、活动会话/最近历史会话选择、流式消息查看、输入发送/插队/停止，以及干净的权限卡片（命令块 + 允许一次/本次会话/总是/拒绝按钮，回复后通过 `web_ui_resolved` 同步关闭其它标签页的同一张卡片）。默认关闭；CLI `--serve` 不会无令牌运行（依次回退到已保存令牌、自动生成随机令牌）。**外网（Cloudflare Tunnel）集成**：设置页可直接一键「下载安装 cloudflared」（优先 `gh release download`，备选 `curl` 自动检测本机代理，装到 `~/.config/pi-rune/bin/` 免 sudo）、一键「启动临时隧道」（cloudflared 快速隧道 `--protocol http2`，自动生成 `https://….trycloudflare.com` 外网配对链接）或填自有域名 + Tunnel Token「启动命名隧道」（Token 经环境变量 `TUNNEL_TOKEN` 传递不进进程参数）得到固定公网链接；内置可展开《远程外网访问操作手册》完整覆盖**临时域名**与**自有域名**控制台分步流程、CLI `config.yml` 模板（带一键复制）、安全须知与 FAQ |
| **自建部署服务端（`pi-rune-server`）** | 独立无界面 Rust 服务端（`crates/pi-server`），适合 VPS / NAS / Docker：二进制不含 Rune GUI 依赖、`--workspace` canonicalize 目录白名单、RPC 命令白名单、``--policy` guarded / strict / readonly / auto`、`--max-sessions` 与 `--idle-timeout` 闲置回收、令牌文件 `0600` 与轮换、HTTP keep-alive 与请求走私防护；`cargo build --release -p pi-rune-server` 构建，`./target/release/pi-rune-server --workspace /srv/projects --token-file ~/.config/pi-rune-server/token --public-base https://pi.example.com` 启动（`--help` 查看全部参数与环境变量）；见 [docs/self-hosted-server.zh-CN.md](docs/self-hosted-server.zh-CN.md) · [EN](docs/self-hosted-server.md) |
| **本地 / 远程混合会话与原生 `pi-rune-server` 后端** | 本机 `pi`、SSH `pi` 与多台 `pi-rune-server` HTTP/SSE 会话同时并发运行，各自独立 runtime（`AgentSupervisor` 统一本地/远端，`SessionState.origin`/`target` 随后台泊车保留；HTTP 远端会话走独立的 24 个附加连接上限，绝不占用或挤掉 6 个本地子进程名额）；**明确的运行来源标识** —— 侧栏每行 `本地`（灰）/ `远程`（蓝）/ `SSH`（绿）胶囊徽标、会话标题栏徽标、输入框下方「运行位置」条（附远端 cwd 与服务端策略提示），以及侧栏 `全部 / 本地 / 远程` 筛选；**新建会话可选本地或远程** —— 项目 `+` 主体按默认目标新建、旁侧 `▾` 下拉选目标，项目右键与设置里设项目默认目标，全局默认支持「本机 / 上次选择」，空草稿输入框下方的运行位置 chip 在首次发送前可切换、首发后锁定只读，支持 `/new local`、`/new remote [服务器名]` 与命令面板项；**多服务器 UI 配置（快捷入口与设置双入口共用同一弹窗）** —— 配置存于 `<config>/remote-servers.json`（原子写、`0600` 权限，旧单地址设置自动迁移一次），标题栏服务器图标菜单和 `+▾` 菜单可直接在当前会话上方弹添加/编辑弹窗（不跳设置页、不丢草稿），设置 → 常规提供完整列表（添加/编辑/测试/删除/设默认目标）；令牌默认遮罩显示需点「显示 / 修改」，后台「测试连接」自动拉取策略/工作区/延迟并支持选工作区；修改配置只作用于新连接，已有运行中连接跑完当前回合；**远端会话体验闭环** —— 服务端存活与近期 `.jsonl` 去重后按目录映射并入对应项目树下（未匹配的进「远程会话（其他目录）」组），远端「隐藏」独立存于 `remote-hidden.json`（本地删除/隐藏绝不碰远端），重命名走 `SetSessionName`，远端 Todo 用 `GetEntries` 拉取，`@` 补全改走服务端 `/api/files`（不插本机路径），Markdown 与工具文件链接通过 `/api/file-content` **只读预览**（永不写本地盘），其他浏览器答完权限卡时 `web_ui_resolved` 同步关闭桌面弹窗，查看远端会话时本地文件/Git 面板顶部有明确提示条 |
| **`pi-rune-server` Phase 2：多令牌、热重载与 `/metrics`** | 带权限 scope 的二级令牌（`admin` / `full` / `readonly`），在 `<state>/tokens.json`（`0600`）只存 SHA-256 哈希并支持工作区根目录圈定；管理接口 `GET/POST /api/admin/tokens` 与 `DELETE /api/admin/tokens/<id>`（明文令牌仅签发时返回一次，吊销立即生效且不影响主令牌）；在线热重载令牌与运行时追加工作区目录而**不重启活动 `pi` 子进程**：通过回环本机模式 `0600` 的 `<state>/control.sock` JSON 命令（`reload_tokens`、`add_workspace`）或管理员 `POST /api/admin/reload`（在 `#![forbid(unsafe_code)]` 下安全替代需 `unsafe` 的 SIGHUP）；只读 `/metrics`（本机回环免鉴权，远程需 admin Bearer）以 Prometheus 文本格式输出会话数、HTTP/SSE 连接表、限速计数与 Linux 子进程 RSS |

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

- **Rust 1.101.0**（`rust-toolchain.toml` 已钉住；更老的工具链会把 `image` 解析到 `rune-image` 编译不过的版本）
- `PATH` 上有 **pi**（`pi --mode rpc` 说的就是这个客户端消费的协议）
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
./target/debug/pi-client --help             # 打印 CLI 参数说明并退出

# 独立无界面服务端（源码全部内置本仓，可独立直接构建）：
cargo build --release -p pi-rune-server
./target/release/pi-rune-server --help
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
cargo clippy --all-targets       # clean
```

布局用几何断言（`presented()` 的 rect：1pt 内对齐、间距、列边缘），不是"树里能找到这段文字"。

## 目录结构

```
crates/pi-protocol    线上类型 + JSONL 分帧（只按 LF、64 MiB 上限、跨块 UTF-8、U+2028 安全）
crates/pi-supervisor  起 pi、泵 stdout/stdin/stderr、重启阶梯、有界队列
crates/pi-adapter     持久化的 pi 消息 -> opencode-kit 模型（历史页）
crates/pi-sandbox-win Windows AppContainer 辅助模式（FFI 与 workspace forbid-unsafe 隔离）
apps/desktop          Rune 窗口：状态、reducer、视图、对话框、命令面板、设置、背景、面板
crates/pi-server      独立无界面服务端 `pi-rune-server`（自建 HTTP/SSE + pi RPC，无 GUI 依赖）
deploy/selfhost       pi-rune-server 的 systemd 单元、Caddyfile、Dockerfile 与 docker-compose.yml
apps/desktop/pi-extensions  5 个内置 pi 扩展（pi-rune-guard、pi-rune-todos、pi-rune-reload、pi-rune-term、pi-rune-history，通过 -e 加载）
apps/desktop/pi-skills      内置 Agent Skill（pi-rune-tasks、pi-rune-plugins，通过 --skill 加载）
examples/plugins      示例 JSONL 客户端插件（Todo demo）
scripts/              截图、Arch pacman（.pkg.tar.zst）与 RPM 打包辅助脚本，`check-pins.py` 版本对齐检查与 `check-selfhost-deploy.py` 部署模板守卫
test/fixtures         一个可选的 pi 扩展，用来走通 UI 各条路径
docs/                 踩坑记录（100+ 条）、复用说明、对话框、内存审计、插件与 PsychoScript 脚本插件、远程访问、自建服务端、截图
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
- **CI 与发布**：UI 源码 vendored 在本仓 `vendor/opencode/`（CI 与 Docker 构建均无需拉外部仓库）、main 预热 release 缓存供 tag 复用、修复偶发附件测试、发布工作流并发分组。
- **独立自建服务端 `pi-rune-server`**：覆盖 5 个发布目标的预编译包与 systemd / Caddy / Docker 部署模板；`pi-client --help` 命令行帮助。
- **桌面原生远端后端与服务端 Phase 2**：GUI 通过 HTTP/SSE 直接驱动 `pi-rune-server`（`AgentSupervisor` + 无损 `?live=1&full=1` SSE）；服务端多令牌权限与哈希存储、`control.sock`/`/api/admin/reload` 热重载与 `/metrics`。
- **插件 M3 与签名审查**：`AddToolRender`/`AddCustomEntry`/默认关闭且带审计的 `OnEvent` 事件钩子，minisign 信任库与审查后原子安装更新。
- **Git 追溯与冲突解决**：后台行内 blame 条与 Ours/Theirs/Both/AI 引导式冲突解决（带标记残留保护的原子保存与 `git add`）。
- **本地/远程混合会话与多服务器 UI**：`SessionKey::Remote`、随泊车保留的 `SessionOrigin`/`SessionTarget`、三态徽标与来源筛选、`+▾` 分体下拉与草稿 chip 选择、`remote-servers.json`（`0600`）多服务器共享弹窗（快捷菜单与设置双入口）、远端 `/api/files` `@` 补全与 `/api/file-content` 只读预览。
- **添加/删除项目会话列表流畅度修复**：`read_head` 改为 64 KiB 头部 + 尾部窗口定界读取（不再把几十 MB 会话文件读到末尾）并加 `(path, mtime, size)` 缓存；删除/隐藏/移除会话或项目改为内存直接剔除更新、零重复全量扫盘，切换只扫描未缓存的新增项目，工作区文件索引转后台线程刷新，侧栏项目行改用稳定路径哈希 key（不再用下标 key 触发后半截列表整片重建）。
- **Rune 升级至最新 `ad92e9e2`**：将本仓 39 处 Rune git `rev` 一次性统一升级至上游最新提交 `ad92e9e2`（内化后无需改任何 Rust 代码即可兼容），带来 Linux 按字符缓存 fontconfig 字体回退、PNG/DEFLATE 解码加速、纯图层不透明快速合成、动画位移文字子像素清晰度、显存淘汰图片无空白帧重传等优化。
- **Rune + opencode 配对升级**：`OPENCODE_REF` 升级至 `a8fe7684`、Rune 同步升至其官方配对的 `1b03928e`（Cargo.toml rev、CI/release/Dockerfile `OPENCODE_REF` 同步更新），带来流式文本排版与布局缓存性能优化、Markdown 代码块换行对齐与焦点/图像修复。
- **终端关闭确认与进程结束**：关闭指定终端标签页（`×` 按钮或右键菜单，含批量关闭）先弹出确认卡片，确认后再关闭标签页并结束终端内进程（本地 PTY 整个子孙进程树、tmux 会话或关联运行任务），按稳定 tab id 定位防错位；右键菜单提供显式「仅断开连接 / 仅断开查看」入口保留后台进程。同步修复确认弹窗在终端聚焦时被捕获阶段吞键的优先级问题。
- **M4-A 脚本插件 Agent 能力增强**：进程内 PsychoScript 插件新增权限门控宿主 Promise API（KV `storage`、限定路径 `fs`、域名白名单 `net.fetch`（禁自动重定向）、白名单快照 `host.getState`、原生模态 `ui.confirm/select/input`），同时支持 `ctx.*` 与普通模块顶层 `require("@pi-rune/m4")` 双入口；`AddTool` 通过私有 Loopback 桥（内置 `pi-rune-bridge.js` 扩展、随机端口与随机 Bearer Token）给本机 `pi` 注册带插件命名空间的模型工具，支持 async Promise 执行与禁用自动注销；`OnToolCall` 新增独立开关的工具否决/终止拦截（支持 `failClosed` 策略与审计日志）。声明与 Settings 授权双重默认关闭，授权持久化 `0600`。
- **性能内存优化、焦点边框与选择弹窗美化、Rust 1.101 升级**：工具链/MSRV/CI 升至 Rust `1.101.0`（clippy 全过）；`code_links` 稳态经主线程 `Rc` memo 零分配返回、索引锁内查询不深拷贝、缓存设硬上限、滚动重试智能早停不强制全树重建；代码查看器用完整四边内嵌外框包住行号与代码（关闭编辑器被滚动视口裁切的外扩 outline，聚焦 accent 高亮、行号分隔线清晰）；多候选文件/定义改弹精美卡片弹窗（首行文件名+弱化目录+行号胶囊、次行等宽代码预览，支持鼠标点选与 ↑↓/Enter/Esc 键盘操作）。
- **回复内代码引用可点击**：完成回复中的反引号文件路径、裸文件名（支持同名多候选选择）、`:line` / `:start-end` 行号范围以及函数/类型/方法名（`code_links`）均可点击——本地直接在工作区查看器跳到并选中目标行/符号/区间，符号名由后台 worker 扫描定义行后直达或多候选菜单选择；远端会话通过 `/api/files`、`/api/file-content` 只读预览及新增的 `/api/symbol-defs`（支持 `readonly`、严格工作区圈定）端点同样实现文件与符号直达。
- **通知自动消失与按钮文案优化**：修复上游 toast 计时卡在 Paused（栈展开或 Hidden 页面丢失恢复事件）导致通知永不消失的问题——`pi::poll` 增加墙钟兜底收割（不碰 Forever 常驻错误通知）并在窗口聚焦时对齐可见状态；远程开关通知去重（每次操作只弹一张卡片/提示）；默认目标选项精简为「本地 / 上次使用」并补全按钮边框与悬停说明。
- **自定义壁纸闪黑修复**：静态自定义背景图片改为客户端自持 `NativeSurface` BGRA 帧（独立外部表面纹理通道）绘制，不再走 `El::pixels_fit` 的 `ImageAtlas` 槽位池，根治图集槽位在浮层或空闲回收时导致的偶发黑闪与壁纸短暂丢失。
- **深会话树解析修复**：长链会话的 `get_tree` 响应（数千层 `children` 嵌套）在大栈 stdout 读取线程内非递归拍平为浅层索引结构、客户端迭代还原，彻底消除 `nested JSON exceeds depth limit` 拒收与栈溢出风险（远端 SSE 同样生效）。
- **任务原进程终端附加**：Run 面板任务默认改在真实 PTY 中运行（跨平台 `portable-pty`，保留 pipe 回退），日志自动剥离 ANSI 并原地刷新进度行；「在终端打开」/ `Terminal` 直接附加到正在运行的任务进程本身（同 PID、可交互输入、重开回放画面），关闭该终端标签仅分离查看不会杀掉后台任务。
- **自动压缩体验优化**：触发阈值滑块右侧新增实时百分比数值（`Slider::value_text` 仅无障碍可见）；压缩启动或进行中（含远端 `get_state` 感知到的压缩）拦截所有消息发送入口并在输入框上方显示提示横幅，草稿保留不丢，缺失结束事件或残留标记可自动恢复。
- **模型 chip 与选择器修复**：新项目/新会话懒草稿按后端作用域复用缓存模型目录与上次模型，不再把 picker 目录清成 0 或显示「选择模型」；子进程启动前选的模型/思考等级排队并在 `get_state`/`prompt` 之前严格按序写入 pi stdin，且防止过期 `get_state` 把选择冲掉。
- **UI 线程与渲染性能**：`git_panel` status/diff 扫描和周期性多项目会话扫描移到合并式后台工作线程（只在内容真实变化时重绘）；`i18n::t` 改为借用 `Cow` 返回（中英文零分配）；侧栏借用行 `SessionGroup`；CLI 缺值/非法端口严格报错退出（退出码 2，不再静默开窗口）；CI 全工作区 clippy `-D warnings` 与自建部署模板守卫脚本。

接下来：

- 更丰富的 Git 流程（Merge/Rebase 继续/中止引导向导、PR 工作流）
- 插件 M4（插件市场索引、自动签名更新源、主题/背景运行时校验）
- macOS / Windows 沙箱后端的真机验证

## 文档

- [docs/pitfalls.md](docs/pitfalls.md) —— 每个值得记住的 bug，连同它的守卫测试（100+ 条）
- [docs/reuse.md](docs/reuse.md) · [中文](docs/reuse.zh-CN.md) —— 复用 OpenCode (Rune) 的哪些部分，为什么
- [docs/dialog.md](docs/dialog.md) · [中文](docs/dialog.zh-CN.md) —— dock 与对话框的设计
- [docs/remote-access.zh-CN.md](docs/remote-access.zh-CN.md) · [EN](docs/remote-access.md) —— 远程访问与手机连接完整指南（局域网、Cloudflare 临时/自有域名、`--serve`、跨平台矩阵与安全模型）· [高速通道教程](docs/high-speed-channels.zh-CN.md)（[EN](docs/high-speed-channels.md)）
- [docs/self-hosted-server.zh-CN.md](docs/self-hosted-server.zh-CN.md) · [EN](docs/self-hosted-server.md) —— 自建部署服务端 `pi-rune-server`：威胁模型、策略、CLI/环境变量、systemd / Caddy / 加固 Docker 部署与 HTTP API
- [docs/memory.md](docs/memory.md) —— 有界容器与它们的守卫
- [docs/plugins.md](docs/plugins.md) · [中文](docs/plugins.zh-CN.md) —— 插件系统设计、能力清单与开发指南
- [docs/script-plugins.zh-CN.md](docs/script-plugins.zh-CN.md) · [EN](docs/script-plugins.md) —— 进程内 PsychoScript 脚本插件指南（`plugin.toml`、`ctx.*` 桥接、原生 `ui.*` 控件）
- [docs/projects-plan.md](docs/projects-plan.md) —— 早期项目功能设计草图（已被项目树与并发后台运行时方案取代，仅作历史参考）

## License / 许可证

[MIT](LICENSE) © 2026 xiyeming. Reused OpenCode (Rune) crates are MIT licensed.
