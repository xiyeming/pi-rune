//! The built-in permission guard shipped with pi-rune.
//!
//! The extension source is compiled into the client binary, materialised under
//! `~/.config/pi-rune/extensions/pi-rune-guard/index.js`, and loaded by every spawned pi through
//! `-e`. Its policy lives in `~/.config/pi-rune/permissions.json`; the extension reads that file
//! on every check, so changing the mode in Settings applies without restarting pi.

use std::path::PathBuf;

use crate::i18n::Language;
use crate::settings::{ApprovalMode, Prefs};

/// `contributes`-style plain JS extension; pi loads it via `-e` with no npm dependencies.
const EXTENSION: &str = include_str!("../pi-extensions/pi-rune-guard.js");
const TODOS_EXTENSION: &str = include_str!("../pi-extensions/pi-rune-todos.js");
const RELOAD_EXTENSION: &str = include_str!("../pi-extensions/pi-rune-reload.js");
const TERM_EXTENSION: &str = include_str!("../pi-extensions/pi-rune-term.js");
const HISTORY_EXTENSION: &str = include_str!("../pi-extensions/pi-rune-history.js");
const BRIDGE_EXTENSION: &str = include_str!("../pi-extensions/pi-rune-bridge.js");
const TASKS_SKILL: &str = include_str!("../pi-skills/pi-rune-tasks/SKILL.md");
const PLUGINS_SKILL: &str = include_str!("../pi-skills/pi-rune-plugins/SKILL.md");

pub fn permissions_path() -> PathBuf {
    crate::projects::config_dir().join("permissions.json")
}

pub fn extension_path() -> PathBuf {
    crate::projects::config_dir()
        .join("extensions")
        .join("pi-rune-guard")
        .join("index.js")
}

pub fn todos_extension_path() -> PathBuf {
    crate::projects::config_dir()
        .join("extensions")
        .join("pi-rune-todos")
        .join("index.js")
}

pub fn bridge_extension_path() -> PathBuf {
    crate::projects::config_dir()
        .join("extensions")
        .join("pi-rune-bridge")
        .join("index.js")
}

pub fn history_extension_path() -> PathBuf {
    crate::projects::config_dir()
        .join("extensions")
        .join("pi-rune-history")
        .join("index.js")
}

pub fn term_extension_path() -> PathBuf {
    crate::projects::config_dir()
        .join("extensions")
        .join("pi-rune-term")
        .join("index.js")
}

pub fn reload_extension_path() -> PathBuf {
    crate::projects::config_dir()
        .join("extensions")
        .join("pi-rune-reload")
        .join("index.js")
}

/// Bundled Agent Skill directories materialised beside the extensions and loaded through
/// `--skill` for every spawned pi. They teach the agent the client's own task and plugin formats.
pub fn tasks_skill_dir() -> PathBuf {
    crate::projects::config_dir().join("skills").join("pi-rune-tasks")
}

pub fn plugins_skill_dir() -> PathBuf {
    crate::projects::config_dir().join("skills").join("pi-rune-plugins")
}

/// What a spawned pi needs to load the guard.
#[derive(Debug, Default)]
pub struct GuardLaunch {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub warning: Option<String>,
}

fn write_atomic(path: &std::path::Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, text).map_err(|error| format!("{}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, path).map_err(|error| format!("{}: {error}", path.display()))
}

/// Writes the bundled extension when missing or stale.
pub fn ensure_installed() -> Result<(), String> {
    let path = extension_path();
    let current = std::fs::read_to_string(&path).ok();
    if current.as_deref() != Some(EXTENSION) {
        write_atomic(&path, EXTENSION)?;
    }
    let todos_path = todos_extension_path();
    let current_todos = std::fs::read_to_string(&todos_path).ok();
    if current_todos.as_deref() != Some(TODOS_EXTENSION) {
        write_atomic(&todos_path, TODOS_EXTENSION)?;
    }
    let reload_path = reload_extension_path();
    let current_reload = std::fs::read_to_string(&reload_path).ok();
    if current_reload.as_deref() != Some(RELOAD_EXTENSION) {
        write_atomic(&reload_path, RELOAD_EXTENSION)?;
    }
    let term_path = term_extension_path();
    if std::fs::read_to_string(&term_path).ok().as_deref() != Some(TERM_EXTENSION) {
        write_atomic(&term_path, TERM_EXTENSION)?;
    }
    let hist_path = history_extension_path();
    if std::fs::read_to_string(&hist_path).ok().as_deref() != Some(HISTORY_EXTENSION) {
        write_atomic(&hist_path, HISTORY_EXTENSION)?;
    }
    let bridge_path = bridge_extension_path();
    if std::fs::read_to_string(&bridge_path).ok().as_deref() != Some(BRIDGE_EXTENSION) {
        write_atomic(&bridge_path, BRIDGE_EXTENSION)?;
    }
    for (dir, text) in [(tasks_skill_dir(), TASKS_SKILL), (plugins_skill_dir(), PLUGINS_SKILL)] {
        let path = dir.join("SKILL.md");
        let current = std::fs::read_to_string(&path).ok();
        if current.as_deref() != Some(text) {
            write_atomic(&path, text)?;
        }
    }
    Ok(())
}

fn config_json(
    mode: ApprovalMode,
    language: Language,
    existing: Option<&serde_json::Value>,
) -> serde_json::Value {
    let mut allow = existing
        .and_then(|value| value.get("allow"))
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    allow.retain(|item| item.is_string());
    serde_json::json!({
        "mode": mode.id(),
        "allow": allow,
        "language": language.id(),
    })
}

/// Updates the policy mode and UI language while preserving user allow rules.
pub fn sync_mode(mode: ApprovalMode, language: Language) -> Result<(), String> {
    ensure_installed()?;
    let path = permissions_path();
    let existing = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    let config = config_json(mode, language, existing.as_ref());
    let text = serde_json::to_string_pretty(&config).map_err(|error| error.to_string())?;
    write_atomic(&path, &format!("{text}\n"))
}

/// Ensures the extension and policy exist, then returns the flags/env that load them.
pub fn launch(prefs: &Prefs) -> GuardLaunch {
    let mut base = match sync_mode(prefs.approval_mode, prefs.language) {
        Ok(()) => GuardLaunch {
            args: vec![
                "-e".to_owned(), extension_path().to_string_lossy().into_owned(),
                "-e".to_owned(), todos_extension_path().to_string_lossy().into_owned(),
                "-e".to_owned(), reload_extension_path().to_string_lossy().into_owned(),
                "-e".to_owned(), term_extension_path().to_string_lossy().into_owned(),
                "-e".to_owned(), history_extension_path().to_string_lossy().into_owned(),
                "--skill".to_owned(), tasks_skill_dir().to_string_lossy().into_owned(),
                "--skill".to_owned(), plugins_skill_dir().to_string_lossy().into_owned(),
            ],
            env: vec![
                ("PI_RUNE_GUARD_CONFIG".to_owned(), permissions_path().to_string_lossy().into_owned()),
                ("PI_RUNE_LANG".to_owned(), prefs.language.id().to_owned()),
            ],
            warning: None,
        },
        Err(error) => GuardLaunch {
            warning: Some(format!("Approval guard unavailable: {error}")),
            ..GuardLaunch::default()
        },
    };
    // Append M4-A plugin bridge extension and private loopback bridge credentials via env.
    let bridge_file = bridge_extension_path();
    let already = base.args.windows(2).any(|w| w[0] == "-e" && w[1] == bridge_file.to_string_lossy());
    if !already {
        let (addr, token) = crate::plugin_bridge::launch_info();
        if !addr.is_empty() && !token.is_empty() {
            let _ = ensure_bridge_written();
            base.args.push("-e".to_owned());
            base.args.push(bridge_file.to_string_lossy().into_owned());
            base.env.push(("PI_RUNE_BRIDGE_ADDR".to_owned(), addr));
            base.env.push(("PI_RUNE_BRIDGE_TOKEN".to_owned(), token));
        }
    }
    base
}

fn ensure_bridge_written() -> std::io::Result<()> {
    let p = bridge_extension_path();
    if let Some(parent) = p.parent() { std::fs::create_dir_all(parent)?; }
    if std::fs::read_to_string(&p).ok().as_deref() != Some(BRIDGE_EXTENSION) {
        std::fs::write(&p, BRIDGE_EXTENSION)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_extension_is_plain_js_without_npm_imports() {
        assert!(EXTENSION.contains("pi.on(\"tool_call\""));
        assert!(EXTENSION.contains("pi.on(\"user_bash\""));
        assert!(EXTENSION.contains("blockedKind: \"permission\""));
        assert!(EXTENSION.contains("pi-rune:permission:v1"));
        assert!(EXTENSION.contains("允许一次"));
        assert!(EXTENSION.contains("允许执行 Shell 命令"));
        assert!(EXTENSION.contains("language: config.language"));
        assert!(!EXTENSION.contains("@earendil-works/pi-coding-agent"));
        assert!(!EXTENSION.contains("typebox"));
        assert!(TODOS_EXTENSION.contains("pi.registerTool"));
        assert!(TODOS_EXTENSION.contains("todowrite"));
        assert!(TODOS_EXTENSION.contains("pi.appendEntry"));
        assert!(TODOS_EXTENSION.contains("pi-rune-todo"));
        assert!(RELOAD_EXTENSION.contains("pi.registerCommand(\"pi-rune-reload\""));
        assert!(RELOAD_EXTENSION.contains("await ctx.reload()"));
        assert!(!RELOAD_EXTENSION.contains("@earendil-works/pi-coding-agent"));
    }

    #[test]
    fn bundled_skills_are_valid_routable_agent_skills() {
        for (text, name, needle) in [
            (TASKS_SKILL, "pi-rune-tasks", ".pi-rune/tasks.json"),
            (PLUGINS_SKILL, "pi-rune-plugins", "plugin.json"),
        ] {
            assert!(text.starts_with("---\n"), "frontmatter missing");
            assert!(text.contains(&format!("name: {name}")), "name missing: {name}");
            assert!(text.contains("description: "), "description missing: {name}");
            assert!(text.contains(needle), "expected guidance missing: {needle}");
            assert!(text.contains("中文") || text.contains("当用户"), "Chinese routing keywords missing");
        }
    }

    #[test]
    fn bundled_skills_are_materialised_under_the_config_skills_directory() {
        let dir = std::env::temp_dir().join(format!("pi-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::projects::set_config_dir_override(Some(dir.clone()));
        ensure_installed().unwrap();
        let launch = launch(&Prefs::default());
        let tasks = tasks_skill_dir();
        let plugins = plugins_skill_dir();
        let reload = reload_extension_path();
        assert!(tasks.join("SKILL.md").is_file());
        assert!(plugins.join("SKILL.md").is_file());
        assert!(reload.is_file(), "reload extension materialised");
        assert!(launch.args.windows(2).any(|pair| pair[0] == "-e" && pair[1] == reload.to_string_lossy()));
        assert!(launch.args.windows(2).any(|pair| pair[0] == "--skill" && pair[1] == tasks.to_string_lossy()));
        assert!(launch.args.windows(2).any(|pair| pair[0] == "--skill" && pair[1] == plugins.to_string_lossy()));
        assert!(tasks.starts_with(&dir) && plugins.starts_with(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        crate::projects::set_config_dir_override(None);
    }

    #[test]
    fn mode_ids_round_trip() {
        for mode in ApprovalMode::ALL {
            assert_eq!(ApprovalMode::parse(mode.id()), Some(mode));
        }
    }

    #[test]
    fn config_carries_language_and_preserves_allow_rules() {
        let existing = serde_json::json!({"allow": ["bash:git push", 3, "fs:/tmp"], "mode": "smart", "language": "en"});
        let config = config_json(ApprovalMode::Strict, Language::SimplifiedChinese, Some(&existing));
        assert_eq!(config["mode"], "strict");
        assert_eq!(config["language"], "zh-CN");
        assert_eq!(config["allow"], serde_json::json!(["bash:git push", "fs:/tmp"]));
        let fresh = config_json(ApprovalMode::Smart, Language::English, None);
        assert_eq!(fresh["language"], "en");
        assert_eq!(fresh["allow"], serde_json::json!([]));
    }
}
