//! Keys the focused control leaves alone.
//!
//! Rune routes a key to the focused field first; whatever it ignores arrives here. Only Escape is
//! bound for now, with pi's own escalation order (see [`crate::pi::escape`]).

use rune::{Key, KeyEvent, Tx};

use crate::pi;
use crate::state::State;

/// Window-wide chords, heard before anything that has focus.
///
/// Two of them today: Ctrl+O adds a project, and the rest is the palette's (⌘K / ⇧⌘P). Capture
/// phase matters for both — the composer holds focus almost all the time, and a text field would
/// otherwise swallow the chord.
pub fn on_capture(state: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.is_command('o') {
        // With a pi request waiting, the request is the task; a folder dialog on top of it is two
        // modals deep.
        if state.dialog.is_none() {
            crate::project_ui::add_project(tx);
            return true;
        }
        return false;
    }
    crate::palette::on_key_capture(state, ev, tx)
}

/// Returns whether the key was consumed.
pub fn on_key(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    // A docked request owns the arrows, Enter and Escape while it is up: the reference answers its
    // permission/question dock with the keyboard, and letting those keys fall through would walk
    // the timeline's focus instead.
    // Client-side overlays answer first: they sit above the session, and each owns the arrows.
    if let Some(handled) = crate::session_menu::rename_keys(state, ev, _tx) {
        return handled;
    }
    // The settings screen is a whole-window layer: Escape leaves it before anything underneath.
    // A confirm card over it (Close project, Remove) answers Escape itself, below.
    if ev.key == Key::Escape && state.settings_page.is_some() && state.confirm.is_none() {
        crate::settings::close(state);
        return true;
    }
    // The remove-from-list card owns Enter and Escape while it is up.
    if let Some(handled) = crate::project_ui::confirm_keys(state, ev, _tx) {
        return handled;
    }
    // A drawer covers the conversation: closing it comes before interrupting the turn.
    if ev.key == Key::Escape && state.sidebar_open {
        state.sidebar_open = false;
        state.touch_chrome();
        return true;
    }
    // A persistent notice takes Escape before the session does: it is the closest thing with
    // focus, and dismissing it must not also interrupt a running turn.
    if opencode_ui::toast::key(state, ev, _tx) {
        return true;
    }
    // An open context menu owns the arrows, Enter and Escape (the reference's own key handling).
    if opencode_ui::popup::key(state, ev, _tx) {
        return true;
    }

    // The palette, when it is open, owns the arrows and Escape: it sits above everything but a
    // pi request, and ⌘K never opens one over a request.
    if let Some(handled) = crate::palette::keys(state, ev, _tx) {
        return handled;
    }

    if let Some(handled) = dock_keys(state, ev, _tx) {
        return handled;
    }

    // A bare Escape only: with a modifier it belongs to whatever shortcut system lands later.
    if ev.key == Key::Escape && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift {
        // A docked request is waiting on an answer: Escape dismisses it, as a modal's would.
        if state.dialog.as_ref().is_some_and(|d| crate::dialog::docked(&d.request)) {
            crate::dialog::answer(state, crate::dialog::Answer::Cancelled, _tx);
            return true;
        }
        return pi::escape(state);
    }
    false
}

/// The docked request's own keys: `↑↓` move, `Enter` answers the lit option (or allows), `Escape`
/// cancels. `None` when no docked request is up, so the caller carries on.
fn dock_keys(state: &mut State, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    // A rich question (single/multi/text, optionally with a field): rows move with the arrows,
    // Space ticks, Enter sends, Escape cancels. While the field has the caret it keeps its keys,
    // except Escape, which cancels the request as usual.
    if state.dialog.as_ref().is_some_and(|d| d.rich.is_some()) {
        return rich_keys(state, ev, tx);
    }

    let (options, select, typing) = {
        let dialog = state.dialog.as_ref()?;
        if !crate::dialog::docked(&dialog.request) {
            return None;
        }
        let typing = dialog.typing;
        match &dialog.request.body {
            pi_protocol::ui::UiBody::Select { options, .. } => (options.len(), true, typing),
            _ => (0, false, typing),
        }
    };

    // While the field is up it owns the keys: the text field handles Enter itself, and Escape
    // goes back to the list rather than cancelling the whole request.
    if typing {
        if ev.key == Key::Escape {
            crate::dialog::answer(state, crate::dialog::Answer::Back, tx);
            return Some(true);
        }
        return None;
    }

    match ev.key {
        Key::Down if select && options > 0 => {
            state.menu_index = (state.menu_index + 1) % options;
            state.touch_chrome();
            Some(true)
        }
        Key::Up if select && options > 0 => {
            state.menu_index = state.menu_index.checked_sub(1).unwrap_or(options - 1);
            state.touch_chrome();
            Some(true)
        }
        Key::Enter => {
            let answer = if select {
                crate::dialog::Answer::Option(state.menu_index.min(options.saturating_sub(1)))
            } else {
                crate::dialog::Answer::Confirmed(true)
            };
            crate::dialog::answer(state, answer, tx);
            Some(true)
        }
        Key::Escape => {
            crate::dialog::answer(state, crate::dialog::Answer::Cancelled, tx);
            Some(true)
        }
        _ => None,
    }
}

/// The rich question's keys: arrows move the lit row, Space ticks it, Enter sends, Escape cancels.
fn rich_keys(state: &mut State, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    let rows = state
        .dialog
        .as_ref()
        .and_then(|dialog| dialog.rich.as_ref())
        .map_or(0, |rich| rich.options.len());

    match ev.key {
        Key::Escape => {
            crate::dialog::answer(state, crate::dialog::Answer::Cancelled, tx);
            Some(true)
        }
        Key::Down if rows > 0 => {
            state.menu_index = (state.menu_index + 1) % rows;
            state.touch_chrome();
            Some(true)
        }
        Key::Up if rows > 0 => {
            state.menu_index = state.menu_index.checked_sub(1).unwrap_or(rows - 1);
            state.touch_chrome();
            Some(true)
        }
        Key::Text(ref typed) if typed == " " && rows > 0 => {
            let at = state.menu_index.min(rows - 1);
            if let Some(rich) = state.dialog.as_mut().and_then(|dialog| dialog.rich.as_mut()) {
                rich.toggle(at);
            }
            state.touch_chrome();
            Some(true)
        }
        Key::Enter if rows > 0 => {
            // A single-choice question picks the lit row if nothing is ticked yet; a multi one
            // sends exactly what is ticked.
            let at = state.menu_index.min(rows - 1);
            if let Some(rich) = state.dialog.as_mut().and_then(|dialog| dialog.rich.as_mut())
                && rich.kind == crate::dialog::RichKind::Single
                && rich.selected.is_empty()
            {
                rich.toggle(at);
            }
            crate::dialog::answer(state, crate::dialog::Answer::Submit, tx);
            Some(true)
        }
        _ => None,
    }
}
