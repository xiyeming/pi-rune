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
pub fn t(english: &'static str) -> String {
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
    ("Appearance", "外观"),
    ("Projects", "项目"),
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
