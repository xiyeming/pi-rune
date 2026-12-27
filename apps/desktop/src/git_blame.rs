//! Line-by-line `git blame` porcelain parsing, command runner, and bounded thread-safe cache.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameLine {
    pub line_number: usize,
    pub commit: String,
    pub short_commit: String,
    pub author: String,
    pub author_time: Option<i64>,
    pub summary: String,
    pub uncommitted: bool,
}

#[derive(Clone, Debug, Default)]
struct BlameMeta {
    author: String,
    author_time: Option<i64>,
    summary: String,
}

struct PendingLine {
    commit: String,
    line_number: usize,
    meta: BlameMeta,
}

pub fn is_uncommitted_commit(commit: &str) -> bool {
    commit.len() == 40 && commit.bytes().all(|b| b == b'0')
}

fn is_full_sha(token: &str) -> bool {
    token.len() == 40 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_hunk_header(line: &str) -> Option<(String, usize)> {
    let mut parts = line.split_whitespace();
    let sha = parts.next()?;
    if !is_full_sha(sha) {
        return None;
    }
    let _orig: usize = parts.next()?.parse().ok()?;
    let fin: usize = parts.next()?.parse().ok()?;
    Some((sha.to_owned(), fin))
}

fn into_blame_line(pending: PendingLine) -> BlameLine {
    let uncommitted = is_uncommitted_commit(&pending.commit);
    let short_commit: String = pending.commit.chars().take(8).collect();
    BlameLine {
        line_number: pending.line_number,
        commit: pending.commit,
        short_commit,
        author: pending.meta.author,
        author_time: pending.meta.author_time,
        summary: pending.meta.summary,
        uncommitted,
    }
}

pub fn parse_line_porcelain(output: &str) -> Vec<BlameLine> {
    let mut lines = Vec::new();
    let mut meta_cache: HashMap<String, BlameMeta> = HashMap::new();
    let mut pending: Option<PendingLine> = None;

    for raw_line in output.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.starts_with('\t') {
            if let Some(p) = pending.take() {
                meta_cache.insert(p.commit.clone(), p.meta.clone());
                lines.push(into_blame_line(p));
            }
            continue;
        }

        if let Some((sha, fin)) = parse_hunk_header(line) {
            if let Some(prev) = pending.take() {
                meta_cache.insert(prev.commit.clone(), prev.meta.clone());
                lines.push(into_blame_line(prev));
            }
            let meta = meta_cache.get(&sha).cloned().unwrap_or_default();
            pending = Some(PendingLine { commit: sha, line_number: fin, meta });
            continue;
        }

        if let Some(p) = pending.as_mut() {
            if let Some(rest) = line.strip_prefix("author ") {
                p.meta.author = rest.to_owned();
            } else if let Some(rest) = line.strip_prefix("author-time ") {
                p.meta.author_time = rest.trim().parse::<i64>().ok();
            } else if let Some(rest) = line.strip_prefix("summary ") {
                p.meta.summary = rest.to_owned();
            }
        }
    }

    if let Some(p) = pending.take() {
        lines.push(into_blame_line(p));
    }
    lines
}

fn valid_rel(rel: &str) -> bool {
    !rel.is_empty() && !rel.contains('\0')
}

fn run_git_blame(cwd: &Path, range: Option<String>, rel: &str) -> Result<Vec<BlameLine>, String> {
    if !valid_rel(rel) {
        return Err("Invalid file path for git blame.".to_owned());
    }
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd).args(["--no-pager", "-c", "core.quotepath=false", "blame", "--line-porcelain"]);
    if let Some(r) = range {
        cmd.args(["-L", r.as_str()]);
    }
    let out = cmd
        .arg("--")
        .arg(rel)
        .output()
        .map_err(|e| format!("Failed to run git blame: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let trimmed = stderr.trim();
        let capped: String = trimmed.chars().take(300).collect();
        return Err(if capped.is_empty() {
            format!("git blame failed with status {}", out.status)
        } else {
            capped
        });
    }

    Ok(parse_line_porcelain(&String::from_utf8_lossy(&out.stdout)))
}

pub fn run_blame(cwd: &Path, rel: &str, start_line: usize, end_line: usize) -> Result<Vec<BlameLine>, String> {
    if start_line < 1 || end_line < start_line {
        return Err(format!("Invalid blame line range {start_line}..={end_line}."));
    }
    run_git_blame(cwd, Some(format!("{start_line},{end_line}")), rel)
}

pub fn run_blame_whole_file(cwd: &Path, rel: &str) -> Result<Vec<BlameLine>, String> {
    run_git_blame(cwd, None, rel)
}

type CacheKey = (PathBuf, String, String, usize, usize);

#[derive(Default)]
struct CacheInner {
    map: HashMap<CacheKey, Vec<BlameLine>>,
    order: VecDeque<CacheKey>,
}

pub struct BlameCache {
    cap: usize,
    inner: Mutex<CacheInner>,
}

impl Default for BlameCache {
    fn default() -> Self {
        Self::new(256)
    }
}

impl BlameCache {
    pub fn new(cap: usize) -> Self {
        Self { cap, inner: Mutex::new(CacheInner::default()) }
    }

    pub fn get(&self, cwd: &Path, rel: &str, fingerprint: &str, start: usize, end: usize) -> Option<Vec<BlameLine>> {
        let key: CacheKey = (cwd.to_path_buf(), rel.to_owned(), fingerprint.to_owned(), start, end);
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.map.get(&key).cloned()
    }

    pub fn insert(&self, cwd: &Path, rel: &str, fingerprint: &str, start: usize, end: usize, lines: Vec<BlameLine>) {
        if self.cap == 0 {
            return;
        }
        let key: CacheKey = (cwd.to_path_buf(), rel.to_owned(), fingerprint.to_owned(), start, end);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.map.insert(key.clone(), lines).is_none() {
            inner.order.push_back(key);
        }
        while inner.map.len() > self.cap {
            match inner.order.pop_front() {
                Some(oldest) => {
                    inner.map.remove(&oldest);
                }
                None => break,
            }
        }
    }

    pub fn invalidate_file(&self, rel: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.map.retain(|k, _| k.1 != rel);
        inner.order.retain(|k| k.1 != rel);
    }

    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.map.clear();
        inner.order.clear();
    }
}

pub fn format_summary(b: &BlameLine, age: &str) -> String {
    if b.uncommitted {
        if b.author.is_empty() {
            "Uncommitted changes".to_owned()
        } else {
            format!("Uncommitted changes · {}", b.author)
        }
    } else {
        format!("{} · {} · {} · {}", b.author, age, b.short_commit, b.summary)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("pi-rune-blame-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn git_ok(cwd: &Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(cwd)
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    }

    fn sample_line(commit: &str, line_number: usize, uncommitted: bool) -> BlameLine {
        BlameLine {
            line_number,
            commit: commit.to_owned(),
            short_commit: commit.chars().take(8).collect(),
            author: "Alice".to_owned(),
            author_time: Some(1_700_000_000),
            summary: "init".to_owned(),
            uncommitted,
        }
    }

    #[test]
    fn parses_porcelain_multi_commit_cjk_and_uncommitted() {
        let sha1 = "1111111111111111111111111111111111111111";
        let sha2 = "2222222222222222222222222222222222222222";
        let zero = "0000000000000000000000000000000000000000";
        let output = format!(
            "{sha1} 1 1 2\nauthor 张三 (Dev)\nauthor-mail <a@b>\nauthor-time 1700000123\nsummary 修复 bug: crash on start\nfilename a.rs\n\tline one\n\
             {sha1} 2 2\nauthor 张三 (Dev)\nauthor-time 1700000123\nsummary 修复 bug: crash on start\n\tline two\n\
             {sha2} 3 3\nauthor Bob Smith\nauthor-time 1700000999\nsummary refactor: split module, handle x: y\nboundary\n\tline three\n\
             {zero} 4 4\nauthor Not Committed Yet\nauthor-time 1700001000\nsummary 本地未提交修改\n\tuncommitted line\n"
        );
        assert!(is_uncommitted_commit(zero));
        assert!(!is_uncommitted_commit(sha1));
        assert!(!is_uncommitted_commit("0000000"));

        let lines = parse_line_porcelain(&output);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].line_number, 1);
        assert_eq!(lines[0].author, "张三 (Dev)");
        assert_eq!(lines[0].author_time, Some(1_700_000_123));
        assert_eq!(lines[0].summary, "修复 bug: crash on start");
        assert!(!lines[0].uncommitted);
        assert_eq!(lines[1].line_number, 2);
        assert_eq!(lines[1].commit, sha1);
        assert_eq!(lines[2].summary, "refactor: split module, handle x: y");
        assert_eq!(lines[2].short_commit.len(), 8);
        assert!(lines[3].uncommitted);
        assert_eq!(lines[3].summary, "本地未提交修改");
        assert!(parse_line_porcelain("").is_empty());
    }

    #[test]
    fn format_summary_variants() {
        let committed = sample_line("abcdef1234567890abcdef1234567890abcdef12", 3, false);
        let s = format_summary(&committed, "2 days ago");
        assert_eq!(s, "Alice · 2 days ago · abcdef12 · init");
        let mut unc = committed.clone();
        unc.uncommitted = true;
        assert_eq!(format_summary(&unc, ""), "Uncommitted changes · Alice");
    }

    #[test]
    fn cache_insert_get_invalidate_cap_and_clear() {
        let cache = BlameCache::new(2);
        assert_eq!(BlameCache::default().cap, 256);
        let cwd = Path::new("/tmp");
        let sha_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let sha_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let sha_c = "cccccccccccccccccccccccccccccccccccccccc";

        assert!(cache.get(cwd, "a.rs", "fp1", 1, 5).is_none());
        cache.insert(cwd, "a.rs", "fp1", 1, 5, vec![sample_line(sha_a, 1, false)]);
        assert_eq!(cache.get(cwd, "a.rs", "fp1", 1, 5).unwrap().len(), 1);
        assert!(cache.get(cwd, "a.rs", "fp2", 1, 5).is_none());

        cache.insert(cwd, "b.rs", "fp1", 1, 5, vec![sample_line(sha_b, 1, false)]);
        cache.insert(cwd, "c.rs", "fp1", 1, 5, vec![sample_line(sha_c, 1, false)]);
        // Oldest entry (a.rs) evicted once cap of 2 exceeded.
        assert!(cache.get(cwd, "a.rs", "fp1", 1, 5).is_none());
        assert!(cache.get(cwd, "b.rs", "fp1", 1, 5).is_some());
        assert!(cache.get(cwd, "c.rs", "fp1", 1, 5).is_some());

        cache.insert(cwd, "a.rs", "fp1", 1, 5, vec![sample_line(sha_a, 1, false)]);
        cache.invalidate_file("a.rs");
        assert!(cache.get(cwd, "a.rs", "fp1", 1, 5).is_none());

        cache.clear();
        assert!(cache.get(cwd, "b.rs", "fp1", 1, 5).is_none());
        assert!(cache.get(cwd, "c.rs", "fp1", 1, 5).is_none());

        let zero_cap = BlameCache::new(0);
        zero_cap.insert(cwd, "a.rs", "fp1", 1, 5, vec![sample_line(sha_a, 1, false)]);
        assert!(zero_cap.get(cwd, "a.rs", "fp1", 1, 5).is_none());
    }

    #[test]
    fn real_git_blame_committed_and_uncommitted_lines() {
        let dir = unique_temp_dir("real");
        git_ok(&dir, &["init", "-q"]);
        git_ok(&dir, &["config", "core.quotepath", "false"]);
        fs::write(dir.join("note.txt"), "first line\nsecond line\nthird line\n").unwrap();
        git_ok(&dir, &["add", "--", "note.txt"]);
        git_ok(
            &dir,
            &[
                "-c",
                "user.name=Initial Author",
                "-c",
                "user.email=a@b",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "initial commit",
            ],
        );
        fs::write(dir.join("note.txt"), "first line\nMODIFIED second line\nthird line\n").unwrap();

        let whole = run_blame_whole_file(&dir, "note.txt").unwrap();
        assert_eq!(whole.len(), 3);
        assert_eq!(whole[0].line_number, 1);
        assert_eq!(whole[0].author, "Initial Author");
        assert!(!whole[0].uncommitted);
        assert!(whole[1].uncommitted);
        assert!(is_uncommitted_commit(&whole[1].commit));
        assert!(!whole[2].uncommitted);

        let range = run_blame(&dir, "note.txt", 1, 2).unwrap();
        assert_eq!(range.len(), 2);
        assert_eq!(range[0].line_number, 1);
        assert_eq!(range[1].line_number, 2);
        assert!(range[1].uncommitted);

        assert!(run_blame(&dir, "note.txt", 0, 2).is_err());
        assert!(run_blame(&dir, "note.txt", 3, 2).is_err());
        assert!(run_blame(&dir, "", 1, 2).is_err());
        assert!(run_blame(&dir, "note.txt", 50, 60).is_err());
        assert!(run_blame_whole_file(&dir, "missing.txt").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
