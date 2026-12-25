//! Enables/disables pi MCP servers, extensions and skills by editing pi's own JSON files,
//! then asks the running pi session to reload resources through the bundled `/pi-rune-reload`
//! extension command (built-in TUI `/reload` is not executable via RPC prompts).

use std::path::{Path, PathBuf};

use pi_protocol::Command;
use serde_json::{Value, json};

pub(crate) fn agent_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".pi/agent")
}

pub(crate) fn read_json(path: &Path) -> Result<Value, String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.pi-rune.tmp");
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Toggles an MCP server with project-scoped semantics matching Pi's `/mcp`:
/// with an active project, global servers get an `{"enabled": ...}` override in `.pi/mcp.json`
/// (the global file is never modified), while project entries are edited in place. Without a
/// project open, toggles the global `mcp.json` directly.
pub fn set_mcp_enabled(cwd: Option<&str>, name: &str, enabled: bool) -> Result<(), String> {
    let global = crate::mcp::global_path();
    let project = crate::mcp::project_path(cwd);
    set_mcp_enabled_at(&global, project.as_deref(), name, enabled)
}

fn ensure_schema(value: &mut Value) {
    if let Some(object) = value.as_object_mut() {
        object.entry("$schema").or_insert_with(|| {
            json!("https://pi.dev/schemas/mcp.schema.json")
        });
    }
}

/// Path-explicit implementation so tests never touch the user's real HOME.
pub(crate) fn set_mcp_enabled_at(
    global: &Path,
    project: Option<&Path>,
    name: &str,
    enabled: bool,
) -> Result<(), String> {
    let global_root = read_json(global)?;
    let global_server = global_root.get("mcpServers").and_then(|m| m.get(name));
    let global_has = global_server.is_some();
    let global_enabled = global_server
        .and_then(|s| s.get("enabled"))
        .and_then(Value::as_bool);

    if let Some(project_path) = project {
        let mut project_root = read_json(project_path)?;
        let has_project_entry = project_root.get("mcpServers").and_then(|m| m.get(name)).is_some();
        if has_project_entry {
            ensure_schema(&mut project_root);
            let servers = project_root
                .get_mut("mcpServers")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| format!("{}: mcpServers is not an object", project_path.display()))?;
            let is_override_only = servers
                .get(name)
                .map(|e| e.get("command").is_none() && e.get("url").is_none())
                .unwrap_or(false);
            {
                let entry = servers
                    .get_mut(name)
                    .and_then(Value::as_object_mut)
                    .ok_or("MCP server entry must be an object")?;
                if !enabled {
                    entry.insert("enabled".into(), json!(false));
                } else if is_override_only && global_enabled == Some(false) {
                    // Global is disabled; `true` is an explicit override (Pi supports both directions).
                    entry.insert("enabled".into(), json!(true));
                } else {
                    entry.remove("enabled");
                }
            }
            if is_override_only
                && servers.get(name).and_then(Value::as_object).is_some_and(|o| o.is_empty())
            {
                servers.remove(name);
            }
            return write_json(project_path, &project_root);
        }

        if !global_has {
            return Err(format!("MCP server \"{name}\" is not in global or project mcp.json"));
        }
        if enabled && global_enabled != Some(false) {
            // Enabled from global config with no override: already enabled, no file write needed.
            return Ok(());
        }
        ensure_schema(&mut project_root);
        let root_obj = project_root
            .as_object_mut()
            .ok_or("project mcp.json root is not an object")?;
        let servers = root_obj.entry("mcpServers").or_insert_with(|| json!({}));
        if !servers.is_object() {
            return Err(format!("{}: mcpServers is not an object", project_path.display()));
        }
        if let Some(map) = servers.as_object_mut() {
            map.insert(name.to_owned(), json!({ "enabled": enabled }));
        }
        return write_json(project_path, &project_root);
    }

    // No project context: edit global `mcp.json`.
    if !global_has {
        return Err(format!("unknown MCP server: {name}"));
    }
    let mut value = global_root;
    ensure_schema(&mut value);
    let server = value
        .get_mut("mcpServers")
        .and_then(|m| m.get_mut(name))
        .ok_or_else(|| format!("unknown MCP server: {name}"))?;
    if enabled {
        server.as_object_mut().map(|o| o.remove("enabled"));
    } else {
        server["enabled"] = json!(false);
    }
    write_json(global, &value)
}

/// Adds or removes `-<target>` in the user `settings.json`'s `extensions` or `skills` array
/// (the same mechanism `pi config` uses).
pub fn set_resource_enabled(kind: &str, target: &str, enabled: bool) -> Result<(), String> {
    debug_assert!(matches!(kind, "extensions" | "skills"));
    let path = agent_dir().join("settings.json");
    let mut value = read_json(&path)?;
    let entry = format!("-{target}");
    let list = value
        .as_object_mut()
        .ok_or("settings.json is not an object")?
        .entry(kind)
        .or_insert_with(|| json!([]));
    let arr = list.as_array_mut().ok_or_else(|| format!("{kind} is not an array"))?;
    arr.retain(|v| v.as_str() != Some(entry.as_str()));
    if !enabled {
        arr.push(json!(entry));
    }
    write_json(&path, &value)
}

pub fn resource_enabled(settings: &Value, kind: &str, target: &str) -> bool {
    let entry = format!("-{target}");
    !settings
        .get(kind)
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(entry.as_str())))
}

pub fn settings_path() -> PathBuf {
    agent_dir().join("settings.json")
}

/// Adds a skill/extension path to `settings.json`, clearing any exclusion for it.
pub fn add_resource(kind: &str, target: &str) -> Result<(), String> {
    debug_assert!(matches!(kind, "extensions" | "skills"));
    let path = settings_path();
    let mut value = read_json(&path)?;
    let list = value
        .as_object_mut()
        .ok_or("settings.json is not an object")?
        .entry(kind)
        .or_insert_with(|| json!([]));
    let arr = list.as_array_mut().ok_or_else(|| format!("{kind} is not an array"))?;
    let excluded = format!("-{target}");
    arr.retain(|v| v.as_str() != Some(excluded.as_str()));
    if !arr.iter().any(|v| v.as_str() == Some(target)) {
        arr.push(json!(target));
    }
    write_json(&path, &value)
}

/// Removes a skill/extension path (and any exclusion) from `settings.json`.
pub fn remove_resource(kind: &str, target: &str) -> Result<bool, String> {
    debug_assert!(matches!(kind, "extensions" | "skills"));
    let path = settings_path();
    let mut value = read_json(&path)?;
    let Some(arr) = value.get_mut(kind).and_then(Value::as_array_mut) else {
        return Ok(false);
    };
    let before = arr.len();
    let excluded = format!("-{target}");
    arr.retain(|v| {
        let s = v.as_str();
        s != Some(target) && s != Some(excluded.as_str())
    });
    let changed = arr.len() != before;
    if changed {
        write_json(&path, &value)?;
    }
    Ok(changed)
}

/// Whether `settings.json` mentions this path (enabled or excluded).
pub fn is_managed(kind: &str, target: &str) -> bool {
    let Ok(value) = read_json(&settings_path()) else { return false };
    let Some(arr) = value.get(kind).and_then(Value::as_array) else { return false };
    let excluded = format!("-{target}");
    arr.iter().any(|v| {
        let s = v.as_str();
        s == Some(target) || s == Some(excluded.as_str())
    })
}

/// Restores switch positions from `~/.pi/agent/settings.json` at startup.
pub fn load_disabled(state: &mut crate::state::State) {
    if let Ok(value) = read_json(&agent_dir().join("settings.json")) {
        for (kind, set) in [("skills", &mut state.disabled_skills), ("extensions", &mut state.disabled_extensions)] {
            if let Some(arr) = value.get(kind).and_then(Value::as_array) {
                for item in arr.iter().filter_map(Value::as_str).filter_map(|s| s.strip_prefix('-')) {
                    set.insert(item.to_owned());
                }
            }
        }
    }
    state.codemode = codemode_settings();
}

/// pi's built-in `codemode` tool configuration (Read/write helpers live in settings.json).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CodemodeSettings {
    /// Whether `codemode` resolves as an active tool from `defaultTools`.
    pub enabled: bool,
    /// `codemode.mode == "only"`: hide normal tools and reach them through codemode.
    pub only: bool,
    /// `codemode.inlineBudget`: tokens allowed for tool declarations in the codemode prompt section.
    pub inline_budget: u64,
}

/// pi's built-in default tool selection: `defaultTools` absent means these four.
const DEFAULT_TOOLS: [&str; 4] = ["read", "bash", "edit", "write"];

fn codemode_settings_at(path: &Path) -> CodemodeSettings {
    let value = read_json(path).unwrap_or_else(|_| json!({}));
    let default_tools = value.get("defaultTools").and_then(Value::as_array);
    let selected: Vec<String> = if let Some(entries) = default_tools {
        let has_plain = entries.is_empty()
            || entries
                .iter()
                .filter_map(Value::as_str)
                .any(|entry| !entry.is_empty() && !entry.starts_with('+') && !entry.starts_with('-'));
        let mut list: Vec<String> = if has_plain {
            entries
                .iter()
                .filter_map(Value::as_str)
                .filter(|entry| !entry.is_empty() && !entry.starts_with('+') && !entry.starts_with('-'))
                .map(str::to_owned)
                .collect()
        } else {
            DEFAULT_TOOLS.iter().map(|name| (*name).to_owned()).collect()
        };
        for entry in entries.iter().filter_map(Value::as_str) {
            if let Some(name) = entry.strip_prefix('+') {
                if !list.iter().any(|item| item == name) {
                    list.push(name.to_owned());
                }
            } else if let Some(name) = entry.strip_prefix('-') {
                list.retain(|item| item != name);
            }
        }
        list
    } else {
        DEFAULT_TOOLS.iter().map(|name| (*name).to_owned()).collect()
    };
    let enabled = selected.iter().any(|item| item == "codemode");
    let codemode = value.get("codemode");
    let only = codemode
        .and_then(|c| c.get("mode"))
        .and_then(Value::as_str)
        .is_some_and(|mode| mode == "only");
    let inline_budget = codemode
        .and_then(|c| c.get("inlineBudget"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    CodemodeSettings { enabled, only, inline_budget }
}

fn edit_default_tools(value: &mut Value, enabled: bool) -> Result<(), String> {
    let obj = value.as_object_mut().ok_or("settings.json is not an object")?;
    let had_key = obj.contains_key("defaultTools");
    let entries: Vec<String> = obj
        .get("defaultTools")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let has_plain = if entries.is_empty() {
        had_key
    } else {
        entries
            .iter()
            .any(|entry| !entry.is_empty() && !entry.starts_with('+') && !entry.starts_with('-'))
    };
    let mut next: Vec<String> = entries
        .into_iter()
        .filter(|entry| entry != "codemode" && entry != "+codemode" && entry != "-codemode")
        .collect();
    if has_plain {
        if enabled {
            next.push("codemode".to_owned());
        }
    } else if enabled {
        next.push("+codemode".to_owned());
    } else if had_key {
        // A delta entry keeps codemode off even if a lower layer (e.g. project settings) adds it.
        next.push("-codemode".to_owned());
    }
    if had_key || enabled {
        obj.insert(
            "defaultTools".to_owned(),
            Value::Array(next.into_iter().map(Value::String).collect()),
        );
    }
    Ok(())
}

fn set_codemode_enabled_at(path: &Path, enabled: bool) -> Result<(), String> {
    let mut value = read_json(path)?;
    edit_default_tools(&mut value, enabled)?;
    write_json(path, &value)
}

fn set_codemode_mode_at(path: &Path, only: bool) -> Result<(), String> {
    let mut value = read_json(path)?;
    let obj = value.as_object_mut().ok_or("settings.json is not an object")?;
    let codemode = obj.entry("codemode").or_insert_with(|| json!({}));
    let map = codemode.as_object_mut().ok_or("codemode is not an object")?;
    map.insert("mode".to_owned(), json!(if only { "only" } else { "on" }));
    write_json(path, &value)
}

fn set_codemode_inline_budget_at(path: &Path, budget: u64) -> Result<(), String> {
    let mut value = read_json(path)?;
    let obj = value.as_object_mut().ok_or("settings.json is not an object")?;
    let codemode = obj.entry("codemode").or_insert_with(|| json!({}));
    let map = codemode.as_object_mut().ok_or("codemode is not an object")?;
    map.insert("inlineBudget".to_owned(), json!(budget));
    write_json(path, &value)
}

/// Reads codemode configuration from pi's user settings.
pub fn codemode_settings() -> CodemodeSettings {
    codemode_settings_at(&settings_path())
}

/// Enables/disables the codemode tool in pi's user `settings.json` (`defaultTools`).
pub fn set_codemode_enabled(enabled: bool) -> Result<(), String> {
    set_codemode_enabled_at(&settings_path(), enabled)
}

/// Sets `codemode.mode` ("on" / "only").
pub fn set_codemode_mode(only: bool) -> Result<(), String> {
    set_codemode_mode_at(&settings_path(), only)
}

/// Sets `codemode.inlineBudget`.
pub fn set_codemode_inline_budget(budget: u64) -> Result<(), String> {
    set_codemode_inline_budget_at(&settings_path(), budget)
}

/// Reloads pi's resources in place (`session_shutdown(reason: "reload")` -> `session_start`),
/// keeping the conversation history intact.
/// Ask pi to run its reload flow through the bundled `/pi-rune-reload` extension command.
/// Built-in TUI `/reload` is not executable through RPC prompts; sending it as a prompt reaches
/// the model instead. The extension calls `ctx.reload()`, the same flow as the TUI `/reload`.
pub fn reload_pi(state: &mut crate::state::State) {
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send(
            "reload",
            &Command::Prompt {
                message: "/pi-rune-reload".to_owned(),
                images: None,
                streaming_behavior: None,
            },
        );
        state.reload_refresh_at = Some(std::time::Instant::now());
        state.mcp_live.dirty = true;
    }
    state.touch_chrome();
}

#[cfg(test)]
mod tests {

    #[test]
    fn mcp_toggles_in_a_project_write_overrides_never_the_global_file() {
        let dir = std::env::temp_dir().join(format!("pi-rune-mcp-toggle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".pi")).unwrap();
        let global = dir.join("global-mcp.json");
        let project = dir.join(".pi/mcp.json");
        std::fs::write(&global, r#"{"customRoot":1,"mcpServers":{"foo":{"command":"ga","args":["--keep"],"enabled":true},"offg":{"command":"gb","enabled":false}}}"#).unwrap();
        let global_before = std::fs::read_to_string(&global).unwrap();

        let read_loaded = || {
            let g = super::super::mcp::read_file(&global, super::super::mcp::Origin::Global);
            let p = super::super::mcp::read_file(&project, super::super::mcp::Origin::Project);
            super::super::mcp::merge_servers(g, p, &[])
        };

        // Disable global `foo` from project context -> override-only in project, global untouched.
        super::set_mcp_enabled_at(&global, Some(&project), "foo", false).unwrap();
        assert_eq!(std::fs::read_to_string(&global).unwrap(), global_before);
        let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
        assert_eq!(raw["mcpServers"]["foo"], serde_json::json!({"enabled": false}));
        let loaded = read_loaded();
        let foo = loaded.iter().find(|s| s.name == "foo").unwrap();
        assert!(!foo.enabled);
        assert_eq!(foo.command.as_deref(), Some("ga"), "override-only keeps global command");
        assert_eq!(foo.args, vec!["--keep".to_owned()]);
        assert!(foo.project_override && foo.override_only);

        // Re-enable `foo` -> override-only becomes empty and is removed cleanly.
        super::set_mcp_enabled_at(&global, Some(&project), "foo", true).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
        assert!(raw["mcpServers"].get("foo").is_none(), "empty override removed: {raw}");
        assert!(read_loaded().iter().find(|s| s.name == "foo").unwrap().enabled);

        // Enable globally-disabled `offg` in this project -> explicit `enabled: true` override.
        super::set_mcp_enabled_at(&global, Some(&project), "offg", true).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
        assert_eq!(raw["mcpServers"]["offg"], serde_json::json!({"enabled": true}));
        assert!(read_loaded().iter().find(|s| s.name == "offg").unwrap().enabled);
        assert_eq!(std::fs::read_to_string(&global).unwrap(), global_before);

        // Unknown (tool-only/session) name writes nothing and returns Err.
        assert!(super::set_mcp_enabled_at(&global, Some(&project), "not-configured", false).is_err());
        assert_eq!(std::fs::read_to_string(&global).unwrap(), global_before);

        // Invalid project JSON is never overwritten.
        std::fs::write(&project, "{broken").unwrap();
        assert!(super::set_mcp_enabled_at(&global, Some(&project), "foo", false).is_err());
        assert_eq!(std::fs::read_to_string(&project).unwrap(), "{broken");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn project_full_mcp_entry_toggles_in_place_preserving_fields() {
        let dir = std::env::temp_dir().join(format!("pi-rune-mcp-toggle-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".pi")).unwrap();
        let global = dir.join("global.json");
        let project = dir.join(".pi/mcp.json");
        std::fs::write(&global, "{}").unwrap();
        std::fs::write(&project, r#"{"mcpServers":{"p":{"command":"py","args":["-m","srv"],"exposure":"direct","description":"keep"}}}"#).unwrap();
        super::set_mcp_enabled_at(&global, Some(&project), "p", false).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
        assert_eq!(raw["mcpServers"]["p"]["enabled"], false);
        assert_eq!(raw["mcpServers"]["p"]["exposure"], "direct");
        assert_eq!(raw["mcpServers"]["p"]["description"], "keep");
        super::set_mcp_enabled_at(&global, Some(&project), "p", true).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
        assert!(raw["mcpServers"]["p"].get("enabled").is_none());
        assert_eq!(raw["mcpServers"]["p"]["command"], "py");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn exclusion_entries_round_trip() {
        let value = serde_json::json!({ "extensions": ["-builtin:mcp", "/p/ext.ts"] });
        assert!(!super::resource_enabled(&value, "extensions", "builtin:mcp"));
        assert!(super::resource_enabled(&value, "extensions", "/p/ext.ts"));
    }

    #[test]
    fn codemode_toggle_edits_default_tools_and_preserves_other_settings() {
        let dir = std::env::temp_dir().join(format!("pi-codemode-toggle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        assert_eq!(super::codemode_settings_at(&path), super::CodemodeSettings::default());

        super::set_codemode_enabled_at(&path, true).unwrap();
        let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["defaultTools"], serde_json::json!(["+codemode"]));
        assert!(super::codemode_settings_at(&path).enabled);

        super::set_codemode_enabled_at(&path, false).unwrap();
        assert!(!super::codemode_settings_at(&path).enabled);

        // A plain allowlist keeps its other tools and adds/removes codemode as a plain name.
        std::fs::write(&path, r#"{"theme":"dark","defaultTools":["read","bash"]}"#).unwrap();
        super::set_codemode_enabled_at(&path, true).unwrap();
        let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["defaultTools"], serde_json::json!(["read", "bash", "codemode"]));
        assert_eq!(value["theme"], "dark");
        assert!(super::codemode_settings_at(&path).enabled);
        super::set_codemode_enabled_at(&path, false).unwrap();
        let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["defaultTools"], serde_json::json!(["read", "bash"]));
        assert!(!super::codemode_settings_at(&path).enabled);

        // Delta mode preserves other +/- entries.
        std::fs::write(&path, r#"{"defaultTools":["-write"]}"#).unwrap();
        super::set_codemode_enabled_at(&path, true).unwrap();
        let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["defaultTools"], serde_json::json!(["-write", "+codemode"]));
        assert!(super::codemode_settings_at(&path).enabled);
        super::set_codemode_enabled_at(&path, false).unwrap();
        assert!(!super::codemode_settings_at(&path).enabled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codemode_mode_and_budget_round_trip_without_clobbering_other_keys() {
        let dir = std::env::temp_dir().join(format!("pi-codemode-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"theme":"dark","codemode":{"inlineBudget":128}}"#).unwrap();
        super::set_codemode_mode_at(&path, true).unwrap();
        super::set_codemode_inline_budget_at(&path, 1000).unwrap();
        let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["theme"], "dark");
        assert_eq!(value["codemode"]["mode"], "only");
        assert_eq!(value["codemode"]["inlineBudget"], 1000);
        let settings = super::codemode_settings_at(&path);
        assert!(settings.only);
        assert_eq!(settings.inline_budget, 1000);
        super::set_codemode_mode_at(&path, false).unwrap();
        super::set_codemode_inline_budget_at(&path, 0).unwrap();
        let settings = super::codemode_settings_at(&path);
        assert!(!settings.only);
        assert_eq!(settings.inline_budget, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
