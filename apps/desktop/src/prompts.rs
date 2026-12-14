//! Settings › Prompts: edits pi's own instruction and system-prompt files directly
//! (`configuration.md`: global `AGENTS.md` / `APPEND_SYSTEM.md` / `SYSTEM.md`, and the project's
//! `.pi/APPEND_SYSTEM.md` / `.pi/SYSTEM.md`). Saving writes atomically and asks pi to `/reload`.

use std::path::PathBuf;

use opencode_ui::palette::Pal;
use opencode_ui::style::UI;
use opencode_ui::widgets::{BODY, button};
use rune::{El, TextEdit, col, row, text};

use crate::settings::{section, Prefs};
use crate::state::State;

#[derive(Debug)]
pub struct FileDraft {
    pub title: &'static str,
    pub note: &'static str,
    pub key: &'static str,
    pub path: PathBuf,
    pub edit: TextEdit,
    pub saved: bool,
}

#[derive(Debug, Default)]
pub struct Drafts {
    pub files: Vec<FileDraft>,
    pub loaded_cwd: Option<String>,
}

fn agent_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".pi/agent")
}

fn draft(title: &'static str, note: &'static str, key: &'static str, path: PathBuf) -> FileDraft {
    let contents = std::fs::read_to_string(&path).unwrap_or_default();
    FileDraft { title, note, key, path, edit: TextEdit::new(contents), saved: false }
}

impl Drafts {
    pub fn from_prefs(_prefs: &Prefs) -> Self {
        Self::default()
    }

    pub fn ensure(&mut self, cwd: Option<&str>) {
        if self.files.is_empty() || self.loaded_cwd.as_deref() != cwd {
            let dir = agent_dir();
            let mut files = vec![
                draft("Global AGENTS.md", "~/.pi/agent/AGENTS.md — concatenated with parent and project AGENTS.md across every session. Saving reloads pi.", "global-agents", dir.join("AGENTS.md")),
                draft("Global APPEND_SYSTEM.md", "~/.pi/agent/APPEND_SYSTEM.md — instructions appended to pi's default system prompt globally.", "global-append", dir.join("APPEND_SYSTEM.md")),
                draft("Global SYSTEM.md", "~/.pi/agent/SYSTEM.md — replaces pi's default system prompt globally (a trusted project .pi/SYSTEM.md takes precedence).", "global-override", dir.join("SYSTEM.md")),
            ];
            if let Some(dir) = cwd.map(PathBuf::from) {
                let pi = dir.join(".pi");
                files.push(draft("Project APPEND_SYSTEM.md", "<project>/.pi/APPEND_SYSTEM.md — project-specific instructions appended to the system prompt (overrides the global APPEND_SYSTEM.md).", "project-append", pi.join("APPEND_SYSTEM.md")));
                files.push(draft("Project SYSTEM.md", "<project>/.pi/SYSTEM.md — replaces the default system prompt in this project (overrides the global SYSTEM.md).", "project-override", pi.join("SYSTEM.md")));
            }
            self.files = files;
            self.loaded_cwd = cwd.map(str::to_owned);
        }
    }
}

fn editor(edit: &TextEdit, key: &'static str, placeholder: &'static str, min_h: f32, on_edit: fn(&mut State, usize) -> &mut TextEdit, index: usize) -> El {
    col()
        .key(key)
        .w_full()
        .shrink()
        .min_w(0.0)
        .min_h(min_h)
        .radius(8.0)
        .border(1.0, rune::Color::srgba_u8(128, 128, 128, 70))
        .padding(8.0)
        .child(
            opencode_ui::style::field(edit, BODY)
                .key(format!("{key}-input"))
                .w_full()
                .shrink()
                .min_w(0.0)
                .min_h(min_h - 16.0)
                .wrap()
                .return_inserts_newline(true)
                .placeholder(placeholder, opencode_ui::palette::pal(false).faint)
                .on_edit(move |s: &mut State| on_edit(s, index)),
        )
}

pub fn view(state: &State, p: &Pal) -> El {
    let mut body = col().key("settings-prompts").w_full().gap(14.0);
    for (index, file) in state.prompts.files.iter().enumerate() {
        let key = file.key;
        let min_h = if key == "global-agents" { 200.0 } else { 120.0 };
        let save_label = crate::i18n::t(if file.saved { "Saved" } else { "Save" });
        let path_label = file.path.display().to_string();
        let save = button(save_label, rune_kit::ButtonVariant::Neutral)
            .on_press(move |s: &mut State| {
                let Some(target) = s.prompts.files.get(index) else { return };
                let contents = target.edit.text.clone();
                let path = target.path.clone();
                if let Some(parent) = path.parent()
                    && let Err(err) = std::fs::create_dir_all(parent)
                {
                    s.note_fault(err.to_string(), None);
                    return;
                }
                let tmp = path.with_extension("md.pi-rune.tmp");
                let result = std::fs::write(&tmp, contents).and_then(|()| std::fs::rename(&tmp, &path));
                match result {
                    Ok(()) => {
                        if let Some(target) = s.prompts.files.get_mut(index) {
                            target.saved = true;
                        }
                        crate::toggle::reload_pi(s);
                    }
                    Err(err) => s.note_fault(err.to_string(), None),
                }
                s.touch_chrome();
            })
            .build(&opencode_ui::palette::kit(p))
            .key(format!("save-{key}"));

        body = body.child(section(
            p,
            &crate::i18n::t(file.title),
            col()
                .key(format!("prompt-card-{key}"))
                .w_full()
                .gap(10.0)
                .padding(12.0)
                .child(
                    col()
                        .w_full()
                        .gap(3.0)
                        .child(text(file.path.display().to_string()).font(UI).color(p.faint).wrap())
                        .child(
                            text(if file.saved { crate::i18n::t("Saved and reloaded.") } else { crate::i18n::t("Empty file = not set; pi uses its default.") })
                                .font(UI)
                                .color(p.muted)
                                .wrap(),
                        ),
                )
                .child(editor(&file.edit, key, "Leave empty to use pi's default…", min_h, |s, i| {
                    let at = if i < s.prompts.files.len() { i } else { 0 };
                    if let Some(file) = s.prompts.files.get_mut(at) {
                        file.saved = false;
                    }
                    &mut s.prompts.files[at].edit
                }, index))
                .child(
                    row()
                        .key(format!("prompt-actions-{key}"))
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(text(path_label).font(UI).color(p.faint).grow(1.0).shrink().truncate())
                        .child(save),
                ),
        ));
    }
    body
}

#[cfg(test)]
mod tests {
    #[test]
    fn drafts_reload_when_project_changes() {
        let mut drafts = super::Drafts::default();
        drafts.ensure(Some("/tmp/a"));
        assert_eq!(drafts.files.len(), 5);
        drafts.ensure(Some("/tmp/a"));
        assert_eq!(drafts.files.len(), 5);
        drafts.ensure(Some("/tmp/b"));
        assert_eq!(drafts.loaded_cwd.as_deref(), Some("/tmp/b"));
    }
}
