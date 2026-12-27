//! The composer's `/` and `@` menus.
//!
//! Both are derived from the composer's **text**, not from keystrokes: whatever is typed, if it
//! starts with `/` (and is one line) or ends in an unfinished `@token`, the menu is open. That
//! keeps it correct under IME, paste, undo and programmatic edits without a parallel state machine,
//! and the only keys it needs are the four that move and accept a row.
//!
//! * `/` lists pi's commands — `get_commands` answers extension commands, prompt templates and
//!   skills. Running one is just sending `/<name>` as the prompt, which pi expands.
//! * `@` lists workspace paths, ranked by [`crate::files`]. pi expands `@file` in the TUI but
//!   **rejects it in RPC mode**, so this only ever helps the model (and the user) see the path.

use opencode_ui::palette::Pal;
use pi_protocol::response::CommandInfo;
use rune::{El, Key, KeyEvent, Tx, col, row, text};

use crate::state::State;

/// How many command rows a `/` menu shows.
const SLASH_LIMIT: usize = 40;
/// How many path rows an `@` menu shows; the panel scrolls past that.
const MENTION_LIMIT: usize = 60;
/// The menu panel's tallest height before it scrolls.
const MAX_H: f32 = 340.0;

/// What the composer's text implies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Open {
    /// The `+` button's own menu: files or a folder.
    Add,
    /// The thinking-level chip's menu: pi's levels for the current model.
    Levels,
    /// Text is a single line starting with `/`.
    Slash { query: String },
    /// The last word starts with `@`; `at` is the byte offset of that `@`.
    Mention { query: String, at: usize },
}

impl Open {
    pub fn query(&self) -> &str {
        match self {
            Open::Add | Open::Levels => "",
            Open::Slash { query } | Open::Mention { query, .. } => query,
        }
    }
}

/// Ends a dismissal once the draft has changed since it was set.
///
/// The flag cannot be keyed on "is the text still what it was when Escape ran": deleting back to
/// the same text would then leave the menu permanently closed. It is keyed on *change* instead, so
/// any edit — including a return to the same characters — reopens the menu.
pub fn settle_dismissal(state: &mut State) {
    let text = state.composer.text.clone();
    if text != state.menu_text_seen {
        state.menu_text_seen = text;
        state.menu_dismissed = false;
    }
}

/// `text` collapsed to a single line: runs of whitespace become one space, ends trimmed.
///
/// pi's `get_commands` descriptions are prose and may carry line breaks (`/skill:pi-subagents`
/// ships "… one child,\nparallel or scripted workflows …"). A row is one line tall, so a note that
/// still contained a newline would be laid out as several lines and overflow into its neighbour
/// (`docs/pitfalls.md` #38).
pub(crate) fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(ch);
    }
    out
}

/// Characters that end a non-mention token (an email or an identifier), so `@` right after them
/// is not a mention; whitespace, punctuation, and non-ASCII text (CJK has no spaces) are.
fn can_precede_mention(c: char) -> bool {
    !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-' | '@'))
}

/// Whether a menu should be open, and what it is filtering on.
pub fn open(state: &State) -> Option<Open> {
    if state.add_menu_open {
        return Some(Open::Add);
    }
    if state.level_menu_open {
        return Some(Open::Levels);
    }
    // Escape has to mean something for a menu derived from text: it stays dismissed until the
    // draft changes (`settle_dismissal`), and not one keystroke longer.
    if state.menu_dismissed {
        return None;
    }
    let text = state.composer.text.as_str();
    // A `/` command is a whole first line; `@` mentions work in a multi-line draft too (the token
    // at the caret can be on any line, so a pasted or multi-line prompt must not disable them).
    let trimmed = text.trim_start();
    if !text.contains('\n')
        && let Some(rest) = trimmed.strip_prefix('/')
    {
        // A space means the command was accepted and arguments began.
        if rest.contains(' ') {
            return None;
        }
        return Some(Open::Slash { query: rest.to_owned() });
    }
    // The token being typed at the caret (not necessarily at the end of a multi-line draft):
    // from the last `@` before the caret to the caret.
    let (_, caret) = state.composer.range();
    let at = text[..caret].rfind('@')?;
    let before = text[..at].chars().next_back();
    let after = &text[at + 1..caret];
    if after.contains(char::is_whitespace) {
        return None;
    }
    // An email-like word (`me@example`) is not a mention. A pill ending exactly at `@` is a
    // boundary even without a space, and natural-language text (including CJK, where there is no
    // word space) may precede a mention directly; only ASCII identifier characters suppress it.
    let after_pill = state.composer.pills().any(|(range, _)| range.end == at);
    if !after_pill && before.is_some_and(|c| !can_precede_mention(c)) {
        return None;
    }
    Some(Open::Mention { query: after.to_owned(), at })
}

/// The rows a menu offers, in display order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// What accepting it inserts.
    pub value: String,
    /// The row's main text.
    pub label: String,
    /// The grey note after it.
    pub note: String,
    /// A `/` row's source (`extension`, `prompt`, `skill`), which sections the list; empty for
    /// `@` rows and the `+` menu.
    pub group: String,
}

/// The rows for `open`, ranked.
pub fn items(state: &State, open: &Open) -> Vec<Item> {
    match open {
        Open::Add => vec![
            Item { value: "files".into(), label: "Attach files…".into(), note: "any file".into(), group: String::new() },
            Item { value: "folder".into(), label: "Attach folder…".into(), note: String::new(), group: String::new() },
            Item { value: "commands".into(), label: "Slash commands…".into(), note: String::new(), group: String::new() },
            Item { value: "project".into(), label: "Add project…".into(), note: "Ctrl+O".into(), group: String::new() },
            Item { value: "import".into(), label: "Import session…".into(), note: ".jsonl".into(), group: String::new() },
            // The palette needs a path that does not depend on a chord no OS owns.
            Item { value: "palette".into(), label: "Command palette…".into(), note: crate::shortcuts::display(&crate::shortcuts::binding(&state.prefs, "palette")), group: String::new() },
        ],
        Open::Slash { query } => {
            let needle = query.to_ascii_lowercase();
            let mut out: Vec<Item> = Vec::new();
            for (name, note) in [
                ("compact", crate::i18n::t("Compact the current context")),
                ("handoff", crate::i18n::t("Handoff 交接上下文到新会话")),
                ("remote", crate::i18n::t("手机远程连接：开启/关闭")),
                ("reload", crate::i18n::t("Reload pi resources")),
            ] {
                let builtin_matches = needle.is_empty()
                    || name.contains(&needle)
                    || note.to_ascii_lowercase().contains(&needle);
                let has_pi_command = state.commands.iter().any(|command| command.name == name);
                if builtin_matches && !has_pi_command {
                    out.push(Item {
                        value: format!("/{name}"),
                        label: format!("/{name}"),
                        note: note.into_owned(),
                        group: "builtin".into(),
                    });
                }
            }
            out.extend(state
                .commands
                .iter()
                .filter(|command| {
                    needle.is_empty()
                        || command.name.to_ascii_lowercase().contains(&needle)
                        || command
                            .description
                            .as_deref()
                            .is_some_and(|d| d.to_ascii_lowercase().contains(&needle))
                })
                .map(|command: &CommandInfo| Item {
                    value: format!("/{}", command.name),
                    label: one_line(&format!("/{}", command.name)),
                    note: one_line(command.description.as_deref().unwrap_or_default()),
                    group: command.source.clone().unwrap_or_else(|| "command".into()),
                }));
            out.truncate(SLASH_LIMIT);
            out
        }
        Open::Levels => state
            .thinking_levels
            .iter()
            .map(|level| Item {
                value: level.clone(),
                label: capitalize(level),
                note: if state.identity.thinking.as_deref() == Some(level.as_str()) {
                    "current".into()
                } else {
                    String::new()
                },
                group: String::new(),
            })
            .collect(),
        Open::Mention { query, .. } => {
            let pool = if crate::pi::active_is_remote_server(state) { &state.remote_files_cache } else { &state.files };
            crate::files::rank(query, pool, MENTION_LIMIT)
        }
            .into_iter()
            .map(|path| Item {
                // Plain path (no synthetic leading `@`): a real filename starting with `@` keeps it.
                value: path.clone(),
                label: path,
                note: String::new(),
                group: String::new(),
            })
            .collect(),
    }
}

/// Accepts row `index`: rewrites the composer so the menu closes.
pub fn accept(state: &mut State, index: usize, tx: &mut Tx) {
    if state.add_menu_open {
        let Some(item) = items(state, &Open::Add).into_iter().nth(index) else {
            return;
        };
        state.add_menu_open = false;
        match item.value.as_str() {
            "files" => crate::host::open_files(tx),
            "folder" => crate::host::open_folder(tx),
            // The `/` menu is the text itself: typing the slash opens it.
            "commands" => state.composer = rune::TextEdit::new("/"),
            "project" => crate::project_ui::add_project(tx),
            "import" => crate::host::import_sessions(tx),
            "palette" => crate::palette::open(state),
            _ => {}
        }
        state.touch_chrome();
        return;
    }
    if state.level_menu_open {
        let Some(item) = items(state, &Open::Levels).into_iter().nth(index) else {
            return;
        };
        state.level_menu_open = false;
        // Optimistic: the menu closes on pi's word arriving as `thinking_level_changed`.
        state.identity.thinking = Some(item.value.clone());
        if let Some(model) = state.current_model.as_mut() {
            model.variant = item.value.clone();
        }
        if let Some(supervisor) = state.supervisor.as_mut() {
            supervisor.send(
                "set_thinking_level",
                &pi_protocol::Command::set_thinking_level(item.value),
            );
        }
        state.menu_index = 0;
        state.touch_chrome();
        return;
    }
    accept_text(state, index);
}

/// `high` → `High`, pi's level names for a chip.
fn capitalize(level: &str) -> String {
    let mut chars = level.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Accepts row `index` of the `/` or `@` menu: it rewrites the composer, so it needs no `Tx`.
pub fn accept_text(state: &mut State, index: usize) {
    let Some(open) = open(state) else {
        return;
    };
    let Some(item) = items(state, &open).into_iter().nth(index) else {
        return;
    };
    // A pick becomes an **atomic pill**, as the reference's mentions do
    // (`features/mentions`: `replace_with_pill`), not plain text: one Backspace removes it whole,
    // the caret cannot land inside it, and the composer paints it as a chip.
    match &open {
        Open::Slash { .. } => {
            let name = item.value.trim_start_matches('/').to_owned();
            let end = state.composer.text.len();
            state.composer.replace_with_pill(0..end, format!("command:{name}"), &item.label);
            state.pill_values.insert(format!("command:{name}"), item.value.clone());
            state.composer.insert(" ");
        }
        Open::Mention { at, .. } => {
            // A pick from `@` is the pill alone: the reference shows mentions as atoms in the
            // editor, and only `+` attachments get a card in the chip row. The pill expands to
            // a plain path (Pi 1.11 style) on the wire.
            let path = item.value.clone();
            let (_, end) = state.composer.range();
            // Image files go in as real image attachments (thumbnail in the composer + an image
            // block on the wire), not a text pill that pi only sees as a path string.
            let abs = state.cwd.as_deref().map(std::path::Path::new).map(|root| root.join(&path)).unwrap_or_else(|| path.clone().into());
            let is_image = !crate::pi::active_is_remote_server(state) && abs.is_file()
                && abs.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
                    matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif")
                });
            let before = state.attachments.len();
            if is_image && crate::attach::push_path(state, &abs) && state.attachments.len() > before {
                // Remove the `@query` text cleanly and dismiss the mention menu.
                state.composer.set_selection(*at, end);
                state.composer.insert("");
                state.menu_dismissed = true;
                state.menu_text_seen = state.composer.text.clone();
                state.menu_index = 0;
                state.touch_chrome();
                return;
            }
            state.composer.replace_with_pill(*at..end, format!("path:{path}"), &path);
            state.pill_values.insert(
                format!("path:{path}"),
                crate::attach::format_path_reference(&path),
            );
            // Keep one separating space without doubling it when the mention was inserted before
            // existing whitespace in the middle of a draft.
            let (_, caret) = state.composer.range();
            if !state.composer.text[caret..].chars().next().is_some_and(char::is_whitespace) {
                state.composer.insert(" ");
            }
        }
        Open::Add | Open::Levels => return,
    }
    state.menu_index = 0;
    state.menu_dismissed = false;
    state.menu_text_seen = state.composer.text.clone();
    state.touch_chrome();
}

/// Up/Down/Enter/Escape while a menu is open. Returns whether the key was consumed, so the field
/// never sees them.
pub fn on_key(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    settle_dismissal(state);
    let Some(open) = open(state) else {
        return false;
    };
    let rows = items(state, &open);
    if rows.is_empty() {
        return false;
    }
    match ev.key {
        Key::Down => {
            state.menu_index = (state.menu_index + 1) % rows.len();
            state.touch_chrome();
            true
        }
        Key::Up => {
            state.menu_index = state.menu_index.checked_sub(1).unwrap_or(rows.len() - 1);
            state.touch_chrome();
            true
        }
        Key::Enter => {
            let index = state.menu_index.min(rows.len() - 1);
            accept(state, index, _tx);
            true
        }
        Key::Escape => {
            // Escape closes the menu and leaves the text alone. A `/` or `@` menu is derived from
            // that text, so dismissal is remembered against it: the menu stays shut until the next
            // keystroke changes the draft.
            state.add_menu_open = false;
            state.level_menu_open = false;
            state.menu_dismissed = true;
            state.menu_text_seen = state.composer.text.clone();
            state.touch_chrome();
            true
        }
        _ => false,
    }
}

/// The menu's panel, or `None` when nothing is open.
pub fn view(state: &State, p: &Pal) -> Option<El> {
    let open = open(state)?;
    let rows = items(state, &open);
    if rows.is_empty() {
        return None;
    }
    let selected = state.menu_index.min(rows.len() - 1);

    // A floating card anchored to the composer's top-left, as Desktop's popovers are: `anchored`
    // takes it out of layout (so the timeline keeps its height) and clamps it inside the window.
    let mut list = col()
        .key("composer-menu")
        .w(420.0)
        .anchored_fit("composer", rune::Side::Top, rune::Align::Start, 6.0)
        .padding(6.0)
        .gap(2.0)
        .max_h(MAX_H)
        .radius(10.0)
        .fill(p.bg_base)
        .box_shadow(opencode_ui::palette::Pal::ring_out(p.ring))
        // The list itself scrolls once it outgrows `MAX_H`; the panel keeps its corners.
        .scroll(rune::ScrollSpec { stick_bottom: false });
    let open_for_rows = open.clone();
    // A `/` list sections by source, as the reference groups commands (`compact_group_heading`).
    let mut last_group: Option<String> = None;
    for (index, item) in rows.iter().enumerate() {
        if !item.group.is_empty() && last_group.as_deref() != Some(item.group.as_str()) {
            last_group = Some(item.group.clone());
            list = list.child(section_heading(p, &crate::i18n::t(&item.group)));
        }
        let value = item.value.clone();
        let localised = matches!(open_for_rows, Open::Add | Open::Levels);
        let label = if localised { crate::i18n::t(&item.label).into_owned() } else { item.label.clone() };
        let note = if localised { crate::i18n::t(&item.note).into_owned() } else { item.note.clone() };
        list = list.child(
            row()
                .key(format!("menu-{index}"))
                .w_full()
                .role("option")
                .label(label.clone())
                .w_full()
                .h(32.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .fill(if index == selected { p.hover } else { p.bg_base })
                // One line each, truncating: a row is 32 tall, and a label that *wrapped*
                // inside it would overflow into the next row (`docs/pitfalls.md` #37).
                .child(match &open_for_rows {
                    // The `@` rows light the characters the query matched, as the picker does.
                    Open::Mention { query, .. } => opencode_ui::dialog::highlight_match(
                        &label,
                        query,
                        opencode_ui::style::UI,
                        p.text,
                        p.accent,
                    )
                    .shrink()
                    .min_w(0.0),
                    _ => text(label)
                        .font(opencode_ui::style::UI)
                        .color(p.text)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                })
                .child(
                    text(note)
                        .font(opencode_ui::widgets::LABEL)
                        .color(p.faint)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .on_press(move |s: &mut State, tx: &mut Tx| accept(s, index, tx)),
        );
        let _ = value;
    }
    Some(list)
}

/// A `/` section's heading: 30 tall, 8 in from the sides, 10 above and 2 below, 12/18 at 440 in
/// `faint` (`dialog::COMPACT_SECTION_H` and `COMPACT_SECTION_STYLE`).
fn section_heading(p: &Pal, source: &str) -> El {
    let label = match source {
        "builtin" => crate::i18n::t("Built-in commands"),
        "extension" => crate::i18n::t("Extension commands"),
        "prompt" => crate::i18n::t("Prompt templates"),
        "skill" => crate::i18n::t("Skills"),
        other => std::borrow::Cow::Borrowed(other),
    };
    row()
        .key(format!("menu-section-{source}"))
        .role("heading")
        .label(label.as_ref())
        .w_full()
        .h(30.0)
        .px(8.0)
        .pt(10.0)
        .pb(2.0)
        .center_y()
        .child(
            text(label.as_ref())
                .font(rune::TextStyle::new(12.0, 440.0).lh(18.0).tracking(0.05))
                .color(p.faint),
        )
}

pub fn mention_query(state: &State) -> Option<String> {
    match open(state) {
        Some(Open::Mention { query, .. }) => Some(query),
        _ => None,
    }
}

/// Keeps `@` suggestions sourced from the remote server's `/api/files` for remote sessions.
pub fn poll_remote_files(state: &mut State) -> bool {
    let active_remote = crate::pi::active_is_remote_server(state);
    if !active_remote {
        if state.remote_files_cache.is_empty() {
            return false;
        }
        state.remote_files_cache.clear();
        state.remote_files_query_key.clear();
        return true;
    }
    let Some(query) = mention_query(state) else { return false };
    let Some(profile) = crate::pi::active_server_profile(state) else { return false };

    // Deliver completed fetch if its key still matches current session/cwd/query.
    let cwd = state.remote_cwd.clone()
        .or_else(|| state.server_overviews.get(&profile.id).map(|o| o.default_cwd.clone()))
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| profile.default_workspace.clone());
    let current_key = format!("{}:{cwd}:{query}", profile.id);
    if let Some(rx) = state.remote_files_rx.as_ref() {
        match rx.try_recv() {
            Ok((k, res)) => {
                state.remote_files_rx = None;
                if (k == current_key || k.starts_with(&format!("{}:{cwd}:", profile.id)))
                    && let Ok(list) = res {
                        state.remote_files_cache = list;
                        state.touch_chrome();
                        return true;
                    }
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                state.remote_files_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    if state.remote_files_rx.is_none()
        && (state.remote_files_query_key != current_key || state.remote_files_cache.is_empty())
        && state.remote_files_last_at.map(|t| t.elapsed() >= std::time::Duration::from_millis(120)).unwrap_or(true)
    {
        let (tx, rx) = std::sync::mpsc::channel();
        state.remote_files_rx = Some(rx);
        state.remote_files_query_key = current_key.clone();
        state.remote_files_last_at = Some(std::time::Instant::now());
        let rp = crate::remote_backend::RemoteServerProfile {
            base_url: profile.base_url.clone(),
            token: profile.token.clone(),
            workspace: profile.default_workspace.clone(),
        };
        let waker = state.pi_waker.clone();
        let spawned = std::thread::Builder::new()
            .name("pi-remote-files".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let res = crate::remote_backend::fetch_remote_files(&rp, &cwd, &query, std::time::Duration::from_secs(10));
                let _ = tx.send((current_key, res));
                if let Some(w) = waker {
                    w();
                }
            });
        if spawned.is_err() {
            state.remote_files_rx = None;
        }
    }
    false
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn state_with_text(text: &str) -> State {
        let mut state = State::default();
        state.composer = rune::TextEdit::new(text);
        state
    }

    #[test]
    fn a_slash_at_the_start_opens_the_commands() {
        let state = state_with_text("/su");
        assert_eq!(open(&state), Some(Open::Slash { query: "su".into() }));
    }

    #[test]
    fn a_space_after_the_command_closes_it() {
        let state = state_with_text("/subagents run");
        assert_eq!(open(&state), None);
    }

    #[test]
    fn an_at_word_opens_the_files_with_its_offset() {
        let state = state_with_text("look at @src/ma");
        let menu = open(&state).expect("a mention menu");
        assert_eq!(menu, Open::Mention { query: "src/ma".into(), at: 8 });
    }

    #[test]
    fn an_email_like_word_is_not_a_mention() {
        let state = state_with_text("mail me@example");
        assert_eq!(open(&state), None);
        let state = state_with_text("check foo_bar@host");
        assert_eq!(open(&state), None);
    }

    #[test]
    fn a_mention_opens_on_a_later_line_and_after_natural_text() {
        let state = state_with_text("first line\nlook at @src/ma");
        let at = "first line\nlook at ".len();
        assert_eq!(open(&state), Some(Open::Mention { query: "src/ma".into(), at }));
        let state = state_with_text("请看@src");
        assert!(matches!(open(&state), Some(Open::Mention { query, .. }) if query == "src"));
        let state = state_with_text("看看（@src");
        assert!(matches!(open(&state), Some(Open::Mention { query, .. }) if query == "src"));
        let state = state_with_text("line one\n@");
        assert!(matches!(open(&state), Some(Open::Mention { query, .. }) if query.is_empty()));
    }

    #[test]
    fn a_mention_opens_at_the_caret_in_the_middle_of_a_draft() {
        let mut state = State::default();
        state.composer = rune::TextEdit::new("look at @sr and more");
        state.composer.set_caret("look at @sr".len());
        let open_menu = open(&state).expect("mention at the caret");
        assert_eq!(open_menu, Open::Mention { query: "sr".into(), at: "look at ".len() });
        state.files = vec!["src/main.rs".into()];
        accept_text(&mut state, 0);
        assert_eq!(state.composer.text, "look at src/main.rs and more");
    }

    #[test]
    fn a_mention_after_a_pill_opens_without_a_space() {
        let mut state = State::default();
        state.composer = rune::TextEdit::new("");
        state.composer.replace_with_pill(0..0, "path:src/lib.rs", "src/lib.rs");
        state.composer.insert("@sr");
        assert!(
            matches!(open(&state), Some(Open::Mention { query, .. }) if query == "sr"),
            "text={:?} pills={:?} open={:?}",
            state.composer.text,
            state.composer.pills().collect::<Vec<_>>(),
            open(&state)
        );
    }

    #[test]
    fn escape_dismisses_a_text_menu_until_the_draft_changes() {
        let mut state = state_with_text("/su");
        settle_dismissal(&mut state);
        assert!(open(&state).is_some());
        state.menu_dismissed = true;
        state.menu_text_seen = state.composer.text.clone();
        assert_eq!(open(&state), None, "the menu stays shut on the same text");
        state.composer = rune::TextEdit::new("/sub");
        settle_dismissal(&mut state);
        assert!(open(&state).is_some(), "a further keystroke brings it back");
    }

    #[test]
    fn closing_and_retyping_the_same_command_reopens_the_menu() {
        // The reported bug: Esc, clear the draft, type `/` again — the menu never came back,
        // because the dismissal was keyed on the text being *equal* rather than *unchanged*.
        let mut state = state_with_text("/");
        settle_dismissal(&mut state);
        assert!(open(&state).is_some(), "it opens the first time");

        state.menu_dismissed = true;
        state.menu_text_seen = "/".into();
        assert_eq!(open(&state), None, "Escape closes it");

        state.composer = rune::TextEdit::new("");
        settle_dismissal(&mut state);
        state.composer = rune::TextEdit::new("/");
        settle_dismissal(&mut state);
        assert!(open(&state).is_some(), "and it opens again");
    }

    #[test]
    fn the_level_menu_lists_pi_levels_and_marks_the_current_one() {
        let mut state = State::default();
        state.thinking_levels = ["off", "low", "high", "max"].iter().map(|s| s.to_string()).collect();
        state.identity.thinking = Some("high".into());
        state.level_menu_open = true;

        let menu = open(&state).expect("the level menu");
        assert_eq!(menu, Open::Levels);
        let rows = items(&state, &menu);
        let labels: Vec<&str> = rows.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["Off", "Low", "High", "Max"]);
        assert_eq!(rows[2].note, "current");
        assert_eq!(rows[0].note, "");
    }

    #[test]
    fn commands_are_sectioned_by_source() {
        let mut state = State::default();
        state.composer = rune::TextEdit::new("/");
        state.commands = vec![
            pi_protocol::response::CommandInfo {
                name: "review".into(),
                description: Some("Review".into()),
                source: Some("extension".into()),
                source_info: None,
            },
            pi_protocol::response::CommandInfo {
                name: "fix-tests".into(),
                description: Some("Fix".into()),
                source: Some("prompt".into()),
                source_info: None,
            },
            pi_protocol::response::CommandInfo {
                name: "skill:tdd".into(),
                description: None,
                source: Some("skill".into()),
                source_info: None,
            },
        ];
        let menu = open(&state).unwrap();
        let groups: Vec<String> = items(&state, &menu).into_iter().map(|i| i.group).collect();
        assert_eq!(groups, vec!["builtin", "builtin", "builtin", "builtin", "extension", "prompt", "skill"]);
    }

    #[test]
    fn a_description_with_line_breaks_is_flattened() {
        let mut state = State::default();
        state.composer = rune::TextEdit::new("/");
        state.commands = vec![pi_protocol::response::CommandInfo {
            name: "skill:pi-subagents".into(),
            // Exactly what pi ships for this command.
            description: Some(
                "Delegate work to Pi subagents after the operator asks for it: one child,\nparallel or scripted workflows, async runs, resume/steer/stop, review fanout,\nand multi-lane or worktree orchestration.\n".into(),
            ),
            source: Some("skill".into()),
            source_info: None,
        }];
        let menu = open(&state).unwrap();
        let rows = items(&state, &menu);
        let note = &rows.iter().find(|row| row.group == "skill").expect("skill row").note;
        assert!(!note.contains('\n'), "a row's note must be one line: {note:?}");
        assert!(note.starts_with("Delegate work to Pi subagents"), "{note:?}");
        assert!(note.contains(" one child, parallel or scripted workflows"), "{note:?}");
        assert!(!note.ends_with(' '), "trailing space trimmed: {note:?}");
    }

    #[test]
    fn the_add_menu_opens_from_the_button_and_lists_both_actions() {
        let mut state = State::default();
        state.add_menu_open = true;
        let menu = open(&state).expect("the add menu");
        assert_eq!(menu, Open::Add);
        let rows = items(&state, &menu);
        // The palette is in here too: ⇧⌘P may belong to something else on the user's system, so
        // the box needs one path that is a pointer.
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].label, "Attach files…");
        assert_eq!(rows[1].label, "Attach folder…");
        assert_eq!(rows[2].label, "Slash commands…");
        assert_eq!(rows[3].label, "Add project…");
        assert_eq!(rows[3].value, "project");
        assert_eq!(rows[4].label, "Import session…");
        assert_eq!(rows[5].label, "Command palette…");
        // Escape closes it without touching the draft.
        state.composer = rune::TextEdit::new("keep me");
        state.add_menu_open = false;
        assert_eq!(open(&state), None);
        assert_eq!(state.composer.text, "keep me");
    }

    #[test]
    fn accepting_a_mention_inserts_an_atomic_pill() {
        let mut state = state_with_text("look at @sr");
        // One candidate: this test is about the pill, not about ranking (files.rs owns that).
        state.files = vec!["src/main.rs".into()];
        accept_text(&mut state, 0);
        assert_eq!(state.composer.text, "look at src/main.rs ");
        let pills: Vec<(std::ops::Range<usize>, &str)> = state.composer.pills().collect();
        assert_eq!(pills.len(), 1, "the path is one atom");
        assert_eq!(pills[0].1, "path:src/main.rs");
        assert_eq!(open(&state), None, "the menu closes once a path is inserted");
        // The pill *is* the attachment: no second card in the chip row.
        assert!(state.path_attachments.is_empty());
    }

    #[test]
    fn accepting_a_directory_mention_inserts_a_folder_pill() {
        let mut state = state_with_text("inspect @exec");
        state.files = vec!["executor_lib/".into(), "executor_lib/mod.rs".into()];
        let rows = items(&state, &open(&state).expect("mention menu"));
        assert!(rows.iter().any(|r| r.label == "executor_lib/"), "{rows:?}");
        accept_text(&mut state, 0);
        assert_eq!(state.composer.text, "inspect executor_lib/ ");
        let pills: Vec<(std::ops::Range<usize>, &str)> = state.composer.pills().collect();
        assert_eq!(pills.len(), 1);
        assert_eq!(pills[0].1, "path:executor_lib/");
        assert_eq!(state.pill_values.get("path:executor_lib/").map(String::as_str), Some("executor_lib/"));
    }

    #[test]
    fn accepting_a_command_makes_it_a_pill_of_the_whole_line() {
        let mut state = state_with_text("/sub");
        state.commands = vec![pi_protocol::response::CommandInfo {
            name: "subagents".into(),
            description: Some("Administer subagents".into()),
            source: Some("extension".into()),
            source_info: None,
        }];
        accept_text(&mut state, 0);
        assert_eq!(state.composer.text, "/subagents ");
        let pills: Vec<&str> = state.composer.pills().map(|(_, id)| id).collect();
        assert_eq!(pills, vec!["command:subagents"]);
        assert_eq!(open(&state), None, "a trailing space closes the command menu");
    }

    #[test]
    fn compact_is_offered_as_a_builtin_even_when_pi_omits_it() {
        let mut state = State::default();
        state.composer = rune::TextEdit::new("/comp");
        let rows = items(&state, &open(&state).expect("slash menu"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].value, "/compact");
        assert_eq!(rows[0].group, "builtin");
    }

    #[test]
    fn reload_is_offered_as_a_builtin_even_when_pi_omits_it() {
        let mut state = State::default();
        state.composer = rune::TextEdit::new("/rel");
        let rows = items(&state, &open(&state).expect("slash menu"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].value, "/reload");
        assert_eq!(rows[0].group, "builtin");
        assert!(rows[0].note.contains("Reload"), "{:?}", rows[0]);
    }
}
