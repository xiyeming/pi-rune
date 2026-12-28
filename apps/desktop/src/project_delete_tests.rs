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

#[test]
fn delete_open_new_project_draft_lands_on_remaining_project_and_other_sessions_open() {
    let (guard, proj_a, cfg, _sdir_a) = fixture("draft-a");
    let proj_b = proj_a.parent().unwrap().join("project-b");
    std::fs::create_dir_all(&proj_b).unwrap();
    // Project B has a real session file on disk in a scratch sessions root dir.
    let b_session = sessions::dir_for(&proj_b).join("2026-03-01_b1.jsonl");
    std::fs::create_dir_all(b_session.parent().unwrap()).unwrap();
    std::fs::write(&b_session, "{\"type\":\"session\",\"id\":\"b1\"}\n{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"hello from b\"}}\n").unwrap();

    let mut state = crate::state::State::default();
    state.pi_waker = None; // never spawn a real child in tests
    state.projects.touch(&proj_a, "proj-a".into());
    state.projects.touch(&proj_b, "proj-b".into());
    // Reproduce "just opened new project A (fileless draft), not switched, then delete A":
    state.projects.active = Some(proj_a.clone());
    state.cwd = Some(proj_a.to_string_lossy().into_owned());
    let a_draft_id = state.next_draft_id;
    state.next_draft_id += 1;
    state.active_session = Some(crate::runtime::SessionKey::Draft { project: proj_a.clone(), id: a_draft_id });
    state.identity.session_file = None;
    state.supervisor = None;
    // Pre-seed B's session cache so view/switch finds B's session without global HOME scan.
    state.project_sessions.insert(proj_b.clone(), vec![crate::sessions::Session {
        path: b_session.clone(), id: "b1".into(), name: None, title: "hello from b".into(),
        created: SystemTime::UNIX_EPOCH, updated: SystemTime::now(),
    }]);
    projects::save(&cfg, &state.projects).unwrap();

    pi::delete_project_completely(&mut state, &proj_a);

    assert!(!state.projects.list.iter().any(|p| p.path == proj_a), "project A removed from list");
    assert_eq!(state.projects.active.as_deref(), Some(proj_b.as_path()), "main pane active project lands on B, NOT None");
    assert_eq!(state.cwd.as_deref(), Some(proj_b.to_string_lossy().as_ref()), "cwd consistent with active project");
    assert!(!matches!(state.active_session, Some(crate::runtime::SessionKey::Draft { ref project, .. }) if project == &proj_a), "active_session no longer points to deleted project A");
    // A's session history must be fully deleted (not shielded by stale identity/active markers).
    assert!(pi::session_files_in_dir(&sessions::dir_for(&proj_a)).is_empty(), "project A session files deleted");

    // Now user clicks a specific session under project B: must load and stay off the empty card.
    let target_key = crate::runtime::SessionKey::File(b_session.clone());
    pi::open_session_key(&mut state, target_key.clone());
    assert_eq!(state.active_session.as_ref(), Some(&target_key), "clicked session becomes active_session");
    assert_eq!(state.projects.active.as_deref(), Some(proj_b.as_path()), "projects.active set even though cwd already equaled B (main pane renders session, not Open project card)");
    drop(guard);
}

#[test]
fn delete_only_project_clears_to_clean_home_and_reopen_other_session_recovers() {
    let (guard, project, cfg, _sdir) = fixture("only-proj");
    let other_proj = project.parent().unwrap().join("other-later");
    std::fs::create_dir_all(&other_proj).unwrap();
    let other_file = sessions::dir_for(&other_proj).join("other.jsonl");
    std::fs::create_dir_all(other_file.parent().unwrap()).unwrap();
    std::fs::write(&other_file, "{\"type\":\"session\",\"id\":\"o1\"}\n").unwrap();

    let mut state = crate::state::State::default();
    state.pi_waker = None;
    state.projects.touch(&project, "only".into());
    state.projects.active = Some(project.clone());
    state.cwd = Some(project.to_string_lossy().into_owned());
    state.active_session = Some(crate::runtime::SessionKey::Draft { project: project.clone(), id: 1 });
    projects::save(&cfg, &state.projects).unwrap();

    pi::delete_project_completely(&mut state, &project);
    assert!(state.projects.active.is_none() && state.cwd.is_none() && state.active_session.is_none(), "deleting sole project lands in a clean, consistent no-project state");
    assert!(state.transcript.messages.is_empty(), "stale transcript cleared");

    // Later user adds/clicks a session of another project: view must leave the Open project card.
    let key = crate::runtime::SessionKey::File(other_file);
    state.projects.touch(&other_proj, "other".into());
    pi::open_session_key(&mut state, key);
    assert_eq!(state.projects.active.as_deref(), Some(other_proj.as_path()));
    drop(guard);
}
