//! `plugin.json` manifest parsing and validation (api v1).

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub api: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default, rename = "main")]
    pub entry: Entry,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub contributes: Contributions,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Entry {
    #[serde(default)]
    pub command: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Contributions {
    #[serde(default)]
    pub palette: Vec<PaletteItem>,
    #[serde(default)]
    pub panels: Panels,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PaletteItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub keywords: String,
    /// Optional right-panel plugin panel to open when this command runs.
    #[serde(default)]
    pub panel: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Panels {
    #[serde(default)]
    pub right: Vec<PanelItem>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PanelItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub default: bool,
}

/// Parses and validates a manifest. The error is user-facing and shown in the Extensions page.
pub fn parse(raw: &str) -> Result<Manifest, String> {
    let manifest: Manifest =
        serde_json::from_str(raw).map_err(|e| format!("plugin.json: {e}"))?;
    validate(&manifest)?;
    Ok(manifest)
}

pub fn validate(manifest: &Manifest) -> Result<(), String> {
    if manifest.api != "1" {
        return Err(format!(
            "unsupported plugin api {:?} (this client supports \"1\")",
            manifest.api
        ));
    }
    if manifest.id.is_empty()
        || !manifest
            .id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
    {
        return Err(format!("invalid plugin id {:?}", manifest.id));
    }
    if manifest.name.trim().is_empty() {
        return Err("plugin name is required".to_owned());
    }
    if manifest.entry.command.is_empty() {
        return Err("main.command is required in api v1".to_owned());
    }
    for permission in &manifest.permissions {
        if !valid_permission(permission) {
            return Err(format!("unknown permission {:?}", permission));
        }
    }
    let mut palette_ids = std::collections::HashSet::new();
    for item in &manifest.contributes.palette {
        if item.id.trim().is_empty() || !palette_ids.insert(item.id.as_str()) {
            return Err(format!("duplicate or empty palette id {:?}", item.id));
        }
    }
    let mut panel_ids = std::collections::HashSet::new();
    for panel in &manifest.contributes.panels.right {
        if panel.id.trim().is_empty() || !panel_ids.insert(panel.id.as_str()) {
            return Err(format!("duplicate or empty panel id {:?}", panel.id));
        }
    }
    Ok(())
}

pub const KNOWN_PERMISSIONS: &[&str] = &[
    "state.read",
    "notify",
    "panel.right",
    "storage",
    "clipboard",
    "open",
    "prompt.send",
    "sessions.switch",
    "exec",
    "secrets",
];

pub fn valid_permission(permission: &str) -> bool {
    KNOWN_PERMISSIONS.contains(&permission)
        || ["fs.read:", "fs.write:", "net.fetch:"]
            .iter()
            .any(|prefix| permission.starts_with(prefix) && permission.len() > prefix.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"{
        "api": "1", "id": "example.todo", "name": "Todo", "version": "0.1.0",
        "main": { "command": ["python3", "main.py"] },
        "permissions": ["notify", "panel.right", "storage", "fs.write:<project>/.todo"],
        "contributes": {
            "palette": [{ "id": "todo.open", "title": "Open Todo", "panel": "todo" }],
            "panels": { "right": [{ "id": "todo", "title": "Todo" }] }
        }
    }"#;

    #[test]
    fn parses_and_validates_a_manifest() {
        let manifest = parse(VALID).expect("valid manifest");
        assert_eq!(manifest.id, "example.todo");
        assert_eq!(manifest.contributes.panels.right.len(), 1);
        assert_eq!(manifest.contributes.palette[0].panel.as_deref(), Some("todo"));
    }

    #[test]
    fn rejects_bad_api_id_command_and_permissions() {
        assert!(parse(&VALID.replace("\"api\": \"1\"", "\"api\": \"2\"")).is_err());
        assert!(parse(&VALID.replace("example.todo", "Bad Id")).is_err());
        assert!(parse(&VALID.replace("[\"python3\", \"main.py\"]", "[]")).is_err());
        assert!(parse(&VALID.replace("\"notify\"", "\"root\"")).is_err());
        assert!(parse(&VALID.replace("todo.open", "todo.open\", \"title\": \"x\", \"id\": \"todo.open")).is_err());
    }
}
