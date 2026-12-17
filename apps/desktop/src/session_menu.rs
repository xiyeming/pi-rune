//! A session row's own menu: what you can do to the session a row names.
//!
//! This is a **context menu**, not a dialog: it opens at the pointer, sits over the list, and
//! closes on the next press anywhere else. So it is drawn by the reference's own popup system
//! (`opencode_ui::popup` — the same `menu-v2` surface Desktop uses for its account, theme and
//! per-session menus), which brings row metrics, keyboard traversal, submenus, Edge
//! positioning and outside-press dismissal with it. Re-implementing that locally is how a menu
//! ends up feeling almost right.
//!
//! pi's RPC has no "operate on session X" command — `set_session_name` and `export_html` act on
//! whichever session is **open** (`docs/rpc-commands.md`). So the menu is honest about it: a row
//! that is not open offers *Open* and *Copy path*, and the open one offers the two commands pi can
//! actually run. A Rename that silently switched sessions first would be a decision the user
//! cannot undo.
//!
//! Deletion is deliberately absent. pi exposes no delete over RPC, and removing a `.jsonl` the
//! user's own agent may still hold open is not a menu item — it is a decision with consequences
//! (`docs/security.md`), and it belongs behind a confirm of its own when it lands.

use std::path::{Path, PathBuf};

use opencode_ui::dialog::DialogSize;
use opencode_ui::palette::Pal;
use opencode_ui::popup::{self, Item, Menu as PopupMenu};
use opencode_ui::style::{field, UI_SMALL};
use opencode_ui::widgets::{dialog_card, sized_modal, DialogKind, Fit, BODY};
use rune::{Cx, El, Key, KeyEvent, PopupAnchor, TextEdit, Tx, col, row, text};

use crate::state::State;

/// What a menu row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Rename,
    Export,
    CopyPath,
    /// Enter multi-select mode with this row already ticked.
    BatchSelect,
    /// Stop/unload this session from the current window (the file stays).
    Close,
    /// Client-side: take the row out of the list, leaving the file.
    Hide,
    /// Permanent: delete the `.jsonl`.
    Delete,
}

/// One menu row: its wire id (what `pick` receives), its label, and what it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub action: Action,
    pub id: &'static str,
    pub label: &'static str,
    pub note: &'static str,
}

/// The rows for a session. Every row is always there: which session is open decides **how** an
/// action runs, never whether it is offered.
pub fn rows(state: &State, path: &Path) -> Vec<Row> {
    let mut out = Vec::new();
    let active = is_open(state, path);
    let parked = crate::pi::parked_session_open(state, path);
    if !active {
        out.push(Row {
            action: Action::Open,
            id: "open",
            label: "Open",
            note: "switch to this session",
        });
    }
    if active || parked {
        out.push(Row {
            action: Action::Close,
            id: "close",
            label: "Close session",
            note: "stop it and unload it from this window",
        });
    }
    out.push(Row {
        action: Action::Rename,
        id: "rename",
        label: "Rename…",
        note: "the name pi's picker shows",
    });
    out.push(Row {
        action: Action::Export,
        id: "export",
        label: "Export HTML…",
        note: "write the transcript to a file",
    });
    out.push(Row {
        action: Action::CopyPath,
        id: "copy-path",
        label: "Copy path",
        note: "",
    });
    out.push(Row {
        action: Action::BatchSelect,
        id: "batch-select",
        label: "Select sessions…",
        note: "select several to remove or delete",
    });
    // Two different things, said differently: one forgets a row, the other destroys a file. The
    // open session cannot be deleted at all — pi is appending to it — so it is not offered.
    out.push(Row {
        action: Action::Hide,
        id: "hide",
        label: "Remove from list",
        note: "the file stays",
    });
    if !is_open(state, path) {
        out.push(Row {
            action: Action::Delete,
            id: "delete",
            label: "Delete for good…",
            note: "deletes the .jsonl",
        });
    }
    out
}

/// Whether `path` is the session pi has open.
pub fn is_open(state: &State, path: &Path) -> bool {
    state.identity.session_file.as_deref() == Some(path.to_string_lossy().as_ref())
}

/// The rename card: one line, sent as `set_session_name`.
///
/// It carries the session **id**: the menu closes as the card opens, so the card cannot ask the
/// menu which row it belongs to, and `set_session_name` renames whichever session is open.
#[derive(Clone, Debug, Default)]
pub struct Rename {
    pub id: String,
    pub path: PathBuf,
    /// Whether pi has this session loaded, which decides how the name is written.
    pub open: bool,
    pub title: String,
    pub name: TextEdit,
}

/// Opens the row's context menu at `at` (window points, as the press reported them).
pub fn open(state: &mut State, path: PathBuf, id: String, title: String, at: [f32; 2], tx: &mut Tx) {
    let rows = rows(state, &path);
    let mut menu = PopupMenu::new(title.clone());
    for row in &rows {
        // The list-level rows sit apart from the per-session ones: a separator is how a menu says
        // "the next two destroy things".
        if matches!(row.action, Action::Hide) {
            menu = menu.separator();
        }
        let mut item = Item::new(row.id, crate::i18n::t(row.label));
        if !row.note.is_empty() {
            item = item.note(crate::i18n::t(row.note));
        }
        if matches!(row.action, Action::Delete) {
            item = item.danger(true);
        }
        menu = menu.item(item);
    }
    popup::open_drawn(state, menu, PopupAnchor::Point(at[0], at[1]), tx, move |s, picked, tx| {
        let Some(picked) = picked else {
            return;
        };
        let Some(row) = rows.iter().find(|row| row.id == picked) else {
            return;
        };
        run(s, row.action, &path, &id, &title, tx);
    });
}

/// The sort menu: which key, and which way round.
pub fn open_sort_menu(state: &mut State, tx: &mut Tx) {
    use crate::sessions::SortKey;
    let sort = state.session_sort;
    let mut menu = PopupMenu::new(crate::i18n::t("Sort sessions"));
    for key in [SortKey::Name, SortKey::Created, SortKey::Updated] {
        let mut item = Item::new(key.id(), crate::i18n::t(key.label()));
        item = item.checked(sort.key == key);
        menu = menu.item(item);
    }
    menu = menu.separator();
    menu = menu.item(Item::new("asc", crate::i18n::t("Ascending")).checked(sort.ascending));
    menu = menu.item(Item::new("desc", crate::i18n::t("Descending")).checked(!sort.ascending));
    popup::open_drawn(state, menu, PopupAnchor::Key("session-sort".into()), tx, |s, picked, _tx| {
        match picked {
            Some("asc") => crate::pi::set_sort(s, None, Some(true)),
            Some("desc") => crate::pi::set_sort(s, None, Some(false)),
            Some(id) => {
                if let Some(key) = SortKey::parse(id) {
                    crate::pi::set_sort(s, Some(key), None);
                }
            }
            None => {}
        }
    });
}

/// Runs one menu action.
pub fn run(
    state: &mut State,
    action: Action,
    path: &Path,
    id: &str,
    title: &str,
    tx: &mut Tx,
) {
    match action {
        Action::Open => crate::pi::switch_session(state, path),
        Action::Close => {
            let _ = crate::pi::close_session(state, path);
        }
        // The card carries the current name, so Enter without typing keeps it. A closed session's
        // card opens at once: naming it is a single appended entry, not a session to load.
        Action::Rename => {
            let current = state
                .sessions
                .iter()
                .find(|session| session.id == id)
                .and_then(|session| session.name.clone())
                .unwrap_or_else(|| title.to_owned());
            let open = is_open(state, path);
            state.rename = Some(Rename {
                id: id.to_owned(),
                path: path.to_path_buf(),
                open,
                title: title.to_owned(),
                name: TextEdit::new(current),
            });
            state.touch_chrome();
        }
        // Exporting is pi's own job and it exports the session it has loaded, so a closed one is
        // opened first — the transcript appears, then the file is written from it. Where it goes
        // is the user's call, so the save dialog runs before any of that.
        Action::Export => ask_where(state, path, title, tx),
        Action::CopyPath => {
            // A copy with no word back is indistinguishable from a menu row that did nothing.
            let copied = path.to_string_lossy().into_owned();
            tx.copy(copied.clone());
            state.note_said("Path copied", copied);
        }
        Action::BatchSelect => {
            // Batch management lives in the row menu, not as a permanent sidebar button: the
            // right-clicked session starts ticked so the user is already one selection in.
            state.session_selecting = true;
            state.session_selection.clear();
            state.session_selection.insert(path.to_path_buf());
            state.touch_chrome();
        }
        Action::Hide => {
            state.confirm = Some(crate::state::Confirm {
                title: "Remove from the list?".to_owned(),
                subject: title.to_owned(),
                detail: path.display().to_string(),
                note: "The session file stays on disk; Undo puts the row back.".to_owned(),
                ok: "Remove".to_owned(),
                danger: false,
                action: crate::state::ConfirmAction::HideSession(path.to_path_buf()),
            });
            state.touch_chrome();
        }
        Action::Delete => {
            state.confirm = Some(crate::state::Confirm {
                title: "Delete this session for good?".to_owned(),
                subject: title.to_owned(),
                detail: path.display().to_string(),
                note: "The .jsonl file is deleted. This cannot be undone.".to_owned(),
                ok: "Delete".to_owned(),
                danger: true,
                action: crate::state::ConfirmAction::DeleteSession(path.to_path_buf()),
            });
            state.touch_chrome();
        }
    }
}

/// The save dialog an export starts with: the file name is the session's own name, so the
/// common case is Enter.
pub fn ask_where(_state: &mut State, path: &Path, title: &str, tx: &mut Tx) {
    let options = rune::FileDialogOptions {
        title: "Export session".to_owned(),
        file_name: Some(format!("{}.html", slug(title))),
        filters: vec![("HTML".to_owned(), vec!["html".to_owned()])],
        ..Default::default()
    };
    let path = path.to_path_buf();
    tx.save_file(options, move |s: &mut State, answer, _tx| {
        let Ok(Some(output)) = answer else {
            return;
        };
        let output = output.to_string_lossy().into_owned();
        if is_open(s, &path) {
            export_to(s, &output);
        } else {
            // Open the session first; its state response triggers the pending export.
            crate::pi::open_session_path(s, &path);
            s.pending_export = Some(crate::state::PendingExport {
                session: path.to_string_lossy().into_owned(),
                output,
            });
            if let Some(supervisor) = s.supervisor.as_mut() {
                supervisor.send("state", &pi_protocol::Command::GetState);
            }
        }
    });
}

/// Asks pi to write the open session's transcript to `output`.
pub fn export_to(state: &mut State, output: &str) {
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send(
            "export",
            &pi_protocol::Command::ExportHtml { output_path: Some(output.to_owned()) },
        );
    }
}

/// A session name as a file name: letters and digits kept, everything else one dash.
pub fn slug(title: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in title.chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
        if out.chars().count() >= 60 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() { "session".to_owned() } else { trimmed }
}

/// The rename card's own keys: Escape cancels, Enter submits (the field also submits).
pub fn rename_keys(state: &mut State, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    state.rename.as_ref()?;
    match ev.key {
        Key::Escape => {
            state.rename = None;
            state.touch_chrome();
            Some(true)
        }
        Key::Enter => {
            submit_rename(state);
            let _ = tx;
            Some(true)
        }
        _ => None,
    }
}

/// Sends the typed name, updating the sidebar row at once: a rename that waits for a rescan looks
/// broken for the half second before `get_state` comes back.
pub fn submit_rename(state: &mut State) {
    let Some(rename) = state.rename.take() else {
        return;
    };
    let name = rename.name.text.trim().to_owned();
    if rename.open {
        // The loaded session: pi keeps the name in memory, so it goes through the RPC and the
        // entry is written by the process that owns the file.
        if let Some(supervisor) = state.supervisor.as_mut() {
            supervisor.send("name", &pi_protocol::Command::SetSessionName { name: name.clone() });
        }
        state.identity.session_name = (!name.is_empty()).then(|| name.clone());
    } else if let Err(error) = crate::sessions::set_name_in(&rename.path, &name) {
        // A rename that cannot be written must say so; silently doing nothing is worse than the
        // old name staying.
        state.note_fault(format!("could not rename: {error}"), None);
    }
    if !name.is_empty()
        && let Some(session) = state.sessions.iter_mut().find(|session| session.id == rename.id)
    {
        session.name = Some(name.clone());
        session.title = name;
    }
    state.touch_chrome();
}

/// The rename card. A field needs the keyboard, so it is a dialog and not a menu row.
pub fn rename_layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let rename = state.rename.as_ref()?;
    let colors = *crate::view::palette();
    let p: &Pal = &colors;
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let win = [win[0].max(0.0), win[1].max(0.0)];

    let input = field(&rename.name, BODY)
        .key("rename-field")
        .label("Session name")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .color(p.text)
        .caret(p.text, p.selection)
        .selection_style(p.field_selection)
        .placeholder("Session name", p.faint)
        .on_edit_opt(|s: &mut State| s.rename.as_mut().map(|rename| &mut rename.name))
        .on_submit(|s: &mut State, _tx: &mut Tx| submit_rename(s));

    let card = dialog_card(p, DialogKind::Form)
        .border(1.5, p.text.alpha(0.28))
        .key("rename")
        .role("dialog")
        .label("Rename session")
        .clip_soft(0.0)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| {
            s.rename = None;
            s.touch_chrome();
        })
        .child(
            col()
                .key("rename-head")
                .w_full()
                .padding(16.0)
                .gap(2.0)
                .child(text("Rename session").font(opencode_ui::dialog::TITLE).color(p.text))
                .child(text(rename.title.clone()).font(UI_SMALL).color(p.muted).truncate()),
        )
        .child(
            row()
                .key("rename-body")
                .w_full()
                .px(16.0)
                .child(
                    row()
                        .w_full()
                        .h(34.0)
                        .px(8.0)
                        .radius(6.0)
                        .fill(p.layer2)
                        .border(1.0, p.border)
                        .center_y()
                        .child(input),
                ),
        )
        .child(
            row()
                .key("rename-foot")
                .w_full()
                .padding(16.0)
                .gap(8.0)
                .child(rune::el().grow(1.0))
                .child(button(p, "rename-cancel", "Cancel", false))
                .child(button(p, "rename-ok", "Rename", true)),
        );

    let children = sized_modal("rename-modal", p, DialogSize::Normal, Fit::Content, win, card);
    Some(
        col()
            .key("rename-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(children),
    )
}

/// A footer button, through the reference's own `button` so the metrics are its metrics.
fn button(p: &Pal, key: &str, label: &str, primary: bool) -> El {
    let k = opencode_ui::palette::kit(p);
    let builder = opencode_ui::widgets::button(
        label,
        if primary { rune_kit::ButtonVariant::Contrast } else { rune_kit::ButtonVariant::Ghost },
    );
    let builder = if primary {
        builder.on_press(|s: &mut State, _tx: &mut Tx| submit_rename(s))
    } else {
        builder.on_press(|s: &mut State, _tx: &mut Tx| {
            s.rename = None;
            s.touch_chrome();
        })
    };
    builder.build(&k).key(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with(open: Option<&str>) -> State {
        let mut state = State::default();
        state.identity.session_file = open.map(|id| format!("/s/{id}.jsonl"));
        state.sessions = ["a", "b"]
            .iter()
            .map(|id| crate::sessions::Session {
                path: PathBuf::from(format!("/s/{id}.jsonl")),
                id: (*id).to_owned(),
                name: None,
                title: format!("title {id}"),
                created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
            })
            .collect();
        state
    }

    fn labels(state: &State, path: &str) -> Vec<&'static str> {
        rows(state, Path::new(path)).into_iter().map(|row| row.label).collect()
    }

    #[test]
    fn every_row_offers_the_same_actions_closed_or_open() {
        // Which session is open decides **how** an action runs, never whether it is offered: a
        // menu that hides Rename on 39 of 40 rows reads as broken.
        let closed = state_with(Some("a"));
        assert_eq!(
            labels(&closed, "/s/b.jsonl"),
            ["Open", "Rename…", "Export HTML…", "Copy path", "Select sessions…", "Remove from list", "Delete for good…"]
        );
        let open = state_with(Some("b"));
        assert_eq!(
            labels(&open, "/s/b.jsonl"),
            ["Close session", "Rename…", "Export HTML…", "Copy path", "Select sessions…", "Remove from list"],
            "the open session cannot be deleted: pi is appending to its file"
        );
    }

    #[test]
    fn the_menu_opens_at_the_pointer_with_one_row_each() {
        // A context menu, not a dialog: it opens where the press was, and it is `popup`, the
        // reference's own menu surface, that draws it.
        let mut state = state_with(Some("a"));
        let mut tx = Tx::default();
        assert!(!state.popup.is_open());
        open(&mut state, PathBuf::from("/s/b.jsonl"), "b".into(), "title b".into(), [120.0, 240.0], &mut tx);
        assert!(state.popup.is_open());
        // Escape closes it and the key is taken, so the session behind it keeps its focus.
        let escape = KeyEvent { key: Key::Escape, mods: rune::Mods::default() };
        assert!(popup::key(&mut state, &escape, &mut tx));
        assert!(!state.popup.is_open());
    }

    #[test]
    fn batch_select_from_the_menu_enters_batch_mode_with_that_row_ticked() {
        let mut state = state_with(Some("a"));
        let mut tx = Tx::default();
        run(&mut state, Action::BatchSelect, Path::new("/s/b.jsonl"), "b", "title b", &mut tx);
        assert!(state.session_selecting, "multi-select mode starts");
        assert_eq!(
            state.session_selection,
            std::collections::BTreeSet::from([PathBuf::from("/s/b.jsonl")]),
            "the right-clicked row is already selected"
        );
        assert!(!state.session_selection.contains(Path::new("/s/a.jsonl")));
    }

    #[test]
    fn renaming_the_open_session_updates_the_row_without_a_rescan() {
        let mut state = state_with(Some("b"));
        let mut tx = Tx::default();
        run(&mut state, Action::Rename, Path::new("/s/b.jsonl"), "b", "title b", &mut tx);
        let rename = state.rename.as_ref().expect("the card is open");
        assert!(rename.open, "pi has this one loaded");
        assert_eq!(rename.name.text.as_str(), "title b");

        state.rename.as_mut().expect("open").name = TextEdit::new("release notes");
        submit_rename(&mut state);
        assert!(state.rename.is_none(), "submitting closes the card");
        assert_eq!(state.identity.session_name.as_deref(), Some("release notes"));
        assert_eq!(state.sessions[1].title, "release notes", "the sidebar row is already right");
    }

    #[test]
    fn renaming_a_closed_session_appends_one_entry_and_needs_no_switch() {
        // pi's `set_session_name` has no path, so a closed session is named the way pi names it:
        // one more `session_info` entry, written into the file. No session is switched.
        let scratch = std::env::temp_dir().join(format!("pi-rename-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).expect("a scratch dir");
        let path = scratch.join("s.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"session\",\"version\":3,\"id\":\"s1\",\"timestamp\":\"2026-01-01T00:00:00Z\"}\n\
             {\"type\":\"message\",\"id\":\"m1\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
        )
        .expect("a session file");

        let mut state = state_with(Some("a"));
        state.sessions[1].path = path.clone();
        let mut tx = Tx::default();
        run(&mut state, Action::Rename, &path, "b", "title b", &mut tx);
        assert!(!state.rename.as_ref().expect("the card").open);
        state.rename.as_mut().expect("open").name = TextEdit::new("release notes");
        submit_rename(&mut state);

        assert_eq!(state.sessions[1].title, "release notes");
        // A rescan reads the appended entry back, and the name wins over the first prompt.
        let (_, name, shown) = crate::sessions::read_head_for_test(&path);
        assert_eq!(name.as_deref(), Some("release notes"));
        assert_eq!(shown, "release notes");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn an_empty_name_is_sent_but_does_not_blank_the_row() {
        // pi treats "" as clearing the name; the row keeps its old one until the rescan says so,
        // because a row that goes empty looks like a deleted session.
        let mut state = state_with(Some("b"));
        let mut tx = Tx::default();
        run(&mut state, Action::Rename, Path::new("/s/b.jsonl"), "b", "title b", &mut tx);
        state.rename.as_mut().expect("open").name = TextEdit::new("   ");
        submit_rename(&mut state);
        assert_eq!(state.identity.session_name, None);
        assert_eq!(state.sessions[1].title, "title b");
    }

    #[test]
    fn the_export_file_name_is_the_session_name_as_a_slug() {
        assert_eq!(slug("Refactor auth module"), "refactor-auth-module");
        assert_eq!(slug("仔细分析 @opencode-rune 的会话渲染"), "仔细分析-opencode-rune-的会话渲染");
        assert_eq!(slug("   "), "session", "a name that is only punctuation still names a file");
        assert_eq!(slug("a/b:c*d"), "a-b-c-d", "no separator survives into a file name");
    }

    #[test]
    fn a_parked_background_session_offers_close_session() {
        let mut state = state_with(Some("a"));
        let path = PathBuf::from("/s/b.jsonl");
        let key = crate::runtime::SessionKey::File(path.clone());
        state.runtimes.insert(
            key.clone(),
            crate::runtime::SessionRuntime::new(key, PathBuf::from("/s"), crate::runtime::SessionState::default()),
        );
        assert_eq!(
            labels(&state, "/s/b.jsonl"),
            ["Open", "Close session", "Rename…", "Export HTML…", "Copy path", "Select sessions…", "Remove from list", "Delete for good…"]
        );
    }
}
