//! Keys the focused control leaves alone.
//!
//! Rune routes a key to the focused field first; whatever it ignores arrives here. Only Escape is
//! bound for now, with pi's own escalation order (see [`crate::pi::escape`]).

use rune::{Key, KeyEvent, Tx};

use crate::pi;
use crate::state::State;

// Client-wide shortcuts (customisable in Settings › Shortcuts) are matched through
// `crate::shortcuts::matches` in `on_capture`, before focused controls see the key.
/// What a key sends to the shell, when the terminal has the keyboard.
fn terminal_bytes(ev: &KeyEvent) -> Option<Vec<u8>> {
    let seq: &[u8] = match &ev.key {
        Key::Text(text) if !ev.mods.ctrl && !ev.mods.cmd => return Some(text.clone().into_bytes()),
        Key::Enter => b"\r",
        Key::Backspace => b"\x7f",
        Key::Tab => b"\t",
        Key::Up => b"\x1b[A",
        Key::Down => b"\x1b[B",
        Key::Right => b"\x1b[C",
        Key::Left => b"\x1b[D",
        Key::Home => b"\x1b[H",
        Key::End => b"\x1b[F",
        Key::Command(c) if ev.mods.ctrl => {
            let byte = (*c as u8) & 0x1f;
            return Some(vec![byte]);
        }
        _ => return None,
    };
    Some(seq.to_vec())
}

pub fn on_capture(state: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // The close dialog is modal: it answers before any global shortcut or field.
    if state.close_prompt.is_some() {
        return crate::tray::close_prompt_keys(state, ev, tx);
    }
    // The shared confirmation card is modal and sits above the terminal: without answering in
    // capture phase, a focused terminal's capture handler would send Enter straight to the shell
    // and swallow Escape as "unfocus terminal" instead of cancelling the card.
    if state.confirm.is_some()
        && let Some(handled) = crate::project_ui::confirm_keys(state, ev, tx)
    {
        return handled;
    }
    // File / definition picker card is modal while open: Esc / ↑ / ↓ / Enter handled here.
    if crate::script_plugin_m4::plugin_dialog_active() {
        return crate::script_plugin_m4::on_plugin_dialog_key(state, ev.key.clone(), tx);
    }
    if state.code_choice_modal.is_some() {
        return crate::code_ref_links::on_modal_key(state, ev, tx);
    }
    // Recording a shortcut in Settings swallows every key: Esc cancels, a usable chord is saved.
    if state.shortcut_recording.is_some() {
        if ev.key == Key::Escape {
            state.shortcut_recording = None;
            state.touch_chrome();
            return true;
        }
        if let Some(id) = state.shortcut_recording.clone()
            && let Some(spec) = crate::shortcuts::from_event(ev)
        {
            crate::shortcuts::assign(state, &id, &spec);
        }
        return true;
    }
    // Palette chord runs early in capture so neither the terminal PTY nor the composer eats it.
    if crate::palette::on_key_capture(state, ev, tx) {
        return true;
    }
    // Ctrl+Shift+T: the terminal panel. Works even with a request up: it is the client's, not the
    // conversation's.
    let is_c = match &ev.key {
        Key::Command(c) => c.eq_ignore_ascii_case(&'c'),
        Key::Text(t) => t.eq_ignore_ascii_case("c") || t == "\u{3}",
        _ => false,
    };
    let copy_chord = (ev.mods.ctrl || ev.mods.cmd) && is_c;
    if state.terminal_open
        && copy_chord
        && let Some(term) = state.terminals.active()
        && let Some(text) = term.selected_text().filter(|t| !t.is_empty())
    {
        tx.copy(text);
        if !ev.mods.shift {
            term.select(terminal::SelectionOp::Clear);
        }
        return true;
    }
    let is_v = match &ev.key {
        Key::Command(c) => c.eq_ignore_ascii_case(&'v'),
        Key::Text(t) => t.eq_ignore_ascii_case("v") || t == "\u{16}",
        _ => false,
    };
    // `El::on_paste` only fires on focused text inputs; with the terminal holding the keyboard,
    // Ctrl+V / Ctrl+Shift+V must read the clipboard explicitly (and never send ^V to readline).
    if state.terminal_open
        && state.terminal_focused
        && (ev.mods.ctrl || ev.mods.cmd)
        && is_v
    {
        tx.read_clipboard(|s: &mut State, content, _tx| {
            let text = content.text();
            if !text.is_empty()
                && let Some(term) = s.terminals.active()
            {
                term.paste(text);
            }
        });
        return true;
    }
    if crate::shortcuts::matches(&state.prefs, ev, "git_panel") {
        crate::git_panel::toggle(state);
        return true;
    }
    if crate::shortcuts::matches(&state.prefs, ev, "file_find") && crate::file_find::active_view(state).is_some() {
        crate::file_find::open(state, false, tx);
        return true;
    }
    if crate::shortcuts::matches(&state.prefs, ev, "file_replace") && crate::file_find::active_view(state).is_some() {
        crate::file_find::open(state, true, tx);
        return true;
    }
    if crate::shortcuts::matches(&state.prefs, ev, "project_search") {
        crate::project_search::open(state, false, tx);
        return true;
    }
    if crate::shortcuts::matches(&state.prefs, ev, "project_replace") {
        crate::project_search::open(state, true, tx);
        return true;
    }
    // F3 / Shift+F3 step matches in the active file find bar, else the project search panel.
    if matches!(ev.key, Key::Function(3)) {
        let forward = !ev.mods.shift;
        let file_open = crate::file_find::active_view(state).is_some_and(|view| view.find.open);
        if file_open {
            crate::file_find::step_from_keys(state, forward, tx);
            return true;
        }
        if state.git_panel.open && state.git_panel.tab == crate::git_panel::Tab::Search {
            crate::project_search::step_match(state, forward, tx);
            return true;
        }
    }
    if ev.key == Key::Enter && ev.mods.ctrl && ev.mods.alt {
        if crate::file_find::active_view(state).is_some_and(|view| view.find.open && view.find.replace_open) {
            crate::file_find::request_replace_all(state);
            return true;
        }
        if state.git_panel.open && state.git_panel.tab == crate::git_panel::Tab::Search {
            crate::project_search::request_replace_all(state, None);
            return true;
        }
    }
    if crate::usage::keys(state, ev, tx) {
        return true;
    }
    if crate::diagnostics::keys(state, ev, tx) {
        return true;
    }
    if crate::session_tree::keys(state, ev, tx) {
        return true;
    }
    if crate::git_history::keys(state, ev, tx) {
        return true;
    }
    if crate::git_ops::keys(state, ev, tx) {
        return true;
    }
    if crate::tasks_ui::keys(state, ev, tx) {
        return true;
    }
    if crate::file_ops::keys(state, ev, tx) {
        return true;
    }
    if let Some(handled) = crate::git_panel::keys(state, ev, tx) {
        return handled;
    }
    if crate::term::keys(state, ev, tx) {
        return true;
    }
    if crate::shortcuts::matches(&state.prefs, ev, "terminal") {
        crate::term::toggle(state);
        return true;
    }
    // The terminal owns the keyboard while it is focused: Escape gives it back, everything a
    // shell understands goes to the PTY, and the rest is swallowed so the composer never sees it.
    if state.terminal_open && state.terminal_focused {
        if ev.key == Key::Escape {
            state.terminal_focused = false;
            state.touch_chrome();
            return true;
        }
        if let Some(bytes) = terminal_bytes(ev)
            && let Some(term) = state.terminals.active()
        {
            let _ = term.write_bytes(&bytes);
        }
        return true;
    }
    if crate::shortcuts::matches(&state.prefs, ev, "open_project") {
        // With a pi request waiting, the request is the task; a folder dialog on top of it is two
        // modals deep.
        if state.dialog.is_none() {
            crate::project_ui::add_project(tx);
            return true;
        }
        return false;
    }
    crate::plugins::shortcut_pressed(state, ev)
}

/// Returns whether the key was consumed.
pub fn on_key(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if state.close_prompt.is_some() {
        return crate::tray::close_prompt_keys(state, ev, _tx);
    }
    if crate::dialog::PermissionAsk::is_open(state) {
        return permission_keys(state, ev, _tx);
    }
    if crate::plugins::keys(state, ev, _tx) {
        return true;
    }
    if crate::ext_ui::keys(state, ev, _tx) {
        return true;
    }
    // A docked request owns the arrows, Enter and Escape while it is up: the reference answers its
    // permission/question dock with the keyboard, and letting those keys fall through would walk
    // the timeline's focus instead.
    // Client-side overlays answer first: they sit above the session, and each owns the arrows.
    if crate::server_ui::modal_keys(state, ev) {
        return true;
    }
    if let Some(handled) = crate::session_menu::rename_keys(state, ev, _tx) {
        return handled;
    }
    if let Some(handled) = crate::trust::keys(state, ev, _tx) {
        return handled;
    }
    // The settings screen is a whole-window layer: Escape leaves it before anything underneath.
    // A confirm card over it (Close project, Remove) answers Escape itself, below.
    if ev.key == Key::Escape && state.remote_docs_open && state.confirm.is_none() {
        state.remote_docs_open = false;
        state.touch_chrome();
        return true;
    }
    if ev.key == Key::Escape && state.settings_page.is_some() && state.confirm.is_none() {
        crate::settings::close(state);
        return true;
    }
    // The remove-from-list card owns Enter and Escape while it is up.
    if let Some(handled) = crate::project_ui::confirm_keys(state, ev, _tx) {
        return handled;
    }
    // Leaving multi-select gives Escape back to the conversation afterwards.
    if ev.key == Key::Escape && state.session_selecting && state.confirm.is_none() {
        state.session_selecting = false;
        state.session_selection.clear();
        state.touch_chrome();
        return true;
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
    if let Some(handled) = crate::font_picker::keys(state, ev, _tx) {
        return handled;
    }
    if let Some(handled) = crate::palette::keys(state, ev, _tx) {
        return handled;
    }

    if ev.key == Key::Escape && crate::file_find::escape(state, _tx) {
        return true;
    }
    if ev.key == Key::Escape && crate::subagents::escape(state) {
        return true;
    }
    if ev.key == Key::Escape && crate::project_search::escape(state, _tx) {
        return true;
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

/// The permission modal's keys: Left/Right (and Up/Down) walk the footer actions, Enter answers
/// the selected one, Escape cancels. Default focus is Deny.
fn permission_keys(state: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(permission) = state
        .dialog
        .as_ref()
        .and_then(|dialog| crate::dialog::PermissionAsk::parse(&dialog.request))
    else {
        return false;
    };
    let options = permission.options.len();
    match ev.key {
        Key::Right | Key::Down if options > 0 => {
            state.menu_index = (state.menu_index + 1) % options;
            state.touch_chrome();
        }
        Key::Left | Key::Up if options > 0 => {
            state.menu_index = state.menu_index.checked_sub(1).unwrap_or(options - 1);
            state.touch_chrome();
        }
        Key::Enter => {
            let slot = state.menu_index.min(options.saturating_sub(1));
            let at = permission.option_for_slot(slot);
            crate::dialog::answer(state, crate::dialog::Answer::Option(at), tx);
        }
        Key::Escape => {
            crate::dialog::answer(state, crate::dialog::Answer::Cancelled, tx);
        }
        _ => return false,
    }
    true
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::state::State;

    fn key(key: Key) -> KeyEvent {
        KeyEvent { key, mods: rune::Mods::default() }
    }

    #[test]
    fn a_focused_terminal_receives_typing_enter_and_arrows_and_escape_gives_it_back() {
        let mut state = State::default();
        state.terminals.new_tab(None, std::sync::Arc::new(|| {}) as rune::Waker).ok();
        assert!(state.terminals.active().is_some(), "a shell");
        state.terminal_open = true;
        state.terminal_focused = true;
        let mut tx = Tx::default();

        assert_eq!(terminal_bytes(&key(Key::Text("ls".into()))), Some(b"ls".to_vec()));
        assert_eq!(terminal_bytes(&key(Key::Enter)), Some(b"\r".to_vec()));
        assert_eq!(terminal_bytes(&key(Key::Backspace)), Some(b"\x7f".to_vec()));
        assert_eq!(terminal_bytes(&key(Key::Up)), Some(b"\x1b[A".to_vec()));
        let ctrl_c = KeyEvent { key: Key::Command('c'), mods: rune::Mods { ctrl: true, ..rune::Mods::default() } };
        assert_eq!(terminal_bytes(&ctrl_c), Some(vec![0x03]));

        assert!(on_capture(&mut state, &key(Key::Escape), &mut tx), "Escape is taken");
        assert!(!state.terminal_focused, "and hands the keyboard back");

        // Unfocused, typing is no longer the terminal's.
        assert!(!on_capture(&mut state, &key(Key::Text("x".into())), &mut tx));
    }

    #[test]
    fn permission_actions_move_horizontally_and_default_to_deny() {
        let title = format!(
            "Allow shell command?\npi-rune:permission:v1\n{}",
            serde_json::json!({"kind":"shell","tool":"bash","workspace":"/ws","command":"ls"})
        );
        let request = pi_protocol::ui::UiRequest::from_value(&serde_json::json!({
            "type":"extension_ui_request","id":"p1","method":"select","title":title,
            "options":["Allow once","Allow for this session","Always allow","Deny"]
        }))
        .unwrap();
        let mut state = State::default();
        state.dialog = Some(crate::state::Dialog {
            request,
            answer: rune::TextEdit::default(),
            typing: false,
            rich: None,
        });
        let mut tx = Tx::default();
        assert_eq!(state.menu_index, 0, "slot 0 is Deny on the permission card");
        assert!(on_key(&mut state, &key(Key::Right), &mut tx));
        assert_eq!(state.menu_index, 1, "Right moves to Always allow");
        assert!(on_key(&mut state, &key(Key::Left), &mut tx));
        assert_eq!(state.menu_index, 0);
        assert!(on_key(&mut state, &key(Key::Escape), &mut tx));
        assert!(state.dialog.is_none(), "Escape cancels");
    }

    #[test]
    fn palette_ctrl_k_toggles_even_with_terminal_focused_and_supports_alias() {
        let mut state = State::default();
        state.terminal_open = true;
        state.terminal_focused = true;
        let ctrl_k = KeyEvent {
            key: Key::Command('k'),
            mods: rune::Mods { ctrl: true, ..rune::Mods::default() },
        };
        let mut tx = Tx::default();
        assert!(on_capture(&mut state, &ctrl_k, &mut tx), "Ctrl+K captured before terminal");
        assert!(state.palette.is_some(), "palette opened by Ctrl+K");
        assert!(on_capture(&mut state, &ctrl_k, &mut tx), "second Ctrl+K captured");
        assert!(state.palette.is_none(), "second Ctrl+K toggles palette closed");

        let ctrl_shift_p = KeyEvent {
            key: Key::Command('P'),
            mods: rune::Mods { ctrl: true, shift: true, ..rune::Mods::default() },
        };
        assert!(on_capture(&mut state, &ctrl_shift_p, &mut tx));
        assert!(state.palette.is_some(), "legacy Ctrl+Shift+P alias also opens palette");
    }
}

