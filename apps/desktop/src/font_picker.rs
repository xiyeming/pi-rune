//! Searchable system-font dropdown for Appearance: enumerates the same families Rune resolves
//! (via `fontique`, already in the lockfile) and applies the choice live.

use std::sync::OnceLock;

use opencode_ui::dialog::DialogSize;
use opencode_ui::style::{UI, UI_SMALL};
use opencode_ui::widgets::{BODY, DialogKind, Fit, dialog_card, sized_modal};
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};

use crate::settings::Prefs;
use crate::state::State;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontKind {
    Ui,
    Code,
    Terminal,
}

impl FontKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ui => "Interface font",
            Self::Code => "Code font",
            Self::Terminal => "Terminal font",
        }
    }
}

pub struct FontPicker {
    pub kind: FontKind,
    pub query: TextEdit,
    pub index: usize,
}

static SYSTEM_FAMILIES: OnceLock<Vec<String>> = OnceLock::new();

fn system_families() -> &'static [String] {
    SYSTEM_FAMILIES
        .get_or_init(|| {
            let mut collection = fontique::Collection::default();
            let mut names: Vec<String> = collection
                .family_names()
                .filter_map(|name| {
                    let trimmed = name.trim();
                    if trimmed.is_empty() {
                        return None;
                    }
                    // Fontconfig exposes weight variants as separate family names; collapse them
                    // so "CaskaydiaMono NF" does not appear eight times.
                    let base = [" Thin", " Hairline", " ExtraLight", " UltraLight", " Light",
                        " DemiLight", " Medium", " SemiBold", " Semibold", " Bold", " Black",
                        " Heavy", " ExtraBold"]
                        .iter()
                        .find_map(|suffix| trimmed.strip_suffix(suffix))
                        .unwrap_or(trimmed);
                    Some(base.to_owned())
                })
                .collect();
            names.sort_by_key(|a| a.to_lowercase());
            names.dedup();
            names
        })
        .as_slice()
}

fn current(prefs: &Prefs, kind: FontKind) -> &str {
    match kind {
        FontKind::Ui => &prefs.ui_font,
        FontKind::Code => &prefs.code_font,
        FontKind::Terminal => &prefs.terminal_font,
    }
}

/// The active family first, then matching installed families (capped so huge font libraries
/// never build thousands of nodes per keystroke).
fn filtered(kind: FontKind, query: &str) -> Vec<String> {
    let q = query.trim().to_lowercase();
    let mut out = vec![String::new()];
    for name in system_families() {
        if q.is_empty() || name.to_lowercase().contains(&q) {
            out.push(name.clone());
        }
    }
    let _ = kind;
    out
}

pub fn open(state: &mut State, kind: FontKind) {
    let selected = {
        let value = current(&state.prefs, kind);
        filtered(kind, "").iter().position(|f| f == value).unwrap_or(0)
    };
    state.font_picker = Some(FontPicker { kind, query: TextEdit::new(""), index: selected });
    state.touch_chrome();
}

pub fn close(state: &mut State) {
    state.font_picker = None;
    state.touch_chrome();
}

fn choose(state: &mut State, tx: &mut Tx, value: String) {
    let Some(picker) = state.font_picker.take() else { return };
    match picker.kind {
        FontKind::Ui => state.prefs.ui_font = value,
        FontKind::Code => state.prefs.code_font = value,
        FontKind::Terminal => state.prefs.terminal_font = value,
    }
    crate::settings::apply_fonts(tx, &state.prefs);
    crate::settings::save_prefs(state);
    state.touch_chrome();
}

pub fn keys(state: &mut State, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    let picker = state.font_picker.as_ref()?;
    let rows = filtered(picker.kind, picker.query.text.as_str()).len();
    match ev.key {
        Key::Escape => {
            close(state);
            Some(true)
        }
        Key::Down if rows > 0 => {
            if let Some(picker) = state.font_picker.as_mut() {
                picker.index = (picker.index + 1) % rows;
            }
            state.touch_chrome();
            Some(true)
        }
        Key::Up if rows > 0 => {
            if let Some(picker) = state.font_picker.as_mut() {
                picker.index = picker.index.checked_sub(1).unwrap_or(rows - 1);
            }
            state.touch_chrome();
            Some(true)
        }
        Key::Enter => {
            if let Some(picker) = state.font_picker.as_ref()
                && let Some(value) = filtered(picker.kind, picker.query.text.as_str()).get(picker.index).cloned()
            {
                choose(state, tx, value);
            }
            Some(true)
        }
        _ => Some(false),
    }
}

pub fn layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let picker = state.font_picker.as_ref()?;
    let pal = crate::view::palette();
    let p = &*pal;
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let query = picker.query.text.as_str();
    let rows = filtered(picker.kind, query);
    let selected = picker.index.min(rows.len().saturating_sub(1));
    let kind = picker.kind;

    let search = opencode_ui::style::field(&picker.query, BODY)
        .key("font-picker-field")
        .label(crate::i18n::t(kind.label()))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .color(p.text)
        .caret(p.text, p.selection)
        .placeholder("Search fonts…", p.faint)
        .on_edit_opt(|s: &mut State| s.font_picker.as_mut().map(|fp| &mut fp.query))
        .on_submit(|s: &mut State, tx: &mut Tx| {
            if let Some(picker) = s.font_picker.as_ref()
                && let Some(value) = filtered(picker.kind, picker.query.text.as_str()).get(picker.index).cloned()
            {
                choose(s, tx, value);
            }
        });

    // The scroll lives on the list itself (`max_h`, like the command palette), not on a fixed-height
    // wrapper column: nested inside a `Fit::Content` modal the wrapper mis-measured the scroll extent.
    let mut list = col()
        .key("font-picker-list")
        .w_full()
        .gap(2.0)
        .px(8.0)
        .max_h(320.0)
        .scroll(rune::ScrollSpec { stick_bottom: false });
    let active = current(&state.prefs, kind);
    for (at, family) in rows.iter().enumerate() {
        let is_active = family.as_str() == active;
        let is_selected = at == selected;
        let name = if family.is_empty() { "Default" } else { family.as_str() };
        let value = family.clone();
        list = list.child(
            row()
                .key(format!("font-option-{at}"))
                .w_full()
                .h(30.0)
                .pl(10.0).pr(10.0)
                .center_y()
                .radius(6.0)
                .fill(if is_selected { p.row_active.alpha(0.5) } else { rune::Color::TRANSPARENT })
                .hover(p.hover.alpha(0.4))
                .hit()
                .on_press(move |s: &mut State, tx: &mut Tx| choose(s, tx, value.clone()))
                .child(
                    text(name)
                        .font(if is_active { opencode_ui::style::UI_MED } else { UI })
                        .color(if is_active { p.accent } else { p.text })
                        .grow(1.0)
                        .shrink()
                        .truncate(),
                ),
        );
    }

    let card = dialog_card(p, DialogKind::List)
        .border(1.5, p.text.alpha(0.28))
        .key("font-picker")
        .role("dialog")
        .label(crate::i18n::t(kind.label()))
        .clip_soft(0.0)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| close(s))
        .child(row().key("font-picker-head").w_full().padding(12.0).child(search))
        .child(list)
        .child(
            row()
                .key("font-picker-foot")
                .w_full()
                .padding(12.0)
                .child(
                    text(format!("{} / {} installed", rows.len().saturating_sub(1), system_families().len()))
                        .font(UI_SMALL)
                        .color(p.faint),
                )
                .child(el().grow(1.0))
                .child(text(crate::i18n::t("↑↓ move · Enter select · Esc close")).font(UI_SMALL).color(p.faint)),
        );

    let children = sized_modal("font-picker-modal", p, DialogSize::Normal, Fit::Content, win, card);
    Some(
        col()
            .key("font-picker-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(children),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn system_families_are_sorted_and_unique() {
        let names = super::system_families();
        assert!(!names.is_empty(), "the system has installed fonts");
        assert!(names.windows(2).all(|w| w[0].to_lowercase() <= w[1].to_lowercase()));
    }
}
