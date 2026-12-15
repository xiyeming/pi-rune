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
    pub command: Option<String>,
    pub url: Option<String>,
    pub args: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
    /// True when the project config overrides a global server of the same name.
    pub shadowed_global: bool,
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
            let arg_list: Vec<String> = shape
                .get("args")
                .and_then(serde_json::Value::as_array)
                .map(|items| items.iter().filter_map(serde_json::Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            let env = shape
                .get("env")
                .and_then(serde_json::Value::as_object)
                .map(|map| {
                    map.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                        .collect()
                })
                .unwrap_or_default();
            McpServer {
                name: name.clone(),
                summary,
                origin,
                enabled,
                command: command.map(str::to_owned),
                url: url.map(str::to_owned),
                args: arg_list,
                env,
                shadowed_global: false,
            }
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
            if let Some(global) = merged.get(&server.name) {
                server.shadowed_global = true;
                if server.summary == Origin::Project.label() {
                    server.summary = global.summary.clone();
                }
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
            command: None,
            url: None,
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            shadowed_global: false,
        });
    }
    merged.into_values().collect()
}

/// Masks likely secrets in a command line for display.
pub fn mask_secrets(text: &str) -> String {
    let is_secret = |key: &str| {
        let k = key.to_ascii_lowercase();
        k.contains("token") || k.contains("secret") || k.contains("password") || k.contains("api_key") || k.contains("apikey") || k.contains("key")
    };
    let mut out: Vec<String> = Vec::new();
    let mut parts = text.split_whitespace().peekable();
    while let Some(part) = parts.next() {
        if let Some((key, _value)) = part.split_once('=')
            && is_secret(key)
        {
            out.push(format!("{key}=••••"));
            continue;
        }
        let trimmed = part.trim_start_matches('-').to_ascii_lowercase();
        let flag = trimmed.split('=').next().unwrap_or("");
        if part.starts_with('-') && is_secret(flag) {
            out.push(part.to_owned());
            if part.contains('=') {
                continue;
            }
            if let Some(next) = parts.peek()
                && !next.starts_with('-')
            {
                parts.next();
                out.push("••••".to_owned());
            }
            continue;
        }
        out.push(part.to_owned());
    }
    out.join(" ")
}

/// Problems reading the MCP config files, for the Extensions page's warning banner.
pub fn config_warnings(cwd: Option<&str>) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut check = |path: std::path::PathBuf, label: &str| {
        let Ok(raw) = std::fs::read_to_string(&path) else { return };
        match serde_json::from_str::<serde_json::Value>(&raw) {
            Err(e) => warnings.push(format!("{label}: {}: {e}", path.display())),
            Ok(value) if !value.get("mcpServers").is_none_or(serde_json::Value::is_object) => {
                warnings.push(format!("{label}: mcpServers is not an object ({})", path.display()));
            }
            Ok(_) => {}
        }
    };
    check(global_path(), "global");
    if let Some(path) = project_path(cwd) {
        check(path, "project");
    }
    warnings
}

fn read_root(path: &Path) -> serde_json::Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}

fn write_root(path: &Path, value: &serde_json::Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.pi-rune.tmp");
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Writes (or replaces) one MCP server in the chosen scope file.
pub fn save_server(
    cwd: Option<&str>,
    project: bool,
    original: Option<&str>,
    name: &str,
    endpoint: &str,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    let path = if project {
        project_path(cwd).ok_or_else(|| "no project open".to_owned())?
    } else {
        global_path()
    };
    let mut value = read_root(&path);
    if !value.is_object() {
        value = serde_json::json!({});
    }
    let object = value.as_object_mut().ok_or("config root is not an object")?;
    let servers = object
        .entry("mcpServers")
        .or_insert_with(|| serde_json::json!({}));
    if !servers.is_object() {
        *servers = serde_json::json!({});
    }
    let map = servers.as_object_mut().ok_or("mcpServers is not an object")?;
    let previous = original.and_then(|old| map.remove(old));
    let mut shape = serde_json::Map::new();
    let endpoint = endpoint.trim();
    if endpoint.starts_with("http://") || endpoint.starts_with("https://") {
        shape.insert("url".into(), serde_json::json!(endpoint));
    } else {
        shape.insert("command".into(), serde_json::json!(endpoint));
        if !args.is_empty() {
            shape.insert("args".into(), serde_json::json!(args));
        }
    }
    if !env.is_empty() {
        shape.insert("env".into(), serde_json::json!(env));
    }
    if let Some(enabled) = previous.as_ref().and_then(|p| p.get("enabled")).cloned() {
        shape.insert("enabled".into(), enabled);
    }
    map.insert(name.to_owned(), serde_json::Value::Object(shape));
    write_root(&path, &value)
}

/// Removes a server from one scope file.
pub fn remove_server(cwd: Option<&str>, project: bool, name: &str) -> Result<(), String> {
    let path = if project {
        project_path(cwd).ok_or_else(|| "no project open".to_owned())?
    } else {
        global_path()
    };
    let mut value = read_root(&path);
    if let Some(map) = value.get_mut("mcpServers").and_then(serde_json::Value::as_object_mut) {
        map.remove(name);
    }
    write_root(&path, &value)
}

/// Merges the effective global+project MCP server shapes into the target file (a project's
/// `.pi/mcp.json` or the global `mcp.json`).
pub fn copy_servers_to(cwd: Option<&str>, target: &Path) -> Result<usize, String> {
    let mut merged = serde_json::Map::new();
    for path in [Some(global_path()), project_path(cwd)].into_iter().flatten() {
        if let Some(servers) = read_root(&path).get("mcpServers").and_then(serde_json::Value::as_object) {
            for (name, shape) in servers {
                merged.insert(name.clone(), shape.clone());
            }
        }
    }
    let count = merged.len();
    let mut value = read_root(target);
    if !value.is_object() {
        value = serde_json::json!({});
    }
    let object = value.as_object_mut().ok_or("target root is not an object")?;
    let servers = object.entry("mcpServers").or_insert_with(|| serde_json::json!({}));
    if !servers.is_object() {
        *servers = serde_json::json!({});
    }
    if let Some(map) = servers.as_object_mut() {
        for (name, shape) in merged {
            map.insert(name, shape);
        }
    }
    write_root(target, &value)?;
    Ok(count)
}

/// Raw MCP config shapes (for export/import snapshots).
pub fn raw_servers(path: &Path) -> serde_json::Value {
    read_root(path)
        .get("mcpServers")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}))
}

/// Writes a snapshot's servers into a scope file, merging over existing entries.
pub fn merge_raw_servers(path: &Path, servers: &serde_json::Value) -> Result<(), String> {
    let Some(incoming) = servers.as_object() else { return Ok(()) };
    let mut value = read_root(path);
    if !value.is_object() {
        value = serde_json::json!({});
    }
    let object = value.as_object_mut().ok_or("target root is not an object")?;
    let map = object
        .entry("mcpServers")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or("mcpServers is not an object")?;
    for (name, shape) in incoming {
        map.insert(name.clone(), shape.clone());
    }
    write_root(path, &value)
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
    fn masks_secrets_in_command_lines() {
        assert_eq!(super::mask_secrets("node mcp --token abc123 --verbose"), "node mcp --token •••• --verbose");
        assert_eq!(super::mask_secrets("run API_KEY=secret OTHER=1"), "run API_KEY=•••• OTHER=1");
    }

    #[test]
    fn saves_edits_and_removes_project_servers() {
        let dir = std::env::temp_dir().join(format!("pi-rune-mcp-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cwd = dir.to_string_lossy().into_owned();
        let mut env = std::collections::BTreeMap::new();
        env.insert("TOKEN".to_owned(), "value".to_owned());
        super::save_server(Some(&cwd), true, None, "demo", "npx", &["-y".into(), "pkg".into()], &env).unwrap();
        let loaded = read_file(&super::project_path(Some(&cwd)).unwrap(), Origin::Project);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "demo");
        assert_eq!(loaded[0].args, vec!["-y".to_owned(), "pkg".to_owned()]);
        assert_eq!(loaded[0].env.get("TOKEN").map(String::as_str), Some("value"));
        // Renaming keeps one entry and preserves the enabled flag.
        super::save_server(Some(&cwd), true, Some("demo"), "demo2", "https://example/mcp", &[], &env).unwrap();
        let loaded = read_file(&super::project_path(Some(&cwd)).unwrap(), Origin::Project);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "demo2");
        assert_eq!(loaded[0].url.as_deref(), Some("https://example/mcp"));
        super::remove_server(Some(&cwd), true, "demo2").unwrap();
        assert!(read_file(&super::project_path(Some(&cwd)).unwrap(), Origin::Project).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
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
