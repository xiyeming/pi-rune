//! Customisable window-wide keyboard shortcuts.
//!
//! Bindings are stored in `settings.json` under `shortcuts` as canonical strings such as
//! `ctrl+shift+p`; the capture handler records a chord, swaps it with any other action already
//! holding it, and the capture-phase matcher consults these bindings instead of hardcoded keys.

use rune::{Key, KeyEvent};

use crate::settings::Prefs;
use crate::state::State;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Action {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub default: &'static str,
}

pub const ACTIONS: &[Action] = &[
    Action {
        id: "open_project",
        label: "Open project",
        description: "Choose a folder; its sessions load with it.",
        default: "ctrl+o",
    },
    Action {
        id: "palette",
        label: "Command palette",
        description: "Everything the client can do and every pi command.",
        default: "ctrl+shift+p",
    },
    Action {
        id: "terminal",
        label: "Terminal panel",
        description: "Show or hide the integrated terminal.",
        default: "ctrl+shift+t",
    },
    Action {
        id: "git_panel",
        label: "Files & Git panel",
        description: "Show or hide the right-hand changes and files panel.",
        default: "ctrl+shift+g",
    },
];

pub fn action(id: &str) -> Option<&'static Action> {
    ACTIONS.iter().find(|action| action.id == id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: char,
}

/// Parses a canonical binding (`ctrl+shift+p`), accepting friendlier aliases too.
pub fn parse(spec: &str) -> Option<Binding> {
    let mut ctrl = false;
    let mut shift = false;
    let mut alt = false;
    let mut key = None;
    for part in spec.split('+') {
        match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "cmd" | "command" | "meta" => ctrl = true,
            "shift" => shift = true,
            "alt" | "option" => alt = true,
            other if other.chars().count() == 1 => {
                let ch = other.chars().next()?;
                if ch.is_ascii_alphanumeric() {
                    key = Some(ch.to_ascii_lowercase());
                }
            }
            _ => {}
        }
    }
    let key = key?;
    if !ctrl && !alt {
        return None;
    }
    Some(Binding { ctrl, shift, alt, key })
}

pub fn display(spec: &str) -> String {
    let Some(binding) = parse(spec) else {
        return spec.to_owned();
    };
    let mut parts = Vec::new();
    if binding.ctrl {
        parts.push("Ctrl".to_owned());
    }
    if binding.alt {
        parts.push("Alt".to_owned());
    }
    if binding.shift {
        parts.push("Shift".to_owned());
    }
    parts.push(binding.key.to_ascii_uppercase().to_string());
    parts.join("+")
}

/// The effective binding for an action (override or default).
pub fn binding(prefs: &Prefs, id: &str) -> String {
    prefs
        .shortcuts
        .get(id)
        .cloned()
        .unwrap_or_else(|| action(id).map(|action| action.default).unwrap_or("").to_owned())
}

pub fn matches(prefs: &Prefs, ev: &KeyEvent, id: &str) -> bool {
    let Some(binding) = parse(&binding(prefs, id)) else {
        return false;
    };
    let ctrl = ev.mods.ctrl || ev.mods.cmd;
    if ctrl != binding.ctrl || ev.mods.shift != binding.shift || ev.mods.alt != binding.alt {
        return false;
    }
    match &ev.key {
        Key::Command(c) => c.eq_ignore_ascii_case(&binding.key),
        Key::Text(text) => {
            text.chars().count() == 1
                && text.chars().next().is_some_and(|c| c.eq_ignore_ascii_case(&binding.key))
        }
        _ => false,
    }
}

/// Builds a canonical binding from a recorded press, or `None` for an unusable chord.
pub fn from_event(ev: &KeyEvent) -> Option<String> {
    let ctrl = ev.mods.ctrl || ev.mods.cmd;
    if !ctrl && !ev.mods.alt {
        return None;
    }
    let key = match &ev.key {
        Key::Command(c) => *c,
        Key::Text(text) if text.chars().count() == 1 => text.chars().next()?,
        _ => return None,
    };
    if !key.is_ascii_alphanumeric() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    if ctrl {
        parts.push("ctrl".to_owned());
    }
    if ev.mods.alt {
        parts.push("alt".to_owned());
    }
    if ev.mods.shift {
        parts.push("shift".to_owned());
    }
    parts.push(key.to_ascii_lowercase().to_string());
    Some(parts.join("+"))
}

fn set_raw(prefs: &mut Prefs, id: &str, spec: &str) {
    let default = action(id).map(|action| action.default).unwrap_or("");
    if spec == default {
        prefs.shortcuts.remove(id);
    } else {
        prefs.shortcuts.insert(id.to_owned(), spec.to_owned());
    }
}

/// Applies a binding to `prefs`; if another action already holds it, the two swap.
pub fn apply_binding(prefs: &mut Prefs, id: &str, spec: &str) {
    if parse(spec).is_none() {
        return;
    }
    let old = binding(prefs, id);
    if let Some(other) = ACTIONS
        .iter()
        .find(|other| other.id != id && binding(prefs, other.id) == spec)
    {
        let other_id = other.id;
        set_raw(prefs, other_id, &old);
    }
    set_raw(prefs, id, spec);
}

/// Assigns a recorded binding and persists it.
pub fn assign(state: &mut State, id: &str, spec: &str) {
    state.shortcut_recording = None;
    apply_binding(&mut state.prefs, id, spec);
    crate::settings::save_prefs(state);
    state.touch_chrome();
}

/// Restores an action's default binding.
pub fn reset(state: &mut State, id: &str) {
    state.prefs.shortcuts.remove(id);
    state.shortcut_recording = None;
    crate::settings::save_prefs(state);
    state.touch_chrome();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(c: char, ctrl: bool, shift: bool) -> KeyEvent {
        KeyEvent {
            key: Key::Command(c),
            mods: rune::Mods { ctrl, shift, ..rune::Mods::default() },
        }
    }

    #[test]
    fn parses_displays_and_matches_bindings() {
        assert_eq!(display("ctrl+shift+p"), "Ctrl+Shift+P");
        assert_eq!(display("ctrl+o"), "Ctrl+O");
        assert!(parse("p").is_none(), "needs a modifier");
        let prefs = Prefs::default();
        assert!(matches(&prefs, &chord('P', true, true), "palette"));
        assert!(!matches(&prefs, &chord('P', true, false), "palette"));
        assert!(matches(&prefs, &chord('O', true, false), "open_project"));
        assert!(matches(&prefs, &chord('T', true, true), "terminal"));
        assert!(matches(&prefs, &chord('G', true, true), "git_panel"));
    }

    #[test]
    fn records_usable_chords_only() {
        let recorded = from_event(&chord('K', true, true));
        assert_eq!(recorded.as_deref(), Some("ctrl+shift+k"));
        assert_eq!(from_event(&chord('K', false, false)), None, "no modifier");
        assert_eq!(
            from_event(&KeyEvent {
                key: Key::Text("k".into()),
                mods: rune::Mods { alt: true, ..rune::Mods::default() }
            })
            .as_deref(),
            Some("alt+k")
        );
    }

    #[test]
    fn assigning_a_held_chord_swaps_the_two_actions() {
        let mut prefs = Prefs::default();
        apply_binding(&mut prefs, "terminal", "ctrl+shift+p");
        assert_eq!(binding(&prefs, "terminal"), "ctrl+shift+p");
        assert_eq!(binding(&prefs, "palette"), "ctrl+shift+t");
        // Restoring the default drops the override entry.
        apply_binding(&mut prefs, "terminal", "ctrl+shift+t");
        assert_eq!(binding(&prefs, "terminal"), "ctrl+shift+t");
        assert!(!prefs.shortcuts.contains_key("palette") || binding(&prefs, "palette") == "ctrl+shift+p");
    }
}
