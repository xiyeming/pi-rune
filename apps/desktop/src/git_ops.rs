//! Git operation menus and prompts for the Files & Git panel: commit, pull/push/fetch, branch
//! switch/create/merge/rebase/delete, tag create/edit/delete, rollback, and per-file stage /
//! unstage / discard.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use opencode_ui::dialog::{DialogSize, TITLE};
use opencode_ui::palette::Pal;
use opencode_ui::popup::{self, Item, Menu, PopupAnchor};
use opencode_ui::style::UI;
use opencode_ui::widgets::{BODY, Fit, LABEL, button, sized_modal};
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, row, text};

use crate::state::State;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptKind {
    Commit { all: bool },
    CreateBranch,
    CreateTag,
    EditTag { old: String },
    MergeBranch,
    RebaseBranch,
}

#[derive(Clone)]
pub struct GitPrompt {
    pub kind: PromptKind,
    pub title: &'static str,
    pub label: &'static str,
    pub value: TextEdit,
    pub extra: TextEdit,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct GitOpsState {
    pub prompt: Option<GitPrompt>,
    pub busy: Option<String>,
    pub result: Arc<Mutex<Option<(bool, String)>>>,
    pub pending_branch_delete: Option<String>,
}

pub fn run_git(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(["-c", "core.quotepath=false"])
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if err.is_empty() { format!("git {} failed", args.join(" ")) } else { err })
    }
}

fn valid_ref_name(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('-') || name.starts_with('.') || name.ends_with(".lock") {
        return Err("Invalid or empty name.".into());
    }
    if name.contains("..") || name.contains(' ') || name.contains('~') || name.contains('^') || name.contains(':') || name.contains('\\') {
        return Err("Name contains characters git refs do not allow.".into());
    }
    Ok(())
}

fn open_prompt(state: &mut State, kind: PromptKind, title: &'static str, label: &'static str, initial: &str) {
    state.git_ops.prompt = Some(GitPrompt {
        kind,
        title,
        label,
        value: TextEdit::new(initial),
        extra: TextEdit::default(),
        error: None,
    });
    state.touch_chrome();
}

fn confirm(state: &mut State, title: &str, subject: &str, note: &str, ok: &str, action: crate::state::ConfirmAction) {
    state.confirm = Some(crate::state::Confirm {
        title: title.to_owned(),
        subject: subject.to_owned(),
        detail: String::new(),
        note: note.to_owned(),
        ok: ok.to_owned(),
        danger: true,
        action,
    });
    state.touch_chrome();
}

/// Runs a git command off the UI thread and reports the outcome as a toast.
pub fn run_async(state: &mut State, label: &str, args: Vec<String>) {
    if args.first().map(String::as_str) == Some("branch") && args.get(1).map(String::as_str) == Some("-d") {
        state.git_ops.pending_branch_delete = args.get(2).cloned();
    }
    let Some(root) = state.cwd.as_deref().map(PathBuf::from) else { return };
    let slot = state.git_ops.result.clone();
    let label_owned = label.to_owned();
    state.git_ops.busy = Some(label_owned.clone());
    std::thread::spawn(move || {
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        let outcome = match run_git(&root, &borrowed) {
            Ok(out) => (true, if out.is_empty() { format!("{label_owned} ✓") } else { out.lines().take(4).collect::<Vec<_>>().join("\n") }),
            Err(err) => (false, err),
        };
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
    });
    state.touch_chrome();
}

pub fn poll(state: &mut State) -> bool {
    let done = state.git_ops.result.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some((ok, message)) = done else { return false };
    state.git_ops.busy = None;
    if ok {
        state.note_said("Git", message);
    } else if (message.contains("没有完全合并") || message.contains("not fully merged"))
        && let Some(branch) = state.git_ops.pending_branch_delete.take()
    {
        state.confirm = Some(crate::state::Confirm {
            title: "Force delete unmerged branch?".to_owned(),
            subject: branch.clone(),
            detail: String::new(),
            note: "This branch is not fully merged. Force-deleting it (git branch -D) may lose commits.".to_owned(),
            ok: "Force delete".to_owned(),
            danger: true,
            action: crate::state::ConfirmAction::GitForceDeleteBranch(branch),
        });
    } else {
        state.note_fault(message, None);
    }
    crate::git_panel::refresh(state);
    crate::git_panel::rebuild_tree(state);
    true
}

fn branches(root: &Path) -> Vec<String> {
    run_git(root, &["branch", "--format=%(refname:short)"])
        .map(|s| s.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

fn tags(root: &Path) -> Vec<String> {
    run_git(root, &["tag", "--list", "--sort=-creatordate"])
        .map(|s| s.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// The main Git menu, opened from the `⎇ branch` row.
pub fn open_git_menu(state: &mut State, tx: &mut Tx) {
    if state.cwd.is_none() { return; }
    let branch = state.git_panel.branch.clone();
    let dirty = !state.git_panel.changes.is_empty();
    let busy = state.git_ops.busy.is_some();

    let mut menu = Menu::new(format!("⎇ {branch}"));
    menu = menu
        .item(Item::new("commit", crate::i18n::t("Commit…")).note(if dirty { crate::i18n::t("Commit staged changes") } else { crate::i18n::t("No changes") }).enabled(!(!dirty || busy)))
        .item(Item::new("commit-all", crate::i18n::t("Stage all & commit…")).note(crate::i18n::t("git add -A && git commit")).enabled(!(!dirty || busy)))
        .separator()
        .item(Item::new("pull", crate::i18n::t("Pull")).note(crate::i18n::t("git pull")).enabled(!(busy)))
        .item(Item::new("push", crate::i18n::t("Push")).note(crate::i18n::t("git push (-u if needed)")).enabled(!(busy)))
        .item(Item::new("fetch", crate::i18n::t("Fetch")).enabled(!(busy)))
        .item(Item::new("history", crate::i18n::t("View commit history…")))
        .separator()
        .item(Item::new("switch", crate::i18n::t("Switch branch…")))
        .item(Item::new("create-branch", crate::i18n::t("Create branch…")))
        .item(Item::new("merge", crate::i18n::t("Merge branch…")).enabled(!(busy)))
        .item(Item::new("rebase", crate::i18n::t("Rebase onto…")).enabled(!(busy)))
        .item(Item::new("delete-branch", crate::i18n::t("Delete branch…")).enabled(!(busy)).danger(true))
        .separator()
        .item(Item::new("create-tag", crate::i18n::t("Create tag…")).enabled(!(busy)))
        .item(Item::new("edit-tag", crate::i18n::t("Edit tag…")).enabled(!(busy)))
        .item(Item::new("delete-tag", crate::i18n::t("Delete tag…")).enabled(!(busy)).danger(true))
        .separator()
        .item(Item::new("undo-commit", crate::i18n::t("Undo last commit (keep changes)")).enabled(!(busy)))
        .item(Item::new("revert-commit", crate::i18n::t("Revert last commit")).enabled(!(busy)))
        .item(Item::new("discard-all", crate::i18n::t("Discard all uncommitted changes…")).enabled(dirty && !busy).danger(true));

    popup::open_drawn(state, menu, PopupAnchor::Key("git-branch-button".into()), tx, move |s, picked, tx| {
        let Some(action) = picked else { return };
        let Some(root) = s.cwd.as_deref().map(PathBuf::from) else { return };
        match action {
            "commit" => open_prompt(s, PromptKind::Commit { all: false }, "Commit", "Commit message", ""),
            "commit-all" => open_prompt(s, PromptKind::Commit { all: true }, "Stage all & commit", "Commit message", ""),
            "pull" => run_async(s, "git pull", vec!["pull".into()]),
            "push" => {
                let has_upstream = run_git(&root, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]).is_ok();
                let args = if has_upstream { vec!["push".into()] } else { vec!["push".into(), "-u".into(), "origin".into(), "HEAD".into()] };
                run_async(s, "git push", args);
            }
            "fetch" => run_async(s, "git fetch", vec!["fetch".into()]),
            "history" => crate::git_history::open(s, None),
            "switch" => crate::git_panel::switch_branch_menu(s, tx),
            "create-branch" => open_prompt(s, PromptKind::CreateBranch, "Create branch", "New branch name", ""),
            "merge" => open_prompt(s, PromptKind::MergeBranch, "Merge branch into current", "Branch to merge", ""),
            "rebase" => open_prompt(s, PromptKind::RebaseBranch, "Rebase current branch onto", "Base branch", ""),
            "delete-branch" => {
                let current = s.git_panel.branch.clone();
                let mut sub = Menu::new(crate::i18n::t("Delete branch"));
                for b in branches(&root).into_iter().filter(|b| b != &current) {
                    sub = sub.item(Item::new(b.clone(), b));
                }
                popup::open_drawn(s, sub, PopupAnchor::Key("git-branch-button".into()), tx, move |st, picked, _tx| {
                    if let Some(name) = picked {
                        confirm(st, "Delete branch?", name, "The local branch is deleted (git branch -d). Unmerged branches are refused by git.", "Delete", crate::state::ConfirmAction::GitDeleteBranch(name.to_owned()));
                    }
                });
            }
            "create-tag" => open_prompt(s, PromptKind::CreateTag, "Create tag", "Tag name (e.g. v0.0.1)", ""),
            "edit-tag" => {
                let mut sub = Menu::new(crate::i18n::t("Edit tag"));
                for t in tags(&root) {
                    sub = sub.item(Item::new(t.clone(), t));
                }
                popup::open_drawn(s, sub, PopupAnchor::Key("git-branch-button".into()), tx, move |st, picked, _tx| {
                    if let Some(tag) = picked {
                        open_prompt(st, PromptKind::EditTag { old: tag.to_owned() }, "Edit tag (leave name unchanged to re-message, or rename)", "Tag name", tag);
                    }
                });
            }
            "delete-tag" => {
                let mut sub = Menu::new(crate::i18n::t("Delete tag"));
                for t in tags(&root) {
                    sub = sub.item(Item::new(t.clone(), t));
                }
                popup::open_drawn(s, sub, PopupAnchor::Key("git-branch-button".into()), tx, move |st, picked, _tx| {
                    if let Some(tag) = picked {
                        confirm(st, "Delete tag?", tag, "The local tag is deleted (git tag -d). Remote tags are not affected.", "Delete", crate::state::ConfirmAction::GitDeleteTag(tag.to_owned()));
                    }
                });
            }
            "undo-commit" => run_async(s, "git reset --soft HEAD~1", vec!["reset".into(), "--soft".into(), "HEAD~1".into()]),
            "revert-commit" => run_async(s, "git revert HEAD", vec!["revert".into(), "--no-edit".into(), "HEAD".into()]),
            "discard-all" => confirm(s, "Discard all uncommitted changes?", &root.display().to_string(), "All tracked modifications and untracked files will be lost. This cannot be undone.", "Discard all", crate::state::ConfirmAction::GitDiscardAll),
            _ => {}
        }
        s.touch_chrome();
    });
}

/// Right-click menu on a change row: stage (track), unstage, discard this file, copy path.
pub fn open_change_menu(state: &mut State, path: String, status: char, at: [f32; 2], tx: &mut Tx) {
    let staged = matches!(status, 'M' | 'A' | 'D' | 'R') && status != '?';
    let is_conflict = status == 'U' || state.git_panel.changes.iter().any(|c| c.path == path && c.conflict);
    let mut menu = Menu::new(path.clone());
    if is_conflict {
        menu = menu.item(Item::new("resolve-conflict", crate::i18n::t("Resolve conflict (guided)…")));
    }
    if status == '?' {
        menu = menu.item(Item::new("stage", crate::i18n::t("Track change (git add)")));
    } else {
        menu = menu.item(Item::new("stage", crate::i18n::t("Stage change (git add)")));
    }
    if staged {
        menu = menu.item(Item::new("unstage", crate::i18n::t("Unstage change")));
    }
    menu = menu
        .item(Item::new("discard", crate::i18n::t("Discard changes to this file…")).danger(true))
        .item(Item::new("file-history", crate::i18n::t("View file history…")))
        .separator()
        .item(Item::new("diff", crate::i18n::t("View diff")))
        .item(Item::new("copy", crate::i18n::t("Copy relative path")));
    popup::open_drawn(state, menu, PopupAnchor::Point(at[0], at[1]), tx, move |s, picked, tx| {
        let Some(action) = picked else { return };
        let p = path.clone();
        match action {
            "resolve-conflict" => {
                s.conflict_card_open = true;
                if let Err(err) = crate::file_viewer::open(s, &p) {
                    s.note_fault(err, None);
                    s.git_panel.open_diff_request = Some(p.clone());
                }
            }
            "stage" => run_async(s, "git add", vec!["add".into(), "--".into(), p]),
            "unstage" => run_async(s, "git restore --staged", vec!["restore".into(), "--staged".into(), "--".into(), p]),
            "discard" => confirm(s, "Discard changes to this file?", &p, "Uncommitted changes to this file will be lost. This cannot be undone.", "Discard", crate::state::ConfirmAction::GitDiscardFile(p.clone())),
            "diff" => {
                let _ = tx;
                s.git_panel.open_diff_request = Some(p);
            }
            "file-history" => crate::git_history::open(s, Some(p)),
            "copy" => { tx.copy(&p); s.note_said("Path copied", p); }
            _ => {}
        }
        s.touch_chrome();
    });
}

pub fn keys(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if state.git_ops.prompt.is_none() {
        return false;
    }
    match ev.key {
        Key::Enter if !ev.mods.shift => { submit_prompt(state); true }
        Key::Escape => { state.git_ops.prompt = None; state.touch_chrome(); true }
        _ => false,
    }
}

pub fn submit_prompt(state: &mut State) {
    let Some(prompt) = state.git_ops.prompt.take() else { return };
    let value = prompt.value.text.trim().to_owned();
    let extra = prompt.extra.text.trim().to_owned();
    let fail = |state: &mut State, err: String| {
        state.git_ops.prompt = Some(GitPrompt { error: Some(err), ..prompt.clone() });
        state.touch_chrome();
    };
    let kind = prompt.kind.clone();
    match kind {
        PromptKind::Commit { all } => {
            if value.is_empty() {
                return fail(state, "Commit message is required.".into());
            }
            if all {
                run_async(state, "git add -A && git commit", vec!["add".into(), "-A".into()]);
            }
            let mut args = vec!["commit".into(), "-m".into(), value];
            if !extra.is_empty() {
                args.push("-m".into());
                args.push(extra);
            }
            run_async(state, "git commit", args);
        }
        PromptKind::CreateBranch => {
            if let Err(e) = valid_ref_name(&value) { return fail(state, e); }
            run_async(state, "git switch -c", vec!["switch".into(), "-c".into(), value]);
        }
        PromptKind::CreateTag => {
            if let Err(e) = valid_ref_name(&value) { return fail(state, e); }
            let mut args = vec!["tag".into()];
            if !extra.is_empty() {
                args.extend(["-a".into(), value.clone(), "-m".into(), extra]);
            } else {
                args.push(value);
            }
            run_async(state, "git tag", args);
        }
        PromptKind::EditTag { old } => {
            if let Err(e) = valid_ref_name(&value) { return fail(state, e); }
            let mut args = vec!["tag".into(), "-f".into(), value];
            if !extra.is_empty() {
                args.extend(["-m".into(), extra]);
            }
            if !old.is_empty() {
                args.push(old);
            }
            run_async(state, "git tag -f", args);
        }
        PromptKind::MergeBranch => {
            if value.is_empty() { return fail(state, "Branch is required.".into()); }
            run_async(state, "git merge", vec!["merge".into(), value]);
        }
        PromptKind::RebaseBranch => {
            if value.is_empty() { return fail(state, "Branch is required.".into()); }
            run_async(state, "git rebase", vec!["rebase".into(), value]);
        }
    }
}

pub fn prompt_layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let prompt = state.git_ops.prompt.as_ref()?;
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let is_commit = matches!(prompt.kind, PromptKind::Commit { .. });
    let input = |key: &'static str, label: &str, edit: &TextEdit, hint: &str, f: fn(&mut State) -> Option<&mut TextEdit>| {
        col().key(key).w_full().gap(4.0)
            .child(text(label.to_owned()).font(LABEL).color(p.muted))
            .child(
                col().key(format!("{key}-box")).w_full().radius(6.0).fill(p.layer1).border(1.0, p.border).px(8.0).py(4.0)
                    .child(opencode_ui::style::field(edit, BODY).key(format!("{key}-in")).w_full().color(p.text).caret(p.text, p.selection).placeholder(hint.to_owned(), p.faint).on_edit_opt(f)),
            )
    };
    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::Form)
        .key("git-prompt-card")
        .w(440.0)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| { s.git_ops.prompt = None; s.touch_chrome(); })
        .child(
            col().key("git-prompt-body").w_full().padding(16.0).gap(10.0)
                .child(text(crate::i18n::t(prompt.title)).font(TITLE).color(p.text))
                .child(input("git-prompt-value", &crate::i18n::t(prompt.label), &prompt.value, "", |s: &mut State| s.git_ops.prompt.as_mut().map(|pr| &mut pr.value)))
                .children(is_commit.then(|| input("git-prompt-extra", &crate::i18n::t("Description (optional)"), &prompt.extra, "", |s: &mut State| s.git_ops.prompt.as_mut().map(|pr| &mut pr.extra))))
                .children(prompt.error.as_ref().map(|e| text(e.clone()).font(UI).color(p.danger)))
                .child(
                    row().key("git-prompt-foot").w_full().gap(8.0).justify_end()
                        .child(button(crate::i18n::t("Cancel"), rune_kit::ButtonVariant::Ghost).on_press(|s: &mut State| { s.git_ops.prompt = None; s.touch_chrome(); }).build(&opencode_ui::palette::kit(p)))
                        .child(button(crate::i18n::t("Confirm"), rune_kit::ButtonVariant::Contrast).on_press(|s: &mut State| submit_prompt(s)).build(&opencode_ui::palette::kit(p))),
                ),
        );
    let children = sized_modal("git-prompt-modal", p, DialogSize::Normal, Fit::Content, win, card);
    Some(col().key("git-prompt-overlay").absolute(0.0, 0.0).w_full().h_full().children(children))
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_invalid_git_ref_names() {
        assert!(super::valid_ref_name("feature/login").is_ok());
        assert!(super::valid_ref_name("v0.0.1").is_ok());
        assert!(super::valid_ref_name("").is_err());
        assert!(super::valid_ref_name("bad..name").is_err());
        assert!(super::valid_ref_name("-flag").is_err());
    }
}
