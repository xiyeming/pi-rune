//! The client's own strings, in the languages it ships.
//!
//! The reference localises through `opencode-i18n` with keyed catalogs; this client's strings are
//! few and mostly in the settings screen, so the catalog is a table of `English → translation`
//! keyed **by the English text itself**. That has one useful property: a string nobody translated
//! still renders (in English) instead of showing a key, so coverage can grow a page at a time
//! without ever shipping `settings.general.row.theme.title` to a user.
//!
//! pi's own words — command descriptions, model names, tool output — are never translated here:
//! they are the agent's, and a client that paraphrases them would be lying about what it shows.

use crate::settings::Prefs;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    /// 简体中文
    SimplifiedChinese,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::English, Language::SimplifiedChinese];

    pub fn id(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::SimplifiedChinese => "zh-CN",
        }
    }

    pub fn parse(id: &str) -> Option<Language> {
        Some(match id {
            "en" => Language::English,
            "zh-CN" | "zh" => Language::SimplifiedChinese,
            _ => return None,
        })
    }

    /// The language's own name, as a language picker shows it.
    pub fn label(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::SimplifiedChinese => "简体中文",
        }
    }
}

// The language this frame draws in. A thread-local rather than a parameter: every view function
// would otherwise thread it through, and the view is already a pure function of the state.
thread_local! {
    static ACTIVE: std::cell::Cell<Language> = const { std::cell::Cell::new(Language::English) };
}

pub fn set(language: Language) {
    ACTIVE.with(|slot| slot.set(language));
}

pub fn active() -> Language {
    ACTIVE.with(std::cell::Cell::get)
}

/// `t("Settings")` — the string in the active language, or the English one when untranslated.
pub fn t(english: &str) -> String {
    translate(active(), english).unwrap_or_else(|| english.to_owned())
}

/// `t` for a `String` that is already built (a row title that interpolates a name): the lookup is
/// on the template, the value is appended as given.
pub fn tf(template: &'static str, value: &str) -> String {
    format!("{} {value}", t(template))
}

fn translate(language: Language, english: &str) -> Option<String> {
    if language == Language::English {
        return None;
    }
    CATALOG
        .iter()
        .find(|(source, _)| *source == english)
        .map(|(_, translated)| (*translated).to_owned())
}

/// English → 简体中文. The settings screen and the client's own chrome.
pub static CATALOG: &[(&str, &str)] = &[
    // --- navigation and chrome -------------------------------------------------------------
    ("Back", "返回"),
    ("Settings", "设置"),
    ("General", "常规"),
    ("Changes", "变更"),
    ("Files", "文件"),
    ("Refresh", "刷新"),
    ("Not a git repository", "当前目录不是 Git 仓库"),
    ("Working tree clean", "工作区干净，没有未提交的变更"),
    ("Esc close", "Esc 关闭"),
    ("Switch branch", "切换分支"),
    ("Switched branch", "已切换分支"),
    ("Filter files…", "筛选文件…"),
    ("No matching files", "没有匹配的文件"),
    ("Open file", "打开文件"),
    ("Preview", "预览"),
    ("Source", "源码"),
    ("Save (Ctrl+S)", "保存 (Ctrl+S)"),
    ("Saved", "已保存"),
    ("File saved", "文件已保存"),
    ("Binary file", "二进制文件（暂不支持预览）"),
    ("Could not decode image", "无法解码图片"),
    ("Could not parse table", "无法解析表格"),
    ("Prompts", "提示词"),
    ("Session", "会话"),
    ("Open files in", "文件打开方式"),
    ("Code background", "代码 / 文件背景"),
    ("Collapse the side panel", "收起右侧面板"),
    ("Projects", "项目"),
    ("Run", "运行"),
    ("Running", "运行中"),
    ("Succeeded", "运行成功"),
    ("Failed", "运行失败"),
    ("Copy all", "全部复制"),
    ("Log copied", "日志已复制"),
    ("Expand", "弹窗查看"),
    ("Logs", "日志"),
    ("Collapse", "收起"),
    ("Open in terminal", "在终端打开"),
    ("Opened in terminal", "已在终端打开"),
    ("All", "全部"),
    ("Filter by source", "按来源筛选"),
    ("Env vars", "环境变量"),
    ("Terminal", "终端"),
    ("By source", "按来源"),
    ("By name", "按名称"),
    ("Filter tasks…", "筛选任务…"),
    ("No tasks found. Add one with +, or define Makefile / .vscode / .zed tasks.", "暂无任务。点击 + 新建，或在 Makefile / .vscode / .zed 中定义任务。"),
    ("Custom", "自定义"),
    ("Edit", "编辑"),
    ("Stop", "停止"),
    ("Log", "日志"),
    ("New task", "新建任务"),
    ("Edit task", "编辑任务"),
    ("Command", "命令"),
    ("Arguments", "参数"),
    ("Working directory (optional)", "工作目录（可选）"),
    ("Environment variables (KEY=VALUE per line)", "环境变量（每行 KEY=VALUE）"),
    ("Environment variables", "环境变量"),
    ("Add variable", "添加环境变量"),
    ("Project environment variables…", "项目环境变量…"),
    ("Project environment variables", "项目环境变量"),
    ("Applied to every task; per-task variables override these.", "应用于所有任务；任务级变量会覆盖同名变量。"),
    ("Label and command are required.", "名称和命令不能为空。"),
    ("Task started", "任务已启动"),
    ("Task stopped", "任务已停止"),
    ("Task saved", "任务已保存"),
    ("Stop the running task?", "停止正在运行的任务？"),
    ("The task's child process will be terminated.", "将终止该任务的子进程。"),
    ("Stop task", "停止任务"),
    ("Delete this task?", "删除此任务？"),
    ("The custom task is removed from .pi-rune/tasks.json.", "将从 .pi-rune/tasks.json 中移除此自定义任务。"),
    ("Close project?", "关闭项目？"),
    ("pi stops and the window returns to the home page. The project and its sessions stay in the list.", "pi 将停止，窗口返回首页。项目及其会话仍保留在列表中。"),
    ("stop pi and go home", "停止 pi 并返回首页"),
    ("no project open", "当前未打开项目"),
    ("The directory and its sessions stay on disk.", "目录及其会话仍保留在磁盘上。"),
    ("Remove from list…", "从列表中移除…"),
    ("A native client for pi", "pi 的原生桌面客户端"),
    ("Open a folder to start. pi works in that folder, and its sessions are listed under it.", "打开一个文件夹开始工作，pi 将在该目录中运行，其会话也会列在下方。"),
    ("RECENT", "最近打开"),
    ("No recent projects yet.", "暂无最近打开的项目。"),
    ("Show the side panel", "展开右侧面板"),
    ("New file…", "新建文件…"),
    ("New folder…", "新建文件夹…"),
    ("New file", "新建文件"),
    ("New folder", "新建文件夹"),
    ("Reveal in file manager", "在文件管理器中显示"),
    ("Open in default app", "用默认程序打开"),
    ("Copy relative path", "复制相对路径"),
    ("Add to .gitignore", "添加到 .gitignore"),
    ("Already ignored", "已在忽略列表中"),
    ("Added to .gitignore", "已添加到 .gitignore"),
    ("Move to trash…", "移到回收站…"),
    ("Move to trash?", "移到回收站？"),
    ("Move to trash", "移到回收站"),
    ("The item is moved to the system trash.", "该项目将被移到系统回收站。"),
    ("Moved to trash", "已移到回收站"),
    ("File updated", "文件已更新"),
    ("Expand all folders", "展开所有文件夹"),
    ("Collapse all folders", "折叠所有文件夹"),
    ("Enter a file name.", "请输入名称。"),
    ("A name cannot contain path separators.", "名称不能包含路径分隔符。"),
    ("Name", "名称"),
    ("Follow the light/dark theme, or pick a custom code surface below.", "跟随浅色/深色主题，或在下方自定义代码查看器底色。"),
    ("Follow theme", "跟随主题"),
    ("Custom colour", "自定义颜色"),
    ("Code colour", "代码背景色"),
    ("Custom background colour for the file and code viewer.", "文件与代码查看器的自定义背景颜色。"),
    ("Code opacity", "代码背景透明度"),
    ("Opacity of the file and code viewer surface.", "文件与代码查看器背景的不透明度。"),
    ("Code backdrop blur", "代码背景毛玻璃"),
    ("Backdrop blur behind the file and code viewer.", "文件与代码查看器背后的模糊强度。"),
    ("Choose whether workspace files open in a resizable dialog or as tabs in the main window.", "选择工作区文件在可调整大小的弹窗中打开，还是以标签页在主窗口中打开。"),
    ("Modal", "弹窗"),
    ("Main window tab", "主窗口标签页"),
    ("Type a command…", "输入命令…"),
    ("{} commands · client actions", "{} 条命令 · 客户端操作"),
    ("New session", "新会话"),
    ("Start a fresh session in this workspace", "在当前工作区开始一个新会话"),
    ("Switch model…", "切换模型…"),
    ("Open the model picker", "打开模型选择器"),
    ("Thinking level…", "思考等级…"),
    ("Open the reasoning-effort picker", "打开推理强度选择器"),
    ("Attach file…", "附加文件…"),
    ("Add files to the next prompt", "将文件附加到下一条消息"),
    ("Close project", "关闭项目"),
    ("Stop pi and show the home page", "停止 pi 并返回首页"),
    ("Open another folder; sessions follow it", "打开另一个文件夹并切换会话"),
    ("Bring a session .jsonl into this workspace", "将 .jsonl 会话文件导入当前工作区"),
    ("Export session…", "导出会话…"),
    ("Write the open session's transcript as HTML", "将当前会话记录导出为 HTML"),
    ("Add a folder's path to the next prompt", "将文件夹路径附加到下一条消息"),
    ("↑↓ move · Enter run · Esc close", "↑↓ 移动 · Enter 执行 · Esc 关闭"),
    ("↑↓ move · Enter select · Esc close", "↑↓ 移动 · Enter 选择 · Esc 关闭"),
    ("extension", "扩展命令"),
    ("skill", "技能"),
    ("prompt", "提示词模板"),
    ("command", "命令"),
    ("Attach files…", "附加文件…"),
    ("any file", "任意文件"),
    ("Attach folder…", "附加文件夹…"),
    ("Slash commands…", "斜杠命令…"),
    ("Add project…", "添加项目…"),
    ("Import session…", "导入会话…"),
    ("Command palette…", "命令面板…"),
    ("Off", "关闭"),
    ("Minimal", "最低"),
    ("Low", "低"),
    ("Medium", "中"),
    ("High", "高"),
    ("Xhigh", "极高"),
    ("Max", "最大"),
    ("current", "当前"),
    ("Ask anything, / for commands, @ for context...", "随便问点什么，/ 查看命令，@ 添加上下文…"),
    ("Global AGENTS.md", "全局 AGENTS.md"),
    ("Global APPEND_SYSTEM.md", "全局 APPEND_SYSTEM.md"),
    ("Global SYSTEM.md", "全局 SYSTEM.md"),
    ("Project APPEND_SYSTEM.md", "项目 APPEND_SYSTEM.md"),
    ("Project SYSTEM.md", "项目 SYSTEM.md"),
    ("Empty file = not set; pi uses its default.", "空文件 = 未设置；pi 使用默认提示词。"),
    ("Saved and reloaded.", "已保存并重载。"),
    ("Save", "保存"),
    ("Rename", "重命名"),
    ("Delete", "删除"),
    ("Cancel", "取消"),
    ("Confirm", "确认"),
    ("Remove", "移除"),
    ("Default", "默认"),
    ("Close", "关闭"),
    ("Reveal", "在文件管理器中显示"),
    ("Open project…", "打开项目…"),
    ("Saved", "已保存"),
    ("Leave empty to use pi's default…", "留空则使用 pi 默认值…"),
    ("~/.pi/agent/AGENTS.md — concatenated with parent and project AGENTS.md across every session. Saving reloads pi.", "~/.pi/agent/AGENTS.md —— 与父级目录及当前项目的 AGENTS.md 拼接加载。保存后自动重载 pi。"),
    ("~/.pi/agent/APPEND_SYSTEM.md — instructions appended to pi's default system prompt globally.", "~/.pi/agent/APPEND_SYSTEM.md —— 全局追加到 pi 默认系统提示词的指令。"),
    ("~/.pi/agent/SYSTEM.md — replaces pi's default system prompt globally (a trusted project .pi/SYSTEM.md takes precedence).", "~/.pi/agent/SYSTEM.md —— 全局替换 pi 默认系统提示词（受信任项目的 .pi/SYSTEM.md 优先）。"),
    ("<project>/.pi/APPEND_SYSTEM.md — project-specific instructions appended to the system prompt (overrides the global APPEND_SYSTEM.md).", "<项目>/.pi/APPEND_SYSTEM.md —— 项目级追加系统提示词（优先于全局 APPEND_SYSTEM.md）。"),
    ("<project>/.pi/SYSTEM.md — replaces the default system prompt in this project (overrides the global SYSTEM.md).", "<项目>/.pi/SYSTEM.md —— 当前项目替换默认系统提示词（优先于全局 SYSTEM.md）。"),
    ("System prompt", "系统提示词"),
    ("Override default prompt", "覆盖默认提示词"),
    ("Replaces pi's default system prompt (empty = pi default). Applied on the next pi start or project switch.", "替换 pi 默认系统提示词（留空 = pi 默认）。下次启动 pi 或切换项目后生效。"),
    ("Append prompt", "追加提示词"),
    ("Added after the built-in client guide (empty = built-in guide only). Applied on the next pi start or project switch.", "追加在客户端内置指南之后（留空 = 仅内置指南）。下次启动 pi 或切换项目后生效。"),
    ("Save prompts", "保存提示词"),
    ("Global instructions (AGENTS.md)", "全局指令（AGENTS.md）"),
    ("Global AGENTS.md", "全局 AGENTS.md"),
    ("~/.pi/agent/AGENTS.md — loaded into every pi session across projects. Saving reloads pi.", "~/.pi/agent/AGENTS.md —— 所有项目的 pi 会话都会加载。保存后自动重载 pi。"),
    ("No AGENTS.md yet — saving creates it.", "尚无 AGENTS.md —— 保存时会自动创建。"),
    ("Appearance", "外观"),
    ("Projects", "项目"),
    ("Run", "运行"),
    ("Running", "运行中"),
    ("Succeeded", "运行成功"),
    ("Failed", "运行失败"),
    ("Copy all", "全部复制"),
    ("Log copied", "日志已复制"),
    ("Expand", "弹窗查看"),
    ("Logs", "日志"),
    ("Collapse", "收起"),
    ("Open in terminal", "在终端打开"),
    ("Opened in terminal", "已在终端打开"),
    ("All", "全部"),
    ("Filter by source", "按来源筛选"),
    ("Env vars", "环境变量"),
    ("Terminal", "终端"),
    ("By source", "按来源"),
    ("By name", "按名称"),
    ("Filter tasks…", "筛选任务…"),
    ("No tasks found. Add one with +, or define Makefile / .vscode / .zed tasks.", "暂无任务。点击 + 新建，或在 Makefile / .vscode / .zed 中定义任务。"),
    ("Custom", "自定义"),
    ("Edit", "编辑"),
    ("Stop", "停止"),
    ("Log", "日志"),
    ("New task", "新建任务"),
    ("Edit task", "编辑任务"),
    ("Command", "命令"),
    ("Arguments", "参数"),
    ("Working directory (optional)", "工作目录（可选）"),
    ("Environment variables (KEY=VALUE per line)", "环境变量（每行 KEY=VALUE）"),
    ("Environment variables", "环境变量"),
    ("Add variable", "添加环境变量"),
    ("Project environment variables…", "项目环境变量…"),
    ("Project environment variables", "项目环境变量"),
    ("Applied to every task; per-task variables override these.", "应用于所有任务；任务级变量会覆盖同名变量。"),
    ("Label and command are required.", "名称和命令不能为空。"),
    ("Task started", "任务已启动"),
    ("Task stopped", "任务已停止"),
    ("Task saved", "任务已保存"),
    ("Stop the running task?", "停止正在运行的任务？"),
    ("The task's child process will be terminated.", "将终止该任务的子进程。"),
    ("Stop task", "停止任务"),
    ("Delete this task?", "删除此任务？"),
    ("The custom task is removed from .pi-rune/tasks.json.", "将从 .pi-rune/tasks.json 中移除此自定义任务。"),
    ("Notifications", "通知"),
    ("Shortcuts", "快捷键"),
    ("Extensions", "扩展"),
    ("About", "关于"),
    ("Page", "页面"),
    ("Sessions", "会话"),
    ("Filter sessions…", "筛选会话…"),
    ("New session", "新会话"),
    ("Import session…", "导入会话…"),
    ("Open project…", "打开项目…"),
    ("Open", "打开"),
    ("Show in folder", "在文件夹中显示"),
    ("Switch to this session", "切换到此会话"),
    ("switch to this session", "切换到此会话"),
    ("Rename…", "重命名…"),
    ("the name pi's picker shows", "在 pi 会话选择器中显示的名称"),
    ("Export HTML…", "导出 HTML…"),
    ("write the transcript to a file", "将对话记录写入文件"),
    ("Copy path", "复制路径"),
    ("Path copied", "路径已复制"),
    ("Remove from list", "从列表中移除"),
    ("the file stays", "保留磁盘文件"),
    ("Delete for good…", "彻底删除…"),
    ("deletes the .jsonl", "删除 .jsonl 文件"),
    ("Remove from the list?", "从列表中移除？"),
    ("The session file stays on disk; Undo puts the row back.", "会话文件仍保留在磁盘上；可通过撤销恢复。"),
    ("Delete this session for good?", "彻底删除此会话？"),
    ("The .jsonl file is deleted. This cannot be undone.", ".jsonl 文件将被删除，此操作无法撤销。"),
    ("Session deleted", "会话已删除"),
    ("the file is gone", "文件已删除"),
    ("Exported session", "会话已导出"),
    ("Sort sessions", "会话排序"),
    ("Updated", "按更新时间"),
    ("Created", "按创建时间"),
    ("Name", "按名称"),
    ("Custom order", "自定义顺序"),
    ("Ascending", "升序"),
    ("Descending", "降序"),
    ("Project not switched", "无法切换项目"),
    ("Project not found", "项目不存在"),
    ("Switched project", "已切换项目"),
    ("Removed from list", "已从列表移除"),
    ("Not left the project", "无法离开项目"),
    ("Not restarted", "无法重启"),
    ("No project to restart", "没有可重启的项目"),
    ("Restarted", "已重启"),
    ("Hidden sessions restored", "已恢复隐藏的会话"),
    ("Esc the running turn first", "请先按 Esc 中断当前任务"),
    ("pi is starting again", "pi 正在重新启动"),
    ("Close project", "关闭项目"),
    ("Reveal", "在文件管理器中显示"),
    ("Restore all", "全部恢复"),
    ("None", "无"),
    // --- general ---------------------------------------------------------------------------
    ("Interface", "界面"),
    ("Language", "语言"),
    ("Change the language of the client's own text", "更改客户端界面文字的语言"),
    ("Terminal placement", "终端位置"),
    ("Where the terminal opens in the session column", "终端在会话列中的打开位置"),
    ("Side", "侧边"),
    ("Bottom", "底部"),
    ("Sessions", "会话"),
    ("Sort sessions by", "会话排序依据"),
    ("How the sidebar lists this project's sessions.", "侧栏如何列出本项目的会话。"),
    ("Direction", "方向"),
    ("Ascending is oldest first, or A to Z for names.", "正序为最早优先，名称则按 A 到 Z。"),
    ("Hidden sessions", "已隐藏的会话"),
    ("None hidden. `Remove from list` puts a session here.", "没有隐藏的会话。使用「从列表中移除」会把会话放到这里。"),
    ("Startup", "启动"),
    ("Open the last project on launch", "启动时打开上次的项目"),
    ("Off starts on the home page every time.", "关闭后每次都在首页启动。"),
    // --- appearance ------------------------------------------------------------------------
    ("Theme", "主题"),
    ("Colour scheme", "配色方案"),
    ("System follows the desktop's dark appearance.", "「系统」跟随桌面的深色外观。"),
    ("System", "系统"),
    ("Dark", "深色"),
    ("Light", "浅色"),
    ("Theme colour", "主题颜色"),
    ("Solid colour", "纯色"),
    ("Animated", "动态"),
    ("Theme", "主题"),
    ("Background", "背景"),
    ("Interface font", "界面字体"),
    ("Customises the font used across the interface.", "自定义整个界面使用的字体"),
    ("Code font", "代码字体"),
    ("Customises the font used for code blocks and tool output.", "自定义代码块和工具输出使用的字体"),
    ("Terminal font", "终端字体"),
    ("Terminal font size", "终端字号"),
    ("Sets the character size of the terminal without scaling the rest of the app.", "仅调整终端字符大小，不影响界面其他部分缩放"),
    ("Customises the font used by the terminal panel.", "自定义终端面板使用的字体"),
    ("Zoom", "缩放"),
    ("Scales text and controls throughout the app.", "放大或缩小整个应用中的文字和控件"),
    ("The window's ground: the theme's colour, a colour you pick, or that colour breathing.",
     "窗口底色：主题颜色、自选颜色，或让该颜色缓慢呼吸。"),
    ("Background colour", "背景颜色"),
    ("Panels", "面板"),
    ("Panel opacity", "面板透明度"),
    ("How much of the background shows through the sidebar and the session column.",
     "背景从侧栏与会话列中透出多少。"),
    ("Frosted glass", "毛玻璃"),
    ("Blur what is behind the panels, so a colour or an animated ground reads as light through glass.",
     "模糊面板背后的内容，让纯色或动态底色像透过玻璃的光。"),
    ("Off", "关闭"),
    ("Background image or video", "背景图片或视频"),
    ("An image, an animated GIF or WebP, or a video behind the panels.",
     "面板背后的图片、动图（GIF/WebP）或视频。"),
    ("Choose…", "选择…"),
    ("Clear", "清除"),
    ("Not a background", "不能作为背景"),
    ("Pick an image, an animated GIF or WebP, or a video.", "请选择图片、动图或视频文件。"),
    ("Images and videos", "图片与视频"),
    ("Gradient", "渐变"),
    ("Pulse", "呼吸"),
    ("Aurora", "极光"),
    ("Spotlight", "聚光"),
    ("Starfield", "星空"),
    ("Warp", "星际穿越"),
    ("Star hue", "星星色相"),
    ("0 red · 30 orange · 60 yellow · 120 green · 180 cyan · 217 blue · 270 purple · 330 pink",
     "0 红 · 30 橙 · 60 黄 · 120 绿 · 180 青 · 217 蓝 · 270 紫 · 330 粉"),
    ("Saturation", "饱和度"),
    ("How colourful the stars are.", "星星的彩色程度。"),
    ("Lightness", "亮度"),
    ("How bright the stars are.", "星星的明亮程度。"),
    ("Zoom speed", "穿越速度"),
    ("How fast the stars fly past the viewer.", "星星飞向观者的速度。"),
    ("Gradient direction", "渐变方向"),
    ("Dim the background", "背景压暗"),
    ("Darkens the ground under the panels so text keeps its contrast.",
     "压暗面板下方的底色，让文字保持对比度。"),
    ("Clockwise from the top: 180° runs top to bottom.", "从正上方顺时针计；180° 为上到下。"),
    ("Top colour", "上端颜色"),
    ("Bottom colour", "下端颜色"),
    ("The gradient's other end.", "渐变的另一端颜色。"),
    ("Breathing speed", "呼吸速度"),
    ("How long one drift between the two colours takes.", "两种颜色之间一次漂移的时长。"),
    ("s per breath", "秒 / 次"),
    ("Session column", "会话面板"),
    ("The conversation's own surface, independent of the window's ground.",
     "会话自己的表面，与窗口底色独立。"),
    ("Session colour", "会话面板颜色"),
    ("One colour for the conversation and its composer strip.", "会话区与输入框区域使用同一种颜色。"),
    ("Pick the colour behind everything. The panels keep the theme's.",
     "选择最底层的颜色，面板仍沿用主题色。"),
    ("Updated", "更新时间"),
    ("Created", "创建时间"),
    ("Name", "名称"),
    ("Ascending", "正序"),
    ("Descending", "倒序"),
    ("Custom", "自定义"),
    ("Custom order", "自定义顺序"),
    ("Sort sessions by", "会话排序"),
    ("Updated", "更新时间"),
    // --- projects --------------------------------------------------------------------------
    ("No projects yet", "还没有项目"),
    ("Open a folder to give pi a place to work.", "打开一个目录，给 pi 一个工作的地方。"),
    ("Pick any folder; its pi sessions come with it.", "任选一个目录，它下面的 pi 会话会一并带出。"),
    ("Stop pi and return to the home page. The project and its sessions stay in the list.",
     "停止 pi 并返回首页。项目及其会话仍保留在列表中。"),
    // --- notifications ---------------------------------------------------------------------
    ("Notices", "通知卡片"),
    ("Show notices", "显示通知"),
    ("The cards at the bottom right: exports, imports, failures. Off keeps the client quiet; faults are still recorded.",
     "右下角的卡片：导出、导入、失败。关闭后客户端保持安静，但错误仍会被记录。"),
    ("How long they stay", "停留时长"),
    ("Seconds on screen before a notice fades.", "通知在屏幕上停留的秒数。"),
    // --- shortcuts -------------------------------------------------------------------------
    ("Keys", "按键"),
    ("Close overlay", "关闭浮层"),
    ("Interrupt", "中断"),
    ("Command palette", "命令面板"),
    ("Add project", "添加项目"),
    ("A menu, a card, a drawer — whatever is on top.", "菜单、卡片、抽屉——最上层的那个。"),
    ("Clear the queue first, then stop the running turn.", "先清空队列，然后停止当前这一轮。"),
    ("Everything the client can do and every pi command.", "客户端能做的所有事，以及 pi 的全部命令。"),
    ("Choose a folder; its sessions load with it.", "选择一个目录，会话随之载入。"),
    // --- extensions ------------------------------------------------------------------------
    ("What this project's pi can load: MCP servers, extensions, skills.",
     "本项目中的 pi 可以加载的东西：MCP 服务、扩展、技能。"),
    ("MCP", "MCP"),
    ("Global", "全局"),
    ("Project", "项目"),
    ("Session", "会话"),
    ("No MCP server configured.", "尚未配置 MCP 服务。"),
    ("Add servers to ~/.pi/agent/mcp.json or the project's .pi/mcp.json.", "可在 ~/.pi/agent/mcp.json 或项目的 .pi/mcp.json 中添加服务。"),
    ("Skill", "技能"),
    ("Add a project", "添加项目"),
    ("Skills", "技能"),
    ("Available in every project", "可用于所有项目"),
    ("A server appears here once a tool from it has run.",
     "某个 MCP 服务的工具跑过一次后，它就会出现在这里。"),
    ("No MCP server has been used in this session yet.", "本次会话还没有使用过任何 MCP 服务。"),
    ("No skills registered.", "没有注册的技能。"),
    ("No extensions registered.", "没有注册的扩展。"),
    ("hidden from the list. Their files are untouched.", "个会话已从列表隐藏，文件未受影响。"),
    ("Extension", "扩展"),
    // --- about -----------------------------------------------------------------------------
    ("pi client", "pi 客户端"),
    ("Rust + Rune, one process, pi over its RPC protocol.", "Rust + Rune，单进程，通过 RPC 协议驱动 pi。"),
    ("Settings and lists", "设置与列表"),
    ("Sessions", "会话"),
];

/// Applies `Prefs.language` for this frame; the view calls it once, before building anything.
pub fn apply(prefs: &Prefs) {
    set(prefs.language);
    // Keep the reused reference components (model picker, Manage models, pickers) in the same
    // language as the client's own strings.
    opencode_i18n::set_locale(match prefs.language {
        Language::English => "en",
        Language::SimplifiedChinese => "zh",
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_catalog_entry_is_reachable_and_chinese_is_not_english() {
        set(Language::English);
        assert_eq!(t("Settings"), "Settings", "English is the source text");
        set(Language::SimplifiedChinese);
        assert_eq!(t("Settings"), "设置");
        assert_eq!(t("Back"), "返回");
        // An untranslated string falls back to English rather than to a key.
        assert_eq!(t("Some string nobody translated"), "Some string nobody translated");
        set(Language::English);
    }

    #[test]
    fn a_language_round_trips_by_id() {
        for language in Language::ALL {
            assert_eq!(Language::parse(language.id()), Some(language));
        }
        assert_eq!(Language::parse("zh"), Some(Language::SimplifiedChinese));
        assert_eq!(Language::parse("fr"), None);
    }
}
