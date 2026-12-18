//! In-file find / replace for the file viewer (modal and main-window tabs).
//!
//! Uses opencode-rune's `opencode_ui::find_bar` button chrome and match semantics from
//! [`crate::text_search`]; the replace row is an extension of the same 28 pt bar. Matches are
//! painted with the code editor's `TextHighlight`s and navigation selects the active match.

use opencode_ui::find_bar::{close_button_shell, step_button_shell};
use opencode_ui::palette::{Elevate, Pal};
use opencode_ui::style::{UI, UI_SMALL};
use opencode_ui::widgets::LABEL;
use rune::{El, Key, KeyEvent, TextEdit, TextHighlight, Tx, col, row, text};


use crate::file_viewer::{FileView, Kind};
use crate::state::State;
use serde_json::json;
use crate::text_search::{Match, Matcher, Options};

#[derive(Clone, Debug, Default)]
pub struct FileFindState {
    pub open: bool,
    pub replace_open: bool,
    pub query: TextEdit,
    pub replacement: TextEdit,
    pub regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub matches: Vec<Match>,
    pub active: usize,
    pub error: Option<String>,
    /// After selecting a match, focus the editor for one frame to reveal the caret, then return
    /// keyboard focus to the find field.
    pub refocus: bool,
}


impl FileFindState {
    fn options(&self) -> Options {
        Options { regex: self.regex, case_sensitive: self.case_sensitive, whole_word: self.whole_word }
    }

    fn reset_matches(&mut self) {
        self.matches.clear();
        self.active = 0;
        self.error = None;
    }
}

pub fn active_view_mut(state: &mut State) -> Option<&mut FileView> {
    if let Some(at) = state.active_file
        && let Some(view) = state.open_files.get_mut(at)
    {
        return Some(view);
    }
    state.file_view.as_mut()
}

pub fn active_view(state: &State) -> Option<&FileView> {
    if let Some(at) = state.active_file
        && let Some(view) = state.open_files.get(at)
    {
        return Some(view);
    }
    state.file_view.as_ref()
}

fn view_for_rel_mut<'a>(state: &'a mut State, rel: &str) -> Option<&'a mut FileView> {
    if let Some(at) = state.active_file
        && state.open_files.get(at).is_some_and(|v| v.rel == rel)
    {
        return state.open_files.get_mut(at);
    }
    if state.file_view.as_ref().is_some_and(|v| v.rel == rel) {
        return state.file_view.as_mut();
    }
    if let Some(at) = state.open_files.iter().position(|v| v.rel == rel) {
        return state.open_files.get_mut(at);
    }
    state.file_view.as_mut().filter(|v| v.rel == rel)
}

/// Recomputes matches for the current query/options against the editor buffer.
pub fn refresh(view: &mut FileView) {
    let find = &mut view.find;
    find.reset_matches();
    if !find.open || find.query.text.is_empty() {
        return;
    }
    match Matcher::new(&find.query.text, find.options()) {
        Ok(matcher) => {
            find.matches = matcher.find_all(&view.edit.text, 20_000);
            if find.matches.is_empty() {
                find.active = 0;
            } else {
                find.active = find.active.min(find.matches.len() - 1);
            }
        }
        Err(err) => {
            find.error = (!err.is_empty()).then_some(err);
        }
    }
}

fn refresh_active(state: &mut State) {
    if let Some(view) = active_view_mut(state) {
        refresh(view);
    }
}

/// Opens Ctrl+F / Ctrl+H in the active file viewer. Preview modes switch to Source first.
pub fn open(state: &mut State, replace: bool, tx: &mut Tx) {
    let Some(view) = active_view_mut(state) else { return };
    if matches!(view.kind, Kind::Image | Kind::Binary) || view.large_lines.is_some() {
        return;
    }
    if matches!(view.kind, Kind::Markdown | Kind::Csv) && view.preview {
        view.preview = false;
    }
    let seed = {
        let (a, b) = (view.edit.anchor, view.edit.focus);
        let (a, b) = (a.min(b), a.max(b));
        if a < b {
            view.edit.text.get(a..b).filter(|s| !s.contains('\n') && s.len() <= 200).map(str::to_owned)
        } else {
            None
        }
    };
    view.find.open = true;
    view.find.replace_open = replace;
    view.find.refocus = false;
    if let Some(seed) = seed {
        view.find.query = TextEdit::new(seed);
        view.find.active = 0;
    }
    refresh(view);
    tx.instant();
    tx.focus("file-find-input", true);
    state.touch_chrome();
}

fn close_active(state: &mut State, tx: &mut Tx) {
    if let Some(view) = active_view_mut(state) {
        view.find.open = false;
        view.find.replace_open = false;
        view.find.reset_matches();
        view.find.refocus = false;
    }
    tx.focus("input", true);
    state.touch_chrome();
}

fn step_view(view: &mut FileView, forward: bool, tx: &mut Tx) -> bool {
    let len = view.find.matches.len();
    if len == 0 {
        return false;
    }
    let active = view.find.active.min(len - 1);
    let next = if forward { (active + 1) % len } else { (active + len - 1) % len };
    view.find.active = next;
    let m = view.find.matches[next];
    let len_text = view.edit.text.len();
    view.edit.set_selection(m.start.min(len_text), m.end.min(len_text));
    view.find.refocus = true;
    tx.focus("input", true);
    true
}

fn step_active(state: &mut State, forward: bool, tx: &mut Tx) {
    if let Some(view) = active_view_mut(state) {
        step_view(view, forward, tx);
    }
    state.touch_chrome();
}

/// Global F3 / Shift+F3 entry for the open file find bar.
pub fn step_from_keys(state: &mut State, forward: bool, tx: &mut Tx) {
    step_active(state, forward, tx);
}

fn replace_current_view(view: &mut FileView) -> Option<usize> {
    let matcher = Matcher::new(&view.find.query.text, view.find.options()).ok()?;
    let m = *view.find.matches.get(view.find.active)?;
    let (next, inserted) = matcher.replace_at(&view.edit.text, m, &view.find.replacement.text)?;
    view.edit.replace_text(next);
    refresh(view);
    if !view.find.matches.is_empty() {
        let from = m.start.saturating_add(inserted);
        let at = view.find.matches.partition_point(|candidate| candidate.start < from);
        view.find.active = at % view.find.matches.len();
        let active = view.find.matches[view.find.active];
        let len = view.edit.text.len();
        view.edit.set_selection(active.start.min(len), active.end.min(len));
    }
    Some(1)
}

fn replace_current_active(state: &mut State) -> Option<usize> {
    active_view_mut(state).and_then(replace_current_view)
}

fn replace_all_view(view: &mut FileView) -> Option<usize> {
    let matcher = Matcher::new(&view.find.query.text, view.find.options()).ok()?;
    let (next, count) = matcher.replace_all(&view.edit.text, &view.find.replacement.text);
    if count > 0 {
        view.edit.replace_text(next);
        refresh(view);
        if !view.find.matches.is_empty() {
            view.find.active = 0;
            let m = view.find.matches[0];
            let len = view.edit.text.len();
            view.edit.set_selection(m.start.min(len), m.end.min(len));
        }
    }
    Some(count)
}

/// Confirmation-aware Replace All for the active file (`FileReplaceAll`).
pub fn request_replace_all(state: &mut State) {
    let (rel, matches) = {
        let Some(view) = active_view(state) else { return };
        if !view.find.open || view.find.matches.is_empty() {
            return;
        }
        (view.rel.clone(), view.find.matches.len())
    };
    if state.skip_replace_all_confirm {
        replace_all_for(state, &rel);
        return;
    }
    state.confirm_remember = false;
    state.confirm = Some(crate::state::Confirm {
        title: "Replace all matches in this file?".to_owned(),
        subject: rel.clone(),
        detail: format!("{} {}", crate::i18n::tf("Matches", &matches.to_string()), crate::i18n::t("will be replaced")),
        note: "You can still undo with Ctrl+Z or save with Ctrl+S.".to_owned(),
        ok: "Replace all".to_owned(),
        danger: true,
        action: crate::state::ConfirmAction::FileReplaceAll(rel),
    });
    state.touch_chrome();
}

/// Applies in-file Replace All for `rel` (called after confirmation or when skipped).
pub fn replace_all_for(state: &mut State, rel: &str) {
    let count = view_for_rel_mut(state, rel).and_then(replace_all_view).unwrap_or(0);
    if count > 0 {
        state.note_said("Search replace", format!("Replaced {count} matches in {rel}"));
    }
    state.touch_chrome();
}

/// Populates a file's find bar from a project-search result and positions it at the match.
pub fn from_project(view: &mut FileView, query: &str, options: Options, replacement: &str, start: usize, end: usize) {
    if matches!(view.kind, Kind::Markdown | Kind::Csv) && view.preview {
        view.preview = false;
    }
    view.find.open = true;
    view.find.query = TextEdit::new(query.to_owned());
    view.find.replacement = TextEdit::new(replacement.to_owned());
    view.find.regex = options.regex;
    view.find.case_sensitive = options.case_sensitive;
    view.find.whole_word = options.whole_word;
    view.find.active = 0;
    refresh(view);
    if let Some(at) = view.find.matches.iter().position(|m| m.start == start && m.end == end) {
        view.find.active = at;
    } else if let Some(at) = view.find.matches.iter().position(|m| m.start == start) {
        view.find.active = at;
    }
}

/// Paints all visible matches (active match stronger) in the code editor.
pub fn highlights(view: &FileView, p: &Pal) -> Vec<TextHighlight> {
    if !view.find.open || view.find.matches.is_empty() {
        return Vec::new();
    }
    let normal = p.accent.alpha(0.20);
    let active_bg = p.accent.alpha(0.40);
    view.find
        .matches
        .iter()
        .enumerate()
        .take(5_000)
        .filter(|(_, m)| m.end > m.start)
        .map(|(index, m)| {
            let range = m.start.min(view.edit.text.len())..m.end.min(view.edit.text.len());
            let hl = TextHighlight::new(range, if index == view.find.active { active_bg } else { normal });
            if index == view.find.active {
                hl.ring(p.accent, 1.0).radius(2.0)
            } else {
                hl
            }
        })
        .collect()
}

fn toggle_button(p: &Pal, key: &str, label: &str, help: &str, active: bool) -> El {
    row()
        .key(key)
        .role("button")
        .label(help.to_owned())
        .help(help.to_owned())
        .h(22.0)
        .px(5.0)
        .center_y()
        .radius(4.0)
        .fill(if active { p.accent.alpha(0.16) } else { rune::Color::TRANSPARENT })
        .border(1.0, if active { p.accent.alpha(0.35) } else { p.border.alpha(0.5) })
        .hover(p.hover)
        .hit()
        .child(text(label.to_owned()).font(LABEL).color(if active { p.accent } else { p.muted }))
}

fn toolbar_button(p: &Pal, key: &str, label: &str, enabled: bool, primary: bool) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .h(22.0)
        .px(7.0)
        .center_y()
        .radius(4.0)
        .fill(if primary {
            if enabled { p.accent.alpha(0.18) } else { p.accent.alpha(0.07) }
        } else if enabled {
            p.layer2.alpha(0.55)
        } else {
            p.layer2.alpha(0.25)
        })
        .hover(if enabled { p.hover } else { rune::Color::TRANSPARENT })
        .hit()
        .child(text(label.to_owned()).font(UI_SMALL).color(if primary && enabled { p.accent } else if enabled { p.text } else { p.faint }))
}

/// The floating find/replace bar over the active file editor.
pub fn bar(view: &FileView, p: &Pal) -> Option<El> {
    let find = &view.find;
    if !find.open {
        return None;
    }
    let has_matches = !find.matches.is_empty();
    let count = if find.error.is_some() {
        crate::i18n::t("Invalid regex")
    } else if find.query.text.is_empty() {
        String::new()
    } else if has_matches {
        format!("{}/{}", find.active.min(find.matches.len() - 1) + 1, find.matches.len())
    } else {
        "0/0".to_owned()
    };
    let field = opencode_ui::style::field(&find.query, UI)
        .key("file-find-input")
        .label(crate::i18n::t("Find in file"))
        .single_line()
        .truncate_fade()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .color(p.text)
        .caret(p.text, p.selection)
        .placeholder(crate::i18n::t("Find…"), p.faint)
        .on_edit_opt(|s: &mut State| active_view_mut(s).map(|v| &mut v.find.query))
        .on_input_change(|s: &mut State, _tx: &mut Tx| {
            refresh_active(s);
            s.touch_chrome();
        })
        .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                close_active(s, tx);
                return true;
            }
            if ev.key == Key::Enter {
                step_active(s, !ev.mods.shift, tx);
                return true;
            }
            false
        });

    let mut find_row = row()
        .key("file-find-row")
        .w_full()
        .gap(5.0)
        .center_y()
        .child(rune::icon(&rune_theme_opencode::icons::MAGNIFYING_GLASS, 14.0).color(p.icon_muted))
        .child(field)
        .child(toggle_button(p, "file-find-case", "Aa", crate::i18n::t("Match case").as_str(), find.case_sensitive)
            .on_press(|s: &mut State| {
                if let Some(v) = active_view_mut(s) {
                    v.find.case_sensitive = !v.find.case_sensitive;
                    refresh(v);
                }
                s.touch_chrome();
            }))
        .child(toggle_button(p, "file-find-regex", ".*", crate::i18n::t("Use regular expression").as_str(), find.regex)
            .on_press(|s: &mut State| {
                if let Some(v) = active_view_mut(s) {
                    v.find.regex = !v.find.regex;
                    refresh(v);
                }
                s.touch_chrome();
            }))
        .child(toggle_button(p, "file-find-word", "Ab", crate::i18n::t("Match whole word").as_str(), find.whole_word)
            .on_press(|s: &mut State| {
                if let Some(v) = active_view_mut(s) {
                    v.find.whole_word = !v.find.whole_word;
                    refresh(v);
                }
                s.touch_chrome();
            }));
    if !count.is_empty() {
        let mut count_el = text(count).font(LABEL).color(if find.error.is_some() { p.danger } else { p.muted });
        if let Some(err) = find.error.as_deref() {
            count_el = count_el.help(format!("{}: {err}", crate::i18n::t("Invalid regex")));
        }
        find_row = find_row.child(count_el.key("file-find-count"));
    }
    let prev = step_button_shell(p, "file-find", true, has_matches);
    let prev = if has_matches {
        prev.on_press(|s: &mut State, tx: &mut Tx| step_active(s, false, tx))
    } else {
        prev
    };
    let next = step_button_shell(p, "file-find", false, has_matches);
    let next = if has_matches {
        next.on_press(|s: &mut State, tx: &mut Tx| step_active(s, true, tx))
    } else {
        next
    };
    let close = close_button_shell(p, "file-find").on_press(|s: &mut State, tx: &mut Tx| close_active(s, tx));
    find_row = find_row.child(prev).child(next).child(close);

    let replace_fields = find.replace_open.then(|| {
        let field = opencode_ui::style::field(&find.replacement, UI)
            .key("file-replace-input")
            .label(crate::i18n::t("Replace with"))
            .single_line()
            .truncate_fade()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .color(p.text)
            .caret(p.text, p.selection)
            .placeholder(crate::i18n::t("Replace with…"), p.faint)
            .on_edit_opt(|s: &mut State| active_view_mut(s).map(|v| &mut v.find.replacement))
            .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
                if ev.key == Key::Escape {
                    close_active(s, tx);
                    return true;
                }
                if ev.key == Key::Enter {
                    if replace_current_active(s).is_some() {
                        step_active(s, true, tx);
                    } else {
                        state_note_no_match(s);
                    }
                    return true;
                }
                false
            });
        row()
            .key("file-replace-row")
            .w_full()
            .gap(5.0)
            .center_y()
            .child(text("⇄").font(UI_SMALL).color(p.faint))
            .child(field)
            .child(
                toolbar_button(p, "file-replace-current", &crate::i18n::t("Replace"), has_matches, false).on_press(
                    |s: &mut State, tx: &mut Tx| {
                        if replace_current_active(s).is_some() {
                            step_active(s, true, tx);
                        } else {
                            state_note_no_match(s);
                        }
                    },
                ),
            )
            .child(
                toolbar_button(p, "file-replace-all", &crate::i18n::t("Replace all"), has_matches, true)
                    .on_press(|s: &mut State, _tx: &mut Tx| request_replace_all(s)),
            )
    });

    let mut bar_col = col()
        .key("file-find")
        .pin(None, Some(8.0), Some(8.0), None)
        .w(if find.replace_open { 456.0 } else { 344.0 })
        .padding(5.0)
        .gap(4.0)
        .radius(8.0)
        .fill(p.bg_base)
        .elevate(p.floating)
        .child(find_row);
    if let Some(row) = replace_fields {
        bar_col = bar_col.child(row);
    }
    Some(bar_col)
}

fn state_note_no_match(state: &mut State) {
    state.note_said("No matches", crate::i18n::t("No matches"));
}

/// Wraps the editor surface with its floating find bar.
pub fn wrap(content: El, bar: Option<El>) -> El {
    match bar {
        Some(bar) => col()
            .key("file-find-host")
            .w_full()
            .h_full()
            .shrink()
            .min_h(0.0)
            .child(content)
            .child(bar),
        None => content,
    }
}

/// Escape closes an open file find bar before the session interrupt runs.
pub fn escape(state: &mut State, tx: &mut Tx) -> bool {
    if active_view(state).is_some_and(|view| view.find.open) {
        close_active(state, tx);
        true
    } else {
        false
    }
}

/// Clears any pending focus hand-back; returns whether the find input should be refocused.
pub fn take_refocus(state: &mut State) -> bool {
    let view = if let Some(at) = state.active_file {
        state.open_files.get_mut(at)
    } else {
        state.file_view.as_mut()
    };
    if let Some(view) = view
        && view.find.open
        && view.find.refocus
    {
        view.find.refocus = false;
        return true;
    }
    false
}

/// Selecting a match in the editor should also paint the match highlight even before refresh.
pub fn mark_selected(state: &mut State, start: usize, end: usize) {
    if let Some(view) = active_view_mut(state)
        && let Some(at) = view.find.matches.iter().position(|m| m.start == start && m.end == end)
    {
        view.find.active = at;
    }
}

/// Small helper for tests and project jump: selection range in the active file.
pub fn active_selection(state: &State) -> Option<(usize, usize)> {
    active_view(state).map(|view| {
        let (a, b) = (view.edit.anchor, view.edit.focus);
        (a.min(b), a.max(b))
    })
}

/// Sets the active match index by byte range (used after project-search jumps).
pub fn select_range_in_active(state: &mut State, start: usize, end: usize) {
    let Some(view) = active_view_mut(state) else { return };
    view.find.open = true;
    refresh(view);
    if let Some(at) = view.find.matches.iter().position(|m| m.start == start && m.end == end) {
        view.find.active = at;
    } else if let Some(at) = view.find.matches.iter().position(|m| m.start >= start) {
        view.find.active = at;
    }
    let len = view.edit.text.len();
    view.edit.set_selection(start.min(len), end.min(len));
}

/// Test/helper JSON summary of the active find state.
pub fn debug_state(state: &State) -> serde_json::Value {
    let Some(view) = active_view(state) else { return json!({}) };
    json!({
        "open": view.find.open,
        "replace_open": view.find.replace_open,
        "query": view.find.query.text,
        "matches": view.find.matches.len(),
        "active": view.find.active,
        "error": view.find.error,
        "highlights": highlights(view, &opencode_ui::palette::pal(true)).len(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::file_viewer::FileView;

    fn view(text: &str) -> FileView {
        let mut v = FileView {
            rel: "a.rs".into(),
            abs: "/tmp/a.rs".into(),
            kind: Kind::Text,
            edit: TextEdit::new(text),
            saved_text: text.to_owned(),
            preview: false,
            image: None,
            bytes: text.len(),
            large_lines: None,
            large_rev: 0,
            find: FileFindState::default(),
            scroll_y: rune::Live::new(0.0),
            drag_anchor: None,
            scroll_hit_needs_correction: false,
            click_run: None,
            disk_stamp: None,
        };
        v.find = FileFindState { open: true, query: TextEdit::new("match"), replacement: TextEdit::new("done"), ..Default::default() };
        refresh(&mut v);
        v
    }

    #[test]
    fn finds_steps_and_replaces_in_file() {
        let mut v = view("match one\nmatch two\n");
        assert_eq!(v.find.matches.len(), 2);
        assert_eq!(v.find.matches[0], Match { start: 0, end: 5 });
        assert_eq!(replace_current_view(&mut v), Some(1));
        assert!(v.edit.text.starts_with("done one"));
        assert!(v.is_dirty());
        let mut v = view("foo=1 foo=2");
        v.find.query = TextEdit::new(r"foo=(\d)");
        v.find.replacement = TextEdit::new("bar:$1");
        v.find.regex = true;
        refresh(&mut v);
        assert_eq!(replace_all_view(&mut v), Some(2));
        assert_eq!(v.edit.text, "bar:1 bar:2");
        assert_eq!(v.find.matches.len(), 0);
    }

    #[test]
    fn highlights_only_visible_ranges_and_errors_are_inline() {
        let mut v = view("match match");
        let p = opencode_ui::palette::pal(true);
        assert_eq!(highlights(&v, &p).len(), 2);
        v.find.query = TextEdit::new("(");
        v.find.regex = true;
        refresh(&mut v);
        assert!(v.find.error.is_some());
        assert!(highlights(&v, &p).is_empty());
    }

    #[test]
    fn project_seed_sets_query_options_and_active_match() {
        let mut v = view("x\nneedle here\n");
        v.find.open = false;
        from_project(
            &mut v,
            "needle",
            Options { regex: false, case_sensitive: true, whole_word: true },
            "pin",
            2,
            8,
        );
        assert!(v.find.open);
        assert_eq!(v.find.active, 0);
        assert_eq!(v.find.matches.len(), 1);
        assert!(v.find.case_sensitive && v.find.whole_word && !v.find.regex);
    }
}
