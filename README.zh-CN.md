# pi-rune

[English](README.md) | **简体中文**

[pi](https://pi.dev) 编码代理的原生桌面客户端，用 **Rust + [Rune](https://github.com/anomalyco/rune)** 写成（单进程，无 Chromium）。

pi 作为子进程运行在其文档化的 RPC 协议上（`pi --mode rpc`，stdio 上的 JSONL）；窗口是一块 Rune 的 GPU 表面。这样 UI 帧时间与代理解耦，扩展或工具崩溃也不会把窗口带下去。

界面基于 OpenCode Desktop 的 Rune 参考实现构建：`session-view`（会话时间线、输入框、模型选择器）、`opencode-ui`（调色板、对话框、弹层、通知、控件）、`opencode-kit`（模型类型）与 `rune-theme-opencode`（图标）都以 **path 依赖**复用，而不是重写一份。

![pi-rune 主界面](docs/screenshots/main.png)

## 功能

| | |
|---|---|
| **会话时间线** | 复用 OpenCode 自己的 `session-view`：流式排字、折叠、工具行、压缩/重试/中断行、用量脚注、跳到底部 |
| **输入框** | 参考实现的 composer：附件 chip、路径 pill、`/` `@` `+` 菜单、`!` shell 模式、模型与推理档选择器 |
| **会话列表** | 扫描 `~/.pi/agent/sessions/--<cwd>--`：筛选、排序（更新时间/创建时间/名称 × 正序倒序）、拖动排序、右键菜单（打开、重命名、导出 HTML、复制路径、隐藏、删除）、隐藏可 Undo |
| **项目** | `pi` 子进程的 `cwd` 就是项目；切换即重启子进程；列表存 `~/.config/pi-rune/projects.json`；没有项目时是欢迎页 |
| **扩展 UI** | `confirm`/`select`/`input`/`editor` 对话框（可用按钮回答的进 dock），以及 fire-and-forget 的 `notify` → 通知、`setStatus` → 表头 chip、`setWidget` → 输入框上下卡片、`setTitle`、`set_editor_text` |
| **通知** | 参考实现的通知栈，按钮可直接打开导出的文件（`tx.open_path`）、恢复被隐藏的会话 |
| **命令面板** | ⌘K / ⇧⌘P：客户端动作 + pi 的 `get_commands`，带排序（前缀 > 词首 > 紧凑子序列） |
| **多语言** | English + 简体中文（`i18n.rs`），以英文原文作键，未翻译回落英文 |
| **设置** | 按参考风格做的面板级设置页：通用、外观、项目、扩展、通知、快捷键、关于 |
| **外观** | 主题（系统/深色/浅色）、面板透明度与毛玻璃、背景预设（**主题 / 纯色 / 渐变 / 呼吸 / 极光 / 聚光 / 星空 / 星际穿越**）含色相/饱和度/亮度、方向与速度，可选**图片 / 动图 GIF / 视频**作为背景，以及背景压暗滑块 |
| **扩展页** | 本项目 pi 能加载的东西：`get_commands` 里的技能与扩展，以及从会话记录里读到的 MCP 服务 |

### 截图

| | |
|---|---|
| ![命令面板](docs/screenshots/palette.png) **命令面板**（⇧⌘P） | ![提问 dock](docs/screenshots/ask-dock.png) **提问 dock**（`ask_user` 多选 + 补充） |
| ![会话右键菜单](docs/screenshots/session-menu.png) **会话右键菜单** | ![通知](docs/screenshots/notices.png) **带动作的通知** |
| ![扩展 UI](docs/screenshots/extension-ui.png) **扩展 chrome**（状态、widget、标题） | ![设置](docs/screenshots/settings-appearance.png) **外观设置** |
| ![欢迎页](docs/screenshots/home.png) **欢迎页**（无项目） | ![关闭确认](docs/screenshots/close-confirm.png) **关闭项目确认** |
| ![星空](docs/screenshots/starfield.png) **星空背景** | ![星际穿越](docs/screenshots/warp.png) **星际穿越背景** |

## 环境要求

- **Rust 1.99**（`rust-toolchain.toml` 已钉住；更老的工具链会把 `image` 解析到 `rune-image` 编译不过的版本）
- `PATH` 上有 **pi**（`pi --mode rpc` 说的就是这个客户端消费的协议）
- 在 `../opencode-rune` 有一份 [opencode-rune](https://github.com/anomalyco/opencode-rune) 的同级 checkout —— 桌面 crate 以 path 依赖它的 UI crate
- 在 Linux（Wayland/X11）测过；macOS/Windows 跟随 Rune 本身

## 下载

[GitHub Releases](https://github.com/xiyeming/pi-rune/releases) 提供 **Linux**（`.deb` / `.AppImage` / `.pkg.tar.zst`）、**Windows**（`.exe` / `.msi` / 便携 `.zip`）和 **macOS**（`.dmg` / `.pkg`）安装包，覆盖 **x86_64** 与 **arm64**。运行时需要本机已安装 `pi`。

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

## 测试

```sh
cargo test                       # 258 个测试：协议分帧、进程监护、reducer、布局几何
cargo clippy --all-targets       # 0 warning（唯一一条弃用提示来自依赖）
```

布局用几何断言（`presented()` 的 rect：1pt 内对齐、间距、列边缘），不是"树里能找到这段文字"。

## 目录结构

```
crates/pi-protocol    线上类型 + JSONL 分帧（只按 LF、64 MiB 上限、跨块 UTF-8、U+2028 安全）
crates/pi-supervisor  起 pi、泵 stdout/stdin/stderr、重启阶梯、有界队列
crates/pi-adapter     持久化的 pi 消息 -> opencode-kit 模型（历史页）
apps/desktop          Rune 窗口：状态、reducer、视图、对话框、命令面板、设置、背景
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

近期完成：

- **终端面板** —— 真实 PTY + VT 表面，支持侧边/底部放置、拖拽调宽调高度、逐格前景/背景色与光标、滚轮回滚与滚动条、拖选/双击选词与复制粘贴、随 Rune 焦点切换、即时回显（waker 驱动）。
- **运行面板** —— 右侧新增「运行」标签页：读取 `.zed/tasks.json`、`.vscode/tasks.json`（JSONC）、`Makefile` 目标及自定义 `.pi-rune/tasks.json`，支持过滤、项目级与任务级多环境变量、多任务并行运行、实时日志、停止/删除确认及新增/编辑/删除。
- **文件与 Git 面板** —— 右侧工作区懒加载文件树与 `git status` 变更列表（`Ctrl+Shift+G`），点击变更用 `opencode-code-view::DiffViewer` 查看语法高亮 diff；支持提交历史查看器与完整 Git 操作菜单（提交、拉取/推送、分支/标签管理、回滚、暂存/放弃改动）。
- **GPU 着色器背景** —— 新增 WGSL 片元着色器预设：流体噪声、波浪、赛博网格；所有动效预设支持「速度 / 强度」独立滑块。
- **多进程多项目** —— 切换项目时停泊当前 `pi` 子进程与全部界面状态（草稿、终端、文件标签），切回瞬时恢复且后台任务继续运行；空闲 10 分钟自动休眠，切回自动恢复会话。
- **会话树与分叉** —— 表头「会话树」按钮查看 `get_tree` 分支结构、当前活跃路径，可从任意用户消息 `fork` 分叉（原文回到输入框）或 `clone` 克隆分支。
- **自动压缩阈值** —— 设置中可开关自动压缩并调整触发刻度（50%–95%），空闲时上下文达到阈值即自动调用 pi compact。
- **MCP / 扩展 / 技能开关** —— 读取全局与项目配置（项目优先去重），行内开关直接写入 pi 配置并 `/reload` 即时生效。
- **提示词文件** —— 直接编辑全局 `AGENTS.md` / `APPEND_SYSTEM.md` / `SYSTEM.md` 与项目 `.pi/` 同名文件，原子写入并热重载。
- **字体与缩放** —— 扫描系统字体、可搜索下拉（界面/代码/终端）、终端独立字号、全局缩放（`cx.zoom`）。

接下来：


## 文档

- [docs/pitfalls.md](docs/pitfalls.md) —— 每个值得记住的 bug，连同它的守卫测试（100+ 条）
- [docs/reuse.md](docs/reuse.md) · [中文](docs/reuse.zh-CN.md) —— 复用 opencode-rune 的哪些部分，为什么
- [docs/dialog.md](docs/dialog.md) · [中文](docs/dialog.zh-CN.md) —— dock 与对话框的设计
- [docs/memory.md](docs/memory.md) —— 有界容器与它们的守卫
- [docs/projects-plan.md](docs/projects-plan.md) —— 项目功能的设计草图与后续设置中心计划

## License / 许可证

[MIT](LICENSE) © 2026 xiyeming. Reused `opencode-rune` crates are MIT licensed.
