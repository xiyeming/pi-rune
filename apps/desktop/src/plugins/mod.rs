//! Client-side plugins (M1): declarative `plugin.json` manifest + out-of-process JSONL runtime
//! with host-rendered declarative UI panels.

pub mod manifest;
pub mod supervisor;
pub mod ui;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use opencode_ui::palette::Pal;
use opencode_ui::style::UI;
use rune::{El, TextEdit, Tx, col, row, text};
use serde_json::{Value, json};

use crate::state::State;
use manifest::{FileViewerContribution, Manifest, PaletteItem};
use supervisor::{PluginProcess, Status};

#[derive(Clone)]
pub struct PluginEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub dir: PathBuf,
    pub manifest: Option<Manifest>,
    pub error: Option<String>,
}

pub struct PanelState {
    pub plugin_id: String,
    pub panel_id: String,
    pub title: String,
    pub tree: Value,
    pub forms: std::collections::BTreeMap<String, TextEdit>,
    pub bools: std::collections::BTreeMap<String, bool>,
    pub strings: std::collections::BTreeMap<String, String>,
}

pub struct PluginDialog {
    pub plugin_id: String,
    pub id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub options: Vec<(String, String)>,
    pub placeholder: String,
    pub edit: TextEdit,
    pub selected: usize,
}

impl Default for PluginDialog {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            id: String::new(),
            kind: "confirm".into(),
            title: String::new(),
            body: String::new(),
            options: Vec::new(),
            placeholder: String::new(),
            edit: TextEdit::default(),
            selected: 0,
        }
    }
}

#[derive(Clone)]
pub struct PluginApproval {
    pub plugin_id: String,
    pub plugin_name: String,
    pub capability: String,
    pub resource: String,
    pub summary: String,
    pub key: String,
    pub command: Value,
}

#[derive(Default)]
pub struct PluginsState {
    pub discovered: bool,
    pub entries: Vec<PluginEntry>,
    pub processes: std::collections::BTreeMap<String, PluginProcess>,
    pub panels: std::collections::BTreeMap<String, PanelState>,
    pub runtime_errors: std::collections::BTreeMap<String, String>,
    pub active_panel: Option<String>,
    /// Ids shown as running in headless scenes (no process spawned).
    pub simulated: std::collections::BTreeSet<String>,
    pub last_cwd: Option<String>,
    pub last_session: Option<String>,
    /// Plugin settings contributions: loaded flags, values, and input editors.
    pub settings_loaded: std::collections::BTreeSet<String>,
    pub settings_values: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Value>>,
    pub setting_forms: std::collections::BTreeMap<(String, String), TextEdit>,
    pub dialog: Option<PluginDialog>,
    /// Async host responses (network fetch) delivered back to plugins on the UI thread.
    pub host_tx: Option<std::sync::mpsc::Sender<(String, Value)>>,
    pub host_rx: Option<std::sync::mpsc::Receiver<(String, Value)>>,
    /// Events queued for plugins whose process has not started yet.
    pub pending: std::collections::BTreeMap<String, Vec<Value>>,
    /// Files opened through a plugin-contributed file viewer.
    pub file_views: std::collections::BTreeMap<String, FileViewEntry>,
    pub last_streaming: bool,
    pub last_message_count: usize,
    /// Capability requests waiting for the user's answer.
    pub approvals: std::collections::VecDeque<PluginApproval>,
    /// Grants approved for this run only (plugin id -> grant keys).
    pub session_grants: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
}

#[derive(Clone)]
pub struct FileViewEntry {
    pub plugin_id: String,
    pub viewer_id: String,
    pub rel: String,
    pub title: String,
}

pub fn panel_key(plugin_id: &str, panel_id: &str) -> String {
    format!("{plugin_id}/{panel_id}")
}

pub fn ensure_discovered(state: &mut State) {
    if state.plugins.discovered {
        return;
    }
    state.plugins.discovered = true;
    let dir = crate::projects::config_dir().join("plugins");
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    let mut plugins = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        // PsychoScript plugins share this folder root and use `plugin.toml` instead of
        // `plugin.json`; listing them here as broken legacy plugins would show a bogus
        // `plugin.json: No such file` error and a duplicate uninstall row.
        if path.join("plugin.toml").is_file() && !path.join("plugin.json").is_file() {
            continue;
        }
        let fallback = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let parsed = std::fs::read_to_string(path.join("plugin.json"))
            .map_err(|e| format!("plugin.json: {e}"))
            .and_then(|raw| manifest::parse(&raw));
        match parsed {
            Ok(manifest) => plugins.push(PluginEntry {
                id: manifest.id.clone(),
                name: manifest.name.clone(),
                version: manifest.version.clone(),
                description: manifest.description.clone(),
                author: manifest.author.clone(),
                dir: path,
                manifest: Some(manifest),
                error: None,
            }),
            Err(error) => plugins.push(PluginEntry {
                id: fallback.clone(),
                name: fallback,
                version: String::new(),
                description: String::new(),
                author: String::new(),
                dir: path,
                manifest: None,
                error: Some(error),
            }),
        }
    }
    plugins.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.id.cmp(&b.id))
    });
    state.plugins.entries = plugins;
    ensure_all_settings(state);
}

pub fn ensure_all_settings(state: &mut State) {
    let ids: Vec<String> = state.plugins.entries.iter().map(|entry| entry.id.clone()).collect();
    for id in ids {
        ensure_plugin_settings(state, &id);
    }
}

fn settings_file(plugin_id: &str) -> PathBuf {
    crate::projects::config_dir()
        .join("plugins-data")
        .join(plugin_id)
        .join("settings.json")
}

fn read_settings_file(plugin_id: &str) -> serde_json::Map<String, Value> {
    std::fs::read_to_string(settings_file(plugin_id))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn write_settings_file(plugin_id: &str, values: &std::collections::BTreeMap<String, Value>) -> Result<(), String> {
    let path = settings_file(plugin_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.pi-rune.tmp");
    let text = serde_json::to_string_pretty(values).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

pub fn ensure_plugin_settings(state: &mut State, plugin_id: &str) {
    if state.plugins.settings_loaded.contains(plugin_id) {
        return;
    }
    state.plugins.settings_loaded.insert(plugin_id.to_owned());
    let Some(entry) = state.plugins.entries.iter().find(|entry| entry.id == plugin_id) else {
        return;
    };
    let Some(manifest) = entry.manifest.as_ref() else { return };
    let stored = read_settings_file(plugin_id);
    let mut values = std::collections::BTreeMap::new();
    let mut forms = std::collections::BTreeMap::new();
    for group in &manifest.contributes.settings {
        for row in &group.rows {
            let value = stored
                .get(&row.id)
                .cloned()
                .unwrap_or_else(|| row.default.clone());
            let value = match row.kind.as_str() {
                "switch" => json!(value.as_bool().unwrap_or(false)),
                "input" => json!(value.as_str().unwrap_or("")),
                "select" => {
                    let fallback = row
                        .options
                        .first()
                        .map(|option| option.value.clone())
                        .unwrap_or_default();
                    let current = value.as_str().unwrap_or(&fallback);
                    let valid = row.options.iter().any(|option| option.value == current);
                    json!(if valid { current.to_owned() } else { fallback })
                }
                _ => value,
            };
            if row.kind == "input" {
                forms.insert(
                    (plugin_id.to_owned(), row.id.clone()),
                    TextEdit::new(value.as_str().unwrap_or("")),
                );
            }
            values.insert(row.id.clone(), value);
        }
    }
    state.plugins.settings_values.insert(plugin_id.to_owned(), values);
    state.plugins.setting_forms.extend(forms);
}

pub fn setting_value(state: &State, plugin_id: &str, row_id: &str) -> Option<Value> {
    state
        .plugins
        .settings_values
        .get(plugin_id)
        .and_then(|map| map.get(row_id))
        .cloned()
}

pub fn set_setting_value(state: &mut State, plugin_id: &str, row_id: &str, value: Value) {
    ensure_plugin_settings(state, plugin_id);
    if let Some(map) = state.plugins.settings_values.get_mut(plugin_id) {
        map.insert(row_id.to_owned(), value);
        if let Some(forms) = state
            .plugins
            .setting_forms
            .get_mut(&(plugin_id.to_owned(), row_id.to_owned()))
            && let Some(text_value) = map.get(row_id).and_then(Value::as_str)
        {
            forms.text = text_value.to_owned();
        }
        if let Some(values) = state.plugins.settings_values.get(plugin_id).cloned() {
            if let Err(err) = write_settings_file(plugin_id, &values) {
                state.note_fault(format!("plugin {plugin_id}: settings: {err}"), None);
            }
            send_to(
                state,
                plugin_id,
                &json!({"type": "event", "name": "settings.changed", "values": values}),
            );
        }
    }
    state.touch_chrome();
}

fn sync_setting_inputs(state: &mut State) -> bool {
    let mut changed = false;
    let ids: Vec<String> = state.plugins.settings_values.keys().cloned().collect();
    for plugin_id in ids {
        let Some(entry) = state.plugins.entries.iter().find(|entry| entry.id == plugin_id).cloned() else { continue };
        let Some(manifest) = entry.manifest.as_ref() else { continue };
        let mut values = state.plugins.settings_values.get(&plugin_id).cloned().unwrap_or_default();
        let mut dirty = false;
        for group in &manifest.contributes.settings {
            for row in &group.rows {
                if row.kind != "input" {
                    continue;
                }
                if let Some(edit) = state.plugins.setting_forms.get(&(plugin_id.clone(), row.id.clone())) {
                    let current = edit.text.clone();
                    let stored = values.get(&row.id).and_then(Value::as_str).unwrap_or("");
                    if stored != current {
                        values.insert(row.id.clone(), json!(current));
                        dirty = true;
                    }
                }
            }
        }
        if dirty {
            if let Some(slot) = state.plugins.settings_values.get_mut(&plugin_id) {
                *slot = values.clone();
            }
            if let Err(err) = write_settings_file(&plugin_id, &values) {
                state.note_fault(format!("plugin {plugin_id}: settings: {err}"), None);
            }
            send_to(
                state,
                &plugin_id,
                &json!({"type": "event", "name": "settings.changed", "values": values}),
            );
            changed = true;
        }
    }
    changed
}

pub fn is_enabled(state: &State, id: &str) -> bool {
    state.prefs.plugins.get(id).copied().unwrap_or(false) || state.plugins.simulated.contains(id)
}

pub fn has_permission(state: &State, plugin_id: &str, permission: &str) -> bool {
    state
        .plugins
        .entries
        .iter()
        .find(|entry| entry.id == plugin_id)
        .and_then(|entry| entry.manifest.as_ref())
        .is_some_and(|manifest| {
            manifest.permissions.iter().any(|declared| {
                declared == permission
                    || declared
                        .strip_prefix(permission)
                        .is_some_and(|rest| rest.starts_with(':'))
            })
        })
}

pub fn send_to(state: &mut State, plugin_id: &str, value: &Value) {
    let Some(process) = state.plugins.processes.get(plugin_id) else {
        let queue = state
            .plugins
            .pending
            .entry(plugin_id.to_owned())
            .or_default();
        if queue.len() < 64 {
            queue.push(value.clone());
        }
        return;
    };
    if let Err(err) = process.send(value) {
        state
            .plugins
            .runtime_errors
            .insert(plugin_id.to_owned(), err.clone());
        state.note_fault(format!("plugin {plugin_id}: {err}"), None);
    }
}

pub fn start_plugin(state: &mut State, id: &str) {
    if crate::TOOLING.load(std::sync::atomic::Ordering::Relaxed) {
        state.plugins.simulated.insert(id.to_owned());
        return;
    }
    if state
        .plugins
        .processes
        .get(id)
        .is_some_and(|process| process.status == Status::Running)
    {
        return;
    }
    let Some(entry) = state.plugins.entries.iter().find(|entry| entry.id == id).cloned() else {
        return;
    };
    let Some(manifest) = entry.manifest.clone() else { return };
    let waker = state.pi_waker.clone();
    match PluginProcess::spawn(&manifest, &entry.dir, waker) {
        Ok(process) => {
            ensure_plugin_settings(state, id);
            let init = json!({
                "type": "init",
                "api": manifest.api,
                "plugin_id": manifest.id,
                "project": state.cwd,
                "language": crate::i18n::active().id(),
                "theme": state.prefs.theme.id(),
                "permissions": manifest.permissions,
                "session_id": state.identity.session_id,
                "session_file": state.identity.session_file,
                "settings": state.plugins.settings_values.get(id).cloned().unwrap_or_default(),
            });
            if let Err(err) = process.send(&init) {
                state.plugins.runtime_errors.insert(id.to_owned(), err.clone());
                state.note_fault(format!("plugin {id}: {err}"), None);
            }
            if let Some(queue) = state.plugins.pending.remove(id) {
                for queued in queue {
                    let _ = process.send(&queued);
                }
            }
            state.plugins.processes.insert(id.to_owned(), process);
            state.plugins.runtime_errors.remove(id);
        }
        Err(err) => {
            state.plugins.runtime_errors.insert(id.to_owned(), err.clone());
            state.note_fault(format!("plugin {id}: {err}"), None);
        }
    }
}

pub fn stop_plugin(state: &mut State, id: &str) {
    state.plugins.simulated.remove(id);
    if let Some(mut process) = state.plugins.processes.remove(id) {
        process.stop();
    }
    state
        .plugins
        .panels
        .retain(|key, _| !key.starts_with(&format!("{id}/")));
    state.plugins.file_views.retain(|key, view| {
        view.plugin_id != id && !key.starts_with(&format!("file:{id}:"))
    });
    state.plugins.approvals.retain(|approval| approval.plugin_id != id);
    if state
        .git_panel
        .plugin_tab
        .as_deref()
        .is_some_and(|key| key.starts_with(&format!("{id}/")))
    {
        state.git_panel.plugin_tab = None;
    }
}

pub fn set_enabled(state: &mut State, id: &str, on: bool) {
    if on {
        state.prefs.plugins.insert(id.to_owned(), true);
    } else {
        state.prefs.plugins.remove(id);
    }
    crate::settings::save_prefs(state);
    if on {
        start_plugin(state, id);
    } else {
        stop_plugin(state, id);
    }
    state.touch_chrome();
}

pub fn restart_plugin(state: &mut State, id: &str) {
    stop_plugin(state, id);
    state.plugins.runtime_errors.remove(id);
    start_plugin(state, id);
    state.touch_chrome();
}

pub fn status_of(state: &State, id: &str) -> Status {
    if let Some(process) = state.plugins.processes.get(id) {
        return process.status.clone();
    }
    if let Some(err) = state.plugins.runtime_errors.get(id) {
        return Status::Failed(err.clone());
    }
    if state.plugins.simulated.contains(id) {
        return Status::Running;
    }
    Status::Stopped
}

pub fn stderr_tail(state: &State, id: &str) -> String {
    state
        .plugins
        .processes
        .get(id)
        .map(PluginProcess::stderr_tail)
        .unwrap_or_default()
}

pub fn logs(state: &State, id: &str) -> String {
    state
        .plugins
        .processes
        .get(id)
        .map(|process| process.logs.iter().cloned().collect::<Vec<_>>().join("\n"))
        .unwrap_or_default()
}

pub fn panel_tabs(state: &State) -> Vec<(String, String)> {
    let mut tabs = Vec::new();
    for entry in &state.plugins.entries {
        if !is_enabled(state, &entry.id) {
            continue;
        }
        let Some(manifest) = &entry.manifest else { continue };
        for panel in &manifest.contributes.panels.right {
            tabs.push((panel_key(&entry.id, &panel.id), panel.title.clone()));
        }
    }
    tabs.extend(crate::script_plugins::panel_tabs(state));
    tabs
}

#[derive(Clone, Debug)]
pub struct PaletteAction {
    pub plugin_id: String,
    pub action_id: String,
    pub title: String,
    pub note: String,
    pub keywords: String,
    pub panel: Option<String>,
}

pub fn palette_actions(state: &State) -> Vec<PaletteAction> {
    let mut out = Vec::new();
    for entry in &state.plugins.entries {
        if !is_enabled(state, &entry.id) {
            continue;
        }
        let Some(manifest) = &entry.manifest else { continue };
        for item in &manifest.contributes.palette {
            out.push(palette_action(entry, item));
        }
    }
    out
}

fn palette_action(entry: &PluginEntry, item: &PaletteItem) -> PaletteAction {
    PaletteAction {
        plugin_id: entry.id.clone(),
        action_id: item.id.clone(),
        title: item.title.clone(),
        note: item.note.clone(),
        keywords: item.keywords.clone(),
        panel: item.panel.clone(),
    }
}

pub fn trigger_palette(state: &mut State, action: &PaletteAction) {
    trigger_palette_parts(state, &action.plugin_id, &action.action_id, action.panel.as_deref());
}

pub fn trigger_palette_parts(
    state: &mut State,
    plugin_id: &str,
    action_id: &str,
    panel: Option<&str>,
) {
    if let Some(panel_id) = panel {
        let key = panel_key(plugin_id, panel_id);
        state.git_panel.open = true;
        state.git_panel.plugin_tab = Some(key);
        state.touch_chrome();
    }
    send_to(
        state,
        plugin_id,
        &json!({"type": "event", "name": "palette.action", "id": action_id}),
    );
}

fn collect_values(state: &State, key: &str) -> Value {
    let mut map = serde_json::Map::new();
    if let Some(panel) = state.plugins.panels.get(key) {
        for (field, edit) in &panel.forms {
            map.insert(field.clone(), json!(edit.text));
        }
        for (field, value) in &panel.bools {
            map.insert(field.clone(), json!(value));
        }
        for (field, value) in &panel.strings {
            map.insert(field.clone(), json!(value));
        }
    }
    Value::Object(map)
}

pub fn send_action(
    state: &mut State,
    key: &str,
    action: &str,
    selected: Option<String>,
    extra: Option<Value>,
) {
    let (plugin_id, panel_id) = match state.plugins.panels.get(key) {
        Some(panel) => (panel.plugin_id.clone(), panel.panel_id.clone()),
        None => match key.split_once('/') {
            Some((plugin, panel)) => (plugin.to_owned(), panel.to_owned()),
            None => return,
        },
    };
    let mut values = collect_values(state, key);
    if let Some(Value::Object(extra)) = extra
        && let Value::Object(map) = &mut values
    {
        for (k, v) in extra {
            map.insert(k, v);
        }
    }
    let mut message = json!({
        "type": "event",
        "name": "panel.action",
        "panel": panel_id,
        "action": action,
        "values": values,
    });
    if let Some(selected) = selected {
        message["selected"] = json!(selected);
    }
    send_to(state, &plugin_id, &message);
}

pub fn send_change(state: &mut State, key: &str, field: &str, value: Value) {
    let (plugin_id, panel_id) = match state.plugins.panels.get(key) {
        Some(panel) => (panel.plugin_id.clone(), panel.panel_id.clone()),
        None => return,
    };
    send_to(
        state,
        &plugin_id,
        &json!({
            "type": "event",
            "name": "panel.change",
            "panel": panel_id,
            "key": field,
            "value": value,
        }),
    );
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    let entries = std::fs::read_dir(src).map_err(|e| format!("{}: {e}", src.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all(&path, &target)?;
        } else {
            std::fs::copy(&path, &target).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// Reads a candidate plugin folder and reports its manifest id and whether it would replace one.
pub fn preview_install(source: &Path) -> Result<(String, bool), String> {
    let raw = std::fs::read_to_string(source.join("plugin.json"))
        .map_err(|e| format!("plugin.json: {e}"))?;
    let manifest = manifest::parse(&raw)?;
    let dest = crate::projects::config_dir().join("plugins").join(&manifest.id);
    Ok((manifest.id, dest.exists()))
}

pub fn install_from_folder(state: &mut State, source: &Path, replace: bool) -> Result<String, String> {
    let raw = std::fs::read_to_string(source.join("plugin.json"))
        .map_err(|e| format!("plugin.json: {e}"))?;
    let manifest = manifest::parse(&raw)?;
    let dest = crate::projects::config_dir().join("plugins").join(&manifest.id);
    if dest.exists() {
        if !replace {
            return Err(format!("plugin {} is already installed", manifest.id));
        }
        std::fs::remove_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    }
    copy_dir_all(source, &dest)?;
    refresh_plugins(state);
    Ok(manifest.id)
}

pub fn uninstall_plugin(state: &mut State, id: &str, dir: &Path) -> Result<(), String> {
    let base = crate::projects::config_dir().join("plugins");
    let canon_base = normalize_path(&base);
    let canon_dir = normalize_path(dir);
    if !canon_dir.starts_with(&canon_base) || canon_dir == canon_base {
        return Err("refusing to remove a directory outside the plugins folder".to_owned());
    }
    stop_plugin(state, id);
    std::fs::remove_dir_all(&canon_dir).map_err(|e| format!("{}: {e}", canon_dir.display()))?;
    state.plugins.entries.retain(|entry| entry.id != id);
    state.plugins.session_grants.remove(id);
    state.plugins.approvals.retain(|approval| approval.plugin_id != id);
    let _ = std::fs::remove_file(grants_path(id));
    state.plugins.runtime_errors.remove(id);
    state.plugins.settings_loaded.remove(id);
    state.plugins.settings_values.remove(id);
    state
        .plugins
        .setting_forms
        .retain(|(plugin, _), _| plugin != id);
    state.touch_chrome();
    Ok(())
}

/// Stops everything, re-scans `plugins/`, and lets the next poll start enabled plugins again.
pub fn refresh_plugins(state: &mut State) {
    let ids: Vec<String> = state.plugins.processes.keys().cloned().collect();
    for id in ids {
        stop_plugin(state, &id);
    }
    state.plugins.entries.clear();
    state.plugins.discovered = false;
    state.plugins.settings_loaded.clear();
    state.plugins.settings_values.clear();
    state.plugins.setting_forms.clear();
    state.plugins.panels.clear();
    state.plugins.simulated.clear();
    state.git_panel.plugin_tab = None;
    ensure_discovered(state);
    state.touch_chrome();
}

/// Checks enabled plugin shortcut contributions against a key event; returns true when handled.
pub fn shortcut_pressed(state: &mut State, ev: &rune::KeyEvent) -> bool {
    let mut hits: Vec<(String, String, Option<String>)> = Vec::new();
    for entry in &state.plugins.entries {
        if !is_enabled(state, &entry.id) {
            continue;
        }
        let Some(manifest) = &entry.manifest else { continue };
        for shortcut in &manifest.contributes.shortcuts {
            let key = crate::shortcuts::plugin_shortcut_key(&entry.id, &shortcut.id);
            let spec = crate::shortcuts::binding_for(state, &key);
            if crate::shortcuts::binding_matches(ev, &spec) {
                hits.push((entry.id.clone(), shortcut.id.clone(), shortcut.panel.clone()));
            }
        }
    }
    let Some((plugin_id, action_id, panel)) = hits.into_iter().next() else {
        return false;
    };
    if let Some(panel_id) = panel {
        let key = panel_key(&plugin_id, &panel_id);
        state.git_panel.open = true;
        state.git_panel.plugin_tab = Some(key);
    }
    send_to(
        state,
        &plugin_id,
        &json!({"type": "event", "name": "shortcut", "id": action_id}),
    );
    state.touch_chrome();
    true
}

/// Installs or replaces a panel's tree (used by `render` messages and scene/test helpers).
pub fn set_panel_tree(state: &mut State, plugin_id: &str, panel_id: &str, title: &str, tree: Value) {
    let key = panel_key(plugin_id, panel_id);
    set_panel_tree_at(state, &key, plugin_id, panel_id, title, tree);
}

pub fn set_panel_tree_at(
    state: &mut State,
    key: &str,
    plugin_id: &str,
    panel_id: &str,
    title: &str,
    tree: Value,
) {
    let (mut forms, mut bools, mut strings) = state
        .plugins
        .panels
        .remove(key)
        .map(|panel| (panel.forms, panel.bools, panel.strings))
        .unwrap_or_default();
    ui::collect_fields(&tree, &mut forms, &mut bools, &mut strings);
    state.plugins.panels.insert(
        key.to_owned(),
        PanelState {
            plugin_id: plugin_id.to_owned(),
            panel_id: panel_id.to_owned(),
            title: title.to_owned(),
            tree,
            forms,
            bools,
            strings,
        },
    );
}

/// Enabled plugin theme contributions, keyed by `plugin_id:theme_id`.
pub fn themes(state: &State) -> Vec<(String, crate::plugins::manifest::ThemeContribution)> {
    let mut out = Vec::new();
    for entry in &state.plugins.entries {
        if !is_enabled(state, &entry.id) {
            continue;
        }
        let Some(manifest) = &entry.manifest else { continue };
        for theme in &manifest.contributes.themes {
            out.push((format!("{}:{}", entry.id, theme.id), theme.clone()));
        }
    }
    out
}

pub fn theme_for(state: &State, key: &str) -> Option<crate::plugins::manifest::ThemeContribution> {
    let (plugin_id, theme_id) = key.split_once(':')?;
    let entry = state
        .plugins
        .entries
        .iter()
        .find(|entry| entry.id == plugin_id && is_enabled(state, &entry.id))?;
    entry
        .manifest
        .as_ref()?
        .contributes
        .themes
        .iter()
        .find(|theme| theme.id == theme_id)
        .cloned()
}

/// Applies a plugin theme's token overrides on top of a base palette.
pub fn apply_theme(mut pal: Pal, theme: &crate::plugins::manifest::ThemeContribution) -> Pal {
    for (token, value) in &theme.tokens {
        let Some(colour) = crate::settings::parse_hex(value) else { continue };
        match token.as_str() {
            "bg_base" => pal.bg_base = colour,
            "bg_deep" => pal.bg_deep = colour,
            "layer1" => pal.layer1 = colour,
            "layer2" => pal.layer2 = colour,
            "layer3" => pal.layer3 = colour,
            "contrast" => pal.contrast = colour,
            "text" => pal.text = colour,
            "muted" => pal.muted = colour,
            "faint" => pal.faint = colour,
            "accent" => pal.accent = colour,
            "icon" => pal.icon = colour,
            "icon_muted" => pal.icon_muted = colour,
            "icon_faint" => pal.icon_faint = colour,
            "border" => pal.border = colour,
            "border_muted" => pal.border_muted = colour,
            "hover" => pal.hover = colour,
            "row_active" => pal.row_active = colour,
            "success" => pal.success = colour,
            "danger" => pal.danger = colour,
            "warning" => pal.warning = colour,
            "info" => pal.info = colour,
            "bg_accent" => pal.bg_accent = colour,
            "scrim" => pal.scrim = colour,
            "selection" => pal.selection = colour,
            "inline_code_bg" => pal.inline_code_bg = colour,
            "search_bg" => pal.search_bg = colour,
            _ => {}
        }
    }
    pal.frost = pal.bg_base.alpha(0.92);
    pal.v1_text_base = pal.muted;
    pal.v1_text_weak = pal.faint;
    pal
}

/// Enabled plugin background contributions, keyed by `plugin_id:background_id`.
pub fn backgrounds(state: &State) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in &state.plugins.entries {
        if !is_enabled(state, &entry.id) {
            continue;
        }
        let Some(manifest) = &entry.manifest else { continue };
        for background in &manifest.contributes.backgrounds {
            let label = if background.label.is_empty() {
                background.id.clone()
            } else {
                format!("{} · {}", entry.name, background.label)
            };
            out.push((format!("{}:{}", entry.id, background.id), label));
        }
    }
    out
}

/// Reads a plugin background's WGSL source, refusing paths outside its plugin directory.
pub fn background_source(state: &State, key: &str) -> Option<String> {
    let (plugin_id, background_id) = key.split_once(':')?;
    let entry = state
        .plugins
        .entries
        .iter()
        .find(|entry| entry.id == plugin_id && is_enabled(state, &entry.id))?;
    let manifest = entry.manifest.as_ref()?;
    let background = manifest
        .contributes
        .backgrounds
        .iter()
        .find(|background| background.id == background_id)?;
    let path = entry.dir.join(&background.wgsl);
    let root = std::fs::canonicalize(&entry.dir).ok()?;
    let path = std::fs::canonicalize(&path).ok()?;
    if !path.starts_with(&root) {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Why a plugin file viewer key is active for `rel`, if any enabled plugin claims its extension.
pub fn file_viewer_for(state: &State, rel: &str) -> Option<(String, FileViewerContribution)> {
    let ext = Path::new(rel)
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())?;
    for entry in &state.plugins.entries {
        if !is_enabled(state, &entry.id) {
            continue;
        }
        let Some(manifest) = &entry.manifest else { continue };
        for viewer in &manifest.contributes.file_viewers {
            if viewer.extensions.iter().any(|candidate| {
                candidate.trim_start_matches('.').to_ascii_lowercase() == ext
            }) {
                return Some((entry.id.clone(), viewer.clone()));
            }
        }
    }
    None
}

/// Sends a `file.open` event to a plugin file viewer and registers the render key.
pub fn open_file_viewer(state: &mut State, rel: &str, abs: &Path) -> bool {
    let Some((plugin_id, viewer)) = file_viewer_for(state, rel) else {
        return false;
    };
    let key = format!("file:{plugin_id}:{}:{}", viewer.id, rel);
    let content = std::fs::read(abs)
        .ok()
        .map(|bytes| {
            let bytes = if bytes.len() > 1024 * 1024 { &bytes[..1024 * 1024] } else { &bytes[..] };
            String::from_utf8_lossy(bytes).into_owned()
        })
        .unwrap_or_default();
    let title = if viewer.title.is_empty() { viewer.id.clone() } else { viewer.title.clone() };
    state.plugins.file_views.insert(
        key.clone(),
        FileViewEntry {
            plugin_id: plugin_id.clone(),
            viewer_id: viewer.id.clone(),
            rel: rel.to_owned(),
            title: title.clone(),
        },
    );
    send_to(
        state,
        &plugin_id,
        &json!({
            "type": "event",
            "name": "file.open",
            "key": key,
            "viewer": viewer.id,
            "path": rel,
            "abs": abs.display().to_string(),
            "name": Path::new(rel).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            "content": content,
        }),
    );
    true
}

/// Returns the active plugin viewer key for a file, if an enabled plugin provides one.
pub fn file_view_key(state: &State, rel: &str) -> Option<String> {
    state
        .plugins
        .file_views
        .iter()
        .find(|(_, view)| view.rel == rel && is_enabled(state, &view.plugin_id))
        .map(|(key, _)| key.clone())
}

pub fn panel(state: &State, p: &Pal, key: &str) -> El {
    if crate::script_plugins::handles_panel_key(key) {
        return crate::script_plugins::panel(state, p, key);
    }
    let plugin_id = key.split_once('/').map(|(plugin, _)| plugin).unwrap_or("");
    let status = status_of(state, plugin_id);
    let error = state.plugins.runtime_errors.get(plugin_id).cloned().or_else(|| match &status {
        Status::Failed(reason) => Some(reason.clone()),
        _ => None,
    });
    let mut body = col()
        .key(format!("plugin-panel-{}", key.replace(['/', '.'], "-")))
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .padding(12.0)
        .gap(10.0);
    if let Some(panel_state) = state.plugins.panels.get(key)
        && let Some(rendered) = ui::render(state, p, key, &panel_state.tree, 0)
    {
        body = body.child(rendered);
    }
    if let Some(error) = error {
        body = body.child(
            col()
                .key("plugin-error")
                .w_full()
                .radius(8.0)
                .fill(p.danger.alpha(0.1))
                .border(1.0, p.danger.alpha(0.4))
                .padding(10.0)
                .child(text(error).font(UI).color(p.danger).wrap().w_full()),
        );
    } else if !state.plugins.panels.contains_key(key) {
        let message = match status {
            Status::Running | Status::Failed(_) => crate::i18n::t("Waiting for plugin…"),
            Status::Stopped => state
                .plugins
                .entries
                .iter()
                .find(|entry| entry.id == plugin_id)
                .and_then(|entry| entry.error.clone())
                .unwrap_or_else(|| crate::i18n::t("Plugin is not running.")),
        };
        body = body
            .grow(1.0)
            .center()
            .child(text(message).font(UI).color(p.muted));
    }
    body
}

fn storage_path(plugin_id: &str) -> PathBuf {
    crate::projects::config_dir()
        .join("plugins-data")
        .join(plugin_id)
        .join("state.json")
}

fn read_storage(plugin_id: &str) -> Value {
    std::fs::read_to_string(storage_path(plugin_id))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn write_storage(plugin_id: &str, value: &Value) -> Result<(), String> {
    let path = storage_path(plugin_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.pi-rune.tmp");
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

fn grants_path(plugin_id: &str) -> PathBuf {
    crate::projects::config_dir()
        .join("plugins-data")
        .join(plugin_id)
        .join("grants.json")
}

fn plugin_version(state: &State, plugin_id: &str) -> String {
    state
        .plugins
        .entries
        .iter()
        .find(|entry| entry.id == plugin_id)
        .map(|entry| entry.version.clone())
        .filter(|version| !version.is_empty())
        .unwrap_or_else(|| "0".to_owned())
}

fn read_grants(state: &State, plugin_id: &str) -> std::collections::BTreeSet<String> {
    let version = plugin_version(state, plugin_id);
    std::fs::read_to_string(grants_path(plugin_id))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .filter(|value| value.get("version").and_then(Value::as_str) == Some(version.as_str()))
        .and_then(|value| value.get("grants").and_then(Value::as_array).cloned())
        .map(|items| {
            items
                .into_iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn write_always_grant(state: &State, plugin_id: &str, key: &str) -> Result<(), String> {
    let version = plugin_version(state, plugin_id);
    let mut grants = read_grants(state, plugin_id);
    grants.insert(key.to_owned());
    let path = grants_path(plugin_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(&json!({
        "version": version,
        "grants": grants.into_iter().collect::<Vec<_>>(),
    }))
    .map_err(|error| error.to_string())?;
    let temporary = path.with_extension("json.pi-rune.tmp");
    std::fs::write(&temporary, format!("{text}\n")).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, &path).map_err(|error| error.to_string())
}

fn is_granted(state: &State, plugin_id: &str, key: &str) -> bool {
    state
        .plugins
        .session_grants
        .get(plugin_id)
        .is_some_and(|grants| grants.contains(key))
        || read_grants(state, plugin_id).contains(key)
}

fn approval_need(
    state: &State,
    plugin_id: &str,
    capability: &str,
    resource: &str,
    key: String,
    summary: String,
    message: &Value,
) -> Option<PluginApproval> {
    if is_granted(state, plugin_id, &key) {
        return None;
    }
    let plugin_name = state
        .plugins
        .entries
        .iter()
        .find(|entry| entry.id == plugin_id)
        .map(|entry| entry.name.clone())
        .unwrap_or_else(|| plugin_id.to_owned());
    Some(PluginApproval {
        plugin_id: plugin_id.to_owned(),
        plugin_name,
        capability: capability.to_owned(),
        resource: resource.to_owned(),
        summary,
        key,
        command: message.clone(),
    })
}

fn url_host(url: &str) -> String {
    url.split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or("")
        .split('@')
        .next_back()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn approval_needed(state: &State, plugin_id: &str, message: &Value) -> Option<PluginApproval> {
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    match method {
        "fs.read" | "fs.list" | "fs.write" => {
            let op = match method {
                "fs.write" => "fs.write",
                _ => "fs.read",
            };
            let raw_path = message.get("path").and_then(Value::as_str).unwrap_or("");
            let resolved = fs_allowed(state, plugin_id, op, raw_path).ok()?;
            let path = resolved.display().to_string();
            let key = format!("{op}:{path}");
            let summary = format!("{method} {}", if method == "fs.list" { "directory" } else { "file" });
            approval_need(state, plugin_id, method, &path, key, summary, message)
        }
        "net.fetch" => {
            let url = message.get("url").and_then(Value::as_str).unwrap_or("");
            if url.is_empty() || !net_allowed(state, plugin_id, url) {
                return None;
            }
            let host = url_host(url);
            if host.is_empty() {
                return None;
            }
            let http_method = message
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("GET")
                .to_ascii_uppercase();
            approval_need(
                state,
                plugin_id,
                "net.fetch",
                &host,
                format!("net.fetch:{host}"),
                format!("{http_method} {url}"),
                message,
            )
        }
        "open.path" | "open.reveal" | "open.url" => {
            if !has_permission(state, plugin_id, "open") {
                return None;
            }
            let target = message.get("path").and_then(Value::as_str).unwrap_or("");
            if target.is_empty() {
                return None;
            }
            approval_need(
                state,
                plugin_id,
                method,
                target,
                format!("{method}:{target}"),
                format!("Requested by plugin: {method}"),
                message,
            )
        }
        "clipboard.read" => {
            if !has_permission(state, plugin_id, "clipboard") {
                return None;
            }
            approval_need(
                state,
                plugin_id,
                "clipboard.read",
                "clipboard",
                "clipboard.read:system".to_owned(),
                "Read the system clipboard".to_owned(),
                message,
            )
        }
        "prompt.send" => {
            if !has_permission(state, plugin_id, "prompt.send") {
                return None;
            }
            let text_value = message.get("text").and_then(Value::as_str).unwrap_or("");
            if text_value.trim().is_empty() {
                return None;
            }
            let preview: String = text_value.chars().take(160).collect();
            approval_need(
                state,
                plugin_id,
                "prompt.send",
                &preview,
                format!("prompt.send:{preview}"),
                format!("Send a prompt to pi: {preview}"),
                message,
            )
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum ApprovalDecision {
    Once,
    Session,
    Always,
    Deny,
}

fn answer_approval(state: &mut State, tx: &mut Tx, decision: ApprovalDecision) -> bool {
    let Some(request) = state.plugins.approvals.pop_front() else {
        return false;
    };
    match decision {
        ApprovalDecision::Once => {
            let _ = dispatch_command(state, tx, &request.plugin_id, &request.command);
        }
        ApprovalDecision::Session => {
            state
                .plugins
                .session_grants
                .entry(request.plugin_id.clone())
                .or_default()
                .insert(request.key.clone());
            let _ = dispatch_command(state, tx, &request.plugin_id, &request.command);
        }
        ApprovalDecision::Always => {
            if let Err(error) = write_always_grant(state, &request.plugin_id, &request.key) {
                state.note_fault(
                    format!("plugin {}: could not save permission grant: {error}", request.plugin_id),
                    None,
                );
            }
            state
                .plugins
                .session_grants
                .entry(request.plugin_id.clone())
                .or_default()
                .insert(request.key.clone());
            let _ = dispatch_command(state, tx, &request.plugin_id, &request.command);
        }
        ApprovalDecision::Deny => {
            let mut reply = json!({"type": "error", "message": "permission denied by user"});
            if let Some(id) = request.command.get("id") {
                reply["id"] = id.clone();
            }
            send_to(state, &request.plugin_id, &reply);
            state.note_fault(
                format!(
                    "plugin {}: {}: permission denied by user",
                    request.plugin_id, request.capability
                ),
                None,
            );
        }
    }
    state.touch_chrome();
    true
}

fn dialog_answer(state: &mut State, result: Value) -> bool {
    let Some(dialog) = state.plugins.dialog.take() else {
        return false;
    };
    let mut message = json!({"type": "event", "name": "dialog.result", "id": dialog.id});
    if let Value::Object(map) = result {
        for (key, value) in map {
            message[key] = value;
        }
    }
    send_to(state, &dialog.plugin_id, &message);
    state.touch_chrome();
    true
}

/// Keyboard handling for the plugin dialog layer (Escape cancels, Enter confirms, arrows move).
pub fn keys(state: &mut State, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if !state.plugins.approvals.is_empty() {
        match ev.key {
            rune::Key::Escape => {
                answer_approval(state, tx, ApprovalDecision::Deny);
            }
            rune::Key::Enter => {
                answer_approval(state, tx, ApprovalDecision::Once);
            }
            _ => {}
        }
        return true;
    }
    let Some(kind) = state.plugins.dialog.as_ref().map(|dialog| dialog.kind.clone()) else {
        return false;
    };
    match ev.key {
        rune::Key::Escape => {
            dialog_answer(state, json!({"cancelled": true}));
            true
        }
        rune::Key::Up if kind == "select" => {
            if let Some(dialog) = state.plugins.dialog.as_mut() {
                let len = dialog.options.len();
                if len > 0 {
                    dialog.selected = dialog.selected.checked_sub(1).unwrap_or(len - 1);
                }
            }
            state.touch_chrome();
            true
        }
        rune::Key::Down if kind == "select" => {
            if let Some(dialog) = state.plugins.dialog.as_mut() {
                let len = dialog.options.len();
                if len > 0 {
                    dialog.selected = (dialog.selected + 1) % len;
                }
            }
            state.touch_chrome();
            true
        }
        rune::Key::Enter => match kind.as_str() {
            "confirm" => {
                dialog_answer(state, json!({"value": true}));
                true
            }
            "select" => {
                let value = state
                    .plugins
                    .dialog
                    .as_ref()
                    .and_then(|dialog| dialog.options.get(dialog.selected).map(|(value, _)| value.clone()))
                    .unwrap_or_default();
                dialog_answer(state, json!({"value": value}));
                true
            }
            "editor" if !(ev.mods.ctrl || ev.mods.cmd) => false,
            "input" | "editor" => {
                let value = state
                    .plugins
                    .dialog
                    .as_ref()
                    .map(|dialog| dialog.edit.text.clone())
                    .unwrap_or_default();
                dialog_answer(state, json!({"value": value}));
                true
            }
            _ => false,
        },
        _ => false,
    }
}

/// Human-readable capability name for the plugin approval card (the raw id stays in the key and
/// error text; the card shows the translated label).
fn approval_capability_label(capability: &str) -> String {
    let key = match capability {
        "fs.read" => "Read file",
        "fs.list" => "List directory",
        "fs.write" => "Write file",
        "net.fetch" => "Network request",
        "open.path" => "Open path",
        "open.reveal" => "Reveal in folder",
        "open.url" => "Open URL",
        "clipboard.read" => "Read clipboard",
        "prompt.send" => "Send prompt",
        _ => return capability.to_owned(),
    };
    crate::i18n::t(key)
}

/// Translates the host-generated sentences in an approval summary, keeping technical payloads
/// (URLs, HTTP methods, paths) intact.
fn approval_summary(request: &PluginApproval) -> String {
    if let Some(rest) = request.summary.strip_prefix("Requested by plugin: ") {
        return format!("{}: {}", crate::i18n::t("Requested by plugin"), rest);
    }
    if let Some(rest) = request.summary.strip_prefix("Send a prompt to pi: ") {
        return format!("{}: {}", crate::i18n::t("Send a prompt to pi"), rest);
    }
    match request.summary.as_str() {
        "Read the system clipboard" => crate::i18n::t("Read the system clipboard"),
        "fs.read file" => crate::i18n::t("Read file"),
        "fs.list directory" => crate::i18n::t("List directory"),
        "fs.write file" => crate::i18n::t("Write file"),
        _ => request.summary.clone(),
    }
}

/// Draws the host's own capability-approval card (four choices, always on top of plugin dialogs).
pub fn approval_layer(state: &State, cx: &mut rune::Cx<State>) -> Option<El> {
    use opencode_ui::widgets::{BODY, DialogKind, Fit, button, dialog_card, sized_modal};
    let request = state.plugins.approvals.front()?;
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let mut body = col()
        .key("plugin-approval-body")
        .w_full()
        .padding(18.0)
        .gap(10.0)
        .child(
            text(crate::i18n::t("Permission request"))
                .font(opencode_ui::dialog::TITLE)
                .color(p.text)
                .wrap()
                .w_full(),
        )
        .child(
            text(format!("{} · {}", request.plugin_name, request.plugin_id))
                .font(opencode_ui::style::UI_MED)
                .color(p.text)
                .wrap()
                .w_full(),
        )
        .child(
            text(format!("{}: {}", approval_capability_label(&request.capability), request.resource))
                .font(BODY)
                .color(p.accent)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        );
    let summary = approval_summary(request);
    if !summary.is_empty() {
        body = body.child(
            text(summary)
                .font(BODY)
                .color(p.muted)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        );
    }
    let kit = opencode_ui::palette::kit(p);
    let footer = row()
        .key("plugin-approval-foot")
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(
            button(crate::i18n::t("Deny"), rune_kit::ButtonVariant::Ghost)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    let _ = answer_approval(s, tx, ApprovalDecision::Deny);
                })
                .build(&kit),
        )
        .child(
            button(crate::i18n::t("Allow once"), rune_kit::ButtonVariant::Neutral)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    let _ = answer_approval(s, tx, ApprovalDecision::Once);
                })
                .build(&kit),
        )
        .child(
            button(crate::i18n::t("Allow for this session"), rune_kit::ButtonVariant::Neutral)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    let _ = answer_approval(s, tx, ApprovalDecision::Session);
                })
                .build(&kit),
        )
        .child(
            button(crate::i18n::t("Always allow"), rune_kit::ButtonVariant::Contrast)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    let _ = answer_approval(s, tx, ApprovalDecision::Always);
                })
                .build(&kit),
        );
    body = body.child(footer);
    let card = dialog_card(p, DialogKind::Form)
        .key("plugin-approval-card")
        .w(480.0)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| {
            let _ = answer_approval(s, _tx, ApprovalDecision::Deny);
        })
        .child(body);
    let children = sized_modal("plugin-approval-modal", p, opencode_ui::dialog::DialogSize::Normal, Fit::Content, win, card);
    Some(
        col()
            .key("plugin-approval-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(children),
    )
}

/// Draws the plugin dialog (confirm / select / input / editor) over the window.
pub fn dialog_layer(state: &State, cx: &mut rune::Cx<State>) -> Option<El> {
    use opencode_ui::widgets::{BODY, DialogKind, Fit, button, dialog_card, sized_modal};
    let dialog = state.plugins.dialog.as_ref()?;
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let mut body = col()
        .key("plugin-dialog-body")
        .w_full()
        .padding(18.0)
        .gap(10.0)
        .child(
            text(dialog.title.clone())
                .font(opencode_ui::dialog::TITLE)
                .color(p.text)
                .wrap()
                .w_full(),
        );
    if !dialog.body.is_empty() {
        body = body.child(
            text(dialog.body.clone())
                .font(UI)
                .color(p.muted)
                .wrap()
                .w_full(),
        );
    }
    match dialog.kind.as_str() {
        "select" => {
            for (index, (value, label)) in dialog.options.iter().enumerate() {
                let on = index == dialog.selected;
                let value_for_press = value.clone();
                body = body.child(
                    row()
                        .key(format!("plugin-dialog-option-{index}"))
                        .role("button")
                        .label(label.clone())
                        .w_full()
                        .h(32.0)
                        .px(10.0)
                        .gap(8.0)
                        .center_y()
                        .radius(6.0)
                        .fill(if on { p.row_active.alpha(0.45) } else { rune::Color::TRANSPARENT })
                        .hover(p.hover.alpha(0.45))
                        .hit()
                        .on_press(move |s: &mut State, _tx: &mut Tx| {
                            dialog_answer(s, json!({"value": value_for_press.clone()}));
                        })
                        .child(text(label.clone()).font(UI).color(p.text)),
                );
            }
        }
        "input" => {
            let field = opencode_ui::style::field(&dialog.edit, BODY)
                .key("plugin-dialog-input")
                .w_full()
                .color(p.text)
                .caret(p.text, p.selection)
                .placeholder(dialog.placeholder.clone(), p.faint)
                .on_edit_opt(|s: &mut State| s.plugins.dialog.as_mut().map(|d| &mut d.edit))
                .on_submit(|s: &mut State, _tx: &mut Tx| {
                    let value = s
                        .plugins
                        .dialog
                        .as_ref()
                        .map(|d| d.edit.text.clone())
                        .unwrap_or_default();
                    dialog_answer(s, json!({"value": value}));
                });
            body = body.child(
                col()
                    .w_full()
                    .radius(6.0)
                    .fill(p.layer2.alpha(0.45))
                    .border(1.0, p.border)
                    .px(8.0)
                    .py(6.0)
                    .child(field),
            );
        }
        "editor" => {
            let field = opencode_ui::style::field(&dialog.edit, BODY)
                .key("plugin-dialog-input")
                .w_full()
                .min_h(90.0)
                .return_inserts_newline(true)
                .wrap()
                .wrap_anywhere()
                .color(p.text)
                .caret(p.text, p.selection)
                .placeholder(dialog.placeholder.clone(), p.faint)
                .on_edit_opt(|s: &mut State| s.plugins.dialog.as_mut().map(|d| &mut d.edit));
            body = body.child(
                col()
                    .w_full()
                    .radius(6.0)
                    .fill(p.layer2.alpha(0.45))
                    .border(1.0, p.border)
                    .px(8.0)
                    .py(6.0)
                    .max_h(200.0)
                    .scroll(rune::ScrollSpec { stick_bottom: false })
                    .child(field),
            );
        }
        _ => {}
    }
    let mut footer = row().key("plugin-dialog-foot").w_full().gap(8.0).justify_end();
    footer = footer.child(
        button(crate::i18n::t("Cancel"), rune_kit::ButtonVariant::Ghost)
            .on_press(|s: &mut State| {
                dialog_answer(s, json!({"cancelled": true}));
            })
            .build(&opencode_ui::palette::kit(p)),
    );
    if dialog.kind != "select" {
        footer = footer.child(
            button(crate::i18n::t("Confirm"), rune_kit::ButtonVariant::Contrast)
                .on_press(|s: &mut State| {
                    let value = match s.plugins.dialog.as_ref().map(|d| d.kind.as_str()) {
                        Some("input") | Some("editor") => {
                            let text_value = s
                                .plugins
                                .dialog
                                .as_ref()
                                .map(|d| d.edit.text.clone())
                                .unwrap_or_default();
                            json!(text_value)
                        }
                        _ => json!(true),
                    };
                    dialog_answer(s, json!({"value": value}));
                })
                .build(&opencode_ui::palette::kit(p)),
        );
    }
    body = body.child(footer);
    let card = dialog_card(p, DialogKind::Form)
        .key("plugin-dialog-card")
        .w(440.0)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| {
            dialog_answer(s, json!({"cancelled": true}));
        })
        .child(body);
    let children = sized_modal("plugin-dialog-modal", p, opencode_ui::dialog::DialogSize::Normal, Fit::Content, win, card);
    Some(
        col()
            .key("plugin-dialog-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(children),
    )
}

fn ensure_host_channel(state: &mut State) {
    if state.plugins.host_rx.is_none() {
        let (tx, rx) = std::sync::mpsc::channel();
        state.plugins.host_tx = Some(tx);
        state.plugins.host_rx = Some(rx);
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn expand_template(state: &State, raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    if raw == "~" {
        return home_dir();
    }
    if let Some(rest) = raw.strip_prefix("<project>") {
        let base = state.cwd.clone().map(PathBuf::from).unwrap_or_default();
        return base.join(rest.trim_start_matches('/'));
    }
    let path = PathBuf::from(raw);
    if path.is_relative()
        && let Some(cwd) = state.cwd.as_deref()
    {
        return Path::new(cwd).join(path);
    }
    path
}

fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(parent) = std::fs::canonicalize(parent)
    {
        return parent.join(name);
    }
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn fs_allowed(state: &State, plugin_id: &str, op: &str, raw_path: &str) -> Result<PathBuf, String> {
    let resolved = normalize_path(&expand_template(state, raw_path));
    let manifest = state
        .plugins
        .entries
        .iter()
        .find(|entry| entry.id == plugin_id)
        .and_then(|entry| entry.manifest.as_ref())
        .ok_or_else(|| "unknown plugin".to_owned())?;
    let prefix = format!("{op}:");
    for permission in &manifest.permissions {
        if let Some(root) = permission.strip_prefix(&prefix) {
            let root = normalize_path(&expand_template(state, root));
            if resolved.starts_with(&root) {
                return Ok(resolved);
            }
        }
    }
    Err(format!("permission {op} not granted for {}", resolved.display()))
}

fn net_allowed(state: &State, plugin_id: &str, url: &str) -> bool {
    let host = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or("")
        .split('@')
        .next_back()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    let manifest = state
        .plugins
        .entries
        .iter()
        .find(|entry| entry.id == plugin_id)
        .and_then(|entry| entry.manifest.as_ref());
    let Some(manifest) = manifest else { return false };
    manifest.permissions.iter().any(|permission| {
        permission.strip_prefix("net.fetch:").is_some_and(|hosts| {
            hosts.split(',').any(|allowed| {
                let allowed = allowed.trim().to_ascii_lowercase();
                allowed == "*"
                    || allowed == host
                    || allowed
                        .strip_prefix("*.")
                        .is_some_and(|suffix| host.ends_with(&format!(".{suffix}")))
            })
        })
    })
}

fn handle_line(state: &mut State, tx: &mut Tx, plugin_id: &str, line: &str) -> bool {
    let Ok(message) = serde_json::from_str::<Value>(line) else {
        if let Some(process) = state.plugins.processes.get_mut(plugin_id) {
            process.push_log(format!("invalid JSON: {line:.120}"));
        }
        return false;
    };
    let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "ready" => {
            if let Some(process) = state.plugins.processes.get_mut(plugin_id) {
                process.push_log("ready".to_owned());
            }
            false
        }
        "log" => {
            let line_text = format!(
                "[{}] {}",
                message.get("level").and_then(Value::as_str).unwrap_or("info"),
                message.get("message").and_then(Value::as_str).unwrap_or("")
            );
            if let Some(process) = state.plugins.processes.get_mut(plugin_id) {
                process.push_log(line_text);
            }
            false
        }
        "error" => {
            let what = message
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("plugin error");
            state
                .note_fault(format!("plugin {plugin_id}: {what}"), None);
            true
        }
        "render" => {
            let panel_id = message.get("panel").and_then(Value::as_str).unwrap_or("");
            let tree = message.get("tree").cloned().unwrap_or(Value::Null);
            let Some(entry) = state
                .plugins
                .entries
                .iter()
                .find(|entry| entry.id == plugin_id)
                .cloned()
            else {
                return false;
            };
            if !tree.is_object() {
                return false;
            }
            // A file-viewer render answers a `file.open` request: its `panel` is the request key.
            if let Some(view) = state
                .plugins
                .file_views
                .get(panel_id)
                .cloned()
                .filter(|view| view.plugin_id == plugin_id)
            {
                let title = if view.title.is_empty() { view.rel.clone() } else { view.title.clone() };
                set_panel_tree_at(state, panel_id, plugin_id, panel_id, &title, tree);
                state.touch_chrome();
                return true;
            }
            let Some(manifest) = entry.manifest.as_ref() else { return false };
            let Some(contributed) = manifest
                .contributes
                .panels
                .right
                .iter()
                .find(|panel| panel.id == panel_id)
            else {
                state.note_fault(
                    format!("plugin {plugin_id}: undeclared panel {panel_id:?}"),
                    None,
                );
                return false;
            };
            set_panel_tree(state, plugin_id, panel_id, &contributed.title, tree);
            state.touch_chrome();
            true
        }
        "command" => handle_command(state, tx, plugin_id, &message),
        _ => false,
    }
}

fn permission_error(state: &mut State, plugin_id: &str, method: &str, permission: &str) -> bool {
    let err = format!("permission {permission:?} not declared for {method}");
    state
        .plugins
        .runtime_errors
        .insert(plugin_id.to_owned(), err.clone());
    send_to(
        state,
        plugin_id,
        &json!({"type": "error", "message": err}),
    );
    state.note_fault(format!("plugin {plugin_id}: {method}: {err}"), None);
    true
}

fn handle_command(state: &mut State, tx: &mut Tx, plugin_id: &str, message: &Value) -> bool {
    if let Some(pending) = approval_needed(state, plugin_id, message) {
        state.plugins.approvals.push_back(pending);
        state.touch_chrome();
        return true;
    }
    dispatch_command(state, tx, plugin_id, message)
}

fn dispatch_command(state: &mut State, tx: &mut Tx, plugin_id: &str, message: &Value) -> bool {
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    match method {
        "notify" => {
            if !has_permission(state, plugin_id, "notify") {
                return permission_error(state, plugin_id, method, "notify");
            }
            let title = message.get("title").and_then(Value::as_str).unwrap_or("Plugin");
            let body = message
                .get("body")
                .and_then(Value::as_str)
                .or_else(|| message.get("message").and_then(Value::as_str))
                .unwrap_or("");
            let kind = message.get("kind").and_then(Value::as_str).unwrap_or("info");
            if kind == "error" {
                state.note_fault(body.to_owned(), None);
            } else {
                state.note_said(title.to_owned(), body.to_owned());
            }
            true
        }
        "storage.set" | "storage.delete" | "storage.get" => {
            if !has_permission(state, plugin_id, "storage") {
                return permission_error(state, plugin_id, method, "storage");
            }
            let key = message.get("key").and_then(Value::as_str).unwrap_or("");
            if key.is_empty() {
                return false;
            }
            let mut store = read_storage(plugin_id);
            match method {
                "storage.get" => {
                    let value = store.get(key).cloned().unwrap_or(Value::Null);
                    let mut reply = json!({
                        "type": "event",
                        "name": "storage.value",
                        "key": key,
                        "value": value,
                    });
                    if let Some(id) = message.get("id") {
                        reply["id"] = id.clone();
                    }
                    send_to(state, plugin_id, &reply);
                }
                "storage.set" => {
                    if let Some(map) = store.as_object_mut() {
                        map.insert(key.to_owned(), message.get("value").cloned().unwrap_or(Value::Null));
                    }
                    if let Err(err) = write_storage(plugin_id, &store) {
                        state.note_fault(format!("plugin {plugin_id}: storage: {err}"), None);
                    }
                }
                _ => {
                    if let Some(map) = store.as_object_mut() {
                        map.remove(key);
                    }
                    if let Err(err) = write_storage(plugin_id, &store) {
                        state.note_fault(format!("plugin {plugin_id}: storage: {err}"), None);
                    }
                }
            }
            false
        }
        "open.path" | "open.reveal" | "open.url" => {
            if !has_permission(state, plugin_id, "open") {
                return permission_error(state, plugin_id, method, "open");
            }
            let target = message.get("path").and_then(Value::as_str).unwrap_or("");
            if target.is_empty() {
                return false;
            }
            match method {
                "open.path" => {
                    let _ = tx.open_path(std::path::Path::new(target));
                }
                "open.reveal" => {
                    let _ = tx.reveal_path(std::path::Path::new(target));
                }
                _ => {
                    let _ = tx.open_url(target);
                }
            }
            false
        }
        "prompt.send" => {
            if !has_permission(state, plugin_id, "prompt.send") {
                return permission_error(state, plugin_id, method, "prompt.send");
            }
            let text_value = message.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
            if text_value.trim().is_empty() {
                return false;
            }
            if let Some(supervisor) = state.supervisor.as_mut() {
                supervisor.send(
                    "plugin_prompt",
                    &pi_protocol::Command::Prompt {
                        message: text_value,
                        images: None,
                        streaming_behavior: None,
                    },
                );
                state.touch_chrome();
                true
            } else {
                state.note_fault(
                    format!("plugin {plugin_id}: prompt.send without a running pi"),
                    None,
                );
                true
            }
        }
        "clipboard.write" => {
            if !has_permission(state, plugin_id, "clipboard") {
                return permission_error(state, plugin_id, method, "clipboard");
            }
            if let Some(text_value) = message.get("text").and_then(Value::as_str) {
                tx.copy(text_value.to_owned());
            }
            false
        }
        "clipboard.read" => {
            if !has_permission(state, plugin_id, "clipboard") {
                return permission_error(state, plugin_id, method, "clipboard");
            }
            let plugin = plugin_id.to_owned();
            let request_id = message.get("id").cloned();
            tx.read_clipboard(move |s: &mut State, content: &rune::ClipboardContent, _tx: &mut Tx| {
                let text = content.text();
                let mut reply = json!({"type": "event", "name": "clipboard.value", "value": text});
                if let Some(id) = &request_id {
                    reply["id"] = id.clone();
                }
                send_to(s, &plugin, &reply);
            });
            false
        }
        "state.get" => {
            if !has_permission(state, plugin_id, "state.read") {
                return permission_error(state, plugin_id, method, "state.read");
            }
            let snapshot = json!({
                "type": "event",
                "name": "state.value",
                "project": state.cwd,
                "session_id": state.identity.session_id,
                "session_file": state.identity.session_file,
                "model": state.identity.model,
                "thinking": state.identity.thinking,
                "context_percent": state.identity.context_percent,
                "cost": state.identity.cost,
                "language": crate::i18n::active().id(),
                "theme": state.prefs.theme.id(),
            });
            let mut reply = snapshot;
            if let Some(id) = message.get("id") {
                reply["id"] = id.clone();
            }
            send_to(state, plugin_id, &reply);
            false
        }
        "dialog.confirm" | "dialog.select" | "dialog.input" | "dialog.editor" => {
            if !has_permission(state, plugin_id, "notify") {
                return permission_error(state, plugin_id, method, "notify");
            }
            let request_id = message.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            if request_id.is_empty() {
                return false;
            }
            let options: Vec<(String, String)> = message
                .get("options")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| {
                            if let Some(value) = item.as_str() {
                                Some((value.to_owned(), value.to_owned()))
                            } else {
                                let value = item.get("value").and_then(Value::as_str)?.to_owned();
                                let label = item
                                    .get("label")
                                    .and_then(Value::as_str)
                                    .unwrap_or(&value)
                                    .to_owned();
                                Some((value, label))
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let prefill = message
                .get("prefill")
                .and_then(Value::as_str)
                .or_else(|| message.get("value").and_then(Value::as_str))
                .unwrap_or("");
            state.plugins.dialog = Some(PluginDialog {
                plugin_id: plugin_id.to_owned(),
                id: request_id,
                kind: method.trim_start_matches("dialog.").to_owned(),
                title: message.get("title").and_then(Value::as_str).unwrap_or("Plugin").to_owned(),
                body: message
                    .get("message")
                    .and_then(Value::as_str)
                    .or_else(|| message.get("body").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_owned(),
                options,
                placeholder: message.get("placeholder").and_then(Value::as_str).unwrap_or("").to_owned(),
                edit: TextEdit::new(prefill),
                selected: 0,
            });
            state.touch_chrome();
            true
        }
        "fs.read" | "fs.list" | "fs.write" => {
            let op = match method {
                "fs.read" => "fs.read",
                "fs.list" => "fs.read",
                _ => "fs.write",
            };
            let raw_path = message.get("path").and_then(Value::as_str).unwrap_or("");
            let resolved = match fs_allowed(state, plugin_id, op, raw_path) {
                Ok(path) => path,
                Err(err) => {
                    let mut reply = json!({"type": "error", "message": err});
                    if let Some(id) = message.get("id") {
                        reply["id"] = id.clone();
                    }
                    send_to(state, plugin_id, &reply);
                    state.note_fault(format!("plugin {plugin_id}: {method}: permission denied"), None);
                    return true;
                }
            };
            let request_id = message.get("id").cloned();
            let mut reply = json!({"type": "event", "name": "fs.value", "path": resolved.display().to_string()});
            if let Some(id) = request_id {
                reply["id"] = id;
            }
            match method {
                "fs.read" => match std::fs::read(&resolved) {
                    Ok(bytes) if bytes.len() <= 1024 * 1024 => {
                        match String::from_utf8(bytes) {
                            Ok(content) => reply["content"] = json!(content),
                            Err(_) => reply["content"] = json!(String::from_utf8_lossy(&std::fs::read(&resolved).unwrap_or_default()).into_owned()),
                        }
                        reply["ok"] = json!(true);
                    }
                    Ok(_) => {
                        reply["ok"] = json!(false);
                        reply["error"] = json!("file is larger than 1 MiB");
                    }
                    Err(err) => {
                        reply["ok"] = json!(false);
                        reply["error"] = json!(err.to_string());
                    }
                },
                "fs.list" => match std::fs::read_dir(&resolved) {
                    Ok(dir) => {
                        let entries: Vec<Value> = dir
                            .flatten()
                            .take(500)
                            .map(|entry| {
                                let path = entry.path();
                                let is_dir = path.is_dir();
                                json!({
                                    "name": entry.file_name().to_string_lossy(),
                                    "path": path.display().to_string(),
                                    "dir": is_dir,
                                })
                            })
                            .collect();
                        reply["ok"] = json!(true);
                        reply["entries"] = json!(entries);
                    }
                    Err(err) => {
                        reply["ok"] = json!(false);
                        reply["error"] = json!(err.to_string());
                    }
                },
                _ => {
                    let content = message.get("content").and_then(Value::as_str).unwrap_or("");
                    if content.len() > 1024 * 1024 {
                        reply["ok"] = json!(false);
                        reply["error"] = json!("content is larger than 1 MiB");
                    } else {
                        if let Some(parent) = resolved.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        match std::fs::write(&resolved, content.as_bytes()) {
                            Ok(()) => reply["ok"] = json!(true),
                            Err(err) => {
                                reply["ok"] = json!(false);
                                reply["error"] = json!(err.to_string());
                            }
                        }
                    }
                }
            }
            send_to(state, plugin_id, &reply);
            false
        }
        "net.fetch" => {
            let url = message.get("url").and_then(Value::as_str).unwrap_or("").to_owned();
            if url.is_empty() {
                return false;
            }
            if !net_allowed(state, plugin_id, &url) {
                let mut reply = json!({"type": "error", "message": "permission denied for this host"});
                if let Some(id) = message.get("id") {
                    reply["id"] = id.clone();
                }
                send_to(state, plugin_id, &reply);
                state.note_fault(format!("plugin {plugin_id}: net.fetch: permission denied"), None);
                return true;
            }
            ensure_host_channel(state);
            let Some(tx) = state.plugins.host_tx.clone() else { return false };
            let plugin = plugin_id.to_owned();
            let waker = state.pi_waker.clone();
            let request_id = message.get("id").cloned();
            let method_name = message
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("GET")
                .to_ascii_uppercase();
            let headers: Vec<(String, String)> = message
                .get("headers")
                .and_then(Value::as_object)
                .map(|map| {
                    map.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                        .collect()
                })
                .unwrap_or_default();
            let body = message.get("body").and_then(Value::as_str).unwrap_or("").to_owned();
            std::thread::Builder::new()
                .name("plugin-net".into())
                .stack_size(512 * 1024)
                .spawn(move || {
                    let agent = net_trust::build_agent(
                        net_trust::agent_config()
                            .timeout_global(Some(std::time::Duration::from_secs(10)))
                            .http_status_as_error(false)
                            .build(),
                    );
                    macro_rules! finish {
                        ($request:expr) => {{
                            match $request {
                                Ok(mut response) => {
                                    let status = response.status().as_u16();
                                    let text_value = response
                                        .body_mut()
                                        .read_to_string()
                                        .map(|mut body_text| {
                                            if body_text.len() > 512 * 1024 {
                                                let mut cut = 512 * 1024;
                                                while !body_text.is_char_boundary(cut) {
                                                    cut -= 1;
                                                }
                                                body_text.truncate(cut);
                                            }
                                            body_text
                                        })
                                        .unwrap_or_default();
                                    (true, status, text_value, String::new())
                                }
                                Err(err) => (false, 0, String::new(), err.to_string()),
                            }
                        }};
                    }
                    let (ok, status, text_value, err_text) = match method_name.as_str() {
                        "POST" => {
                            let mut request = agent.post(&url);
                            for (name, value) in &headers {
                                request = request.header(name.as_str(), value.as_str());
                            }
                            finish!(request.send(body.as_bytes()))
                        }
                        "PUT" => {
                            let mut request = agent.put(&url);
                            for (name, value) in &headers {
                                request = request.header(name.as_str(), value.as_str());
                            }
                            finish!(request.send(body.as_bytes()))
                        }
                        "DELETE" => {
                            let mut request = agent.delete(&url);
                            for (name, value) in &headers {
                                request = request.header(name.as_str(), value.as_str());
                            }
                            finish!(request.call())
                        }
                        _ => {
                            let mut request = agent.get(&url);
                            for (name, value) in &headers {
                                request = request.header(name.as_str(), value.as_str());
                            }
                            finish!(request.call())
                        }
                    };
                    let mut reply = json!({"type": "event", "name": "net.value"});
                    if let Some(id) = request_id {
                        reply["id"] = id;
                    }
                    if ok {
                        reply["ok"] = json!(true);
                        reply["status"] = json!(status);
                        reply["body"] = json!(text_value);
                    } else {
                        reply["ok"] = json!(false);
                        reply["error"] = json!(err_text);
                    }
                    let _ = tx.send((plugin, reply));
                    if let Some(wake) = waker {
                        wake();
                    }
                })
                .ok();
            false
        }
        _ => {
            send_to(
                state,
                plugin_id,
                &json!({"type": "error", "message": format!("unknown method {method:?}")}),
            );
            false
        }
    }
}

pub fn poll(state: &mut State, tx: &mut Tx) -> bool {
    ensure_discovered(state);
    let tooling = crate::TOOLING.load(std::sync::atomic::Ordering::Relaxed);
    if !tooling {
        let enabled: Vec<String> = state
            .plugins
            .entries
            .iter()
            .filter(|entry| is_enabled(state, &entry.id) && entry.manifest.is_some())
            .map(|entry| entry.id.clone())
            .collect();
        for id in enabled {
            if !state.plugins.processes.contains_key(&id) {
                start_plugin(state, &id);
            }
        }
    }
    let mut changed = false;
    let now = Instant::now();
    let retry: Vec<String> = state
        .plugins
        .processes
        .iter()
        .filter(|(id, process)| {
            is_enabled(state, id)
                && process.status != Status::Running
                && process.retry_at.is_some_and(|at| at <= now)
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in retry {
        if let Some(process) = state.plugins.processes.get_mut(&id) {
            process.retry_at = None;
            process.status = Status::Running;
        }
        restart_plugin(state, &id);
        changed = true;
    }
    if sync_setting_inputs(state) {
        changed = true;
    }
    ensure_host_channel(state);
    let extras: Vec<(String, Value)> = state
        .plugins
        .host_rx
        .as_ref()
        .map(|rx| {
            let mut out = Vec::new();
            while let Ok(item) = rx.try_recv() {
                out.push(item);
            }
            out
        })
        .unwrap_or_default();
    for (plugin_id, message) in extras {
        send_to(state, &plugin_id, &message);
        changed = true;
    }
    let ids: Vec<String> = state.plugins.processes.keys().cloned().collect();
    for id in ids {
        let lines = state
            .plugins
            .processes
            .get(&id)
            .map(PluginProcess::lines)
            .unwrap_or_default();
        for line in lines {
            if handle_line(state, tx, &id, &line) {
                changed = true;
            }
        }
        let exited = state.plugins.processes.get_mut(&id).and_then(PluginProcess::exited);
        if let Some(reason) = exited {
            let enabled = is_enabled(state, &id);
            let mut schedule_retry = false;
            if let Some(process) = state.plugins.processes.get_mut(&id) {
                process.status = Status::Failed(reason.clone());
                if enabled && process.restarts < 2 {
                    process.restarts += 1;
                    let delay = Duration::from_millis(500 * (1 << process.restarts.min(3)));
                    process.retry_at = Some(Instant::now() + delay);
                    schedule_retry = true;
                }
            }
            let _ = schedule_retry;
            state.note_fault(format!("plugin {id}: {reason}"), None);
            changed = true;
        }
    }
    // Forward project/session changes to running plugins.
    let cwd = state.cwd.clone();
    if state.plugins.last_cwd != cwd {
        if state.plugins.last_cwd.is_some()
            && let Some(path) = cwd.as_deref()
        {
            let ids: Vec<String> = state.plugins.processes.keys().cloned().collect();
            for id in ids {
                send_to(
                    state,
                    &id,
                    &json!({"type": "event", "name": "project.changed", "path": path}),
                );
            }
            changed = true;
        }
        state.plugins.last_cwd = cwd;
    }
    let session = state.identity.session_id.clone();
    if state.plugins.last_session != session {
        if state.plugins.last_session.is_some()
            && let Some(id_s) = session.as_deref()
        {
            let ids: Vec<String> = state.plugins.processes.keys().cloned().collect();
            for id in ids {
                send_to(
                    state,
                    &id,
                    &json!({
                        "type": "event",
                        "name": "session.changed",
                        "session_id": id_s,
                        "session_file": state.identity.session_file,
                    }),
                );
            }
            changed = true;
        }
        state.plugins.last_session = session;
    }
    // Forward coarse agent/transcript activity to running plugins.
    if state.streaming != state.plugins.last_streaming {
        state.plugins.last_streaming = state.streaming;
        let name = if state.streaming { "agent.start" } else { "agent.settled" };
        let ids: Vec<String> = state.plugins.processes.keys().cloned().collect();
        for id in ids {
            send_to(state, &id, &json!({"type": "event", "name": name}));
        }
        changed = true;
    }
    let message_count = state.transcript.messages.len();
    if message_count != state.plugins.last_message_count {
        state.plugins.last_message_count = message_count;
        let ids: Vec<String> = state.plugins.processes.keys().cloned().collect();
        for id in ids {
            send_to(
                state,
                &id,
                &json!({"type": "event", "name": "transcript.changed", "count": message_count}),
            );
        }
        changed = true;
    }
    changed
}

/// A deterministic scene for snapshots/tests: a running Todo example plugin with a rendered panel.
pub fn scene_demo(state: &mut State) {
    let manifest = manifest::parse(
        r#"{
            "api": "1",
            "id": "example.todo",
            "name": "Todo",
            "version": "0.1.0",
            "description": "Minimal todo list in the right sidebar",
            "author": "pi-rune",
            "main": { "command": ["python3", "main.py"] },
            "permissions": ["notify", "storage", "panel.right", "state.read"],
            "contributes": {
                "palette": [{ "id": "todo.open", "title": "Open Todo panel", "note": "Track session todos", "panel": "todo" }],
                "panels": { "right": [{ "id": "todo", "title": "Todo" }] },
                "shortcuts": [{ "id": "todo.toggle", "label": "Open Todo panel", "description": "Show the Todo side panel", "default": "ctrl+alt+t", "panel": "todo" }],
                "settings": [{ "page": "extensions", "title": "Todo", "rows": [
                    { "type": "switch", "id": "show_done", "label": "Show completed tasks", "description": "Hide finished todos from the panel", "default": true },
                    { "type": "input", "id": "heading", "label": "Heading text", "description": "Title shown above the list", "default": "Session todos", "placeholder": "Heading" },
                    { "type": "select", "id": "density", "label": "Density", "options": [{"value": "cozy", "label": "Cozy"}, {"value": "compact", "label": "Compact"}], "default": "cozy" }
                ] }]
            }
        }"#,
    )
    .ok();
    state.plugins.discovered = true;
    state.plugins.entries = vec![PluginEntry {
        id: "example.todo".into(),
        name: "Todo".into(),
        version: "0.1.0".into(),
        description: "Minimal todo list in the right sidebar".into(),
        author: "pi-rune".into(),
        dir: crate::projects::config_dir().join("plugins/example.todo"),
        manifest,
        error: None,
    }];
    state.prefs.plugins.insert("example.todo".into(), true);
    state.plugins.simulated.insert("example.todo".into());
    ensure_plugin_settings(state, "example.todo");
    set_panel_tree(
        state,
        "example.todo",
        "todo",
        "Todo",
        json!({
            "type": "col",
            "gap": 10,
            "children": [
                { "type": "text", "text": "Session todos", "tone": "text" },
                { "type": "list", "action": "toggle", "selected": "1", "items": [
                    { "id": "1", "title": "Try pi-rune plugins", "note": "open" },
                    { "id": "2", "title": "Write a custom panel", "note": "done" }
                ]},
                { "type": "progress", "value": 1, "max": 2 },
                { "type": "row", "gap": 6, "children": [
                    { "type": "input", "key": "new", "placeholder": "New task…" },
                    { "type": "button", "label": "Add", "action": "add", "variant": "contrast" }
                ]},
                { "type": "divider" },
                { "type": "switch", "key": "show_done", "checked": true }
            ]
        }),
    );
    state.git_panel.open = true;
    state.git_panel.plugin_tab = Some(panel_key("example.todo", "todo"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/example.todo")
    }

    fn state_with_plugin(permissions: &[&str]) -> State {
        let mut state = State::default();
        let raw = json!({
            "api": "1", "id": "demo.test", "name": "Demo",
            "main": { "command": ["true"] },
            "permissions": permissions,
        })
        .to_string();
        let manifest = manifest::parse(&raw).expect("manifest");
        state.plugins.discovered = true;
        state.plugins.entries = vec![PluginEntry {
            id: "demo.test".into(),
            name: "Demo".into(),
            version: "0.1.0".into(),
            description: String::new(),
            author: String::new(),
            dir: PathBuf::from("/tmp"),
            manifest: Some(manifest),
            error: None,
        }];
        state.cwd = Some("/tmp/pi-rune-fs-test".into());
        state
    }

    #[test]
    fn plugin_themes_and_backgrounds_are_resolved_for_enabled_plugins() {
        let dir = std::env::temp_dir().join(format!("pi-rune-plugin-look-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("grid.wgsl"), "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }").unwrap();
        let mut state = state_with_plugin(&[]);
        let manifest = manifest::parse(r##"{
            "api": "1", "id": "demo.test", "name": "Demo",
            "main": { "command": ["true"] },
            "contributes": {
                "themes": [{ "id": "ocean", "label": "Ocean", "tokens": { "accent": "#7aa2f7" } }],
                "backgrounds": [{ "id": "grid", "label": "Grid", "wgsl": "grid.wgsl" }]
            }
        }"##).expect("manifest");
        state.plugins.entries[0].manifest = Some(manifest);
        state.plugins.entries[0].dir = dir.clone();
        assert!(theme_for(&state, "demo.test:ocean").is_none(), "disabled plugin");
        state.plugins.simulated.insert("demo.test".into());
        let theme = theme_for(&state, "demo.test:ocean").expect("theme");
        let base = opencode_ui::palette::pal(true);
        let themed = apply_theme(*base, &theme);
        assert_eq!(themed.accent, crate::settings::parse_hex("#7aa2f7").unwrap());
        assert_eq!(themes(&state).len(), 1);
        assert_eq!(backgrounds(&state).len(), 1);
        assert!(background_source(&state, "demo.test:grid").is_some());
        assert!(background_source(&state, "demo.test:../evil").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_viewers_select_by_extension_and_enabled_state() {
        let mut state = state_with_plugin(&["panel.right"]);
        let manifest = manifest::parse(
            r#"{
                "api": "1", "id": "demo.test", "name": "Demo",
                "main": { "command": ["true"] },
                "contributes": { "fileViewers": [{ "id": "logs", "title": "Log viewer", "extensions": [".log", "txt"] }] }
            }"#,
        )
        .expect("manifest");
        state.plugins.entries[0].manifest = Some(manifest);
        assert!(file_viewer_for(&state, "debug.log").is_none(), "disabled plugin");
        state.plugins.simulated.insert("demo.test".into());
        assert!(file_viewer_for(&state, "debug.log").is_some());
        assert!(file_viewer_for(&state, "notes.TXT").is_some(), "extension match is case-insensitive");
        assert!(file_viewer_for(&state, "lib.rs").is_none());
    }

    #[test]
    fn capability_requests_queue_and_respect_session_grants() {
        let dir = std::env::temp_dir().join(format!("pi-rune-approval-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = state_with_plugin(&["fs.read:<project>", "notify"]);
        state.cwd = Some(dir.display().to_string());
        let mut tx = Tx::default();
        let read = json!({"type": "command", "method": "fs.list", "path": "<project>", "id": "r1"});
        assert!(handle_command(&mut state, &mut tx, "demo.test", &read));
        assert_eq!(state.plugins.approvals.len(), 1, "first read waits for approval");
        let key = state.plugins.approvals.front().map(|approval| approval.key.clone()).unwrap();
        assert!(key.starts_with("fs.read:"), "key names the capability: {key}");
        assert!(answer_approval(&mut state, &mut tx, ApprovalDecision::Session));
        assert!(state.plugins.approvals.is_empty());
        assert!(is_granted(&state, "demo.test", &key));
        let _ = handle_command(&mut state, &mut tx, "demo.test", &read);
        assert!(state.plugins.approvals.is_empty(), "session grant skips asking again");
        assert!(!is_granted(&state, "demo.test", "fs.read:/etc/passwd"));
        let denied = json!({"type": "command", "method": "net.fetch", "url": "https://example.com/", "id": "n1"});
        let _ = handle_command(&mut state, &mut tx, "demo.test", &denied);
        assert!(state.plugins.approvals.is_empty(), "static denial is not queued for approval");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn approval_card_text_is_localized() {
        let approval = |summary: &str| PluginApproval {
            plugin_id: "demo.test".into(),
            plugin_name: "Demo".into(),
            capability: "fs.read".into(),
            resource: "/tmp/a".into(),
            summary: summary.into(),
            key: "fs.read:/tmp/a".into(),
            command: json!({}),
        };
        crate::i18n::set(crate::i18n::Language::SimplifiedChinese);
        assert_eq!(approval_capability_label("fs.read"), "读取文件");
        assert_eq!(approval_capability_label("fs.list"), "列出目录");
        assert_eq!(approval_capability_label("net.fetch"), "网络请求");
        assert_eq!(approval_capability_label("prompt.send"), "向 pi 发送提示词");
        assert_eq!(approval_summary(&approval("Read the system clipboard")), "读取系统剪贴板");
        assert_eq!(approval_summary(&approval("FS_UNKNOWN")), "FS_UNKNOWN");
        assert_eq!(
            approval_summary(&approval("Send a prompt to pi: hello")),
            "向 pi 发送提示词: hello"
        );
        assert_eq!(
            approval_summary(&approval("Requested by plugin: open.path")),
            "插件请求: open.path"
        );
        crate::i18n::set(crate::i18n::Language::English);
        assert_eq!(approval_capability_label("fs.read"), "Read file");
        assert_eq!(approval_summary(&approval("Read the system clipboard")), "Read the system clipboard");
    }

    #[test]
    fn fs_and_net_permissions_are_enforced() {
        let state = state_with_plugin(&["fs.read:<project>/notes", "net.fetch:api.github.com,*.example.com"]);
        assert!(fs_allowed(&state, "demo.test", "fs.read", "<project>/notes/a.txt").is_ok());
        assert!(fs_allowed(&state, "demo.test", "fs.read", "<project>/other/a.txt").is_err());
        assert!(fs_allowed(&state, "demo.test", "fs.read", "/etc/passwd").is_err());
        assert!(fs_allowed(&state, "demo.test", "fs.write", "<project>/notes/a.txt").is_err());
        assert!(net_allowed(&state, "demo.test", "https://api.github.com/repos/x"));
        assert!(net_allowed(&state, "demo.test", "https://sub.example.com/path"));
        assert!(!net_allowed(&state, "demo.test", "https://evil.com/"));
        assert!(!net_allowed(&state, "demo.test", "https://example.com/"));
        let denied = state_with_plugin(&["notify"]);
        assert!(!net_allowed(&denied, "demo.test", "https://api.github.com/"));
    }

    #[test]
    fn dialog_keys_cancel_and_confirm() {
        let mut state = state_with_plugin(&["notify"]);
        let mut tx = Tx::default();
        state.plugins.dialog = Some(PluginDialog {
            plugin_id: "demo.test".into(),
            id: "ask-1".into(),
            kind: "confirm".into(),
            title: "Allow?".into(),
            body: "Sure?".into(),
            ..PluginDialog::default()
        });
        let esc = rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() };
        assert!(keys(&mut state, &esc, &mut tx));
        assert!(state.plugins.dialog.is_none(), "cancel closes the dialog");
        state.plugins.dialog = Some(PluginDialog {
            plugin_id: "demo.test".into(),
            id: "ask-2".into(),
            kind: "select".into(),
            options: vec![("a".into(), "A".into()), ("b".into(), "B".into())],
            ..PluginDialog::default()
        });
        let down = rune::KeyEvent { key: rune::Key::Down, mods: rune::Mods::default() };
        assert!(keys(&mut state, &down, &mut tx));
        assert_eq!(state.plugins.dialog.as_ref().map(|d| d.selected), Some(1));
        let enter = rune::KeyEvent { key: rune::Key::Enter, mods: rune::Mods::default() };
        assert!(keys(&mut state, &enter, &mut tx));
        assert!(state.plugins.dialog.is_none());
    }

    #[test]
    fn example_plugin_round_trips_render_and_actions() {
        let dir = example_dir();
        let raw = std::fs::read_to_string(dir.join("plugin.json")).expect("manifest");
        let manifest = manifest::parse(&raw).expect("valid manifest");
        let process = PluginProcess::spawn(&manifest, &dir, None).expect("spawn python plugin");
        let mut rx_lines = Vec::new();
        process
            .send(&json!({
                "type": "init", "api": "1", "plugin_id": "example.todo",
                "project": "/tmp", "language": "en", "theme": "dark",
            }))
            .expect("init");
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            for line in process.lines() {
                if line.contains("\"storage.get\"") {
                    process
                        .send(&json!({
                            "type": "event", "name": "storage.value", "id": "boot",
                            "key": "items",
                            "value": [{"id": "1", "title": "Try pi-rune plugins", "done": false}],
                        }))
                        .expect("reply storage");
                }
                rx_lines.push(line);
            }
            if rx_lines.iter().any(|line| line.contains("\"render\"")) {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(
            rx_lines.iter().any(|line| line.contains("\"ready\"")),
            "ready: {rx_lines:?}"
        );
        assert!(
            rx_lines
                .iter()
                .any(|line| line.contains("\"panel\": \"todo\"") || line.contains("\"panel\":\"todo\"")),
            "render: {rx_lines:?}"
        );
        process
            .send(&json!({
                "type": "event", "name": "panel.action", "panel": "todo",
                "action": "add", "values": {"new": "Write a plugin"},
            }))
            .expect("action");
        rx_lines.clear();
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            for line in process.lines() {
                rx_lines.push(line);
            }
            if rx_lines.iter().any(|line| line.contains("Write a plugin")) {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(
            rx_lines.iter().any(|line| line.contains("Write a plugin")),
            "action re-render: {rx_lines:?}"
        );
    }
}
