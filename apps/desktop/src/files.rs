//! A bounded index of the workspace's paths, for the `@` menu.
//!
//! pi's RPC mode has no file-search command (`@file` prompt arguments are rejected there), so the
//! client walks the workspace once and ranks in memory. The walk is bounded on every axis — depth,
//! entry count, and the directories that are never worth listing — because it runs on the UI thread
//! at start.

use std::path::{Path, PathBuf};

/// How deep the walk goes.
const MAX_DEPTH: usize = 6;
/// How many paths the index keeps.
pub const LIMIT: usize = 4_000;
/// Directories whose contents are noise in a code search.
const SKIP: &[&str] = &[
    ".git", "node_modules", "target", "dist", "build", ".venv", "venv", "__pycache__", ".next",
    ".turbo", ".cache", "vendor",
];

/// Every file under `root`, as paths relative to it, sorted.
pub fn index(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    walk(root, root, 0, &mut out);
    out.sort();
    out
}

fn walk(root: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
    if depth > MAX_DEPTH || out.len() >= LIMIT {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    children.sort();
    for path in children {
        if out.len() >= LIMIT {
            return;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if name.starts_with('.') && depth == 0 {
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
        if path.is_dir() {
            // Directories are mentionable context too: `@executor_lib/` lets the agent inspect
            // the whole folder with its own tools. The trailing slash distinguishes them from
            // files and makes the wire reference unambiguous.
            if let Ok(rest) = path.strip_prefix(root) {
                let rel = rest.to_string_lossy().replace('\\', "/");
                if !rel.is_empty() {
                    out.push(format!("{rel}/"));
                }
            }
            walk(root, &path, depth + 1, out);
        } else if let Ok(rest) = path.strip_prefix(root) {
            out.push(rest.to_string_lossy().replace('\\', "/"));
        }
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
    // A match in the file name beats one buried in directories.
    if let Some(slash) = hay.rfind('/')
        && at > slash
    {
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
}
