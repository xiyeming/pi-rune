//! Projects: the folders this client opens, and which one is active.
//!
//! pi's working directory is the child process's `cwd` — no RPC changes it (`new_session` takes no
//! path, `switch_session` only swaps the session file). So a "project" here is exactly "which
//! directory the `pi --mode rpc` child runs in", and switching projects restarts that child.
//!
//! The list is the client's own: pi knows nothing about it, so it lives in the client's config
//! directory and is written atomically (a half-written list would lose every project at once).
//!
//! Sessions need no bookkeeping: pi files them under a directory derived from `cwd`
//! ([`crate::sessions::dir_for`]), so the active project's sessions are the ones the sidebar already
//! scans.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// How many projects the list keeps.
pub const LIMIT: usize = 20;

/// One folder the client can open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    /// The canonical path: the deduplication key.
    pub path: PathBuf,
    /// What the chip and the menu show.
    pub name: String,
    /// When it was last opened, in seconds. Newest first.
    pub opened: u64,
}

/// The project list and which one is open.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Projects {
    pub list: Vec<Project>,
    pub active: Option<PathBuf>,
}

impl Projects {
    pub fn active_project(&self) -> Option<&Project> {
        let active = self.active.as_ref()?;
        self.list.iter().find(|project| &project.path == active)
    }

    /// The active project's name, or the directory's own name before the list has loaded it.
    pub fn active_name(&self) -> Option<&str> {
        self.active_project().map(|project| project.name.as_str())
    }

    /// Puts a project at the front, refreshing its name and time. Returns whether it was new.
    pub fn touch(&mut self, path: &Path, name: String) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let existed = self.list.iter().any(|project| project.path == path);
        self.list.retain(|project| project.path != path);
        self.list.insert(0, Project { path: path.to_path_buf(), name, opened: now });
        self.list.truncate(LIMIT);
        !existed
    }

    /// Forgets a project. The directory is untouched; only the entry goes.
    pub fn forget(&mut self, path: &Path) {
        self.list.retain(|project| project.path != path);
    }
}

thread_local! {
    /// Test-only override: integration tests that click settings controls must never write the
    /// developer's real `~/.config/pi-rune/settings.json`.
    static CONFIG_DIR_OVERRIDE: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Redirects [`config_dir`] for the current thread (used by headless UI tests).
pub fn set_config_dir_override(dir: Option<PathBuf>) {
    CONFIG_DIR_OVERRIDE.with(|slot| *slot.borrow_mut() = dir);
}

/// Where client configuration lives: `$XDG_CONFIG_HOME/pi-rune`, else `~/.config/pi-rune`.
/// On first launch after the rename, copies files from the legacy `pi-client` directory
/// (leaving the legacy directory intact so older builds still find their settings).
pub fn config_dir() -> PathBuf {
    if let Some(dir) = CONFIG_DIR_OVERRIDE.with(|slot| slot.borrow().clone()) {
        return dir;
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_default();
    let next = base.join("pi-rune");
    let legacy = base.join("pi-client");
    if !next.exists() && legacy.is_dir() {
        let _ = migrate_config_dir(&legacy, &next);
    }
    next
}

fn migrate_config_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".tmp") || name.ends_with(".bad") {
                continue;
            }
            std::fs::copy(&path, to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

pub fn path_in(dir: &Path) -> PathBuf {
    dir.join("projects.json")
}

/// Reads the list. A missing file is an empty list; a broken one is set aside, not overwritten.
pub fn load(dir: &Path) -> Projects {
    let path = path_in(dir);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Projects::default();
    };
    let parsed = serde_json::from_str::<Value>(&text);
    let Ok(value) = parsed else {
        // Keep the evidence: a corrupt file is someone's list of projects, and the next save
        // would otherwise erase it for good.
        let _ = std::fs::rename(&path, path.with_extension("json.bad"));
        return Projects::default();
    };
    from_value(&value)
}

fn from_value(value: &Value) -> Projects {
    let mut projects = Projects {
        active: value
            .get("active")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute()),
        list: Vec::new(),
    };
    if let Some(list) = value.get("projects").and_then(Value::as_array) {
        for entry in list.iter().take(LIMIT) {
            let Some(path) = entry.get("path").and_then(Value::as_str) else {
                continue;
            };
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                continue;
            }
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| display_name(&path, &[]));
            projects.list.push(Project {
                path,
                name,
                opened: entry.get("opened").and_then(Value::as_u64).unwrap_or(0),
            });
        }
    }
    projects
}

/// Writes the list: a temporary file and a rename, so a crash mid-write leaves the old list whole.
pub fn save(dir: &Path, projects: &Projects) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let body = json!({
        "version": 1,
        "active": projects.active.as_ref().map(|path| path.to_string_lossy().into_owned()),
        "projects": projects
            .list
            .iter()
            .map(|project| json!({
                "path": project.path.to_string_lossy(),
                "name": project.name,
                "opened": project.opened,
            }))
            .collect::<Vec<_>>(),
    });
    let text = serde_json::to_string_pretty(&body).map_err(|error| error.to_string())?;
    let target = path_in(dir);
    let temporary = target.with_extension("json.tmp");
    std::fs::write(&temporary, text).map_err(|error| format!("{}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, &target).map_err(|error| format!("{}: {error}", target.display()))
}

/// The name a project shows: its directory's name, or the last two segments when another project
/// would read the same (`org/app` vs `other/app`).
pub fn display_name(path: &Path, others: &[Project]) -> String {
    let last = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| {
        path.to_string_lossy().into_owned()
    });
    let clash = others.iter().any(|other| {
        other.path != path
            && other.path.file_name().map(|name| name.to_string_lossy() == last).unwrap_or(false)
    });
    if !clash {
        return last;
    }
    let tail: Vec<String> = path
        .components()
        .rev()
        .take(2)
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    tail.into_iter().rev().collect::<Vec<_>>().join("/")
}

/// A directory the client may open, canonicalized, or why not.
pub fn check_dir(path: &Path) -> Result<PathBuf, String> {
    let canonical = std::fs::canonicalize(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if !canonical.is_dir() {
        return Err(format!("{} is not a directory", canonical.display()));
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pi-projects-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_list_round_trips_through_the_file() {
        let dir = scratch("round");
        let mut projects = Projects::default();
        projects.touch(Path::new("/a/app"), "app".into());
        projects.touch(Path::new("/b/lib"), "lib".into());
        projects.active = Some(PathBuf::from("/b/lib"));
        save(&dir, &projects).unwrap();

        let read = load(&dir);
        assert_eq!(read, projects);
        assert_eq!(read.active_name(), Some("lib"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adding_the_same_path_twice_moves_it_to_the_front_and_keeps_one_entry() {
        let mut projects = Projects::default();
        assert!(projects.touch(Path::new("/a/app"), "app".into()), "the first add is new");
        projects.touch(Path::new("/b/lib"), "lib".into());
        assert!(!projects.touch(Path::new("/a/app"), "app".into()), "the second one is not");
        assert_eq!(projects.list.len(), 2);
        assert_eq!(projects.list[0].path, PathBuf::from("/a/app"), "most recent first");
        let _ = Project { path: PathBuf::new(), name: String::new(), opened: 0 };
    }

    #[test]
    fn the_list_keeps_only_the_newest_twenty() {
        let mut projects = Projects::default();
        for index in 0..25 {
            projects.touch(Path::new(&format!("/p/{index}")), format!("p{index}"));
        }
        assert_eq!(projects.list.len(), LIMIT);
        assert_eq!(projects.list[0].path, PathBuf::from("/p/24"));
        assert!(!projects.list.iter().any(|project| project.path == Path::new("/p/0")));
    }

    #[test]
    fn a_broken_file_is_set_aside_rather_than_erased() {
        let dir = scratch("broken");
        std::fs::write(path_in(&dir), "{not json").unwrap();
        let projects = load(&dir);
        assert!(projects.list.is_empty());
        assert!(path_in(&dir).with_extension("json.bad").exists(), "the evidence stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_file_is_an_empty_list_not_an_error() {
        let dir = scratch("missing");
        assert_eq!(load(&dir), Projects::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_named_directories_are_told_apart_by_two_segments() {
        let others = vec![Project {
            path: PathBuf::from("/a/app"),
            name: "app".into(),
            opened: 0,
        }];
        assert_eq!(display_name(Path::new("/a/app"), &[]), "app", "alone, the plain name");
        assert_eq!(display_name(Path::new("/b/app"), &others), "b/app");
    }

    #[test]
    fn a_file_is_not_a_project() {
        let dir = scratch("file");
        let file = dir.join("notes.txt");
        std::fs::write(&file, "x").unwrap();
        let error = check_dir(&file).unwrap_err();
        assert!(error.contains("not a directory"), "{error}");
        assert!(check_dir(&dir).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod config_migration_tests {
    #[test]
    fn copies_settings_but_skips_temp_files() {
        let base = std::env::temp_dir().join(format!("pi-rune-cfg-{}", std::process::id()));
        let from = base.join("pi-client");
        let to = base.join("pi-rune");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("settings.json"), "{}").unwrap();
        std::fs::write(from.join("settings.json.tmp"), "partial").unwrap();
        super::migrate_config_dir(&from, &to).unwrap();
        assert!(to.join("settings.json").is_file());
        assert!(!to.join("settings.json.tmp").exists());
        assert!(from.join("settings.json").is_file(), "legacy directory is left intact");
        std::fs::remove_dir_all(base).ok();
    }
}
