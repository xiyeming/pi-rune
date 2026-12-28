//! The project switcher: a chip over the session list, a menu under it, and the folder dialog that
//! adds one.
//!
//! Switching a project restarts the pi child (see [`crate::pi::switch_project`] for why), so the UI
//! has two jobs: make where-you-are obvious, and never start that restart by accident. The chip
//! names the project; the menu lists the rest and is where a switch is asked for.

use std::cell::RefCell;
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

/// Rows for a specific project row's right-click menu, ordered so pure tests can assert order,
/// separators and destructive styling without opening a popup. Labels are i18n keys passed to
/// `t()` by the menu builder.
pub fn project_action_rows(state: &State, path: &Path) -> Vec<Row> {
    let mut out = Vec::new();
    let is_active = state.projects.active.as_deref() == Some(path);
    if !is_active {
        out.push(Row {
            id: "switch".into(),
            label: "Switch to this project".into(),
            note: String::new(),
            checked: false,
            danger: false,
            after_gap: false,
        });
    }
    out.push(Row {
        id: "new_session".into(),
        label: "New session".into(),
        note: String::new(),
        checked: false,
        danger: false,
        after_gap: false,
    });
    out.push(Row {
        id: "import_session".into(),
        label: "Import session…".into(),
        note: String::new(),
        checked: false,
        danger: false,
        after_gap: false,
    });
    out.push(Row {
        id: "reveal".into(),
        label: "Reveal in file manager".into(),
        note: String::new(),
        checked: false,
        danger: false,
        after_gap: true,
    });
    // Two levels of removal, distinguished in labels and confirmation text:
    // forget only drops the list entry; delete removes session records but never the source dir.
    let has_ssh = crate::ssh::lookup(path).is_some();
    out.push(Row {
        id: "ssh_config".into(),
        label: "SSH remote…".into(),
        note: String::new(),
        checked: has_ssh,
        danger: false,
        after_gap: false,
    });
    if has_ssh {
        out.push(Row {
            id: "ssh_terminal".into(),
            label: "Open SSH remote terminal".into(),
            note: String::new(),
            checked: false,
            danger: false,
            after_gap: false,
        });
        out.push(Row {
            id: "ssh_sessions".into(),
            label: "Remote sessions (SSH)…".into(),
            note: String::new(),
            checked: false,
            danger: false,
            after_gap: false,
        });
    }
    out.push(Row {
        id: "forget".into(),
        label: "Remove from list…".into(),
        note: String::new(),
        checked: false,
        danger: false,
        after_gap: true,
    });
    // Explicit label so users no longer confuse "clear session history" with removing the project.
    out.push(Row {
        id: "delete_sessions".into(),
        label: "Delete session history…".into(),
        note: String::new(),
        checked: false,
        danger: true,
        after_gap: false,
    });
    out.push(Row {
        id: "delete_project".into(),
        label: "Delete project…".into(),
        note: String::new(),
        checked: false,
        danger: true,
        after_gap: false,
    });
    out
}

pub fn menu_for_project(state: &State, path: &Path) -> Menu {
    let mut menu = Menu::new(crate::i18n::t("Project"));
    for row in project_action_rows(state, path) {
        if row.after_gap {
            menu = menu.separator();
        }
        let mut item = Item::new(row.id, crate::i18n::t(&row.label));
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
    let cur_spec = state
        .project_target_defaults
        .get(&path.to_string_lossy().into_owned())
        .cloned();
    menu = menu.separator().item(Item::new("default_target:local", "默认新建：本机").checked(cur_spec.as_deref() == Some("local")));
    for pr in &state.server_profiles {
        let spec = format!("server:{}", pr.id);
        let checked = cur_spec.as_deref() == Some(spec.as_str());
        menu = menu.item(Item::new(format!("default_target:{spec}"), format!("默认新建：远端 {}", pr.display_name())).checked(checked));
    }
    menu
}

/// Opens the context menu for the project folder `path` at window point `at`.
pub fn open_project_menu(state: &mut State, path: &Path, at: [f32; 2], tx: &mut Tx) {
    let target = path.to_path_buf();
    let menu = menu_for_project(state, path);
    popup::open_drawn(state, menu, PopupAnchor::Point(at[0], at[1]), tx, move |s, picked, tx| {
        let Some(picked) = picked else { return };
        let target = target.clone();
        match picked {
            p if p.starts_with("default_target:") => {
                let spec = p.trim_start_matches("default_target:");
                let dir = crate::projects::config_dir();
                if crate::servers::save_project_target_default(&dir, s, &target, spec).is_ok() {
                    s.project_target_defaults = crate::servers::load_string_map(&crate::servers::project_targets_path(&dir));
                    s.project_targets_loaded = true;
                }
                s.touch_chrome();
            }
            "switch" => crate::pi::switch_project(s, &target),
            "new_session" => crate::pi::new_session_in_project(s, &target),
            "import_session" => crate::host::import_sessions_into(target, tx),
            "ssh_config" => crate::ssh::open_editor(s, &target),
            "ssh_terminal" => crate::ssh::open_terminal_for(s, &target),
            "ssh_sessions" => crate::ssh::open_sessions_modal(s, &target),
            "reveal" => {
                let _ = tx.reveal_path(&target);
            }
            "forget" => {
                let name = s.projects.list.iter().find(|p| p.path == target).map(|p| p.name.clone())
                    .unwrap_or_else(|| target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                s.confirm = Some(crate::state::Confirm {
                    title: crate::i18n::t("Remove from list?").into_owned(),
                    subject: name,
                    detail: target.display().to_string(),
                    note: crate::i18n::t("Only removes this project from the sidebar list; the directory and session files stay on disk.").into_owned(),
                    ok: crate::i18n::t("Remove").into_owned(),
                    danger: false,
                    action: crate::state::ConfirmAction::ForgetProject(target),
                });
                s.touch_chrome();
            }
            "delete_project" => {
                let name = s.projects.list.iter().find(|p| p.path == target).map(|p| p.name.clone())
                    .unwrap_or_else(|| target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                s.confirm = Some(crate::state::Confirm {
                    title: crate::i18n::t("Delete project?").into_owned(),
                    subject: name,
                    detail: target.display().to_string(),
                    note: crate::i18n::t("Removes the project from the sidebar and deletes its session history files (.jsonl); the source code directory is NOT deleted.").into_owned(),
                    ok: crate::i18n::t("Delete").into_owned(),
                    danger: true,
                    action: crate::state::ConfirmAction::DeleteProject(target),
                });
                s.touch_chrome();
            }
            "delete_sessions" => {
                let name = s.projects.list.iter().find(|p| p.path == target).map(|p| p.name.clone())
                    .unwrap_or_else(|| target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                s.confirm = Some(crate::state::Confirm {
                    title: crate::i18n::t("Delete project sessions?").into_owned(),
                    subject: name,
                    detail: target.display().to_string(),
                    note: crate::i18n::t("Deletes this project's pi session history files (.jsonl); the project source directory stays untouched.").into_owned(),
                    ok: crate::i18n::t("Delete").into_owned(),
                    danger: true,
                    action: crate::state::ConfirmAction::DeleteProjectSessions(target),
                });
                s.touch_chrome();
            }
            _ => {}
        }
    });
}

/// Preview helper for `--scene project-menu`.
pub fn open_project_menu_for_scene(state: &mut State, tx: &mut Tx) {
    let mut prefs = state.prefs.clone();
    prefs.language = crate::settings::load(&crate::projects::config_dir()).language;
    crate::i18n::apply(&prefs);
    let path = state.projects.active.clone().or_else(|| state.projects.list.first().map(|p| p.path.clone()));
    if let Some(path) = path {
        open_project_menu(state, &path, [220.0, 220.0], tx);
    }
}

/// Asks before closing the open project (kept for CloseProject confirm / palette action).
pub fn ask_close(state: &mut State) {
    let Some(project) = state.projects.active_project().cloned() else {
        crate::pi::go_home(state);
        return;
    };
    state.confirm = Some(crate::state::Confirm {
        title: crate::i18n::t("Close project?").into_owned(),
        subject: project.name.clone(),
        detail: project.path.display().to_string(),
        note: crate::i18n::t("pi stops and returns to a fresh session view. The project and its sessions stay in the list.").into_owned(),
        ok: crate::i18n::t("Close project").into_owned(),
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

/// Non-interactive compact project name label (narrow header and file-tab strip).
pub fn label(state: &State, p: &Pal, key: &str) -> El {
    let name = state
        .projects
        .active_name()
        .map(str::to_owned)
        .or_else(|| state.cwd.as_deref().map(|cwd| crate::projects::display_name(Path::new(cwd), &[])))
        .unwrap_or_else(|| "No project".to_owned());
    row()
        .key(key.to_owned())
        .h(28.0)
        .center_y()
        .child(text(name).font(opencode_ui::style::UI_MED).color(p.text).truncate())
}

fn brand_logo(state: &State, p: &Pal) -> El {
    thread_local! {
        static ICON_SRC: RefCell<Option<rune::Image>> = const { RefCell::new(None) };
        static LOGO_PX: RefCell<Option<rune::Pixels>> = const { RefCell::new(None) };
    }
    let px = LOGO_PX.with(|slot| {
        if let Some(p) = slot.borrow().clone() {
            return Some(p);
        }
        let image = ICON_SRC.with(|src| {
            let mut b = src.borrow_mut();
            if b.is_none() {
                *b = Some(session_view::TimelineHost::media_store(state).image_cache().load(include_bytes!("../assets/icon.png").as_slice()));
            }
            b.clone()
        });
        if let Some(img) = image && let Some((w, h, rgba)) = img.pixels().to_rgba() {
            let p = rune::Pixels::from_rgba(w, h, rgba);
            *slot.borrow_mut() = Some(p.clone());
            return Some(p);
        }
        None
    });
    let frame = rune::el().key("sidebar-brand-logo").size(20.0, 20.0).radius(5.0);
    match px {
        Some(p) => frame.pixels_fit(&p, rune::SurfaceFit::Fill),
        None => frame.fill(paccent(state)).center().child(text("π").font(opencode_ui::style::UI_SMALL).color(p.text)),
    }
}

fn paccent(_state: &State) -> rune::Color {
    crate::view::palette().accent.alpha(0.18)
}

/// Top-left brand identity: app logo + product name, no dropdown menu.
pub fn brand(state: &State, p: &Pal) -> El {
    row()
        .key("sidebar-brand")
        .h(28.0)
        .gap(8.0)
        .center_y()
        .child(brand_logo(state, p))
        .child(text("pi-rune").font(opencode_ui::style::UI_MED).color(p.text))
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
        crate::state::ConfirmAction::DeleteProjectSessions(path) => crate::pi::delete_project_sessions(state, &path),
        crate::state::ConfirmAction::DeleteProject(path) => crate::pi::delete_project_completely(state, &path),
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
        crate::state::ConfirmAction::CloseTerminals(ids) => crate::term::close_terminals_confirmed(state, &ids, tx),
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
        crate::state::ConfirmAction::RemoteServerDelete(id) => {
            crate::server_ui::confirm_delete_server(state, &id);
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
    fn project_action_rows_split_switch_create_forget_and_delete_semantics() {
        let state = with_project();
        let active = std::path::Path::new("/home/u/src/acme-api");
        let rows = project_action_rows(&state, active);
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["new_session", "import_session", "reveal", "ssh_config", "forget", "delete_sessions", "delete_project"]);

        let other = project_action_rows(&state, std::path::Path::new("/other/proj"));
        assert_eq!(other[0].id, "switch");
        let delete = rows.iter().find(|r| r.id == "delete_sessions").unwrap();
        assert!(delete.danger, "delete project sessions is destructive red");
        let delete_proj = rows.iter().find(|r| r.id == "delete_project").unwrap();
        assert!(delete_proj.danger, "delete project removes project and sessions");
        assert_eq!(delete_proj.label, "Delete project…", "label 删除项目 maps to actual project removal");
        let forget = rows.iter().find(|r| r.id == "forget").unwrap();
        assert!(!forget.danger, "remove from list keeps files on disk, not red");
        let _ = menu_for_project(&state, active);
    }

    #[test]
    fn all_project_menu_labels_translate_to_chinese() {
        let state = with_project();
        for r in project_action_rows(&state, std::path::Path::new("/other/path")) {
            let zh = crate::i18n::t_in(crate::i18n::Language::SimplifiedChinese, &r.label);
            assert_ne!(zh, r.label, "label must have Chinese translation: {}", r.label);
        }
    }
}
