//! Reads pi's MCP server configuration: `~/.pi/agent/mcp.json` (global) merged with
//! `<project>/.pi/mcp.json` (project). Duplicate names are resolved in favour of the project.

use std::path::{Path, PathBuf};


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Global,
    Project,
    Session,
}

impl Origin {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Global => "Global",
            Self::Project => "Project",
            Self::Session => "Session",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    pub summary: String,
    pub origin: Origin,
    pub enabled: bool,
}

fn read_file(path: &Path, origin: Origin) -> Vec<McpServer> {
    let Ok(raw) = std::fs::read_to_string(path) else { return Vec::new() };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else { return Vec::new() };
    let Some(map) = parsed.get("mcpServers").and_then(serde_json::Value::as_object) else {
        return Vec::new();
    };
    map.iter()
        .map(|(name, shape)| {
            let command = shape.get("command").and_then(serde_json::Value::as_str);
            let url = shape.get("url").and_then(serde_json::Value::as_str);
            let args = shape
                .get("args")
                .and_then(serde_json::Value::as_array)
                .map(|items| {
                    items.iter().filter_map(serde_json::Value::as_str).collect::<Vec<_>>().join(" ")
                })
                .unwrap_or_default();
            let summary = match (command, url) {
                (Some(cmd), _) => {
                    if args.is_empty() { cmd.to_owned() } else { format!("{cmd} {args}") }
                }
                (None, Some(url)) => url.to_owned(),
                (None, None) => origin.label().to_owned(),
            };
            let enabled = shape.get("enabled").and_then(serde_json::Value::as_bool).unwrap_or(true);
            McpServer { name: name.clone(), summary, origin, enabled }
        })
        .collect()
}

pub fn global_path() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".pi/agent/mcp.json")
}

pub fn project_path(cwd: Option<&str>) -> Option<PathBuf> {
    cwd.map(|dir| Path::new(dir).join(".pi/mcp.json"))
}

/// Merges global then project (and any extra servers pi actually used in this session), with
/// later sources replacing earlier ones of the same name; sorted by name.
pub fn load(cwd: Option<&str>, used: &[String]) -> Vec<McpServer> {
    let mut merged: std::collections::BTreeMap<String, McpServer> = std::collections::BTreeMap::new();
    for server in read_file(&global_path(), Origin::Global) {
        merged.insert(server.name.clone(), server);
    }
    if let Some(path) = project_path(cwd) {
        for mut server in read_file(&path, Origin::Project) {
            if server.summary == Origin::Project.label()
                && let Some(global) = merged.get(&server.name)
            {
                server.summary = global.summary.clone();
            }
            merged.insert(server.name.clone(), server);
        }
    }
    for name in used {
        merged.entry(name.clone()).or_insert_with(|| McpServer {
            name: name.clone(),
            summary: "mcp__".to_owned(),
            origin: Origin::Session,
            enabled: true,
        });
    }
    merged.into_values().collect()
}

/// A readable extension name from a file path: npm package name (`@scope/pkg` included), or the
/// containing directory for `index.js` / `index.ts`, or the file stem.
pub fn extension_name(file: &str) -> String {
    if file.starts_with("builtin:") {
        return file.to_owned();
    }
    let path = Path::new(file);
    if let Some(idx) = file.rfind("/node_modules/") {
        let rest = &file[idx + "/node_modules/".len()..];
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.first().is_some_and(|p| p.starts_with('@')) && parts.len() >= 2 {
            return format!("{}/{}", parts[0], parts[1]);
        } else if !parts.is_empty() {
            return parts[0].to_owned();
        }
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if matches!(stem.as_str(), "index" | "mod")
        && let Some(dir) = path.parent().and_then(Path::file_name)
    {
        return dir.to_string_lossy().into_owned();
    }
    if stem.is_empty() { file.to_owned() } else { stem }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_names_prefer_package_and_directory() {
        assert_eq!(extension_name("/home/u/.pi/agent/npm/node_modules/pi-subagents/bundle/index.js"), "pi-subagents");
        assert_eq!(extension_name("/p/node_modules/@org/tool/dist/index.ts"), "@org/tool");
        assert_eq!(extension_name("/p/ext/index.js"), "ext");
        assert_eq!(extension_name("/p/ext/permission-gate.ts"), "permission-gate");
        assert_eq!(extension_name("builtin:mcp"), "builtin:mcp");
    }

    #[test]
    fn project_overrides_global_by_name() {
        let dir = std::env::temp_dir().join(format!("pi-rune-mcp-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".pi")).unwrap();
        std::fs::write(dir.join("global.json"), r#"{"mcpServers":{"a":{"command":"ga"},"b":{"command":"gb"}}}"#).unwrap();
        std::fs::write(dir.join(".pi/mcp.json"), r#"{"mcpServers":{"a":{"command":"pa","args":["--x"]}}}"#).unwrap();
        let mut merged = std::collections::BTreeMap::new();
        for s in read_file(&dir.join("global.json"), Origin::Global) { merged.insert(s.name.clone(), s); }
        for s in read_file(&dir.join(".pi/mcp.json"), Origin::Project) { merged.insert(s.name.clone(), s); }
        assert_eq!(merged.len(), 2);
        assert_eq!(merged["a"].origin, Origin::Project);
        assert_eq!(merged["a"].summary, "pa --x");
        assert_eq!(merged["b"].origin, Origin::Global);
        std::fs::remove_dir_all(dir).ok();
    }
}
