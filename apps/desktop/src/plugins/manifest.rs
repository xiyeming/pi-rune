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
    #[serde(default)]
    pub settings: Vec<SettingsGroup>,
    #[serde(default)]
    pub shortcuts: Vec<ShortcutContribution>,
    #[serde(rename = "fileViewers", alias = "file_viewers", default)]
    pub file_viewers: Vec<FileViewerContribution>,
    #[serde(default)]
    pub themes: Vec<ThemeContribution>,
    #[serde(default)]
    pub backgrounds: Vec<BackgroundContribution>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ThemeContribution {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub tokens: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BackgroundContribution {
    pub id: String,
    #[serde(default)]
    pub label: String,
    pub wgsl: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FileViewerContribution {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub extensions: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SettingsGroup {
    #[serde(default)]
    pub page: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub rows: Vec<SettingRow>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SelectOption {
    pub value: String,
    #[serde(default)]
    pub label: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SettingRow {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default: serde_json::Value,
    #[serde(default)]
    pub placeholder: String,
    #[serde(default)]
    pub options: Vec<SelectOption>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ShortcutContribution {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    pub default: String,
    #[serde(default)]
    pub panel: Option<String>,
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
    let mut setting_ids = std::collections::HashSet::new();
    for group in &manifest.contributes.settings {
        let _ = &group.page;
        for row in &group.rows {
            if !matches!(row.kind.as_str(), "switch" | "input" | "select") {
                return Err(format!("unknown setting row type {:?}", row.kind));
            }
            if row.id.trim().is_empty() || !setting_ids.insert(row.id.as_str()) {
                return Err(format!("duplicate or empty setting id {:?}", row.id));
            }
        }
    }
    let mut viewer_ids = std::collections::HashSet::new();
    for viewer in &manifest.contributes.file_viewers {
        if viewer.id.trim().is_empty() || !viewer_ids.insert(viewer.id.as_str()) {
            return Err(format!("duplicate or empty fileViewer id {:?}", viewer.id));
        }
        if viewer.extensions.is_empty() {
            return Err(format!("fileViewer {:?} needs at least one extension", viewer.id));
        }
    }
    let mut theme_ids = std::collections::HashSet::new();
    for theme in &manifest.contributes.themes {
        if theme.id.trim().is_empty() || !theme_ids.insert(theme.id.as_str()) {
            return Err(format!("duplicate or empty theme id {:?}", theme.id));
        }
        for (token, value) in &theme.tokens {
            if !THEME_TOKENS.contains(&token.as_str()) {
                return Err(format!("unknown theme token {token:?}"));
            }
            if crate::settings::parse_hex(value).is_none() {
                return Err(format!("theme token {token:?} is not a hex colour: {value:?}"));
            }
        }
    }
    let mut background_ids = std::collections::HashSet::new();
    for background in &manifest.contributes.backgrounds {
        if background.id.trim().is_empty() || !background_ids.insert(background.id.as_str()) {
            return Err(format!("duplicate or empty background id {:?}", background.id));
        }
        if background.wgsl.trim().is_empty()
            || background.wgsl.contains("..")
            || background.wgsl.starts_with('/')
        {
            return Err(format!("background wgsl path must stay inside the plugin folder: {:?}", background.wgsl));
        }
    }
    let mut shortcut_ids = std::collections::HashSet::new();
    for shortcut in &manifest.contributes.shortcuts {
        if shortcut.id.trim().is_empty() || !shortcut_ids.insert(shortcut.id.as_str()) {
            return Err(format!("duplicate or empty shortcut id {:?}", shortcut.id));
        }
        if crate::shortcuts::parse(&shortcut.default).is_none() {
            return Err(format!("invalid shortcut chord {:?}", shortcut.default));
        }
    }
    Ok(())
}

/// Palette token names a plugin theme may override.
pub const THEME_TOKENS: &[&str] = &[
    "bg_base", "bg_deep", "layer1", "layer2", "layer3", "contrast", "text", "muted", "faint",
    "accent", "icon", "icon_muted", "icon_faint", "border", "border_muted", "hover", "row_active",
    "success", "danger", "warning", "info", "bg_accent", "scrim", "selection", "inline_code_bg",
    "search_bg",
];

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
    fn accepts_settings_and_shortcut_contributions() {
        let raw = r#"{
            "api": "1", "id": "demo.ext", "name": "Demo",
            "main": { "command": ["python3", "main.py"] },
            "permissions": ["notify"],
            "contributes": {
                "settings": [{ "page": "extensions", "title": "Demo", "rows": [
                    { "type": "switch", "id": "show", "label": "Show", "default": true },
                    { "type": "select", "id": "mode", "options": [{"value": "a", "label": "A"}] }
                ]}],
                "shortcuts": [{ "id": "demo.open", "label": "Open demo", "default": "ctrl+alt+d", "panel": "main" }]
            }
        }"#;
        let manifest = parse(raw).expect("valid");
        assert_eq!(manifest.contributes.settings[0].rows.len(), 2);
        assert_eq!(manifest.contributes.shortcuts[0].default, "ctrl+alt+d");
        assert!(manifest.contributes.file_viewers.is_empty());
        let with_viewer = parse(&raw.replace(
            "\"shortcuts\":",
            "\"fileViewers\": [{\"id\": \"demo.log\", \"extensions\": [\".log\"]}], \"shortcuts\":",
        ))
        .expect("valid viewer");
        assert_eq!(with_viewer.contributes.file_viewers[0].id, "demo.log");
        assert!(parse(&raw.replace("ctrl+alt+d", "d")).is_err(), "modifier required");
        assert!(
            parse(&raw.replace(
                "\"shortcuts\":",
                "\"fileViewers\": [{\"id\": \"v\", \"extensions\": []}], \"shortcuts\":",
            ))
            .is_err(),
            "viewer needs extensions"
        );
    }

    #[test]
    fn validates_theme_tokens_and_background_paths() {
        let base = r##"{
            "api": "1", "id": "demo.look", "name": "Look",
            "main": { "command": ["true"] },
            "contributes": {
                "themes": [{ "id": "ocean", "label": "Ocean", "tokens": { "accent": "#7aa2f7", "bg_base": "#101720" } }],
                "backgrounds": [{ "id": "grid", "label": "Grid", "wgsl": "grid.wgsl" }]
            }
        }"##;
        let manifest = parse(base).expect("valid look");
        assert_eq!(manifest.contributes.themes[0].tokens["accent"], "#7aa2f7");
        assert_eq!(manifest.contributes.backgrounds[0].wgsl, "grid.wgsl");
        assert!(parse(&base.replace("\"#7aa2f7\"", "\"nope\"")).is_err(), "bad colour");
        assert!(parse(&base.replace("\"accent\"", "\"unknown_token\"")).is_err(), "unknown token");
        assert!(parse(&base.replace("\"grid.wgsl\"", "\"../evil.wgsl\"")).is_err(), "path escape");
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
