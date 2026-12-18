//! Task model and loaders for the Run panel: `.zed/tasks.json`, `.vscode/tasks.json` (JSONC),
//! `Makefile` targets, and client-managed `.pi-rune/tasks.json` with project + per-task env vars.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskSource {
    Zed,
    VsCode,
    Makefile,
    Custom,
}

impl TaskSource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Zed => "Zed",
            Self::VsCode => "VS Code",
            Self::Makefile => "Make",
            Self::Custom => "Custom",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub label: String,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub env: BTreeMap<String, String>,
    /// Free-form tags shown as chips in the Run panel and used by the tag filter.
    pub tags: Vec<String>,
    pub source: TaskSource,
}

/// Normalises tags from JSON arrays/strings or the task editor: trim, drop leading `#`, drop
/// empties, truncate, deduplicate case-insensitively and keep at most 16 tags.
pub fn normalize_tags<I: IntoIterator<Item = String>>(raw: I) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw {
        let trimmed = item.trim().trim_start_matches('#').trim();
        if trimmed.is_empty() {
            continue;
        }
        let tag: String = trimmed.chars().take(32).collect();
        if out.iter().any(|existing| existing.eq_ignore_ascii_case(&tag)) {
            continue;
        }
        out.push(tag);
        if out.len() >= 16 {
            break;
        }
    }
    out
}

/// Reads a `tags` field that may be an array of strings or a comma-separated string.
pub fn tags_value(value: Option<&serde_json::Value>) -> Vec<String> {
    let raw: Vec<String> = match value {
        Some(serde_json::Value::Array(items)) => {
            items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()
        }
        Some(serde_json::Value::String(s)) => {
            s.split(|c: char| c == ',' || c.is_whitespace()).map(str::to_owned).collect()
        }
        _ => Vec::new(),
    };
    normalize_tags(raw)
}

/// Parses the comma/whitespace separated tags field in the task editor.
pub fn parse_tag_input(text: &str) -> Vec<String> {
    normalize_tags(text.split(|c: char| c == ',' || c.is_whitespace()).map(str::to_owned))
}

#[derive(Clone, Debug, Default)]
pub struct CustomTasks {
    /// Preset tag library persisted in `.pi-rune/tasks.json` under `"tags"`. Task tags are merged
    /// into this pool on load/save so direct creation in the editor makes them selectable next time.
    pub tags: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub tasks: Vec<Task>,
}

/// Removes `//` and `/* */` comments (outside string literals) and trailing commas so
/// `.vscode/tasks.json` and `.zed/tasks.json` parse with `serde_json`.
pub fn strip_jsonc(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = '\0';
                for next in chars.by_ref() {
                    if prev == '*' && next == '/' {
                        break;
                    }
                    if next == '\n' {
                        out.push('\n');
                    }
                    prev = next;
                }
            }
            ',' => {
                // Drop trailing commas before `}` or `]` (skipping whitespace).
                let mut lookahead = chars.clone();
                while matches!(lookahead.peek(), Some(' ' | '\t' | '\r' | '\n')) {
                    lookahead.next();
                }
                if !matches!(lookahead.peek(), Some('}' | ']')) {
                    out.push(c);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

fn strings(value: Option<&serde_json::Value>) -> Vec<String> {
    match value {
        Some(serde_json::Value::Array(items)) => {
            items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()
        }
        Some(serde_json::Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

fn env_map(value: Option<&serde_json::Value>) -> BTreeMap<String, String> {
    value
        .and_then(serde_json::Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn read_jsonc(path: &Path) -> Option<serde_json::Value> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&strip_jsonc(&raw)).ok()
}

pub fn load_zed(root: &Path) -> Vec<Task> {
    let Some(json) = read_jsonc(&root.join(".zed/tasks.json")) else { return Vec::new() };
    let list = json.get("tasks").and_then(serde_json::Value::as_array).cloned().unwrap_or_else(|| {
        json.as_array().cloned().unwrap_or_default()
    });
    list.iter()
        .filter_map(|item| {
            let label = item.get("label")?.as_str()?.to_owned();
            let command = item.get("command")?.as_str()?.to_owned();
            Some(Task {
                id: format!("zed:{label}"),
                label,
                command,
                args: strings(item.get("args")),
                cwd: item.get("cwd").and_then(serde_json::Value::as_str).map(str::to_owned),
                env: env_map(item.get("env")),
                tags: tags_value(item.get("tags")),
                source: TaskSource::Zed,
            })
        })
        .collect()
}

pub fn load_vscode(root: &Path) -> Vec<Task> {
    let Some(json) = read_jsonc(&root.join(".vscode/tasks.json")) else { return Vec::new() };
    let Some(list) = json.get("tasks").and_then(serde_json::Value::as_array) else { return Vec::new() };
    list.iter()
        .filter_map(|item| {
            if item.get("type").and_then(serde_json::Value::as_str) == Some("npm") {
                return None;
            }
            let label = item.get("label")?.as_str()?.to_owned();
            let command = item.get("command")?.as_str()?.to_owned();
            let options = item.get("options");
            Some(Task {
                id: format!("vscode:{label}"),
                label,
                command,
                args: strings(item.get("args")),
                cwd: options.and_then(|o| o.get("cwd")).and_then(serde_json::Value::as_str).map(str::to_owned),
                env: env_map(options.and_then(|o| o.get("env")).or_else(|| item.get("env"))),
                tags: tags_value(item.get("tags")),
                source: TaskSource::VsCode,
            })
        })
        .collect()
}

/// Extracts runnable targets from a Makefile: non-indented `target: deps` rules, skipping
/// `.PHONY`, pattern rules (`%`), and special built-in targets.
pub fn parse_makefile(src: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut continued = String::new();
    for raw in src.lines() {
        if raw.starts_with('\t') || raw.starts_with("    ") && continued.is_empty() {
            continue;
        }
        let line = raw.split('#').next().unwrap_or("").trim();
        if let Some(prefix) = continued.strip_suffix('\\') {
            continued = format!("{prefix} {line}");
            continue;
        }
        if line.ends_with('\\') {
            continued = line.to_owned();
            continue;
        }
        let full = if continued.is_empty() { line.to_owned() } else { std::mem::take(&mut continued) + " " + line };
        let Some((lhs, _)) = full.split_once(':') else { continue };
        if lhs.starts_with('.') || lhs.contains('=') {
            continue;
        }
        for name in lhs.split_whitespace() {
            if !name.is_empty()
                && !name.contains('%')
                && !name.contains('$')
                && !name.contains('/')
                && !targets.iter().any(|t| t == name)
            {
                targets.push(name.to_owned());
            }
        }
    }
    targets
}

pub fn load_make(root: &Path) -> Vec<Task> {
    let path = ["Makefile", "makefile", "GNUmakefile"]
        .iter()
        .map(|name| root.join(name))
        .find(|p| p.is_file());
    let Some(path) = path else { return Vec::new() };
    let Ok(raw) = std::fs::read_to_string(path) else { return Vec::new() };
    parse_makefile(&raw)
        .into_iter()
        .map(|target| Task {
            id: format!("make:{target}"),
            label: format!("make {target}"),
            command: "make".to_owned(),
            args: vec![target],
            cwd: None,
            env: BTreeMap::new(),
            tags: Vec::new(),
            source: TaskSource::Makefile,
        })
        .collect()
}

pub fn custom_path(root: &Path) -> PathBuf {
    root.join(".pi-rune/tasks.json")
}

pub fn load_custom(root: &Path) -> CustomTasks {
    let Some(json) = read_jsonc(&custom_path(root)) else { return CustomTasks::default() };
    let env = env_map(json.get("env"));
    let tasks: Vec<Task> = json
        .get("tasks")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let label = item.get("label")?.as_str()?.to_owned();
            let command = item.get("command")?.as_str()?.to_owned();
            Some(Task {
                id: format!("custom:{label}"),
                label,
                command,
                args: strings(item.get("args")),
                cwd: item.get("cwd").and_then(serde_json::Value::as_str).map(str::to_owned),
                env: env_map(item.get("env")),
                tags: tags_value(item.get("tags")),
                source: TaskSource::Custom,
            })
        })
        .collect();
    // Keep the preset library in sync with tags used by existing custom tasks.
    let mut preset = tags_value(json.get("tags"));
    for task in &tasks {
        for tag in &task.tags {
            if !preset.iter().any(|existing| existing.eq_ignore_ascii_case(tag)) {
                preset.push(tag.clone());
            }
        }
    }
    let tags = normalize_tags(preset);
    CustomTasks { tags, env, tasks }
}

pub fn save_custom(root: &Path, custom: &CustomTasks) -> Result<(), String> {
    let tasks: Vec<serde_json::Value> = custom
        .tasks
        .iter()
        .map(|t| {
            serde_json::json!({
                "label": t.label,
                "command": t.command,
                "args": t.args,
                "cwd": t.cwd,
                "env": t.env,
                "tags": t.tags,
            })
        })
        .collect();
    let value = serde_json::json!({ "tags": custom.tags, "env": custom.env, "tasks": tasks });
    let path = custom_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())
}

pub fn load_all(root: &Path) -> (Vec<Task>, CustomTasks) {
    let custom = load_custom(root);
    let mut all = Vec::new();
    all.extend(load_zed(root));
    all.extend(load_vscode(root));
    all.extend(load_make(root));
    all.extend(custom.tasks.clone());
    (all, custom)
}

/// Removes JSON tasks with the given labels from `.zed/tasks.json` or `.vscode/tasks.json`.
/// Returns the number of entries removed; missing files are a no-op.
pub fn delete_external_tasks(root: &Path, source: TaskSource, labels: &[String]) -> Result<usize, String> {
    let rel = match source {
        TaskSource::Zed => ".zed/tasks.json",
        TaskSource::VsCode => ".vscode/tasks.json",
        _ => return Ok(0),
    };
    if labels.is_empty() {
        return Ok(0);
    }
    let path = root.join(rel);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Ok(0);
    };
    let mut json: serde_json::Value = serde_json::from_str(&strip_jsonc(&raw)).map_err(|e| e.to_string())?;
    let list = if source == TaskSource::Zed {
        if json.is_array() { json.as_array_mut() } else { json.get_mut("tasks").and_then(serde_json::Value::as_array_mut) }
    } else {
        json.get_mut("tasks").and_then(serde_json::Value::as_array_mut)
    }
    .ok_or("tasks array not found")?;
    let before = list.len();
    list.retain(|item| {
        !item
            .get("label")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|label| labels.iter().any(|wanted| wanted == label))
    });
    let removed = before.saturating_sub(list.len());
    if removed > 0 {
        let tmp = path.with_extension("json.tmp");
        let out = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, out).and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())?;
    }
    Ok(removed)
}

/// Updates a Zed or VS Code task in its `tasks.json` (matched by its original label).
pub fn update_external_task(root: &Path, source: TaskSource, original_label: &str, task: &Task) -> Result<(), String> {
    let rel = match source {
        TaskSource::Zed => ".zed/tasks.json",
        TaskSource::VsCode => ".vscode/tasks.json",
        _ => return Err("not an external JSON task".into()),
    };
    let path = root.join(rel);
    let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut json: serde_json::Value = serde_json::from_str(&strip_jsonc(&raw)).map_err(|e| e.to_string())?;
    let list = if source == TaskSource::Zed {
        if json.is_array() { json.as_array_mut() } else { json.get_mut("tasks").and_then(serde_json::Value::as_array_mut) }
    } else {
        json.get_mut("tasks").and_then(serde_json::Value::as_array_mut)
    }
    .ok_or("tasks array not found")?;
    let entry = list
        .iter_mut()
        .find(|item| item.get("label").and_then(serde_json::Value::as_str) == Some(original_label))
        .ok_or_else(|| format!("task '{original_label}' not found"))?;
    let obj = entry.as_object_mut().ok_or("task entry is not an object")?;
    obj.insert("label".into(), serde_json::json!(task.label));
    obj.insert("command".into(), serde_json::json!(task.command));
    obj.insert("args".into(), serde_json::json!(task.args));
    if source == TaskSource::Zed {
        obj.insert("cwd".into(), serde_json::json!(task.cwd));
        obj.insert("env".into(), serde_json::json!(task.env));
    } else {
        let mut opts = obj.get("options").and_then(|v| v.as_object()).cloned().unwrap_or_default();
        opts.insert("cwd".into(), serde_json::json!(task.cwd));
        opts.insert("env".into(), serde_json::json!(task.env));
        obj.insert("options".into(), serde_json::Value::Object(opts));
    }
    if task.tags.is_empty() {
        obj.remove("tags");
    } else {
        obj.insert("tags".into(), serde_json::json!(task.tags));
    }
    let tmp = path.with_extension("json.tmp");
    let out = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, out).and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())
}

/// Expands VS Code / Zed variables (`${workspaceFolder}`, `${workspaceRoot}`,
/// `${workspaceFolderBasename}`, `${userHome}`, `${env:NAME}`) against the project root.
pub fn expand_vars(input: &str, root: &Path) -> String {
    expand_vars_with(input, root, &BTreeMap::new())
}

/// Like [`expand_vars`], resolving `${env:NAME}` from `env` first and then the process
/// environment. `env` is the already-resolved project/task/dotenv environment.
pub fn expand_vars_with(input: &str, root: &Path, env: &BTreeMap<String, String>) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let base = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let token = &after[..end];
        let replacement = match token {
            "workspaceFolder" | "workspaceRoot" => root.display().to_string(),
            "workspaceFolderBasename" => base.clone(),
            "userHome" => home.clone(),
            _ => token
                .strip_prefix("env:")
                .and_then(|k| {
                    env.get(k)
                        .cloned()
                        .or_else(|| std::env::var(k).ok())
                })
                .unwrap_or_default(),
        };
        out.push_str(&replacement);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Reads a project `.env` file (`KEY=VALUE` lines, `#` comments, optional `export ` prefix and
/// surrounding single/double quotes). Missing/unreadable files return an empty map.
pub fn load_dotenv(root: &Path) -> BTreeMap<String, String> {
    let Ok(raw) = std::fs::read_to_string(root.join(".env")) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for line in raw.lines() {
        let mut line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export ") {
            line = rest.trim_start();
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let mut value = value.trim();
        if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value = &value[1..value.len() - 1];
        }
        out.insert(key.to_owned(), value.to_owned());
    }
    out
}

/// Builds the environment for a task: process env + project `.env` (missing keys only) +
/// project-level `custom.env` + task-level `task.env`, with every `${workspaceFolder}` /
/// `${env:NAME}` reference resolved recursively across the merged definitions. A referenced
/// name prefers the merged task/project/dotenv definitions and falls back to the process env.
pub fn resolve_env(
    root: &Path,
    project: &BTreeMap<String, String>,
    task: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let process: BTreeMap<String, String> = std::env::vars().collect();
    let mut defs: BTreeMap<String, String> = BTreeMap::new();
    for (key, value) in load_dotenv(root) {
        if !process.contains_key(&key) {
            defs.insert(key, value);
        }
    }
    defs.extend(project.iter().map(|(k, v)| (k.clone(), v.clone())));
    defs.extend(task.iter().map(|(k, v)| (k.clone(), v.clone())));
    let mut resolved = BTreeMap::new();
    for key in defs.keys() {
        resolve_env_key(key, root, &defs, &process, &mut resolved, &mut std::collections::BTreeSet::new());
    }
    resolved
}

fn resolve_env_key(
    key: &str,
    root: &Path,
    defs: &BTreeMap<String, String>,
    process: &BTreeMap<String, String>,
    resolved: &mut BTreeMap<String, String>,
    visiting: &mut std::collections::BTreeSet<String>,
) -> String {
    if let Some(value) = resolved.get(key) {
        return value.clone();
    }
    if !visiting.insert(key.to_owned()) {
        // Cycle: fall back to the process env (or empty) rather than recursing forever.
        return process.get(key).cloned().unwrap_or_default();
    }
    let raw = defs.get(key).cloned().unwrap_or_default();
    let home = process.get("HOME").cloned().unwrap_or_default();
    let base = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw.as_str();
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let token = &after[..end];
        let replacement = match token {
            "workspaceFolder" | "workspaceRoot" => root.display().to_string(),
            "workspaceFolderBasename" => base.clone(),
            "userHome" => home.clone(),
            _ => match token.strip_prefix("env:") {
                Some(name) if defs.contains_key(name) => {
                    resolve_env_key(name, root, defs, process, resolved, visiting)
                }
                Some(name) => process.get(name).cloned().unwrap_or_default(),
                None => String::new(),
            },
        };
        out.push_str(&replacement);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    visiting.remove(key);
    resolved.insert(key.to_owned(), out.clone());
    out
}

/// Resolves a task's working directory: expands variables, then joins relative paths onto `root`.
pub fn resolve_cwd(root: &Path, cwd: Option<&str>) -> PathBuf {
    match cwd {
        Some(raw) if !raw.trim().is_empty() => {
            let expanded = expand_vars(raw.trim(), root);
            let path = PathBuf::from(expanded);
            if path.is_absolute() { path } else { root.join(path) }
        }
        _ => root.to_path_buf(),
    }
}

/// Parses `KEY=VALUE` lines (blank lines and `#` comments ignored) into an environment map.
pub fn parse_env_lines(src: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for (idx, line) in src.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("Line {}: expected KEY=VALUE", idx + 1));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err(format!("Line {}: empty key", idx + 1));
        }
        out.insert(key.to_owned(), value.trim().to_owned());
    }
    Ok(out)
}

pub fn env_to_lines(env: &BTreeMap<String, String>) -> String {
    env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_json_tasks_support_removal_by_label() {
        let dir = std::env::temp_dir().join(format!("pi-rune-ext-del-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".zed")).unwrap();
        std::fs::create_dir_all(dir.join(".vscode")).unwrap();
        std::fs::write(
            dir.join(".zed/tasks.json"),
            r#"[{"label":"keep","command":"a","tags":["dev"]},{"label":"drop","command":"b","tags":["build"]}]"#,
        )
        .unwrap();
        std::fs::write(
            dir.join(".vscode/tasks.json"),
            r#"{"version":"2.0.0","tasks":[{"label":"keep","command":"a"},{"label":"drop","command":"b"}]}"#,
        )
        .unwrap();
        assert_eq!(delete_external_tasks(&dir, TaskSource::Zed, &["drop".into()]).unwrap(), 1);
        assert_eq!(delete_external_tasks(&dir, TaskSource::VsCode, &["drop".into()]).unwrap(), 1);
        let zed = load_zed(&dir);
        assert_eq!(zed.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(), vec!["keep"]);
        let vscode = load_vscode(&dir);
        assert_eq!(vscode.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(), vec!["keep"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_tasks_round_trip_multiple_tags_and_normalise_input() {
        let dir = std::env::temp_dir().join(format!("pi-rune-task-tags-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".pi-rune")).unwrap();
        std::fs::write(
            dir.join(".pi-rune/tasks.json"),
            r##"{"tasks":[
                {"label":"a","command":"echo","tags":["backend","Test","#ci","backend"]},
                {"label":"b","command":"echo","tags":"web, e2e"},
                {"label":"c","command":"echo"}
            ]}"##,
        )
        .unwrap();
        let mut custom = super::load_custom(&dir);
        assert_eq!(custom.tags, vec!["backend", "Test", "ci", "web", "e2e"]);
        custom.tags.push("preset".into());
        assert_eq!(custom.tasks[0].tags, vec!["backend", "Test", "ci"]);
        assert_eq!(custom.tasks[1].tags, vec!["web", "e2e"]);
        assert!(custom.tasks[2].tags.is_empty());
        custom.tasks[0].tags = super::parse_tag_input("  backend, api  #v2 backend,, ");
        assert_eq!(custom.tasks[0].tags, vec!["backend", "api", "v2"]);
        super::save_custom(&dir, &custom).unwrap();
        let loaded = super::load_custom(&dir);
        assert_eq!(loaded.tasks[0].tags, vec!["backend", "api", "v2"]);
        assert!(loaded.tags.contains(&"preset".to_owned()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strips_jsonc_comments_and_trailing_commas() {
        let src = r#"{
  // a comment
  "tasks": [
    { "label": "build", "command": "cargo", "args": ["build", /* inline */ "--release"], },
  ],
}"#;
        let value: serde_json::Value = serde_json::from_str(&strip_jsonc(src)).unwrap();
        assert_eq!(value["tasks"][0]["label"], "build");
        assert_eq!(value["tasks"][0]["args"][1], "--release");
    }

    #[test]
    fn parses_makefile_targets_without_phony_or_patterns() {
        let mk = ".PHONY: all clean\nall: build\n\t@echo hi\nbuild:\n\tcargo build\n%.o: %.c\n\tcc -c $<\nclean:\n\trm -rf target\n";
        assert_eq!(parse_makefile(mk), vec!["all", "build", "clean"]);
    }

    #[test]
    fn parses_multi_env_lines() {
        let env = parse_env_lines("RUST_LOG=debug\n# comment\nAPI_URL = https://example.com\n").unwrap();
        assert_eq!(env["RUST_LOG"], "debug");
        assert_eq!(env["API_URL"], "https://example.com");
        assert!(parse_env_lines("BAD_LINE").is_err());
    }

    #[test]
    fn resolves_env_references_from_dotenv_project_and_task_definitions() {
        let root = std::env::temp_dir().join(format!("pi-rune-env-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join(".env"),
            "# comment\nBASE_TOKEN=dotenv-value\nFROM_DOTENV=\"${env:BASE_TOKEN}-x\"\nexport QUOTED='a b'\n",
        )
        .unwrap();
        let mut project = BTreeMap::new();
        project.insert("PROJECT_DIR".into(), "${workspaceFolder}/backend".into());
        project.insert("PROJECT_COPY".into(), "${env:PROJECT_DIR}/logs".into());
        project.insert("SHARED".into(), "project".into());
        let mut task = BTreeMap::new();
        task.insert("SHARED".into(), "task".into());
        task.insert("DERIVED".into(), "${env:SHARED}/${env:PROJECT_COPY}".into());
        task.insert("DOTENV_REF".into(), "${env:FROM_DOTENV}".into());
        task.insert("QUOTED_REF".into(), "${env:QUOTED}".into());
        let env = resolve_env(&root, &project, &task);
        assert_eq!(env["PROJECT_DIR"], format!("{}/backend", root.display()));
        assert_eq!(env["PROJECT_COPY"], format!("{}/backend/logs", root.display()));
        assert_eq!(env["SHARED"], "task");
        assert_eq!(env["DERIVED"], format!("task/{}/backend/logs", root.display()));
        assert_eq!(env["DOTENV_REF"], "dotenv-value-x");
        assert_eq!(env["QUOTED_REF"], "a b");
        assert_eq!(env["BASE_TOKEN"], "dotenv-value");
        // Workspace/env expansion for command, args and cwd uses the resolved map too.
        assert_eq!(
            expand_vars_with("${env:DERIVED}", &root, &env),
            format!("task/{}/backend/logs", root.display())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn expands_vscode_workspace_folder_in_cwd() {
        let root = Path::new("/home/u/railway");
        let dir = resolve_cwd(root, Some("${workspaceFolder}/frontend/depot-bigscreen"));
        assert_eq!(dir, Path::new("/home/u/railway/frontend/depot-bigscreen"));
        assert_eq!(resolve_cwd(root, Some("frontend/app")), Path::new("/home/u/railway/frontend/app"));
        assert_eq!(expand_vars("${workspaceFolderBasename}:${env:MISSING_VAR}", root), "railway:");
    }
}

#[cfg(test)]
mod repo_fixture_test {
    #[test]
    fn custom_tasks_round_trip_project_and_task_env() {
        let dir = std::env::temp_dir().join(format!("pi-rune-tasks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut custom = super::CustomTasks::default();
        custom.env.insert("APP_ENV".into(), "project-dev".into());
        let mut task_env = std::collections::BTreeMap::new();
        task_env.insert("APP_ENV".into(), "task-override".into());
        custom.tasks.push(super::Task {
            id: "custom:test".into(),
            label: "test".into(),
            command: "echo".into(),
            args: vec!["$APP_ENV".into()],
            cwd: None,
            env: task_env,
            tags: vec!["backend".into(), "test".into()],
            source: super::TaskSource::Custom,
        });
        super::save_custom(&dir, &custom).unwrap();
        let loaded = super::load_custom(&dir);
        assert_eq!(loaded.env.get("APP_ENV").map(String::as_str), Some("project-dev"));
        assert_eq!(loaded.tasks[0].env.get("APP_ENV").map(String::as_str), Some("task-override"));
        std::fs::remove_dir_all(dir).ok();
    }
}
