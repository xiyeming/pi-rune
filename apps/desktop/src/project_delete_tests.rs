//! Isolated regression tests for project removal vs session-history deletion semantics.
//! Uses a unique random project path and a thread-local config_dir override so neither real user
//! session files nor real `projects.json` are ever read or modified.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{pi, projects, sessions};

struct Guard(PathBuf, PathBuf); // (session_dir_to_clean, config_dir_to_clean)
impl Drop for Guard {
    fn drop(&mut self) {
        projects::set_config_dir_override(None);
        let _ = std::fs::remove_dir_all(&self.0);
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn fixture(tag: &str) -> (Guard, PathBuf, PathBuf, PathBuf) {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let root = std::env::temp_dir().join(format!("pi-delproj-{tag}-{}-{nanos}", std::process::id()));
    let project = root.join("source-code");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("main.rs"), "fn main() {}\n").unwrap();

    let cfg = root.join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    projects::set_config_dir_override(Some(cfg.clone()));

    let sdir = sessions::dir_for(&project);
    std::fs::create_dir_all(&sdir).unwrap();
    std::fs::write(sdir.join("2026-01-01_t1.jsonl"), "{\"type\":\"session\",\"id\":\"t1\"}\n").unwrap();
    std::fs::write(sdir.join("2026-01-02_t2.jsonl"), "{\"type\":\"session\",\"id\":\"t2\"}\n").unwrap();

    (Guard(sdir.clone(), root), project, cfg, sdir)
}

#[test]
fn delete_project_removes_list_entry_and_sessions_but_keeps_source_dir() {
    let (guard, project, cfg, _sdir) = fixture("inactive");
    let mut state = crate::state::State::default();
    state.projects.touch(&project, "source-code".into());
    projects::save(&cfg, &state.projects).unwrap();

    pi::delete_project_completely(&mut state, &project);

    assert!(!state.projects.list.iter().any(|p| p.path == project), "project removed from list");
    let disk = projects::load(&cfg);
    assert!(!disk.list.iter().any(|p| p.path == project), "projects.json persisted without the project");
    assert!(project.exists(), "source directory MUST NOT be deleted");
    assert!(project.join("main.rs").is_file(), "source files preserved on disk");
    let files = pi::session_files_in_dir(&sessions::dir_for(&project));
    assert!(files.is_empty(), "session .jsonl files deleted");
    drop(guard);
}

#[test]
fn delete_active_project_removes_it_without_respawn_and_keeps_source() {
    let (guard, project, cfg, sdir) = fixture("active");
    let mut state = crate::state::State::default();
    state.projects.touch(&project, "source-code".into());
    state.projects.active = Some(project.clone());
    state.cwd = Some(project.to_string_lossy().into_owned());
    state.identity.session_file = Some(sdir.join("2026-01-01_t1.jsonl").to_string_lossy().into_owned());
    state.streaming = false;
    projects::save(&cfg, &state.projects).unwrap();

    pi::delete_project_completely(&mut state, &project);

    assert!(!state.projects.list.iter().any(|p| p.path == project), "active project removed from list");
    assert!(state.projects.active.as_deref() != Some(project.as_path()), "active marker cleared");
    assert!(!state.last_sessions.contains_key(&project), "last-session memory cleared");
    assert!(project.exists() && project.join("main.rs").is_file(), "source directory kept");
    assert!(pi::session_files_in_dir(&sdir).is_empty(), "session files deleted for idle active project");
    drop(guard);
}
