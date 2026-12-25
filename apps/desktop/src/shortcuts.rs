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
        // Physical Ctrl+K on Linux/Windows, Cmd+K on macOS (binding_matches accepts both). Not Super+K.
        default: "ctrl+k",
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
    Action {
        id: "file_find",
        label: "Find in file",
        description: "Find text or a regular expression in the open file.",
        default: "ctrl+f",
    },
    Action {
        id: "file_replace",
        label: "Replace in file",
        description: "Find and replace text in the open file.",
        default: "ctrl+h",
    },
    Action {
        id: "project_search",
        label: "Search project contents",
        description: "Open the right-hand content search panel.",
        default: "ctrl+shift+f",
    },
    Action {
        id: "project_replace",
        label: "Replace in project",
        description: "Open project content search with the replace field.",
        default: "ctrl+shift+h",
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

/// The effective binding for a built-in action (override or default).
pub fn binding(prefs: &Prefs, id: &str) -> String {
    prefs
        .shortcuts
        .get(id)
        .cloned()
        .unwrap_or_else(|| action(id).map(|action| action.default).unwrap_or("").to_owned())
}

pub fn plugin_shortcut_key(plugin_id: &str, action_id: &str) -> String {
    format!("plugin:{plugin_id}:{action_id}")
}

/// Default for either a built-in action id or a `plugin:<plugin>:<action>` key.
pub fn default_for_state(state: &State, id: &str) -> Option<String> {
    if let Some(action) = action(id) {
        return Some(action.default.to_owned());
    }
    let rest = id.strip_prefix("plugin:")?;
    let (plugin_id, action_id) = rest.split_once(':')?;
    let entry = state.plugins.entries.iter().find(|entry| entry.id == plugin_id)?;
    let manifest = entry.manifest.as_ref()?;
    manifest
        .contributes
        .shortcuts
        .iter()
        .find(|shortcut| shortcut.id == action_id)
        .map(|shortcut| shortcut.default.clone())
}

pub fn binding_for(state: &State, id: &str) -> String {
    state
        .prefs
        .shortcuts
        .get(id)
        .cloned()
        .or_else(|| default_for_state(state, id))
        .unwrap_or_default()
}

pub fn binding_matches(ev: &KeyEvent, spec: &str) -> bool {
    let Some(binding) = parse(spec) else {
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

pub fn matches(prefs: &Prefs, ev: &KeyEvent, id: &str) -> bool {
    binding_matches(ev, &binding(prefs, id))
}

/// Command palette chord: configured/default `ctrl+k` plus the historical `ctrl+shift+p` alias
/// when the user has not set a custom binding (so muscle memory keeps working).
pub fn palette_matches(prefs: &Prefs, ev: &KeyEvent) -> bool {
    matches(prefs, ev, "palette")
        || (!prefs.shortcuts.contains_key("palette") && binding_matches(ev, "ctrl+shift+p"))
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

fn set_raw(prefs: &mut Prefs, id: &str, spec: &str, default: &str) {
    if spec == default {
        prefs.shortcuts.remove(id);
    } else {
        prefs.shortcuts.insert(id.to_owned(), spec.to_owned());
    }
}

/// Applies a binding to `prefs` for a built-in action (used by unit tests; plugin keys go through `assign`).
pub fn apply_binding(prefs: &mut Prefs, id: &str, spec: &str) {
    let default = action(id).map(|action| action.default).unwrap_or("");
    apply_binding_with_default(prefs, id, spec, default, &[]);
}

fn apply_binding_with_default(
    prefs: &mut Prefs,
    id: &str,
    spec: &str,
    default: &str,
    plugin_shortcuts: &[(String, String)],
) {
    if parse(spec).is_none() {
        return;
    }
    let old = prefs
        .shortcuts
        .get(id)
        .cloned()
        .unwrap_or_else(|| default.to_owned());
    // A built-in owner of the chord swaps with this action.
    if let Some(other) = ACTIONS
        .iter()
        .find(|other| other.id != id && binding(prefs, other.id) == spec)
    {
        let other_id = other.id;
        let other_default = other.default;
        set_raw(prefs, other_id, &old, other_default);
    }
    // A plugin shortcut owner also swaps (explicit key + default).
    for (other_id, other_default) in plugin_shortcuts {
        if other_id != id && binding_for_key(prefs, other_id, other_default) == spec {
            set_raw(prefs, other_id, &old, other_default);
        }
    }
    set_raw(prefs, id, spec, default);
}

fn binding_for_key(prefs: &Prefs, key: &str, default: &str) -> String {
    prefs.shortcuts.get(key).cloned().unwrap_or_else(|| default.to_owned())
}

/// Assigns a recorded binding (built-in or plugin shortcut) and persists it.
pub fn assign(state: &mut State, id: &str, spec: &str) {
    state.shortcut_recording = None;
    let default = default_for_state(state, id).unwrap_or_default();
    let plugins: Vec<(String, String)> = state
        .plugins
        .entries
        .iter()
        .filter_map(|entry| entry.manifest.as_ref().map(|m| (entry.id.clone(), m)))
        .flat_map(|(id, manifest)| {
            manifest
                .contributes
                .shortcuts
                .iter()
                .map(move |shortcut| {
                    (
                        plugin_shortcut_key(&id, &shortcut.id),
                        shortcut.default.clone(),
                    )
                })
        })
        .collect();
    apply_binding_with_default(&mut state.prefs, id, spec, &default, &plugins);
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
        assert!(matches(&prefs, &chord('K', true, false), "palette"));
        assert!(!matches(&prefs, &chord('K', true, true), "palette"));
        assert!(palette_matches(&prefs, &chord('P', true, true)), "legacy ctrl+shift+p alias");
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
        apply_binding(&mut prefs, "terminal", "ctrl+k");
        assert_eq!(binding(&prefs, "terminal"), "ctrl+k");
        assert_eq!(binding(&prefs, "palette"), "ctrl+shift+t");
        // Customized palette drops the legacy alias; restoring defaults cleans overrides.
        apply_binding(&mut prefs, "palette", "ctrl+j");
        assert!(!palette_matches(&prefs, &chord('P', true, true)));
        apply_binding(&mut prefs, "terminal", "ctrl+shift+t");
        assert_eq!(binding(&prefs, "terminal"), "ctrl+shift+t");
    }
}
