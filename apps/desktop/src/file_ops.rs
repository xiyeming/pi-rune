//! Workspace file operations from the Files tree: new file/folder, rename, move to system trash,
//! copy path / relative path, reveal, add to `.gitignore`, and expand/collapse all.

use std::path::{Path, PathBuf};

use opencode_ui::dialog::DialogSize;
use opencode_ui::palette::Pal;
use opencode_ui::popup::{self, Item, Menu, PopupAnchor};
use opencode_ui::style::UI;
use opencode_ui::widgets::{BODY, Fit, button, sized_modal};
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, row, text};

use crate::state::State;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptKind {
    NewFile,
    NewFolder,
    Rename,
}

pub struct NamePrompt {
    pub kind: PromptKind,
    pub dir: PathBuf,
    pub target: Option<PathBuf>,
    pub name: TextEdit,
    pub error: Option<String>,
}

pub fn open_menu(state: &mut State, path: PathBuf, is_dir: bool, at: [f32; 2], tx: &mut Tx) {
    open_menu_anchored(state, path, is_dir, PopupAnchor::Point(at[0], at[1]), tx);
}

pub fn open_menu_anchored(state: &mut State, path: PathBuf, is_dir: bool, anchor: PopupAnchor, tx: &mut Tx) {
    let mut menu = Menu::new(file_name(&path));
    menu = menu
        .item(Item::new("new-file", crate::i18n::t("New file…")))
        .item(Item::new("new-folder", crate::i18n::t("New folder…")))
        .separator()
        .item(Item::new("reveal", crate::i18n::t("Reveal in file manager")));
    if !is_dir {
        menu = menu.item(Item::new("open-default", crate::i18n::t("Open in default app")));
    }
    menu = menu
        .separator()
        .item(Item::new("copy-path", crate::i18n::t("Copy path")))
        .item(Item::new("copy-rel", crate::i18n::t("Copy relative path")))
        .item(Item::new("gitignore", crate::i18n::t("Add to .gitignore")))
        .separator()
        .item(Item::new("rename", crate::i18n::t("Rename…")))
        .item(Item::new("trash", crate::i18n::t("Move to trash…")))
        .separator()
        .item(Item::new("expand-all", crate::i18n::t("Expand all folders")))
        .item(Item::new("collapse-all", crate::i18n::t("Collapse all folders")));

    popup::open_drawn(state, menu, anchor, tx, move |s, picked, tx| {
        let Some(action) = picked else { return };
        let dir = if is_dir { path.clone() } else { path.parent().unwrap_or(&path).to_path_buf() };
        match action {
            "new-file" => start_prompt(s, PromptKind::NewFile, dir, None),
            "new-folder" => start_prompt(s, PromptKind::NewFolder, dir, None),
            "rename" => {
                let name = file_name(&path);
                start_prompt(s, PromptKind::Rename, dir, Some(path.clone()));
                if let Some(prompt) = s.file_prompt.as_mut() {
                    prompt.name = TextEdit::new(name);
                }
            }
            "trash" => {
                s.confirm = Some(crate::state::Confirm {
                    title: "Move to trash?".to_owned(),
                    subject: file_name(&path),
                    detail: path.display().to_string(),
                    note: "The item is moved to the system trash.".to_owned(),
                    ok: "Move to trash".to_owned(),
                    danger: true,
                    action: crate::state::ConfirmAction::TrashFile(path.clone()),
                });
            }
            "reveal" => {
                let _ = tx.reveal_path(&path);
            }
            "open-default" => {
                let _ = tx.open_path(&path);
            }
            "copy-path" => {
                tx.copy(path.display().to_string());
                s.note_said("Path copied", path.display().to_string());
            }
            "copy-rel" => {
                if let Some(rel) = relative(s, &path) {
                    tx.copy(rel.clone());
                    s.note_said("Path copied", rel);
                }
            }
            "gitignore" => add_to_gitignore(s, &path),
            "expand-all" => {
                expand_all(s);
            }
            "collapse-all" => {
                s.git_panel.expanded.clear();
                crate::git_panel::rebuild_tree(s);
            }
            _ => {}
        }
        s.touch_chrome();
    });
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

fn relative(state: &State, path: &Path) -> Option<String> {
    state.cwd.as_deref().map(Path::new).and_then(|root| path.strip_prefix(root).ok()).map(|p| p.to_string_lossy().into_owned())
}

fn start_prompt(state: &mut State, kind: PromptKind, dir: PathBuf, target: Option<PathBuf>) {
    state.file_prompt = Some(NamePrompt { kind, dir, target, name: TextEdit::default(), error: None });
    state.touch_chrome();
}

fn valid_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." {
        return Err("Enter a file name.".to_owned());
    }
    if name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err("A name cannot contain path separators.".to_owned());
    }
    Ok(())
}

pub fn submit(state: &mut State) {
    let Some(prompt) = state.file_prompt.take() else { return };
    let name = prompt.name.text.trim().to_owned();
    if let Err(err) = valid_name(&name) {
        state.file_prompt = Some(NamePrompt { error: Some(err), ..prompt });
        state.touch_chrome();
        return;
    }
    let dest = prompt.dir.join(&name);
    let result = match prompt.kind {
        PromptKind::NewFile => std::fs::OpenOptions::new().write(true).create_new(true).open(&dest).map(|_| ()),
        PromptKind::NewFolder => std::fs::create_dir(&dest),
        PromptKind::Rename => {
            if dest.exists() {
                Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "destination already exists"))
            } else if let Some(target) = &prompt.target {
                std::fs::rename(target, &dest)
            } else {
                Ok(())
            }
        }
    };
    match result {
        Ok(()) => {
            state.note_said("File updated", name.clone());
            crate::git_panel::refresh(state);
            crate::git_panel::rebuild_tree(state);
            if state.prefs.file_open_mode == crate::settings::FileOpenMode::Tab && prompt.kind == PromptKind::NewFile {
                let _ = crate::file_viewer::open(state, &relative(state, &dest).unwrap_or_else(|| name.clone()));
            }
        }
        Err(err) => {
            state.file_prompt = Some(NamePrompt { error: Some(err.to_string()), ..prompt });
        }
    }
    state.touch_chrome();
}

/// Moves a file or folder to the OS trash via `gio trash` (never a silent permanent delete).
pub fn trash(state: &mut State, path: &Path) {
    let out = std::process::Command::new("gio").arg("trash").arg(path).output();
    match out {
        Ok(out) if out.status.success() => {
            state.note_said("Moved to trash", file_name(path));
            crate::git_panel::refresh(state);
            crate::git_panel::rebuild_tree(state);
        }
        Ok(out) => state.note_fault(String::from_utf8_lossy(&out.stderr).trim().to_owned(), None),
        Err(err) => state.note_fault(format!("gio trash: {err}"), None),
    }
}

fn add_to_gitignore(state: &mut State, path: &Path) {
    let Some(rel) = relative(state, path) else { return };
    let entry = format!("/{rel}");
    let file = state.cwd.as_deref().map(Path::new).unwrap_or(Path::new(".")).join(".gitignore");
    let existing = std::fs::read_to_string(&file).unwrap_or_default();
    if existing.lines().any(|l| l.trim() == entry) {
        state.note_said("Already ignored", entry);
        return;
    }
    let mut next = existing;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(&entry);
    next.push('\n');
    match std::fs::write(&file, next) {
        Ok(()) => state.note_said("Added to .gitignore", entry),
        Err(err) => state.note_fault(err.to_string(), None),
    }
}

fn expand_all(state: &mut State) {
    let Some(cwd) = state.cwd.as_deref().map(PathBuf::from) else { return };
    let mut stack = vec![cwd.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for entry in read.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || matches!(name.as_str(), "node_modules" | "target" | "dist") {
                continue;
            }
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
                && let Ok(rel) = entry.path().strip_prefix(&cwd)
            {
                state.git_panel.expanded.insert(rel.to_string_lossy().into_owned());
                stack.push(entry.path());
            }
        }
    }
    crate::git_panel::rebuild_tree(state);
}

pub fn keys(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if state.file_prompt.is_none() {
        return false;
    }
    match ev.key {
        Key::Enter => {
            submit(state);
            true
        }
        Key::Escape => {
            state.file_prompt = None;
            state.touch_chrome();
            true
        }
        _ => false,
    }
}

pub fn prompt_layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let prompt = state.file_prompt.as_ref()?;
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let title = match prompt.kind {
        PromptKind::NewFile => crate::i18n::t("New file"),
        PromptKind::NewFolder => crate::i18n::t("New folder"),
        PromptKind::Rename => crate::i18n::t("Rename"),
    };
    let input = opencode_ui::style::field(&prompt.name, BODY)
        .key("file-name-input")
        .w_full()
        .color(p.text)
        .caret(p.text, p.selection)
        .placeholder(crate::i18n::t("Name"), p.faint)
        .on_edit_opt(|s: &mut State| s.file_prompt.as_mut().map(|pr| &mut pr.name))
        .on_submit(|s: &mut State, _tx: &mut Tx| submit(s));
    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::Form)
        .key("file-name-card")
        .w(340.0)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| {
            s.file_prompt = None;
            s.touch_chrome();
        })
        .child(
            col()
                .key("file-name-body")
                .w_full()
                .padding(16.0)
                .gap(8.0)
                .child(text(title).font(opencode_ui::dialog::TITLE).color(p.text))
                .child(input)
                .children(prompt.error.as_ref().map(|err| text(err.clone()).font(UI).color(p.danger)))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .justify_end()
                        .child(
                            button(crate::i18n::t("Cancel"), rune_kit::ButtonVariant::Ghost)
                                .on_press(|s: &mut State| { s.file_prompt = None; s.touch_chrome(); })
                                .build(&opencode_ui::palette::kit(p)),
                        )
                        .child(
                            button(crate::i18n::t("Confirm"), rune_kit::ButtonVariant::Contrast)
                                .on_press(|s: &mut State| submit(s))
                                .build(&opencode_ui::palette::kit(p)),
                        ),
                ),
        );
    let children = sized_modal("file-name-modal", p, DialogSize::Normal, Fit::Content, win, card);
    Some(
        col()
            .key("file-name-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(children),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_path_separators_in_names() {
        assert!(super::valid_name("a.rs").is_ok());
        assert!(super::valid_name("").is_err());
        assert!(super::valid_name("../x").is_err());
        assert!(super::valid_name("a/b").is_err());
    }
}
