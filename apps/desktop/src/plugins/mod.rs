//! Client-side plugins (M1): declarative `plugin.json` manifest + out-of-process JSONL runtime
//! with host-rendered declarative UI panels.

pub mod manifest;
pub mod supervisor;
pub mod ui;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use opencode_ui::palette::Pal;
use opencode_ui::style::UI;
use rune::{El, TextEdit, Tx, col, text};
use serde_json::{Value, json};

use crate::state::State;
use manifest::{Manifest, PaletteItem};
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
    let Some(process) = state.plugins.processes.get(plugin_id) else { return };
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
            });
            if let Err(err) = process.send(&init) {
                state.plugins.runtime_errors.insert(id.to_owned(), err.clone());
                state.note_fault(format!("plugin {id}: {err}"), None);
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

/// Installs or replaces a panel's tree (used by `render` messages and scene/test helpers).
pub fn set_panel_tree(state: &mut State, plugin_id: &str, panel_id: &str, title: &str, tree: Value) {
    let key = panel_key(plugin_id, panel_id);
    let (mut forms, mut bools, mut strings) = state
        .plugins
        .panels
        .remove(&key)
        .map(|panel| (panel.forms, panel.bools, panel.strings))
        .unwrap_or_default();
    ui::collect_fields(&tree, &mut forms, &mut bools, &mut strings);
    state.plugins.panels.insert(
        key,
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

pub fn panel(state: &State, p: &Pal, key: &str) -> El {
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
            if !tree.is_object() {
                return false;
            }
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
                "panels": { "right": [{ "id": "todo", "title": "Todo" }] }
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
