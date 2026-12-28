//! Sidebar responsiveness guarantees: bounded session-head reads and no full-project disk
//! rescans on project add/remove. All fixtures live in isolated temp directories.

use std::path::{Path, PathBuf};

use crate::state::State;

struct Guard(PathBuf);
impl Drop for Guard {
    fn drop(&mut self) {
        crate::projects::set_config_dir_override(None);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn isolate(name: &str) -> (Guard, PathBuf) {
    let root = std::env::temp_dir().join(format!("pi-sidebar-perf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    crate::projects::set_config_dir_override(Some(root.clone()));
    (Guard(root.clone()), root)
}


#[test]
fn large_session_reads_rename_at_eof_without_scanning_megabytes() {
    let (guard, root) = isolate("bighead");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let sdir = crate::sessions::dir_for(&ws);
    // Use custom root via scan_in so sessions root is scratch, never real ~/.pi.
    let custom_root = root.join("sessions-root");
    let dir = crate::sessions::dir_in(&custom_root, &ws);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("big.jsonl");
    let mut body = format!(
        "{{\"type\":\"session\",\"version\":3,\"id\":\"big-id\",\"timestamp\":\"2026-05-01T00:00:00.000Z\",\"cwd\":\"{}\"}}\n\
         {{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":\"initial big prompt\"}}}}\n",
        ws.display()
    );
    // 600 KB of bulky tool/custom lines with misleading words, then rename near the very end.
    let filler = "{\"type\":\"custom\",\"data\":{\"text\":\"session message padding\"}}\n";
    while body.len() < 600 * 1024 {
        body.push_str(filler);
    }
    body.push_str("{\"type\":\"session_info\",\"name\":\"早一点的旧名字\"}\n");
    body.push_str(&format!("{}\n", "{\"type\":\"custom\",\"pad\":\"more padding\"}"));
    // Push another ~80 KB so the last non-empty rename sits past several chunk boundaries.
    while body.len() < 700 * 1024 {
        body.push_str(filler);
    }
    body.push_str("{\"type\":\"session_info\",\"name\":\"最终大文件新名字\"}\n{\"type\":\"session_info\",\"name\":\"\"}\n");
    std::fs::write(&path, body).unwrap();
    let _ = sdir;

    let (id, name, shown) = crate::sessions::read_head_for_test(&path);
    assert_eq!(id, "big-id");
    assert_eq!(name.as_deref(), Some("最终大文件新名字"), "last non-empty rename found via tail window");
    assert_eq!(shown, "最终大文件新名字");
    let scanned = crate::sessions::scan_in(&custom_root, &ws);
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0].title, "最终大文件新名字");
    drop(guard);
}

#[test]
fn project_switch_delete_and_hide_do_not_rescan_unrelated_project_caches() {
    let (guard, root) = isolate("incremental");
    let proj_a = root.join("project-a");
    let proj_b = root.join("project-b");
    std::fs::create_dir_all(&proj_a).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();

    // Fake sessions root inside our isolated temp root via HOME-independent helper:
    // switch_project uses sessions::scan (sessions_root()) — for the test, pre-populate caches
    // for proj_a and seed proj_b via project_sessions insert, verifying no clobber of proj_a.
    let sentinel = crate::sessions::Session {
        path: PathBuf::from("/nonexistent-sentinel/should-survive.jsonl"),
        id: "sentinel".to_owned(),
        name: None,
        title: "sentinel".to_owned(),
        created: std::time::UNIX_EPOCH,
        updated: std::time::UNIX_EPOCH,
    };
    let mut s = State::default();
    s.project_sessions.insert(proj_a.clone(), vec![sentinel.clone()]);

    // Make sure proj_b is not cached yet, and check adding proj_b leaves proj_a's cache untouched.
    assert!(!s.project_sessions.contains_key(&proj_b));
    crate::pi::switch_project(&mut s, &proj_b);
    assert_eq!(
        s.project_sessions.get(&proj_a).map(|v| v[0].id.as_str()),
        Some("sentinel"),
        "switching/adding project B did not rescan and overwrite project A's cache"
    );
    assert!(s.project_sessions.contains_key(&proj_b), "new project B got its own session entry");

    // Stable position-independent key tag for sidebar rows.
    let tag_a_before = crate::view::project_sidebar_tag(&proj_a);
    let tag_b = crate::view::project_sidebar_tag(&proj_b);
    s.projects.touch(&proj_a, "a".into());
    s.projects.touch(&proj_b, "b".into());
    let tag_a_after = crate::view::project_sidebar_tag(&proj_a);
    assert_eq!(tag_a_before, tag_a_after, "project key tag independent of list position/insertion");
    assert_ne!(tag_a_before, tag_b, "distinct projects get distinct keys");

    // Switch back to A (already cached): even its non-existent disk files must not be rescanned.
    crate::pi::switch_project(&mut s, &proj_a);
    assert_eq!(s.project_sessions.get(&proj_a).map(|v| v[0].id.as_str()), Some("sentinel"));

    // Hide/delete on B must not touch A's in-memory list.
    s.project_sessions.insert(proj_b.clone(), vec![crate::sessions::Session {
        path: proj_b.join("nonexistent-b.jsonl"), ..sentinel
    }]);
    let b_file = s.project_sessions.get(&proj_b).unwrap()[0].path.clone();
    crate::pi::hide_sessions(&mut s, std::slice::from_ref(&b_file));
    assert!(s.project_sessions.get(&proj_b).unwrap().is_empty(), "hidden session removed from memory immediately");
    assert_eq!(s.project_sessions.get(&proj_a).unwrap()[0].id.as_str(), "sentinel");

    // Forget project A removes only A from project_sessions.
    crate::pi::forget_project(&mut s, &proj_a);
    assert!(!s.project_sessions.contains_key(&proj_a));
    drop(guard);
}

#[test]
fn delete_sessions_updates_memory_list_without_rescanning_disk() {
    let (guard, root) = isolate("delsess");
    let mut s = State::default();
    let proj = root.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    s.cwd = Some(proj.to_string_lossy().into_owned());
    let f1 = root.join("s1.jsonl");
    let f2 = root.join("s2.jsonl");
    std::fs::write(&f1, b"{}\n").unwrap();
    std::fs::write(&f2, b"{}\n").unwrap();
    let mk = |p: &Path| crate::sessions::Session {
        path: p.to_path_buf(), id: "x".into(), name: None, title: "t".into(),
        created: std::time::UNIX_EPOCH, updated: std::time::UNIX_EPOCH,
    };
    s.project_sessions.insert(proj.clone(), vec![mk(&f1), mk(&f2)]);
    // Pass a nonexistent sessions root so if any code tries a disk rescan it would find 0 (even the f2 that should remain on disk).
    crate::pi::delete_sessions_in(&mut s, std::slice::from_ref(&f1), &root);
    assert!(!f1.exists(), "f1 deleted from disk");
    assert!(f2.exists(), "f2 still on disk");
    let remaining = s.project_sessions.get(&proj).unwrap();
    assert_eq!(remaining.len(), 1, "f2 must still appear from memory without a disk rescan");
    assert_eq!(remaining[0].path, f2);
    drop(guard);
}
