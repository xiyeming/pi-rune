//! ⌘K: one box for the things the client can do and the commands pi can run.
//!
//! The reference has no command palette — Desktop's equivalents are the chip menus and the sidebar
//! — so this is the client's own feature, drawn with the reference's tokens and widgets
//! (`dialog_card(List)`, `sized_modal(Large)`, the same row metrics as the pickers' lists).
//!
//! Why it exists at all: the client is keyboard-first (Escape interrupts, `!` is shell mode, `@` is
//! context), and a pi install carries dozens of commands whose names nobody remembers. One box
//! that answers "what can I do here" beats a menu of them.
//!
//! Two kinds of row, deliberately in one list:
//!
//! * **client actions** — new session, switch model, attach, …; they run immediately.
//! * **pi commands** — inserted into the composer as a pill, not sent: most take arguments
//!   (`/model sonnet`), so the palette gets you to the command line rather than past it.

use opencode_ui::dialog::{DialogSize, highlight_match};
use opencode_ui::palette::Pal;
use opencode_ui::style::{field, UI, UI_SMALL};
use opencode_ui::widgets::{dialog_card, sized_modal, DialogKind, Fit, BODY};
use rune::{Color, Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};

use crate::state::State;

/// The palette's own state: what has been typed, and which row is lit.
#[derive(Debug, Default)]
pub struct Palette {
    pub query: TextEdit,
    pub index: usize,
}

/// What a row does when it is run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// A pi command, by name (`"compact"`), filled into the composer.
    Command(String),
    NewSession,
    NewLocalSession,
    NewServerSession(String),
    AddRemoteServer,
    ManageRemoteServers,
    ToggleRemote,
    StartRemotePublic,
    CopyRemoteLink,
    Model,
    Thinking,
    AttachFiles,
    AttachFolder,
    ImportSession,
    ExportSession,
    AddProject,
    Home,
    Terminal,
    Diagnostics,
    Plugin { plugin_id: String, action_id: String, panel: Option<String> },
    ScriptCommand { instance_id: String, command_key: String },
}

/// One row: what it reads as, and what it does.
#[derive(Clone, Debug)]
pub struct Item {
    pub title: String,
    /// The muted second line: what the row does, or pi's own description of the command.
    pub note: String,
    /// Extra words a search may match that are not visible in the title (`"new chat"` for New
    /// session). ASCII lowercase by convention.
    pub keywords: String,
    pub action: Action,
}

impl Item {
    fn action(title: &str, note: &str, action: Action, keywords: impl Into<String>) -> Self {
        Item { title: title.to_owned(), note: note.to_owned(), keywords: keywords.into(), action }
    }
}

/// Every row the palette has, before the query narrows it.
pub fn items(state: &State) -> Vec<Item> {
    let mut out = vec![
        Item::action(
            "New session",
            "Start a fresh session in this workspace",
            Action::NewSession,
            "new chat reset clear 新建 新会话",
        ),
        Item::action(
            "Switch model…",
            "Open the model picker",
            Action::Model,
            "model provider switch 模型",
        ),
        Item::action(
            "Thinking level…",
            "Open the reasoning-effort picker",
            Action::Thinking,
            "thinking effort level reasoning 推理 档位",
        ),
        Item::action(
            "Diagnostics…",
            "View pi stderr and client faults",
            Action::Diagnostics,
            "diagnostics logs stderr faults 诊断 日志",
        ),
        Item::action(
            "Attach file…",
            "Add files to the next prompt",
            Action::AttachFiles,
            "attach file image 附件 文件 图片",
        ),
        Item::action(
            "Close project",
            "Stop pi and show the home page",
            Action::Home,
            "home welcome close project 首页 欢迎 关闭 项目",
        ),
        Item::action(
            "Add project…",
            "Open another folder; sessions follow it",
            Action::AddProject,
            "project workspace folder open 项目 目录",
        ),
        Item::action(
            "Import session…",
            "Bring a session .jsonl into this workspace",
            Action::ImportSession,
            "import session jsonl resume 导入 会话",
        ),
        Item::action(
            "Export session…",
            "Write the open session's transcript as HTML",
            Action::ExportSession,
            "export html share save 导出 会话",
        ),
        Item::action(
            "Attach folder…",
            "Add a folder's path to the next prompt",
            Action::AttachFolder,
            "attach folder directory path 附件 文件夹",
        ),
    ];

    out.push(Item {
        title: "远程访问：开启/关闭 Web 服务".into(),
        note: crate::i18n::t("手机浏览器远程控制（查看/切换可在 设置→安全→远程访问）").into_owned(),
        keywords: "remote web serve phone lan tailscale 远程 手机 网页".into(),
        action: Action::ToggleRemote,
    });
    out.push(Item {
        title: "复制远程配对链接到剪贴板".into(),
        note: "优先复制公网隧道链接，其次局域网配对链接".into(),
        keywords: "copy remote link url 复制 远程 链接 配对".into(),
        action: Action::CopyRemoteLink,
    });
    out.push(Item {
        title: "开启公网临时隧道（Cloudflare）".into(),
        note: "在外网生成 trycloudflare.com HTTPS 链接给手机访问".into(),
        keywords: "cloudflare tunnel public wan 公网 外网 隧道".into(),
        action: Action::StartRemotePublic,
    });
    // pi's built-in TUI commands (`/compact`, etc.) are not part of `get_commands`, so the
    // client offers the ones it can execute over RPC itself.
    if !state.commands.iter().any(|command| command.name == "compact") {
        out.push(Item {
            title: "/compact".into(),
            note: crate::i18n::t("Compact the current context").into_owned(),
            keywords: "compact compress context summary 压缩 摘要".into(),
            action: Action::Command("compact".into()),
        });
    }
    out.push(Item {
        title: "/handoff".into(),
        note: "Handoff 交接上下文到新会话".into(),
        keywords: "handoff handover context new session 交接 上下文".into(),
        action: Action::Command("handoff".into()),
    });
    if !state.commands.iter().any(|command| command.name == "reload") {
        out.push(Item {
            title: "/reload".into(),
            note: crate::i18n::t("Reload pi resources").into_owned(),
            keywords: "reload resources refresh extensions skills prompts themes context 重新加载 刷新 资源".into(),
            action: Action::Command("reload".into()),
        });
    }

    // pi's commands, in the order pi reports them (its own ordering: built-ins, then prompts,
    // skills, extensions).
    for command in &state.commands {
        out.push(Item {
            title: format!("/{}", command.name),
            note: crate::menu::one_line(command.description.as_deref().unwrap_or("")),
            keywords: String::new(),
            action: Action::Command(command.name.clone()),
        });
    }
    for action in crate::plugins::palette_actions(state) {
        out.push(Item {
            title: action.title,
            note: action.note,
            keywords: action.keywords,
            action: Action::Plugin {
                plugin_id: action.plugin_id,
                action_id: action.action_id,
                panel: action.panel,
            },
        });
    }
    // PsychoScript `ctx.AddCommand` contributions from loaded script plugins.
    for inst in &state.script_plugins.instances {
        let cmds = inst.commands.borrow();
        for cmd in cmds.iter() {
            let note = cmd.slash.as_ref().map_or_else(
                || format!("{} · script plugin", inst.title),
                |s| format!("/{s} · {}", inst.title),
            );
            out.push(Item::action(
                &format!("{}: {}", inst.title, cmd.title),
                &note,
                Action::ScriptCommand { instance_id: inst.id.clone(), command_key: cmd.key.clone() },
                format!("script {} {}", cmd.key, cmd.slash.clone().unwrap_or_default()),
            ));
        }
    }
    out.push(Item::action(
        "New local session",
        "Start a new session on this machine (local pi)",
        Action::NewLocalSession,
        "new local session 本地 本机",
    ));
    out.push(Item::action(
        "Add remote server…",
        "Add a pi-rune-server URL and token",
        Action::AddRemoteServer,
        "add server pi-rune-server 服务器",
    ));
    out.push(Item::action(
        "Manage remote servers…",
        "Edit, test or delete pi-rune-server profiles in Settings",
        Action::ManageRemoteServers,
        "manage remote servers 管理服务器 远端配置",
    ));
    for profile in &state.server_profiles {
        let sid = profile.id.clone();
        let name = profile.display_name().to_owned();
        out.push(Item::action(
            &format!("New remote session · {name}"),
            "Create a session running on this pi-rune-server",
            Action::NewServerSession(sid),
            format!("remote server 远程 远端 {}", name.to_lowercase()),
        ));
    }
    out
}

/// The rows the current query keeps, best first.
///
/// Ranking is a plain subsequence score over `title note keywords`: the palette is a jump box, not
/// a search engine, and a deterministic order beats a clever one that reshuffles as you type.
pub fn filtered(state: &State) -> Vec<Item> {
    let query = state.palette.as_ref().map_or("", |p| p.query.text.as_str()).trim().to_lowercase();
    let all = items(state);
    if query.is_empty() {
        // Every item ties at 0 and the sort below is stable: `all` is already the result.
        return all;
    }
    let mut scored: Vec<(i32, Item)> = all
        .into_iter()
        .filter_map(|item| {
            let mut best = score(&item.title.to_lowercase(), &query);
            for haystack in [item.note.to_lowercase(), item.keywords.to_lowercase()] {
                best = best.max(score(&haystack, &query).map(|s| s - 40));
            }
            best.map(|s| (s, item))
        })
        .collect();
    // Stable, and descending: a tie keeps pi's order rather than flipping rows under the caret.
    scored.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
    scored.into_iter().map(|(_, item)| item).collect()
}

/// How well `query` matches `haystack`, both lowercase; `None` when it does not.
///
/// An empty query matches everything at 0. A prefix scores highest, then a word start, then a
/// subsequence — so `mod` puts `/model` above `/compact` and both above nothing.
pub fn score(haystack: &str, query: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    if haystack.starts_with(query) {
        return Some(1_000 - haystack.chars().count() as i32);
    }
    let bytes = haystack.as_bytes();
    let mut at = 0usize;
    let mut total = 0i32;
    let mut run = 0i32;
    let mut first = None;
    for (nth, needle) in query.bytes().enumerate() {
        let found = bytes.get(at..)?.iter().position(|byte| *byte == needle)?;
        let at_hit = at + found;
        first.get_or_insert(at_hit);
        // Consecutive matches are a stronger signal than scattered ones.
        run = if nth > 0 && at_hit > 0 && bytes[at_hit - 1] == query.as_bytes()[nth - 1] {
            run + 1
        } else {
            0
        };
        let word_start = at_hit == 0 || matches!(bytes[at_hit - 1], b' ' | b'/' | b'-' | b'_');
        total += 12 + run * 6 + if word_start { 8 } else { 0 } - at_hit.min(20) as i32;
        at = at_hit + 1;
    }
    // A spread-out match is not a match: without this, `chat` finds "attach folder directory
    // path" by picking one letter per word, and every long description answers every query.
    let span = at.saturating_sub(first.unwrap_or(0));
    if span > query.len() * 3 + 8 {
        return None;
    }
    Some(total)
}

pub fn open(state: &mut State) {
    if state.palette.is_some() {
        return;
    }
    state.palette = Some(Palette::default());
    state.touch_chrome();
}

pub fn close(state: &mut State) {
    if state.palette.take().is_some() {
        state.touch_chrome();
    }
}

pub fn toggle(state: &mut State) {
    if state.palette.is_some() {
        close(state);
    } else {
        open(state);
    }
}

/// Window-wide palette toggle on physical Ctrl/Cmd+K (plus uncustomized Ctrl+Shift+P alias).
///
/// Capture phase, before terminal and TextEdit handlers: composer focus owns many chords (Ctrl+K
/// in editors is kill-to-end), so the shortcut must be consumed at capture.
pub fn on_key_capture(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if !crate::shortcuts::palette_matches(&state.prefs, ev) {
        return false;
    }
    if state.dialog.is_some() || state.trust_prompt.is_some() || state.confirm.is_some() {
        return false;
    }
    toggle(state);
    true
}

/// ↑↓ move, Enter runs, Escape closes. `None` when no palette is open, so the caller carries on.
///
/// Typing needs no case here: the search field has focus and the palette's rows are derived from
/// its text on the next frame, so there is no key state machine to keep in step.
pub fn keys(state: &mut State, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    let rows = if state.palette.is_some() { filtered(state).len() } else { return None };
    match ev.key {
        Key::Escape => {
            close(state);
            Some(true)
        }
        Key::Down if rows > 0 => {
            let index = state.palette.as_ref().map_or(0, |p| p.index);
            if let Some(palette) = state.palette.as_mut() {
                palette.index = (index + 1) % rows;
            }
            state.touch_chrome();
            Some(true)
        }
        Key::Up if rows > 0 => {
            let index = state.palette.as_ref().map_or(0, |p| p.index);
            if let Some(palette) = state.palette.as_mut() {
                palette.index = index.checked_sub(1).unwrap_or(rows - 1);
            }
            state.touch_chrome();
            Some(true)
        }
        Key::Enter if rows > 0 => {
            run(state, tx);
            Some(true)
        }
        _ => None,
    }
}

/// Runs the lit row, or closes when the query keeps nothing.
pub fn run(state: &mut State, tx: &mut Tx) {
    let rows = filtered(state);
    let at = state.palette.as_ref().map_or(0, |p| p.index);
    let Some(item) = rows.get(at.min(rows.len().saturating_sub(1))).cloned() else {
        close(state);
        return;
    };

    match &item.action {
        // Inserted, not sent: pi's commands mostly take arguments, and a palette that fires
        // `/model` with none answers a question nobody asked.
        Action::Command(name) => {
            let end = state.composer.text.len();
            state.composer.replace_with_pill(end..end, format!("command:{name}"), &format!("/{name}"));
            state.pill_values.insert(format!("command:{name}"), format!("/{name}"));
            state.composer.insert(" ");
            state.touch_chrome();
        }
        Action::ToggleRemote => {
            crate::remote_web::toggle_from_palette(state);
        }
        Action::StartRemotePublic => match crate::remote_web::start_quick_public_tunnel(state) {
            Ok(()) => state.note_said("正在启动公网隧道", "稍候可再执行「复制远程配对链接」粘贴到手机"),
            Err(e) => state.note_fault(e, None),
        },
        Action::CopyRemoteLink => match crate::remote_web::best_pairing_url(state) {
            Some(url) => {
                tx.copy(url);
                state.note_said("已复制远程配对链接", "可直接粘贴发给手机");
            }
            None => state.note_said("远程连接尚未开启", "先在命令面板选「远程访问：开启/关闭 Web 服务」"),
        },
        Action::NewSession => crate::pi::new_session(state),
        Action::NewLocalSession => crate::pi::new_session_with_target(state, None, crate::servers::SessionTarget::Local),
        Action::NewServerSession(server_id) => {
            crate::pi::new_session_with_target(state, None, crate::servers::SessionTarget::Server { server_id: server_id.clone(), workspace: String::new() });
        }
        Action::AddRemoteServer => crate::server_ui::open_add_modal(state),
        Action::ManageRemoteServers => {
            state.settings_page = Some(crate::settings::Page::General);
            state.touch_chrome();
        }
        Action::Model => {
            state.pickers.menu = opencode_pickers::menu::State::Model;
            rune::Tracked::set(&mut state.pickers.search, TextEdit::new(""));
            state.touch_chrome();
        }
        Action::Thinking => {
            state.level_menu_open = true;
            state.menu_index = 0;
            state.touch_chrome();
        }
        Action::AttachFiles => crate::host::open_files(tx),
        Action::AttachFolder => crate::host::open_folder(tx),
        Action::Terminal => crate::term::toggle(state),
        Action::Diagnostics => crate::diagnostics::open(state),
        Action::Home => crate::project_ui::ask_close(state),
        Action::AddProject => crate::project_ui::add_project(tx),
        Action::ImportSession => crate::host::import_sessions(tx),
        Action::ScriptCommand { instance_id, command_key } => {
            crate::script_plugins::run_command(state, instance_id, command_key);
        }
        Action::Plugin { plugin_id, action_id, panel } => {
            crate::plugins::trigger_palette_parts(state, plugin_id, action_id, panel.as_deref());
        }
        Action::ExportSession => {
            let title = state
                .identity
                .session_name
                .clone()
                .or_else(|| {
                    state
                        .sessions
                        .iter()
                        .find(|session| crate::session_menu::is_open(state, &session.path))
                        .map(|session| session.title.clone())
                })
                .unwrap_or_else(|| "session".to_owned());
            match state.identity.session_file.clone() {
                Some(file) => crate::session_menu::ask_where(state, std::path::Path::new(&file), &title, tx),
                None => state.note_fault("no session to export yet", None),
            }
        }
    }
    close(state);
}

/// The palette card: a search field, the rows it keeps, and the key hint.
pub fn layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let palette = state.palette.as_ref()?;
    // Follow the app's chosen theme (Light/Dark/System), not the OS appearance alone.
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    // The window in points; the first frame has no measurement yet, and `sized_modal` clamps.
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let win = [win[0].max(0.0), win[1].max(0.0)];

    let rows = filtered(state);
    let selected = palette.index.min(rows.len().saturating_sub(1));

    let search = field(&palette.query, BODY)
        .key("palette-field")
        .label("Search commands")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .color(p.text)
        .caret(p.text, p.selection)
        .selection_style(p.field_selection)
        .placeholder(crate::i18n::t("Type a command…"), p.faint)
        // Bound to the palette, not to a dialog: the card can close under a keystroke that was
        // already queued, so the closure has to tolerate the palette being gone.
        .on_edit_opt(|s: &mut State| s.palette.as_mut().map(|palette| &mut palette.query))
        .on_submit(|s: &mut State, tx: &mut Tx| run(s, tx));

    // The list's own inset matches the search box's, so row **boxes** share the field's left edge
    // and row **text** (box + the row's 8) shares the field's text. A palette whose rows drift a
    // few points off its own input box reads as a separate, pasted-in card.
    let mut list = col()
        .key("palette-rows")
        .w_full()
        .gap(2.0)
        .px(12.0)
        .py(4.0)
        .max_h(360.0)
        .scroll(rune::ScrollSpec { stick_bottom: false });

    for (at, item) in rows.iter().enumerate() {
        let lit = at == selected;
        let query = palette.query.text.as_str();
        list = list.child(
            row()
                .key(format!("palette-row-{at}"))
                .role("option")
                .label(item.title.clone())
                .w_full()
                .min_h(34.0)
                .px(8.0)
                .py(4.0)
                .gap(8.0)
                .radius(6.0)
                .fill(if lit { p.hover } else { Color::TRANSPARENT })
                .hover(p.hover)
                .hit()
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    // A press lights the row first, so a click and Enter land on the same one.
                    if let Some(palette) = s.palette.as_mut() {
                        palette.index = at;
                    }
                    run(s, tx);
                })
                // A row is 34 tall and its two lines must not wrap out of it: the title fades,
                // the note truncates (`docs/pitfalls.md` #37).
                .child(
                    col()
                        .w_full()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            highlight_match(&crate::i18n::t(&item.title), query, UI, p.text, p.accent)
                                .shrink()
                                .min_w(0.0),
                        )
                        .children((!item.note.is_empty()).then(|| {
                            text(if matches!(item.action, Action::Command(_)) { item.note.clone() } else { crate::i18n::t(&item.note).into_owned() })
                                .font(UI_SMALL)
                                .color(p.muted)
                                .truncate()
                                .shrink()
                                .min_w(0.0)
                        })),
                ),
        );
    }

    let card = dialog_card(p, DialogKind::List)
        .border(1.5, p.text.alpha(0.28))
        .key("palette")
        .role("dialog")
        .label("Command palette")
        .clip_soft(0.0)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| close(s))
        .child(
            row()
                .key("palette-head")
                .w_full()
                .padding(12.0)
                .child(
                    row()
                        .key("palette-field-box")
                        .w_full()
                        .h(34.0)
                        .px(8.0)
                        .radius(6.0)
                        .fill(p.layer2)
                        .border(1.0, p.border)
                        .center_y()
                        .child(search),
                ),
        )
        .child(list)
        .child(
            row()
                .key("palette-foot")
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .child(
                    text(crate::i18n::tf("{} commands", &rows.len().to_string()))
                        .font(UI_SMALL)
                        .color(p.faint),
                )
                .child(el().grow(1.0))
                .child(
                    text(crate::i18n::t("↑↓ move · Enter run · Esc close"))
                        .font(UI_SMALL)
                        .color(p.faint),
                ),
        );

    // `Content`, not `Fixed`: a palette is as tall as it has rows. 600 pt of empty card for six
    // lines is the one thing that makes a jump box feel slow.
    let children = sized_modal("palette-modal", p, DialogSize::Large, Fit::Content, win, card);
    Some(
        col()
            .key("palette-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(children),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with(query: &str, commands: &[&str]) -> State {
        let mut state = State::default();
        state.palette = Some(Palette { query: TextEdit::new(query), index: 0 });
        state.commands = commands
            .iter()
            .map(|name| pi_protocol::response::CommandInfo {
                name: (*name).to_owned(),
                description: Some(format!("Do {name}")),
                source: Some("extension".into()),
                source_info: None,
            })
            .collect();
        state
    }

    fn titles(state: &State) -> Vec<String> {
        filtered(state).into_iter().map(|item| item.title).collect()
    }

    #[test]
    fn an_empty_query_lists_the_client_actions_then_pi_s_commands() {
        let state = state_with("", &["compact", "review"]);
        assert_eq!(
            titles(&state),
            [
                "New session",
                "Switch model…",
                "Thinking level…",
                "Diagnostics…",
                "Attach file…",
                "Close project",
                "Add project…",
                "Import session…",
                "Export session…",
                "Attach folder…",
                "远程访问：开启/关闭 Web 服务",
                "复制远程配对链接到剪贴板",
                "开启公网临时隧道（Cloudflare）",
                "/handoff",
                "/reload",
                "/compact",
                "/review",
                "New local session",
                "Add remote server…",
                "Manage remote servers…"
            ]
        );
    }

    #[test]
    fn a_prefix_ranks_above_a_scattered_match() {
        let state = state_with("mod", &["model-prefs", "compact"]);
        let titles = titles(&state);
        assert_eq!(titles.first().map(String::as_str), Some("Switch model…"), "{titles:?}");
        // `/compact` holds m…o…d only as a subsequence, so it ranks below both prefix hits.
        let compact = titles.iter().position(|t| t == "/compact").unwrap_or(usize::MAX);
        let prefs = titles.iter().position(|t| t == "/model-prefs").unwrap_or(usize::MAX);
        assert!(prefs < compact, "{titles:?}");
    }

    #[test]
    fn hidden_keywords_answer_words_that_are_not_on_screen() {
        // "chat" appears nowhere in the row's own words.
        let state = state_with("chat", &[]);
        assert_eq!(titles(&state), ["New session"]);
    }

    #[test]
    fn chinese_keywords_find_the_english_rows() {
        let state = state_with("新建", &[]);
        assert_eq!(titles(&state), ["New session"]);
    }

    #[test]
    fn a_query_that_matches_nothing_keeps_no_rows() {
        let state = state_with("zzzz", &["compact"]);
        assert!(titles(&state).is_empty());
    }

    #[test]
    fn ties_keep_pi_s_own_order() {
        let state = state_with("s", &["status", "steer", "stop"]);
        let titles = titles(&state);
        let positions: Vec<usize> = ["/status", "/steer", "/stop"]
            .iter()
            .map(|t| titles.iter().position(|row| row == t).unwrap())
            .collect();
        // A stable sort with equal scores leaves the input order alone.
        assert!(positions[0] < positions[1] && positions[1] < positions[2], "{titles:?}");
    }

    #[test]
    fn the_arrows_wrap_and_stay_inside_the_rows() {
        let mut state = state_with("", &["a", "b"]);
        let rows = filtered(&state).len();
        let mut tx = Tx::default();
        let down = KeyEvent { key: Key::Down, mods: rune::Mods::default() };
        keys(&mut state, &down, &mut tx);
        assert_eq!(state.palette.as_ref().map(|p| p.index), Some(1));
        // Up from the first row wraps to the last.
        let up = KeyEvent { key: Key::Up, mods: rune::Mods::default() };
        keys(&mut state, &up, &mut tx);
        assert_eq!(state.palette.as_ref().map(|p| p.index), Some(0));
        keys(&mut state, &up, &mut tx);
        assert_eq!(state.palette.as_ref().map(|p| p.index), Some(rows - 1));
    }

    #[test]
    fn a_command_row_fills_the_composer_instead_of_running_it() {
        let mut state = state_with("compact", &["compact"]);
        let mut tx = Tx::default();
        if let Some(palette) = state.palette.as_mut() {
            palette.query = TextEdit::new("/compact");
        }
        run(&mut state, &mut tx);
        assert!(state.palette.is_none(), "running a row closes the palette");
        assert_eq!(state.composer.text.as_str(), "/compact ", "a pill, then room for the arguments");
        // The pill expands to the command on the wire.
        assert_eq!(state.pill_values.get("command:compact").map(String::as_str), Some("/compact"));
    }

    #[test]
    fn escape_closes_and_gives_the_composer_its_keys_back() {
        let mut state = state_with("", &[]);
        let mut tx = Tx::default();
        let escape = KeyEvent { key: Key::Escape, mods: rune::Mods::default() };
        assert_eq!(keys(&mut state, &escape, &mut tx), Some(true));
        assert!(state.palette.is_none());
        // Now nothing claims the arrows.
        let down = KeyEvent { key: Key::Down, mods: rune::Mods::default() };
        assert_eq!(keys(&mut state, &down, &mut tx), None);
    }

    #[test]
    fn palette_shortcuts_toggle_but_never_over_a_pi_request() {
        let mut state = state_with("", &[]);
        let mut tx = Tx::default();
        state.palette = None;
        let chord = KeyEvent {
            key: Key::Text("P".into()),
            mods: rune::Mods { ctrl: true, shift: true, ..rune::Mods::default() },
        };
        let command_p = KeyEvent {
            key: Key::Command('p'),
            mods: rune::Mods { ctrl: true, shift: true, ..rune::Mods::default() },
        };
        assert!(on_key_capture(&mut state, &chord, &mut tx), "Ctrl+Shift+P as text");
        assert!(state.palette.is_some());
        assert!(on_key_capture(&mut state, &command_p, &mut tx), "and as Command");
        assert!(state.palette.is_none());
        // Physical Ctrl+K toggles by default; Super+K is never required.
        let ctrl_k = KeyEvent {
            key: Key::Command('k'),
            mods: rune::Mods { ctrl: true, ..rune::Mods::default() },
        };
        assert!(on_key_capture(&mut state, &ctrl_k, &mut tx));
        assert!(state.palette.is_some());
        assert!(on_key_capture(&mut state, &ctrl_k, &mut tx));
        assert!(state.palette.is_none());

        // With a request waiting, the chord stays out of the way.
        state.dialog = Some(crate::state::Dialog {
            request: pi_protocol::ui::UiRequest::from_value(&serde_json::json!({
                "type": "extension_ui_request", "id": "k1", "method": "confirm", "title": "Allow?"
            }))
            .expect("a confirm"),
            answer: TextEdit::new(""),
            typing: false,
            rich: None,
        });
        assert!(!on_key_capture(&mut state, &command_p, &mut tx));
        assert!(state.palette.is_none());
    }

    #[test]
    fn builtin_compact_is_available_when_pi_returns_no_compact_command() {
        let state = state_with("compact", &[]);
        let rows = filtered(&state);
        assert!(rows.iter().any(|item| item.title == "/compact"), "{rows:?}");
    }

    #[test]
    fn builtin_reload_is_available_when_pi_returns_no_reload_command() {
        let state = state_with("reload", &[]);
        let rows = filtered(&state);
        assert!(rows.iter().any(|item| item.title == "/reload"), "{rows:?}");
    }
}
