//! A bounded index of the workspace's paths, for the `@` menu.
//!
//! pi's RPC mode has no file-search command (`@file` prompt arguments are rejected there), so the
//! client walks the workspace once and ranks in memory. The walk is bounded on every axis — depth,
//! entry count, and the directories that are never worth listing — because it runs on the UI thread
//! at start.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::state::State;

/// How deep the walk goes.
const MAX_DEPTH: usize = 6;
/// How many directories the index keeps.
const DIR_LIMIT: usize = 4_000;
/// How many files the index keeps.
const FILE_LIMIT: usize = 4_000;
/// How many paths the index keeps in total.
pub const LIMIT: usize = DIR_LIMIT + FILE_LIMIT;
/// Directories whose contents are noise in a code search.
const SKIP: &[&str] = &[
    ".git", "node_modules", "target", "dist", "build", ".venv", "venv", "__pycache__", ".next",
    ".turbo", ".cache", "vendor",
];

/// Every file and directory under `root`, as paths relative to it.
///
/// The walk is breadth-first with independent caps for directories and files. A depth-first
/// walk capped at a few thousand entries would spend the whole budget inside the alphabetically
/// first subtree (`backend/…`) and never reach sibling directories such as `scripts/` at the
/// workspace root.
pub fn index(root: &Path) -> Vec<String> {
    index_with_limits(root, DIR_LIMIT, FILE_LIMIT)
}

/// Like [`index`], but keeps dotfiles/dot-directories at the workspace root as well (the Files
/// tab's "show hidden files" view). Noise directories (`.git`, `node_modules`, `target`, …)
/// remain excluded either way.
pub fn index_with_hidden(root: &Path) -> Vec<String> {
    index_with_limits_and_hidden(root, DIR_LIMIT, FILE_LIMIT, true)
}

fn index_with_limits(root: &Path, dir_limit: usize, file_limit: usize) -> Vec<String> {
    index_with_limits_and_hidden(root, dir_limit, file_limit, false)
}

fn index_with_limits_and_hidden(root: &Path, dir_limit: usize, file_limit: usize, include_hidden: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut dirs = 0usize;
    let mut files = 0usize;
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((root.to_path_buf(), 0));
    while let Some((dir, depth)) = queue.pop_front() {
        if dirs >= dir_limit && files >= file_limit {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        children.sort();
        for path in children {
            if dirs >= dir_limit && files >= file_limit {
                break;
            }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if !include_hidden && name.starts_with('.') && depth == 0 {
                continue;
            }
            if let Ok(rest) = path.strip_prefix(root)
                && rest
                    .to_string_lossy()
                    .split('/')
                    .any(|part| SKIP.contains(&part))
            {
                continue;
            }
            let Ok(rest) = path.strip_prefix(root) else {
                continue;
            };
            let rel = rest.to_string_lossy().replace('\\', "/");
            if rel.is_empty() {
                continue;
            }
            if path.is_dir() {
                // Directories are mentionable context too: `@executor_lib/` lets the agent inspect
                // the whole folder with its own tools. The trailing slash distinguishes them from
                // files and makes the wire reference unambiguous.
                if dirs < dir_limit {
                    out.push(format!("{rel}/"));
                    dirs += 1;
                }
                if depth < MAX_DEPTH {
                    queue.push_back((path, depth + 1));
                }
            } else if files < file_limit {
                out.push(rel);
                files += 1;
            }
        }
    }
    out.sort();
    out
}

/// How often an open `@` menu re-indexes the workspace while it stays open, so files copied into
/// the folder appear without closing/reopening the menu.
const REFRESH_MS: u64 = 750;

/// Clears any refresh bookkeeping when `State::files` is replaced synchronously (project switch).
pub fn invalidate(state: &mut State) {
    state.files_refresh = None;
    state.files_refreshed_at = None;
    state.mention_was_open = false;
}

/// Refreshes the mention index on a background thread when `@` opens and periodically while it
/// remains open. Returns whether the index changed and the view should redraw.
pub fn poll(state: &mut State) -> bool {
    let mut changed = false;
    if let Some((cwd, rx)) = state.files_refresh.as_ref() {
        match rx.try_recv() {
            Ok(paths) => {
                let still_current = state.cwd.as_deref().map(Path::new) == Some(cwd.as_path());
                state.files_refresh = None;
                if still_current {
                    state.files = paths;
                    state.files_refreshed_at = Some(Instant::now());
                    changed = true;
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                state.files_refresh = None;
            }
        }
    }
    let open = matches!(crate::menu::open(state), Some(crate::menu::Open::Mention { .. }));
    let just_opened = open && !state.mention_was_open;
    state.mention_was_open = open;
    if open
        && state.files_refresh.is_none()
        && let Some(cwd) = state.cwd.as_deref().map(PathBuf::from)
        && cwd.is_dir()
    {
        let stale = state
            .files_refreshed_at
            .is_none_or(|at| at.elapsed() >= Duration::from_millis(REFRESH_MS));
        if just_opened || stale {
            start_refresh(state, cwd);
        }
    }
    changed
}

pub(crate) fn start_refresh(state: &mut State, cwd: PathBuf) {
    let root = cwd.clone();
    let (sender, receiver) = std::sync::mpsc::channel();
    let waker = state.pi_waker.clone();
    let spawned = std::thread::Builder::new()
        .name("pi-files-index".into())
        .spawn(move || {
            let paths = index(&root);
            let _ = sender.send(paths);
            if let Some(waker) = waker {
                waker();
            }
        });
    if spawned.is_ok() {
        state.files_refresh = Some((cwd, receiver));
    }
}

/// `paths` ranked for `query`: a subsequence match, prefix and word-boundary hits first, then
/// shorter paths. An empty query keeps the index order.
pub fn rank(query: &str, paths: &[String], limit: usize) -> Vec<String> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return paths.iter().take(limit).cloned().collect();
    }
    let mut scored: Vec<(i64, &String)> = paths
        .iter()
        .filter_map(|path| score(&needle, path).map(|s| (s, path)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())));
    scored.into_iter().take(limit).map(|(_, path)| path.clone()).collect()
}

/// Higher is better; `None` when `needle` is not a subsequence of `path`.
fn score(needle: &str, path: &str) -> Option<i64> {
    let hay = path.to_ascii_lowercase();
    let mut score = 0i64;
    let mut at = 0usize;
    let mut last: Option<usize> = None;
    for ch in needle.chars() {
        let found = hay[at..].find(ch)? + at;
        // Adjacent letters are a tighter match; a letter after `/`, `_`, `.` or `-` starts a word.
        if let Some(previous) = last
            && found == previous + 1
        {
            score += 30;
        }
        if found == 0 {
            // The first character of the whole path: the strongest signal there is.
            score += 100;
        } else if matches!(hay.as_bytes()[found - 1], b'/' | b'_' | b'.' | b'-') {
            score += 40;
        }
        last = Some(found);
        at = found + ch.len_utf8();
    }
    // A contiguous substring is worth far more than a scattered subsequence. Without this a
    // query like `scripts` still lists `.settings/org.eclipse.prefs` paths, where the letters
    // merely happen to appear in order.
    if hay.contains(needle) {
        score += 120;
    }
    // A match in the final path segment beats one buried in directories. Directories end in `/`,
    // so compare against the trimmed path or `scripts/` loses the basename bonus.
    let trimmed = hay.trim_end_matches('/');
    let segment_start = trimmed.rfind('/').map_or(0, |slash| slash + 1);
    if at > segment_start {
        score += 50;
    }
    Some(score - path.len() as i64 / 4)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn paths() -> Vec<String> {
        ["src/main.rs", "src/lib.rs", "Cargo.toml", "docs/menu.md", "src/app/view.rs"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    #[test]
    fn a_fuzzy_query_finds_the_file_it_names() {
        let ranked = rank("main", &paths(), 3);
        assert_eq!(ranked.first().map(String::as_str), Some("src/main.rs"));
    }

    #[test]
    fn a_subsequence_still_matches() {
        // `cnfg` is not a substring of anything, but its letters are in order in Cargo.toml.
        let ranked = rank("cg", &paths(), 5);
        assert!(ranked.contains(&"Cargo.toml".to_string()), "{ranked:?}");
    }

    #[test]
    fn the_file_name_beats_a_directory_match() {
        let ranked = rank("menu", &paths(), 3);
        assert_eq!(ranked.first().map(String::as_str), Some("docs/menu.md"));
    }

    #[test]
    fn an_empty_query_keeps_index_order() {
        assert_eq!(rank("", &paths(), 2), vec!["src/main.rs", "src/lib.rs"]);
    }

    #[test]
    fn a_directory_is_ranked_ahead_of_scattered_file_matches() {
        let paths = vec![
            "backend/depot-server/depot-common/.settings/org.eclipse.prefs".to_string(),
            "scripts/".to_string(),
            "scripts/deploy.sh".to_string(),
        ];
        let ranked = rank("scripts", &paths, 3);
        assert_eq!(ranked.first().map(String::as_str), Some("scripts/"), "{ranked:?}");
    }

    #[test]
    fn index_with_hidden_keeps_dotfiles_but_skips_noise_dirs() {
        let root = std::env::temp_dir().join(format!("pi-index-hidden-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".github/workflows")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        std::fs::write(root.join(".env"), "A=1").unwrap();
        std::fs::write(root.join("visible.txt"), "ok").unwrap();
        let normal = index(&root);
        assert!(!normal.iter().any(|p| p == ".env" || p.starts_with(".github/")), "{normal:?}");
        let hidden = index_with_hidden(&root);
        assert!(hidden.iter().any(|p| p == ".env"), "{hidden:?}");
        assert!(hidden.iter().any(|p| p == ".github/"), "{hidden:?}");
        assert!(hidden.iter().any(|p| p == ".github/workflows/"), "{hidden:?}");
        assert!(
            !hidden.iter().any(|p| p == ".git" || p.starts_with(".git/") || p.starts_with("node_modules")),
            "{hidden:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn root_directories_survive_a_large_sibling_tree() {
        let root = std::env::temp_dir().join(format!("pi-index-bfs-{}", std::process::id()));
        std::fs::create_dir_all(root.join("backend/many/nested")).unwrap();
        std::fs::create_dir_all(root.join("scripts")).unwrap();
        for i in 0..20 {
            std::fs::write(root.join(format!("backend/many/nested/f{i}.java")), b"").unwrap();
        }
        let found = index_with_limits(&root, 8, 4);
        assert!(found.contains(&"scripts/".to_string()), "{found:?}");
        assert_eq!(found.iter().filter(|p| !p.ends_with('/')).count(), 4, "{found:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn walking_a_workspace_skips_the_noise() {
        let root = std::env::temp_dir().join(format!("pi-index-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        std::fs::write(root.join("src/main.rs"), b"fn main() {}").unwrap();
        std::fs::write(root.join("node_modules/pkg/index.js"), b"//").unwrap();

        let found = index(&root);
        assert!(found.contains(&"src/main.rs".to_string()), "{found:?}");
        assert!(found.contains(&"src/".to_string()), "directories are mentionable: {found:?}");
        assert!(!found.iter().any(|p| p.starts_with("node_modules")), "{found:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_workspace_file_appears_in_the_mention_index_while_the_menu_is_open() {
        let root = std::env::temp_dir().join(format!("pi-files-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        let mut state = State::default();
        state.cwd = Some(root.to_string_lossy().into_owned());
        state.files = index(&root);
        state.composer = rune::TextEdit::new("@");
        // Opening the menu starts a background refresh; wait until it lands.
        let _ = crate::files::poll(&mut state);
        std::fs::write(root.join("src/fresh_file.rs"), "// new").unwrap();
        // Force the next poll to see the new file either from the in-flight refresh (if it raced)
        // or from the periodic refresh; loop long enough for either.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            let _ = crate::files::poll(&mut state);
            if state.files.iter().any(|path| path == "src/fresh_file.rs") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            state.files.iter().any(|path| path == "src/fresh_file.rs"),
            "new file missing from {:?}",
            state.files
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
