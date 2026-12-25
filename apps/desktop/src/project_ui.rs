//! The project switcher: a chip over the session list, a menu under it, and the folder dialog that
//! adds one.
//!
//! Switching a project restarts the pi child (see [`crate::pi::switch_project`] for why), so the UI
//! has two jobs: make where-you-are obvious, and never start that restart by accident. The chip
//! names the project; the menu lists the rest and is where a switch is asked for.

use std::path::Path;

use opencode_ui::dialog::DialogSize;
use opencode_ui::palette::Pal;
use opencode_ui::popup::{self, Item, Menu};
use opencode_ui::widgets::{dialog_card, sized_modal, DialogKind, Fit, BODY};
use rune::{Cx, El, Key, KeyEvent, PopupAnchor, Tx, col, el, row, text};

use crate::state::State;

/// One row of the project menu, before it is dressed as an `Item`. A plain list so the rows can
/// be asserted without building a menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub label: String,
    pub note: String,
    pub checked: bool,
    pub danger: bool,
    /// A separator before this row.
    pub after_gap: bool,
}

/// The chip's menu rows: close/home, every project, then the list's own actions.
pub fn rows(state: &State) -> Vec<Row> {
    let mut out = Vec::new();
    // Closing the project: the same act as Home, named for what it does to the one that is open.
    let closing = state.projects.active.is_some();
    out.push(Row {
        id: "close".to_owned(),
        label: if closing { "Close project" } else { "Home" }.to_owned(),
        note: if closing { "stop pi and go home" } else { "no project open" }.to_owned(),
        checked: false,
        danger: false,
        after_gap: false,
    });
    // The project entries carry their path as the id: picking one switches to it.
    for project in &state.projects.list {
        let sessions = crate::sessions::scan(&project.path).len();
        out.push(Row {
            id: project.path.to_string_lossy().into_owned(),
            label: project.name.clone(),
            note: if crate::i18n::active() == crate::i18n::Language::SimplifiedChinese {
                format!("{} · {} 个会话", project.path.display(), sessions)
            } else {
                format!("{} · {} session{}", project.path.display(), sessions, if sessions == 1 { "" } else { "s" })
            },
            checked: state.projects.active.as_deref() == Some(project.path.as_path()),
            danger: false,
            after_gap: true,
        });
    }
    out.push(Row {
        id: "add".into(),
        label: "Add project…".into(),
        note: "Ctrl+O".into(),
        checked: false,
        danger: false,
        after_gap: true,
    });
    out.push(Row {
        id: "reveal".into(),
        label: "Reveal in file manager".into(),
        note: String::new(),
        checked: false,
        danger: false,
        after_gap: false,
    });
    if state.projects.active.is_some() {
        out.push(Row {
            id: "remove".into(),
            label: "Remove from list…".into(),
            note: String::new(),
            checked: false,
            danger: true,
            after_gap: false,
        });
    }
    out
}

/// The chip's menu: the rows above, dressed as popup items.
pub fn menu(state: &State) -> Menu {
    let mut menu = Menu::new(crate::i18n::t("Projects"));
    for row in rows(state) {
        if row.after_gap {
            menu = menu.separator();
        }
        let mut item = Item::new(row.id.clone(), crate::i18n::t(&row.label));
        if let Some(status) = crate::runtime::project_status(state, std::path::Path::new(&row.id)) {
            let tag = match status {
                crate::runtime::SessionStatus::Working => crate::i18n::t("running in background"),
                crate::runtime::SessionStatus::WaitingInput => crate::i18n::t("waiting for input"),
                _ => crate::i18n::t("kept alive"),
            };
            let note = row.note.clone();
            item = item.note(format!("● {tag} · {note}"));
        }
        if !row.note.is_empty() {
            item = item.note(crate::i18n::t(&row.note));
        }
        if row.checked {
            item = item.checked(true);
        }
        if row.danger {
            item = item.danger(true);
        }
        menu = menu.item(item);
    }
    menu
}

/// Opens the chip's menu, anchored to the chip itself.
pub fn open_menu(state: &mut State, tx: &mut Tx) {
    let menu = menu(state);
    popup::open_drawn(state, menu, PopupAnchor::Key("projects-chip".into()), tx, |s, picked, tx| {
        let Some(picked) = picked else {
            return;
        };
        match picked {
            // Closing stops pi, so it is asked, not assumed (the same card grammar as Remove).
            "close" => ask_close(s),
            "add" => add_project(tx),
            "reveal" => {
                if let Some(active) = s.projects.active.clone() {
                    let _ = tx.reveal_path(&active);
                }
            }
            "remove" => {
                // A confirmation, because a project's sessions disappear from the list with it —
                // the directory stays, but the way back is re-adding a path.
                if let Some(project) = s.projects.active_project() {
                    s.confirm = Some(crate::state::Confirm {
                        title: "Remove from list?".to_owned(),
                        subject: project.name.clone(),
                        detail: project.path.display().to_string(),
                        note: "The directory and its sessions stay on disk.".to_owned(),
                        ok: "Remove".to_owned(),
                        danger: true,
                        action: crate::state::ConfirmAction::ForgetProject(project.path.clone()),
                    });
                    s.touch_chrome();
                }
            }
            path => crate::pi::switch_project(s, Path::new(path)),
        }
    });
}

/// Asks before closing the open project (the same card the menu asks with).
pub fn ask_close(state: &mut State) {
    let Some(project) = state.projects.active_project().cloned() else {
        // Nothing open: Home has nothing to close.
        crate::pi::go_home(state);
        return;
    };
    state.confirm = Some(crate::state::Confirm {
        title: "Close project?".to_owned(),
        subject: project.name.clone(),
        detail: project.path.display().to_string(),
        note: "pi stops and the window returns to the home page. The project and its sessions stay in the list.".to_owned(),
        ok: "Close project".to_owned(),
        danger: false,
        action: crate::state::ConfirmAction::CloseProject,
    });
    state.touch_chrome();
}

/// The folder dialog that adds a project.
pub fn add_project(tx: &mut Tx) {
    let options = rune::FileDialogOptions {
        title: "Add project".to_owned(),
        ..Default::default()
    };
    tx.open_folder(options, |s: &mut State, answer, _tx| {
        let Ok(Some(path)) = answer else {
            return;
        };
        crate::pi::add_project(s, &path);
    });
}

/// The chip: the project's name and a chevron, as the session list's heading.
pub fn chip(state: &State, p: &Pal) -> El {
    let name = state
        .projects
        .active_name()
        .map(str::to_owned)
        .or_else(|| {
            state
                .cwd
                .as_deref()
                .map(|cwd| crate::projects::display_name(Path::new(cwd), &[]))
        })
        .unwrap_or_else(|| "No project".to_owned());
    row()
        .key("projects-chip")
        .role("button")
        .label(format!("Project: {name}"))
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .radius(6.0)
        .center_y()
        .hover(p.hover)
        .hit()
        .on_press(|s: &mut State, tx: &mut Tx| open_menu(s, tx))
        .child(
            text(name)
                .font(opencode_ui::style::UI_MED)
                .color(p.text)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(text("▾").font(opencode_ui::style::UI_SMALL).color(p.muted))
}

/// The confirmation card: one per client-side decision, with the button saying exactly what it
/// does ("Remove" keeps the file, "Delete" does not).
pub fn confirm_layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let confirm = state.confirm.as_ref()?;
    let colors = *crate::view::palette();
    let p: &Pal = &colors;
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let win = [win[0].max(0.0), win[1].max(0.0)];

    let card = dialog_card(p, DialogKind::Form)
        .border(1.5, p.text.alpha(0.28))
        .key("confirm")
        .role("dialog")
        .label(crate::i18n::t(&confirm.title))
        .clip_soft(0.0)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| {
            s.confirm = None;
            s.touch_chrome();
        })
        .child({
            let remembers = matches!(
                confirm.action,
                crate::state::ConfirmAction::ProjectReplaceAll
                    | crate::state::ConfirmAction::ProjectReplaceFile(_)
                    | crate::state::ConfirmAction::FileReplaceAll(_)
            );
            let checked = state.confirm_remember;
            let mut head = col()
                .key("confirm-head")
                .w_full()
                .padding(16.0)
                .gap(4.0)
                .child(text(crate::i18n::t(&confirm.title)).font(opencode_ui::dialog::TITLE).color(p.text))
                .child(
                    text(confirm.subject.clone())
                        .font(BODY)
                        .color(p.text)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .children((!confirm.detail.is_empty()).then(|| {
                    text(confirm.detail.clone())
                        .font(opencode_ui::style::UI_SMALL)
                        .color(p.muted)
                        .truncate()
                        .shrink()
                        .min_w(0.0)
                }))
                .child(
                    text(crate::i18n::t(&confirm.note))
                        .font(opencode_ui::style::UI_SMALL)
                        .color(p.muted)
                        .wrap(),
                );
            if remembers {
                head = head.child(
                    row()
                        .key("confirm-remember")
                        .role("checkbox")
                        .label(crate::i18n::t("Don't ask again this session"))
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .mt(6.0)
                        .hit()
                        .on_press(|s: &mut State| {
                            s.confirm_remember = !s.confirm_remember;
                            s.touch_chrome();
                        })
                        .child(
                            row()
                                .size(16.0, 16.0)
                                .radius(4.0)
                                .center()
                                .border(1.0, if checked { p.accent.alpha(0.55) } else { p.border })
                                .fill(if checked { p.accent.alpha(0.18) } else { rune::Color::TRANSPARENT })
                                .children(checked.then(|| text("✓").font(opencode_ui::style::UI_SMALL).color(p.accent))),
                        )
                        .child(
                            text(crate::i18n::t("Don't ask again this session"))
                                .font(opencode_ui::style::UI_SMALL)
                                .color(p.muted),
                        ),
                );
            }
            head
        })
        .child(
            row()
                .key("confirm-foot")
                .w_full()
                .padding(16.0)
                .gap(8.0)
                .child(el().grow(1.0))
                .child(button(p, "confirm-cancel", &crate::i18n::t("Cancel"), false, false))
                .child(button(p, "confirm-ok", &crate::i18n::t(&confirm.ok), true, confirm.danger)),
        );

    let children = sized_modal("confirm-modal", p, DialogSize::Normal, Fit::Content, win, card);
    Some(
        col()
            .key("confirm-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(children),
    )
}

/// The card's keys: Escape keeps everything, Enter does what the card says.
pub fn confirm_keys(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> Option<bool> {
    let card = state.confirm.as_ref()?;
    let remembers = matches!(
        card.action,
        crate::state::ConfirmAction::ProjectReplaceAll
            | crate::state::ConfirmAction::ProjectReplaceFile(_)
            | crate::state::ConfirmAction::FileReplaceAll(_)
    );
    match &ev.key {
        Key::Escape => {
            state.confirm = None;
            state.confirm_remember = false;
            state.touch_chrome();
            Some(true)
        }
        Key::Enter => {
            confirm_with_tx(state, _tx);
            Some(true)
        }
        Key::Text(text) if remembers && text == " " => {
            state.confirm_remember = !state.confirm_remember;
            state.touch_chrome();
            Some(true)
        }
        _ => None,
    }
}

/// Runs the card's action.
pub fn confirm(state: &mut State) {
    let mut tx = Tx::default();
    confirm_with_tx(state, &mut tx);
}

/// Runs the card's action with the handler's transaction (task deletions snap the list layout
/// instead of animating rows with a layout spring).
pub fn confirm_with_tx(state: &mut State, tx: &mut Tx) {
    let Some(confirm) = state.confirm.take() else {
        return;
    };
    if matches!(
        confirm.action,
        crate::state::ConfirmAction::DeleteTask { .. } | crate::state::ConfirmAction::DeleteTasks(_)
    ) {
        tx.instant();
    }
    let remember = state.confirm_remember;
    state.confirm_remember = false;
    if remember
        && matches!(
            confirm.action,
            crate::state::ConfirmAction::ProjectReplaceAll
                | crate::state::ConfirmAction::ProjectReplaceFile(_)
                | crate::state::ConfirmAction::FileReplaceAll(_)
        )
    {
        state.skip_replace_all_confirm = true;
    }
    match confirm.action {
        crate::state::ConfirmAction::ForgetProject(path) => crate::pi::forget_project(state, &path),
        crate::state::ConfirmAction::HideSession(path) => crate::pi::hide_session(state, &path),
        crate::state::ConfirmAction::HideSessions(paths) => crate::pi::hide_sessions(state, &paths),
        crate::state::ConfirmAction::DeleteSession(path) => crate::pi::delete_session(state, &path),
        crate::state::ConfirmAction::DeleteSessions(paths) => crate::pi::delete_sessions(state, &paths),
        crate::state::ConfirmAction::TrashFile(path) => crate::file_ops::trash(state, &path),
        crate::state::ConfirmAction::DeleteTask { label, source } => crate::tasks_ui::delete(state, &label, source),
        crate::state::ConfirmAction::DeleteTasks(labels) => crate::tasks_ui::delete_many(state, &labels),
        crate::state::ConfirmAction::DeleteEnvVar { in_task, index } => {
            if in_task {
                if let Some(e) = state.tasks.editor.as_mut() && index < e.env_rows.len() {
                    e.env_rows.remove(index);
                }
            } else if index < state.tasks.env_rows.len() {
                state.tasks.env_rows.remove(index);
            }
            state.touch_chrome();
        }
        crate::state::ConfirmAction::StopTask(run_id) => crate::tasks_ui::stop(state, run_id),
        crate::state::ConfirmAction::StopAllTasks => crate::tasks_ui::stop_all(state),
        crate::state::ConfirmAction::RestartAllTasks => crate::tasks_ui::restart_all(state),
        crate::state::ConfirmAction::GitDeleteBranch(name) => crate::git_ops::run_async(state, "git branch -d", vec!["branch".into(), "-d".into(), name]),
        crate::state::ConfirmAction::GitForceDeleteBranch(name) => crate::git_ops::run_async(state, "git branch -D", vec!["branch".into(), "-D".into(), name]),
        crate::state::ConfirmAction::GitDeleteTag(name) => crate::git_ops::run_async(state, "git tag -d", vec!["tag".into(), "-d".into(), name]),
        crate::state::ConfirmAction::GitDiscardAll => {
            crate::git_ops::run_async(state, "git checkout -- .", vec!["checkout".into(), "--".into(), ".".into()]);
            crate::git_ops::run_async(state, "git clean -fd", vec!["clean".into(), "-fd".into()]);
        }
        crate::state::ConfirmAction::GitDiscardFile(file) => {
            let is_untracked = state.git_panel.changes.iter().any(|c| c.path == file && c.status == '?');
            if is_untracked {
                if let Some(root) = state.cwd.as_deref().map(std::path::PathBuf::from) {
                    let _ = std::fs::remove_file(root.join(&file));
                    crate::git_panel::refresh(state);
                    crate::git_panel::rebuild_tree(state);
                }
            } else {
                crate::git_ops::run_async(state, "git checkout -- file", vec!["checkout".into(), "--".into(), file]);
            }
        }
        crate::state::ConfirmAction::McpRemove { project, name } => {
            crate::ext_ui::confirm_remove_mcp(state, project, &name);
        }
        crate::state::ConfirmAction::ResourceRemove { kind, target } => {
            crate::ext_ui::confirm_remove_resource(state, &kind, &target);
        }
        crate::state::ConfirmAction::DisableAllExtensions => crate::ext_ui::disable_all(state),
        crate::state::ConfirmAction::PluginInstall { source } => {
            match crate::plugins::install_from_folder(state, &source, true) {
                Ok(id) => state.note_said(crate::i18n::t("Plugin installed"), id),
                Err(err) => state.note_fault(format!("plugin: {err}"), None),
            }
        }
        crate::state::ConfirmAction::PluginUninstall { id, dir } => {
            match crate::plugins::uninstall_plugin(state, &id, &dir) {
                Ok(()) => state.note_said(crate::i18n::t("Plugin uninstalled"), id),
                Err(err) => state.note_fault(format!("plugin: {err}"), None),
            }
        }
        crate::state::ConfirmAction::ScriptPluginUninstall { id, dir } => {
            match crate::script_plugins::uninstall_instance(state, &id, &dir) {
                Ok(()) => state.note_said(crate::i18n::t("Plugin uninstalled"), id),
                Err(err) => state.note_fault(format!("script plugin: {err}"), None),
            }
        }
        crate::state::ConfirmAction::ProjectReplaceFile(rel) => crate::project_search::replace_file(state, &rel),
        crate::state::ConfirmAction::ProjectReplaceAll => crate::project_search::replace_all(state),
        crate::state::ConfirmAction::FileReplaceAll(rel) => crate::file_find::replace_all_for(state, &rel),
        crate::state::ConfirmAction::CloseProject => crate::pi::go_home(state),
    }
}

fn button(p: &Pal, key: &str, label: &str, primary: bool, danger: bool) -> El {
    let k = opencode_ui::palette::kit(p);
    let variant = if danger {
        rune_kit::ButtonVariant::Danger
    } else if primary {
        rune_kit::ButtonVariant::Contrast
    } else {
        rune_kit::ButtonVariant::Ghost
    };
    let builder = opencode_ui::widgets::button(label, variant);
    let builder = if primary {
        builder.on_press(|s: &mut State, tx: &mut Tx| confirm_with_tx(s, tx))
    } else {
        builder.on_press(|s: &mut State, _tx: &mut Tx| {
            s.confirm = None;
            s.touch_chrome();
        })
    };
    builder.build(&k).key(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_project() -> State {
        let mut state = State::default();
        state.projects.touch(Path::new("/home/u/src/acme-api"), "acme-api".into());
        state.projects.active = Some(std::path::PathBuf::from("/home/u/src/acme-api"));
        state
    }

    #[test]
    fn an_open_project_offers_close_project_and_nothing_offers_it_without_one() {
        // Closing is named for what it does to the project that is open — and with none open
        // there is nothing to close, so the same row reads as Home.
        let open = rows(&with_project());
        assert_eq!(open[0].id, "close");
        assert_eq!(open[0].label, "Close project");
        assert!(open.iter().any(|row| row.id == "remove" && row.danger), "remove stays danger");

        let home = rows(&State::default());
        assert_eq!(home[0].label, "Home");
        assert!(!home.iter().any(|row| row.id == "remove"), "nothing to remove with no project");
    }
}
