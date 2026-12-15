//! Enables/disables pi MCP servers, extensions and skills by editing pi's own JSON files,
//! then asks the running pi session to `/reload` so the change takes effect immediately.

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
}

/// Reloads pi's resources in place (`session_shutdown(reason: "reload")` -> `session_start`),
/// keeping the conversation history intact.
pub fn reload_pi(state: &mut crate::state::State) {
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send(
            "reload",
            &Command::Prompt {
                message: "/reload".to_owned(),
                images: None,
                streaming_behavior: None,
            },
        );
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
}
