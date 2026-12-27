//! The seams `session_view` asks of its host: the composer's input box and the model picker.
//!
//! Both traits are almost entirely defaulted — `ComposerHost` needs four methods, `PickerHost`
//! four — so reusing the real composer and the real picker costs a page of wiring rather than a
//! reimplementation.

use opencode_kit::model::Attachment;
use opencode_ui::palette::Pal;
use pi_protocol::Command;
use rune::{El, Tx, el, row, text};
use session_view::composer::ComposerHost;
use opencode_pickers::{Effort, PickerHost, Selection};

use crate::state::State;

impl ComposerHost for State {
    fn composer_edit(&self) -> &rune::TextEdit {
        &self.composer
    }

    fn composer_edit_mut(&mut self) -> &mut rune::TextEdit {
        // Called when the user clicks or edits the composer (`composer/view.rs` press/edit):
        // hand the keyboard back from the terminal before its next keystroke.
        if self.terminal_focused {
            self.terminal_focused = false;
            self.terminal_sel_anchor = None;
        }
        &mut self.composer
    }

    fn composer_placeholder(&self) -> String {
        if crate::pi::is_compacting(self) {
            return crate::i18n::t("Compacting context… messages can be sent once it finishes").into_owned();
        }
        crate::i18n::t("Ask anything, / for commands, @ for context...").into_owned()
    }

    fn composer_before_editor(&self, p: &Pal) -> Option<El> {
        if !crate::pi::is_compacting(self) {
            return None;
        }
        Some(
            row()
                .key("compact-in-progress-banner")
                .w_full()
                .gap(8.0)
                .center_y()
                .px(12.0)
                .pt(10.0)
                .child(el().size(8.0, 8.0).radius(4.0).fill(p.accent))
                .child(
                    text(crate::i18n::t("Compacting context; sending is paused until it finishes (drafts are kept)"))
                        .font(rune::TextStyle::new(12.0, 500.0).lh(18.0))
                        .color(p.muted)
                        .wrap(),
                ),
        )
    }

    fn composer_send(&mut self, _tx: &mut Tx) {
        crate::pi::submit(self);
    }

    fn composer_stop(&mut self, _tx: &mut Tx) {
        crate::pi::stop(self);
    }

    fn composer_busy(&self) -> bool {
        self.streaming
    }

    /// A request that can be answered with buttons takes the composer's place, as Desktop's
    /// permission and question docks do; the composer renders whatever is returned here.
    fn composer_face(&self, p: &Pal) -> Option<Vec<El>> {
        crate::dialog::face(self, p)
    }

    /// `!` puts the composer in shell mode: mono face, and a down-arrow send glyph, as Desktop's
    /// shell mode does. [`crate::pi::command_for`] turns it into pi's `bash` command.
    fn composer_shell_mode(&self) -> bool {
        self.composer.text.trim_start().starts_with('!')
    }

    fn composer_attachments(&self) -> &[Attachment] {
        &self.attachments
    }

    fn composer_remove_attachment(&mut self, identity: &str) {
        State::remove_attachment(self, identity);
    }

    fn composer_paste_attachment(&mut self, attachment: Attachment) -> bool {
        crate::attach::push(self, attachment)
    }

    fn composer_paste_files(&mut self, files: &[std::path::PathBuf]) -> bool {
        // Every path is offered: `push_path` refuses duplicates itself, and stopping at the first
        // success would silently drop the rest of a multi-file paste.
        let mut took = false;
        for path in files {
            took = crate::attach::push_path(self, path) || took;
        }
        took
    }

    fn composer_path_attachments(&self) -> &[opencode_kit::prompt::PathAttachment] {
        &self.path_attachments
    }

    fn composer_remove_path_attachment(&mut self, path: &str) {
        crate::attach::remove_path(self, path);
    }

    /// Keys in the composer: the `/` and `@` menus take the four that move and accept a row.
    fn composer_on_key(&mut self, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
        // A key reaching the composer means it has the keyboard again.
        if self.terminal_focused {
            self.terminal_focused = false;
            self.touch_chrome();
        }
        // Ctrl/Cmd+Enter while running queues a follow-up (after the turn stops) instead of steering;
        // returning true swallows the key before TextEdit's `.on_submit` fires a steer.
        if self.streaming
            && crate::menu::open(self).is_none()
            && ev.key == rune::Key::Enter
            && (ev.mods.ctrl || ev.mods.cmd)
            && !ev.mods.alt
        {
            crate::pi::submit_follow_up(self);
            return true;
        }
        crate::menu::on_key(self, ev, tx)
    }

    /// The composer's own left-hand toolbar: `+` then the model chip, as Desktop orders them
    /// (`shell/view/composer/toolbar.rs`: the add menu's trigger first, then the picker triggers).
    fn composer_toolbar_items(&self, p: &Pal, _scope: &str, _queues: bool) -> Vec<El> {
        let mut out = vec![attach_button(p)];
        out.extend(opencode_pickers::view::triggers(self, p));
        // The toolbar is `items ++ trailing`, so a growing spacer here is what puts Send/Stop on
        // the right edge (`shell/view/composer/toolbar.rs` ends its list the same way).
        out.push(level_chip(self, p));
        out.push(rune::spacer().key("room").h(28.0).min_w(0.0).grow(1.0));
        out
    }
}

/// The toolbar's `+`: an icon button at `button-v2`'s icon size (28×28, 6 pt corners) that asks the
/// OS for image files.
///
/// Desktop opens its add *menu* here (attach, slash commands, shell mode). This client has one
/// item, so the press goes straight to the picker: a menu with a single row would be a detour.
fn attach_button(p: &Pal) -> El {
    static PLUS: rune::Icon = rune::Icon {
        name: "composer-add",
        view: 16.0,
        body: r#"<path d="M8 3.25V12.75M3.25 8H12.75" stroke="currentColor" stroke-linecap="round"/>"#,
    };
    rune::el()
        .key("composer-add")
        .role("button")
        .label_static("Attach images")
        .size(28.0, 28.0)
        .radius(6.0)
        .center()
        // A transparent box does not take pointer events on its own; without this the press lands
        // on the composer behind it and the button looks dead.
        .hit()
        .hover(p.hover)
        .on_press(|s: &mut State, _tx: &mut Tx| {
            // An in-app menu, not `Tx::popup_menu`: the native one is macOS/Windows only
            // (`rune::popup_menu_supported()` is false on Linux), and Desktop's own
            // `add_menu::shell()` exists for exactly that reason.
            s.add_menu_open = !s.add_menu_open;
            s.menu_index = 0;
            s.touch_chrome();
        })
        .child(rune::icon(&PLUS, 16.0).color(p.icon_muted))
}

/// pi's thinking level, as a chip beside the model chip.
///
/// Desktop's effort chip is driven by `Model::variants`, whose type `opencode-kit` keeps private,
/// so the same control is drawn here: a chip whose label is the level, opening the levels pi
/// answered for this model. A pick sends `set_thinking_level`; `thinking_level_changed` settles it.
/// A pi thinking-level id (`high`, `xhigh`, `off`) as the user-facing label, localised through
/// the catalog (`High`/`Xhigh`/`Off` → 高/极高/关闭). Unknown levels fall back to capitalised text.
pub(crate) fn thinking_level_label(level: &str) -> String {
    let raw = if level.is_empty() {
        "Default".to_owned()
    } else {
        let mut chars = level.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect(),
            None => "Default".to_owned(),
        }
    };
    crate::i18n::t(&raw).into_owned()
}

fn level_chip(state: &State, p: &Pal) -> El {
    let current = state.identity.thinking.clone().unwrap_or_default();
    if state.thinking_levels.is_empty() {
        return rune::el().size(0.0, 0.0);
    }
    let label = thinking_level_label(&current);
    rune::el()
        .key("level-trigger")
        .role("button")
        .label(format!("{}: {label}", crate::i18n::t("Thinking level")))
        .px(6.0)
        .h(24.0)
        .radius(6.0)
        .center_y()
        .hover(p.hover)
        .on_press(|s: &mut State| {
            s.level_menu_open = !s.level_menu_open;
            s.menu_index = 0;
            s.touch_chrome();
        })
        .child(
            rune::text(label)
                .font(opencode_ui::style::UI)
                .color(p.muted),
        )
        .child(
            rune::icon(&CHEVRON, 12.0)
                .color(p.faint)
                .ml(2.0),
        )
}

/// The chip's chevron, the same corner the reference's triggers draw.
static CHEVRON: rune::Icon = rune::Icon {
    name: "level-chevron",
    view: 16.0,
    body: r#"<path d="M5 6.5L8 9.5L11 6.5" stroke="currentColor" fill="none"/>"#,
};

/// Every file, and every kind of it: pi can read what it is given, so there is no filter to apply.
pub fn open_files(tx: &mut Tx) {
    let options = rune::FileDialogOptions {
        title: "Attach files".into(),
        ..Default::default()
    };
    tx.open_files(options, |s: &mut State, answer, _tx| {
        if let Ok(Some(paths)) = answer {
            for path in &paths {
                crate::attach::push_path(s, path);
            }
        }
    });
}

/// A folder: pi reads it with its own tools once the prompt names it (`@path`).
/// Brings a session `.jsonl` into this workspace's session list and opens it.
///
/// pi's RPC has no import command (`/import` is a TUI built-in), but a session is a file in a
/// documented format and `switch_session` takes a path — so importing is: copy it under this
/// workspace's directory, rescan the list, switch to it.
pub fn import_sessions(tx: &mut Tx) {
    let options = rune::FileDialogOptions {
        title: "Import session".to_owned(),
        filters: vec![("pi session".to_owned(), vec!["jsonl".to_owned()])],
        ..Default::default()
    };
    tx.open_files(options, |s: &mut State, answer, _tx| {
        let Ok(Some(paths)) = answer else {
            return;
        };
        let Some(cwd) = s.cwd.clone().map(std::path::PathBuf::from).or_else(|| s.projects.active.clone()) else {
            s.note_fault("open a project before importing a session", None);
            return;
        };
        let dir = crate::sessions::dir_for(&cwd);
        for source in paths {
            match crate::sessions::import_into(&dir, &source) {
                Ok(imported) => {
                    if let Some(elsewhere) = imported.cwd.as_deref()
                        && elsewhere != cwd.to_string_lossy()
                    {
                        s.note_said("Imported session", format!("from {elsewhere}"));
                    }
                    s.sessions = crate::sessions::scan(&cwd);
                    crate::pi::switch_session(s, &imported.path);
                }
                Err(error) => s.note_fault(format!("could not import: {error}"), None),
            }
        }
        s.touch_chrome();
    });
}

/// Project-row context-menu import: copies chosen `.jsonl` sessions into `target` project's
/// session directory, registers/switches to `target` (which refreshes its session list), then
/// opens the imported session. Falls back to reporting a fault instead of silently dropping.
pub fn import_sessions_into(target: std::path::PathBuf, tx: &mut Tx) {
    let options = rune::FileDialogOptions {
        title: "Import session".to_owned(),
        filters: vec![("pi session".to_owned(), vec!["jsonl".to_owned()])],
        ..Default::default()
    };
    tx.open_files(options, move |s: &mut State, answer, _tx| {
        let Ok(Some(paths)) = answer else { return };
        let dir = crate::sessions::dir_for(&target);
        let mut first: Option<std::path::PathBuf> = None;
        for source in paths {
            match crate::sessions::import_into(&dir, &source) {
                Ok(imported) => {
                    if first.is_none() {
                        first = Some(imported.path);
                    }
                }
                Err(error) => s.note_fault(format!("could not import: {error}"), None),
            }
        }
        if let Some(path) = first {
            crate::pi::add_project(s, &target);
            crate::pi::switch_session(s, &path);
        }
        s.touch_chrome();
    });
}

pub fn open_folder(tx: &mut Tx) {
    let options = rune::FileDialogOptions {
        title: "Attach folder".into(),
        ..Default::default()
    };
    tx.open_folder(options, |s: &mut State, answer, _tx| {
        if let Ok(Some(path)) = answer {
            crate::attach::push_path(s, &path);
        }
    });
}

impl PickerHost for State {
    fn knobs(&self) -> &rune_knobs::Knobs {
        &self.knobs
    }

    fn composer_edit_mut(&mut self) -> &mut rune::TextEdit {
        &mut self.composer
    }

    fn picker_agent_enabled(&self) -> bool {
        false
    }

    fn pickers(&self) -> &opencode_pickers::Pickers {
        &self.pickers
    }

    fn pickers_mut(&mut self) -> &mut opencode_pickers::Pickers {
        &mut self.pickers
    }

    fn picker_scope(&self) -> String {
        self.session_id.clone()
    }

    /// What pi says it is running, so the chip shows the truth rather than the last pick while a
    /// switch is in flight.
    fn picker_running(&self) -> Option<Selection> {
        self.current_model.as_ref().map(|model| Selection {
            model: model.clone(),
            agent: String::new(),
            effort: Effort::Chosen,
        })
    }

    /// A pick landed. pi changes model by command, not by tagging the next prompt, so send it now
    /// and let `set_model`'s response confirm.
    fn picker_fallback_model(&self) -> Option<opencode_kit::model::ModelRef> {
        if let Some(last) = self.last_model_by_scope.get(&crate::pi::catalog_scope_for_active(self)).filter(|m| !m.id.is_empty()) {
            return Some(last.clone());
        }
        let m = self.pickers.catalog.models.iter().find(|m| !m.hidden()).or_else(|| self.pickers.catalog.models.first())?;
        Some(opencode_kit::model::ModelRef {
            id: m.id().to_owned(),
            provider: m.provider().to_owned(),
            variant: self.identity.thinking.clone().unwrap_or_default(),
        })
    }

    fn picker_changed(&mut self, _scope: &str) {
        let pick = self.selection();

        // Effort changes queue too when no child exists yet; applied before the first prompt.
        let level = pick.model.variant.clone();
        if self.identity.thinking.as_deref() != Some(level.as_str()) && !level.is_empty() {
            self.pending_thinking_pick = Some(level.clone());
            if let Some(supervisor) = self.supervisor.as_mut() {
                supervisor.send("set_thinking_level", &Command::set_thinking_level(level.clone()));
            }
            self.identity.thinking = Some(level);
            self.touch_chrome();
        }

        if pick.model.id.is_empty() {
            return;
        }
        let changed = match &self.current_model {
            Some(current) => current.id != pick.model.id || current.provider != pick.model.provider,
            None => true,
        };
        if !changed && self.pending_model_pick.is_none() {
            return;
        }
        // Record as pending until `set_model` confirms (or `get_state` reports the same model), so
        // a stale get_state response never reverts the chip mid-switch. On a lazy draft this stays
        // queued and is written to the child's stdin before the first Prompt on spawn.
        self.pending_model_pick = Some((pick.model.provider.clone(), pick.model.id.clone()));
        if let Some(supervisor) = self.supervisor.as_mut() {
            supervisor.send("set_model", &Command::set_model(&pick.model.provider, &pick.model.id));
        }
        self.current_model = Some(pick.model);
        self.touch_chrome();
    }
}

/// The reference's popup menus: a session row's context menu, and whatever else grows one.
///
/// Four methods, all of them answers this state already had — the clock, the motion knobs, and the
/// popup cell itself. Drawn, not native: `Tx::popup_menu` is macOS- and Windows-only, so on Linux
/// the in-window `menu-v2` surface is the only menu there is.
impl opencode_ui::popup::PopupHost for State {
    fn popup(&self) -> &opencode_ui::popup::Popup<Self> {
        &self.popup
    }

    fn popup_mut(&mut self) -> &mut opencode_ui::popup::Popup<Self> {
        &mut self.popup
    }

    fn knobs(&self) -> &rune_knobs::Knobs {
        &self.knobs
    }

    fn clock(&self) -> f64 {
        self.clock
    }
}

/// The reference's notice stack (`Toast.Region`, bottom-right Sonner cards).
///
/// A notice is how the client reports what it did: a transcript exported, a session imported, a
/// command pi refused. The buttons are the whole point of using the real stack — "Exported to
/// /…/x.html" is one press from the file, not a path the user has to retype.
impl opencode_ui::toast::ToastHost for State {
    type CustomAction = crate::state::Notice;

    fn toast(&self) -> &opencode_ui::toast::StatusToast<Self::CustomAction> {
        &self.toasts
    }

    fn toast_mut(&mut self) -> &mut opencode_ui::toast::StatusToast<Self::CustomAction> {
        &mut self.toasts
    }

    fn clock(&self) -> f64 {
        self.clock
    }

    /// A notice is 320 pt wide on a desktop and the window less 32 in a narrow one
    /// (`toast.tsx`'s `@media (max-width: 600px)`).
    fn viewport_width(&self) -> f32 {
        rune::memo::layout_size("window").map_or(0.0, |size| size[0])
    }

    /// The session column's composer sits at the bottom, so a notice steps above it.
    fn composer_clearance(&self) -> opencode_ui::toast::ComposerClearance {
        // With a bottom terminal open, the session's composer is no longer at the window's
        // bottom edge; keep notices anchored at the window bottom-right instead of lifting
        // them above the composer (which left a large gap above the terminal panel).
        if self.terminal_open && self.prefs.terminal == crate::settings::TerminalPlacement::Bottom {
            opencode_ui::toast::ComposerClearance::None
        } else {
            opencode_ui::toast::ComposerClearance::Session
        }
    }

    fn custom_action_meta(&self, action: &Self::CustomAction) -> opencode_ui::toast::ActionMeta {
        let (key, label) = match action {
            crate::state::Notice::Open(_) => ("toast-open", "Open".to_owned()),
            crate::state::Notice::Reveal(_) => ("toast-reveal", "Show in folder".to_owned()),
            crate::state::Notice::Unhide(_) => ("toast-undo", "Undo".to_owned()),
            crate::state::Notice::OpenUrl(_) => ("toast-release", crate::i18n::t("Open release").into_owned()),
            crate::state::Notice::OpenSession(_) => ("toast-open-session", "Open".to_owned()),
            crate::state::Notice::CopyLink(_) => ("toast-copy-link", "复制配对链接".to_owned()),
            crate::state::Notice::CopyToken(_) => ("toast-copy-token", "复制令牌".to_owned()),
        };
        opencode_ui::toast::ActionMeta {
            key,
            label,
            dedup: key.to_owned(),
        }
    }

    fn on_custom_action(&mut self, id: u64, action: Self::CustomAction, tx: &mut Tx) {
        match action {
            // The desktop's own opener (`xdg-open` and friends), not a dialog.
            crate::state::Notice::Open(path) => {
                let _ = tx.open_path(path);
            }
            crate::state::Notice::Reveal(path) => {
                let _ = tx.reveal_path(path);
            }
            crate::state::Notice::Unhide(path) => crate::pi::unhide_session(self, &path),
            crate::state::Notice::OpenUrl(url) => {
                let _ = tx.open_url(&url);
            }
            crate::state::Notice::OpenSession(path) => {
                crate::pi::open_session_path(self, &path);
            }
            crate::state::Notice::CopyLink(url) => {
                tx.copy(url);
            }
            crate::state::Notice::CopyToken(token) => {
                tx.copy(token);
            }
        }
        opencode_ui::toast::dismiss_id(self, id);
    }
}
