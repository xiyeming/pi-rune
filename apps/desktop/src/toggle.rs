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

/// Toggles an MCP server in the file that defines it: project `.pi/mcp.json` when present there,
/// otherwise the global `~/.pi/agent/mcp.json`.
pub fn set_mcp_enabled(cwd: Option<&str>, name: &str, enabled: bool) -> Result<(), String> {
    let project = crate::mcp::project_path(cwd);
    let target = match &project {
        Some(path) if path.exists() => {
            let value = read_json(path)?;
            if value.get("mcpServers").and_then(|m| m.get(name)).is_some() {
                path.clone()
            } else {
                crate::mcp::global_path()
            }
        }
        _ => crate::mcp::global_path(),
    };
    let mut value = read_json(&target)?;
    let server = value
        .get_mut("mcpServers")
        .and_then(|m| m.get_mut(name))
        .ok_or_else(|| format!("unknown MCP server: {name}"))?;
    if enabled {
        server.as_object_mut().map(|o| o.remove("enabled"));
    } else {
        server["enabled"] = json!(false);
    }
    write_json(&target, &value)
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
    }
    state.touch_chrome();
}

#[cfg(test)]
mod tests {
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
