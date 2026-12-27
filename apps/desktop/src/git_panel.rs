//! Right-hand Files & Git panel: `git status` changes with numstat counts, branch switching,
//! a filterable lazy workspace tree, and in-app `opencode-code-view` diff & source viewers.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use opencode_code_view::{CodeDocState, CodeViewer, DiffDocState, DiffViewer};
use opencode_ui::dialog::DialogSize;
use opencode_ui::palette::Pal;
use opencode_ui::popup::{self, Item, Menu, PopupAnchor};
use opencode_ui::style::{UI, UI_MED, UI_SMALL};
use opencode_ui::widgets::{BODY, Fit, LABEL, sized_modal, button};
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::diff::FileDiff;

use crate::state::State;

/// Clock-with-arrow glyph for the History action in the right-panel header.
static HISTORY: rune::Icon = rune::Icon {
    name: "git-history",
    view: 16.0,
    body: r#"<path d="M3 8a5 5 0 1 0 1.5-3.55M3 3.2v2.3h2.3M8 5.2v3.1l2 1.2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Eye glyph for the Files tab hidden-files toggle.
static EYE: rune::Icon = rune::Icon {
    name: "files-show-hidden",
    view: 16.0,
    body: r#"<path d="M1.7 8s2.4-4.2 6.3-4.2S14.3 8 14.3 8s-2.4 4.2-6.3 4.2S1.7 8 1.7 8Z" fill="none" stroke="currentColor" stroke-width="1.3"/><circle cx="8" cy="8" r="1.8" fill="none" stroke="currentColor" stroke-width="1.3"/>"#,
};
static EYE_OFF: rune::Icon = rune::Icon {
    name: "files-hide-hidden",
    view: 16.0,
    body: r#"<path d="M1.7 8s2.4-4.2 6.3-4.2S14.3 8 14.3 8s-2.4 4.2-6.3 4.2S1.7 8 1.7 8Z" fill="none" stroke="currentColor" stroke-width="1.3"/><circle cx="8" cy="8" r="1.8" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M2.5 2.5l11 11" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

const SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", ".venv", "venv", "dist", ".next", "__pycache__"];
const MAX_TREE_ROWS: usize = 1500;
const MAX_FILTER_ROWS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Changes,
    Files,
    Search,
    Run,
    Todo,
    Docs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub status: char,
    pub staged: bool,
    pub conflict: bool,
    pub added: usize,
    pub deleted: usize,
}

#[derive(Clone, Debug)]
pub struct ChangeTreeRow {
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub change: Option<Change>,
}

/// Groups a change group's paths into a collapsible directory tree.
pub fn build_change_rows(
    group: u8,
    changes: &[&Change],
    collapsed: &HashSet<String>,
) -> Vec<ChangeTreeRow> {
    #[derive(Default)]
    struct Node {
        dirs: std::collections::BTreeMap<String, Node>,
        files: Vec<Change>,
    }
    let mut root = Node::default();
    for change in changes {
        let parts: Vec<&str> = change.path.split('/').filter(|part| !part.is_empty()).collect();
        let Some((file, dirs)) = parts.split_last() else { continue };
        let mut node = &mut root;
        for dir in dirs {
            node = node.dirs.entry((*dir).to_owned()).or_default();
        }
        let _ = file;
        node.files.push((*change).clone());
    }
    fn walk(
        node: &Node,
        prefix: &str,
        depth: usize,
        group: u8,
        collapsed: &HashSet<String>,
        out: &mut Vec<ChangeTreeRow>,
    ) {
        for (dir, child) in &node.dirs {
            let path = if prefix.is_empty() { dir.clone() } else { format!("{prefix}/{dir}") };
            out.push(ChangeTreeRow {
                path: path.clone(),
                name: dir.clone(),
                depth,
                is_dir: true,
                change: None,
            });
            if !collapsed.contains(&format!("{group}:{path}")) {
                walk(child, &path, depth + 1, group, collapsed, out);
            }
        }
        for change in &node.files {
            // Git reports a wholly untracked directory as `demo/` (trailing slash). Its leaf is
            // not a file listed under `demo`, so keep the slash as the visible name; otherwise
            // `rsplit('/').next()` yields an empty label and the row renders as a bare `?`.
            let base = change.path.trim_end_matches('/');
            let leaf = base.rsplit('/').next().unwrap_or(base);
            let name = if change.path.ends_with('/') { format!("{leaf}/") } else { leaf.to_owned() };
            out.push(ChangeTreeRow {
                path: change.path.clone(),
                name,
                depth,
                is_dir: false,
                change: Some(change.clone()),
            });
        }
    }
    let mut out = Vec::new();
    walk(&root, "", 0, group, collapsed, &mut out);
    out
}

#[derive(Clone, Debug)]
pub struct TreeRow {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub depth: usize,
}

pub struct GitPanel {
    pub open: bool,
    pub tab: Tab,
    pub branch: String,
    pub ahead: u32,
    pub behind: u32,
    pub changes: Vec<Change>,
    /// Changes tab display: flat list (default) or directory tree.
    pub changes_tree: bool,
    /// Folded directory paths in the Changes tree, keyed "{group}:{path}".
    pub changes_collapsed: HashSet<String>,
    /// Files tab display: tree (default) or flat list.
    pub files_list: bool,
    /// Whether the Files tree/list shows dotfiles and hidden directories (except noise dirs).
    pub show_hidden: bool,
    /// Index used by the flat list / filtered view when `show_hidden` is on.
    pub hidden_files: Vec<String>,
    pub(crate) hidden_files_for: Option<String>,
    pub is_repo: bool,
    pub filter: TextEdit,
    pub expanded: HashSet<String>,
    pub rows: Vec<TreeRow>,
    pub diff: Option<DiffDocState>,
    pub diff_title: String,
    pub empty_diff: DiffDocState,
    pub source: Option<CodeDocState>,
    pub source_title: String,
    pub empty_source: CodeDocState,
    pub needs_refresh: bool,
    /// Monotonic generation of the last applied background status result (drops stale results).
    pub applied_gen: u64,
    pub last_poll: Option<std::time::Instant>,
    pub loaded_cwd: Option<String>,
    /// Fingerprint of `.git/HEAD` (branch ref + commit) from the last refresh, for live branch
    /// switch detection without polling `git status` every frame.
    pub head_stamp: Option<String>,
    pub open_diff_request: Option<String>,
    pub commit_msg: TextEdit,
    /// Whether the commit message editor is expanded to its taller height.
    pub commit_expanded: bool,
    /// Active plugin-contributed panel tab key (`plugin_id/panel_id`).
    pub plugin_tab: Option<String>,
    pub todo_filter: crate::todos::TodoFilter,
    pub todo_input: TextEdit,
    pub todo_editing: Option<(String, TextEdit)>,
}

impl Default for GitPanel {
    fn default() -> Self {
        Self {
            open: false,
            tab: Tab::Changes,
            branch: String::new(),
            ahead: 0,
            behind: 0,
            changes: Vec::new(),
            changes_tree: false,
            changes_collapsed: HashSet::new(),
            files_list: false,
            show_hidden: false,
            hidden_files: Vec::new(),
            hidden_files_for: None,
            is_repo: true,
            filter: TextEdit::default(),
            expanded: HashSet::new(),
            rows: Vec::new(),
            diff: None,
            diff_title: String::new(),
            empty_diff: DiffDocState::new(Vec::new()),
            source: None,
            source_title: String::new(),
            empty_source: CodeDocState::new("", ""),
            needs_refresh: false,
            applied_gen: 0,
            last_poll: None,
            loaded_cwd: None,
            head_stamp: None,
            open_diff_request: None,
            commit_msg: TextEdit::default(),
            commit_expanded: false,
            plugin_tab: None,
            todo_filter: crate::todos::TodoFilter::default(),
            todo_input: TextEdit::default(),
            todo_editing: None,
        }
    }
}

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    // core.quotepath=false keeps Unicode paths as UTF-8 instead of C-style octal escapes
    // (otherwise clicking a Chinese file name looks for `25-\344\272\272...md` on disk).
    let out = std::process::Command::new("git")
        .args(["-c", "core.quotepath=false"])
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Git's C-style quoted path (used with `-z` or unusual names) → the real UTF-8 path.
pub fn decode_git_path(path: &str) -> String {
    let trimmed = path.trim();
    let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return trimmed.to_owned();
    };
    let bytes = inner.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'0'..=b'7' => {
                let mut value = 0u16;
                let mut digits = 0;
                while digits < 3 && i < bytes.len() && (b'0'..=b'7').contains(&bytes[i]) {
                    value = value * 8 + u16::from(bytes[i] - b'0');
                    i += 1;
                    digits += 1;
                }
                out.push((value & 0xff) as u8);
            }
            b'n' => { out.push(b'\n'); i += 1; }
            b'r' => { out.push(b'\r'); i += 1; }
            b't' => { out.push(b'\t'); i += 1; }
            b'a' => { out.push(7); i += 1; }
            b'b' => { out.push(8); i += 1; }
            b'f' => { out.push(12); i += 1; }
            b'v' => { out.push(11); i += 1; }
            b'\\' => { out.push(b'\\'); i += 1; }
            b'"' => { out.push(b'"'); i += 1; }
            other => { out.push(other); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse_status(raw: &str) -> (String, u32, u32, bool, Vec<Change>) {
    let mut branch = String::new();
    let (mut ahead, mut behind) = (0u32, 0u32);
    let mut is_repo = false;
    let mut changes = Vec::new();
    for line in raw.lines() {
        if let Some(head) = line.strip_prefix("## ") {
            is_repo = true;
            let mut parts = head.split_whitespace();
            let name = head.split("...").next().unwrap_or(head);
            let name = name.strip_prefix("No commits yet on ").unwrap_or(name);
            branch = name.to_owned();
            if let Some(open) = head.find('[') {
                for token in head[open + 1..].trim_end_matches(']').split(", ") {
                    if let Some(n) = token.strip_prefix("ahead ").and_then(|v| v.parse().ok()) {
                        ahead = n;
                    } else if let Some(n) = token.strip_prefix("behind ").and_then(|v| v.parse().ok()) {
                        behind = n;
                    }
                }
            } else if parts.next().is_some() {
                let _ = parts;
            }
            continue;
        }
        if line.len() < 4 {
            continue;
        }
        is_repo = true;
        let mut chars = line.chars();
        let x = chars.next().unwrap_or(' ');
        let y = chars.next().unwrap_or(' ');
        let raw_path = line[3..].rsplit_once(" -> ").map(|(_, new)| new).unwrap_or(&line[3..]);
        let path = decode_git_path(raw_path);
        let pair = [x, y];
        if matches!(pair, ['D', 'D'] | ['A', 'U'] | ['U', 'D'] | ['U', 'A'] | ['D', 'U'] | ['A', 'A'] | ['U', 'U']) {
            changes.push(Change { path, status: '!', staged: false, conflict: true, added: 0, deleted: 0 });
            continue;
        }
        if x == '?' && y == '?' {
            changes.push(Change { path, status: '?', staged: false, conflict: false, added: 0, deleted: 0 });
            continue;
        }
        if x != ' ' {
            changes.push(Change { path: path.clone(), status: x, staged: true, conflict: false, added: 0, deleted: 0 });
        }
        if y != ' ' {
            changes.push(Change { path, status: y, staged: false, conflict: false, added: 0, deleted: 0 });
        }
    }
    (branch, ahead, behind, is_repo, changes)
}

/// `git diff --numstat HEAD` output → `(added, deleted)` per path (`-` for binary counts as 0).
pub fn parse_numstat(raw: &str) -> HashMap<String, (usize, usize)> {
    let mut map = HashMap::new();
    for line in raw.lines() {
        let mut cols = line.splitn(3, '\t');
        let (Some(a), Some(d), Some(path)) = (cols.next(), cols.next(), cols.next()) else { continue };
        let added = a.parse().unwrap_or(0);
        let deleted = d.parse().unwrap_or(0);
        let path = path.rsplit_once(" => ").map(|(_, p)| p).unwrap_or(path);
        let path = decode_git_path(path);
        map.insert(path, (added, deleted));
    }
    map
}

/// One selectable branch in the switch menu. Local branches carry their short name; remote-only
/// branches (fresh clone/pull without a local tracking branch yet) are offered as well and switch
/// through `git switch --track`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchChoice {
    /// Local branch name, or the remote ref (`origin/feature/x`) for remote-only branches.
    pub name: String,
    pub remote: bool,
}

/// Local branch names, read fresh from git whenever a branch list is opened.
pub fn branch_names(root: &Path) -> Vec<String> {
    git(root, &["branch", "--format=%(refname:short)"])
        .map(|raw| raw.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Every branch the switch menu should offer: local branches plus remote branches that do not
/// have a local counterpart yet (so a fresh clone shows `origin/feature` too, not only `main`).
pub fn branch_choices(root: &Path) -> Vec<BranchChoice> {
    let Some(raw) = git(root, &["for-each-ref", "--format=%(refname)%09%(symref)", "refs/heads", "refs/remotes"]) else {
        return Vec::new();
    };
    let mut locals: Vec<String> = Vec::new();
    let mut remotes: Vec<(String, String)> = Vec::new();
    for line in raw.lines() {
        let mut cols = line.splitn(2, '\t');
        let full = cols.next().unwrap_or("").trim();
        let symref = cols.next().unwrap_or("").trim();
        if !symref.is_empty() || full.is_empty() {
            continue;
        }
        if let Some(name) = full.strip_prefix("refs/heads/") {
            locals.push(name.to_owned());
        } else if let Some(rest) = full.strip_prefix("refs/remotes/") {
            let Some((remote, branch)) = rest.split_once('/') else { continue };
            if branch == "HEAD" {
                continue;
            }
            if !locals.iter().any(|local| local == branch) && !remotes.iter().any(|(name, _)| name == rest) {
                remotes.push((rest.to_owned(), remote.to_owned()));
            }
        }
    }
    locals.sort();
    remotes.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out: Vec<BranchChoice> = locals
        .into_iter()
        .map(|name| BranchChoice { name, remote: false })
        .collect();
    out.extend(remotes.into_iter().map(|(name, _)| BranchChoice { name, remote: true }));
    out
}

/// The checked-out branch from git itself (`HEAD` detached reports `HEAD`).
pub fn current_branch(root: &Path) -> Option<String> {
    git(root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .map(|raw| raw.trim().to_owned())
        .filter(|name| !name.is_empty())
}

fn git_dir(root: &Path) -> Option<PathBuf> {
    let dot = root.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    let raw = std::fs::read_to_string(&dot).ok()?;
    let line = raw.trim().strip_prefix("gitdir:")?.trim();
    let path = PathBuf::from(line);
    Some(if path.is_absolute() { path } else { root.join(path) })
}

/// `.git/HEAD` + the current branch ref's commit. Changes when a branch is switched, including
/// from an external terminal or a worktree.
fn head_fingerprint(root: &Path) -> Option<String> {
    let dir = git_dir(root)?;
    let head = std::fs::read_to_string(dir.join("HEAD")).ok()?;
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref: ") {
        let loose = std::fs::read_to_string(dir.join(reference)).ok();
        let packed = loose.or_else(|| {
            std::fs::read_to_string(dir.join("packed-refs"))
                .ok()
                .and_then(|raw| {
                    raw.lines()
                        .find_map(|line| line.split_once(' ').filter(|(_, name)| *name == reference).map(|(sha, _)| sha.to_owned()))
                })
        });
        Some(format!("{head}|{}", packed.unwrap_or_default().trim()))
    } else {
        Some(head.to_owned())
    }
}

/// Whether `.git/HEAD` moved since the last `refresh` (branch switch, checkout, detached HEAD).
pub fn head_changed(state: &State) -> bool {
    let Some(cwd) = state.cwd.as_deref().map(PathBuf::from) else { return false };
    let current = head_fingerprint(&cwd);
    current != state.git_panel.head_stamp
}

/// Refreshes everything a branch switch can change: status/branch, file tree, open history and
/// stale diffs. Called immediately after `git switch` and when live HEAD detection fires.
pub fn after_branch_change(state: &mut State) {
    refresh_sync(state);
    rebuild_tree(state);
    state.git_panel.last_poll = Some(std::time::Instant::now());
    state.git_panel.needs_refresh = false;
    state.git_panel.diff = None;
    if state.history.open {
        let filter = state.history.file_filter.clone();
        crate::git_history::open(state, filter);
    }
    state.touch_chrome();
}

/// Switches the current project to `branch` and refreshes all branch-dependent panels right away.
pub fn switch_branch(state: &mut State, branch: &str) -> Result<(), String> {
    let cwd = state.cwd.as_deref().map(PathBuf::from).ok_or_else(|| "no project open".to_owned())?;
    crate::git_ops::run_git(&cwd, &["switch", branch])?;
    after_branch_change(state);
    state.note_said("Switched branch", branch.to_owned());
    state.touch_chrome();
    Ok(())
}

/// Checks out a remote-only branch (`origin/feature/x`) as a new local tracking branch and
/// refreshes the panel immediately, just like a local switch.
pub fn switch_remote_branch(state: &mut State, remote_ref: &str) -> Result<(), String> {
    let cwd = state.cwd.as_deref().map(PathBuf::from).ok_or_else(|| "no project open".to_owned())?;
    crate::git_ops::run_git(&cwd, &["switch", "--track", remote_ref])?;
    after_branch_change(state);
    let shown = current_branch(&cwd).unwrap_or_else(|| remote_ref.to_owned());
    state.note_said("Switched branch", shown);
    state.touch_chrome();
    Ok(())
}

/// Counts lines in 64 KiB chunks instead of reading a whole untracked file into a `String` on the
/// UI thread. Matches `str::lines().count()` (a final newline adds no trailing empty line).
/// Files over 16 MiB are skipped so untracked artifacts never stall the window.
fn count_file_lines(path: &Path) -> Option<usize> {
    use std::io::Read;
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 16 * 1024 * 1024 {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 64 * 1024];
    let mut lines = 0usize;
    let mut ends_with_text = false;
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        lines += buf[..n].iter().filter(|&&b| b == b'\n').count();
        ends_with_text = buf[n - 1] != b'\n';
    }
    Some(lines + usize::from(ends_with_text))
}

struct GitRefreshData {
    branch: String,
    ahead: u32,
    behind: u32,
    is_repo: bool,
    changes: Vec<Change>,
    head_stamp: Option<String>,
}

/// Pure git status/diff computation; runs on the background worker thread for `refresh`.
fn compute_refresh(cwd: &Path) -> GitRefreshData {
    let raw = git(cwd, &["status", "--porcelain=v1", "-b", "--untracked-files=normal"]);
    let (branch, ahead, behind, is_repo, mut changes) = match raw {
        Some(out) => parse_status(&out),
        None => (String::new(), 0, 0, false, Vec::new()),
    };
    if is_repo && !changes.is_empty() {
        let unstaged = git(cwd, &["diff", "--numstat"]).map(|s| parse_numstat(&s)).unwrap_or_default();
        let staged = git(cwd, &["diff", "--cached", "--numstat", "HEAD"]).map(|s| parse_numstat(&s)).unwrap_or_default();
        for change in &mut changes {
            if change.status == '?' {
                if let Some(lines) = count_file_lines(&cwd.join(&change.path)) {
                    change.added = lines;
                }
            } else {
                let table = if change.staged { &staged } else { &unstaged };
                if let Some(&(a, d)) = table.get(&change.path) {
                    change.added = a;
                    change.deleted = d;
                }
            }
        }
    }
    GitRefreshData { branch, ahead, behind, is_repo, changes, head_stamp: head_fingerprint(cwd) }
}

fn apply_refresh_data(panel: &mut GitPanel, cwd_str: &str, data: GitRefreshData, generation: u64) -> bool {
    if generation < panel.applied_gen {
        return false;
    }
    let changed = panel.loaded_cwd.as_deref() != Some(cwd_str)
        || panel.branch != data.branch
        || panel.ahead != data.ahead
        || panel.behind != data.behind
        || panel.is_repo != data.is_repo
        || panel.changes != data.changes
        || panel.head_stamp != data.head_stamp;
    panel.loaded_cwd = Some(cwd_str.to_owned());
    panel.branch = data.branch;
    panel.ahead = data.ahead;
    panel.behind = data.behind;
    panel.is_repo = data.is_repo;
    panel.changes = data.changes;
    panel.needs_refresh = false;
    panel.head_stamp = data.head_stamp;
    panel.applied_gen = generation;
    changed
}

struct GitJob {
    generation: u64,
    cwd: PathBuf,
    waker: Option<rune::Waker>,
}

struct GitDone {
    generation: u64,
    cwd: PathBuf,
    data: GitRefreshData,
}

struct GitBg {
    tx: std::sync::mpsc::Sender<GitJob>,
    rx: std::sync::Mutex<std::sync::mpsc::Receiver<GitDone>>,
}

static GIT_BG: std::sync::OnceLock<Option<GitBg>> = std::sync::OnceLock::new();
static GIT_NEXT_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static GIT_LAST_TRIGGER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static GIT_DONE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn git_bg() -> Option<&'static GitBg> {
    GIT_BG.get_or_init(|| {
        let (tx_job, rx_job) = std::sync::mpsc::channel::<GitJob>();
        let (tx_done, rx_done) = std::sync::mpsc::channel::<GitDone>();
        let spawned = std::thread::Builder::new()
            .name("pi-git-status".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                while let Ok(mut job) = rx_job.recv() {
                    // Coalesce triggers queued while a git status ran: only newest matters.
                    while let Ok(next) = rx_job.try_recv() {
                        job = next;
                    }
                    let data = compute_refresh(&job.cwd);
                    GIT_DONE_GEN.fetch_max(job.generation, std::sync::atomic::Ordering::Release);
                    if tx_done.send(GitDone { generation: job.generation, cwd: job.cwd, data }).is_err() {
                        break;
                    }
                    if let Some(waker) = &job.waker {
                        waker();
                    }
                }
            });
        spawned.ok().map(|_handle| GitBg { tx: tx_job, rx: std::sync::Mutex::new(rx_done) })
    }).as_ref()
}

/// Non-blocking status refresh trigger: runs `git status`/`git diff` and untracked line counting on
/// a single background worker thread, and wakes the UI frame when results are ready. `poll` below
/// applies results only when they actually changed (so idle 2 s polls never dirty the view).
pub fn refresh(state: &mut State) {
    state.git_panel.needs_refresh = false;
    let Some(cwd) = state.cwd.as_deref().map(PathBuf::from) else { return };
    let generation = GIT_NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    GIT_LAST_TRIGGER.store(generation, std::sync::atomic::Ordering::Release);
    let sent = git_bg().is_some_and(|bg| {
        bg.tx.send(GitJob { generation, cwd: cwd.clone(), waker: state.pi_waker.clone() }).is_ok()
    });
    if !sent {
        GIT_DONE_GEN.fetch_max(generation, std::sync::atomic::Ordering::Release);
        refresh_sync(state);
    }
}

/// Synchronous refresh for explicit branch switches and tests that assert immediately.
pub fn refresh_sync(state: &mut State) {
    let Some(cwd) = state.cwd.as_deref().map(PathBuf::from) else { return };
    let generation = GIT_NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let cwd_str = cwd.to_string_lossy().into_owned();
    let data = compute_refresh(&cwd);
    apply_refresh_data(&mut state.git_panel, &cwd_str, data, generation);
}

/// Applies finished background status results; returns true only when visible state changed.
pub fn poll(state: &mut State) -> bool {
    let Some(cwd_str) = state.cwd.as_deref().map(str::to_owned) else { return false };
    let Some(bg) = git_bg() else { return false };
    let mut latest: Option<GitDone> = None;
    if let Ok(rx) = bg.rx.lock() {
        while let Ok(done) = rx.try_recv() {
            if done.cwd.to_string_lossy() == cwd_str
                && done.generation >= state.git_panel.applied_gen
                && latest.as_ref().is_none_or(|cur| done.generation > cur.generation)
            {
                latest = Some(done);
            }
        }
    }
    match latest {
        Some(done) => apply_refresh_data(&mut state.git_panel, &cwd_str, done.data, done.generation),
        None => false,
    }
}

pub fn has_pending() -> bool {
    GIT_DONE_GEN.load(std::sync::atomic::Ordering::Acquire) < GIT_LAST_TRIGGER.load(std::sync::atomic::Ordering::Acquire)
}

pub fn rebuild_tree(state: &mut State) {
    let Some(cwd) = state.cwd.as_deref().map(PathBuf::from) else { return };
    let show_hidden = state.git_panel.show_hidden;
    let expanded = &state.git_panel.expanded;
    let mut rows = Vec::new();
    walk(&cwd, &cwd, expanded, 0, show_hidden, &mut rows);
    state.git_panel.rows = rows;
    let cwd_key = cwd.to_string_lossy().into_owned();
    if show_hidden {
        if state.git_panel.hidden_files_for.as_deref() != Some(cwd_key.as_str()) {
            state.git_panel.hidden_files = crate::files::index_with_hidden(&cwd);
            state.git_panel.hidden_files_for = Some(cwd_key);
        }
    } else {
        state.git_panel.hidden_files.clear();
        state.git_panel.hidden_files_for = None;
    }
}

fn walk(
    root: &Path,
    dir: &Path,
    expanded: &HashSet<String>,
    depth: usize,
    show_hidden: bool,
    out: &mut Vec<TreeRow>,
) {
    if out.len() >= MAX_TREE_ROWS || depth > 24 {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = read.filter_map(Result::ok).collect();
    entries.sort_by(|a, b| {
        let da = a.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let db = b.file_type().map(|t| t.is_dir()).unwrap_or(false);
        db.cmp(&da).then_with(|| a.file_name().to_string_lossy().to_lowercase().cmp(&b.file_name().to_string_lossy().to_lowercase()))
    });
    for entry in entries {
        if out.len() >= MAX_TREE_ROWS {
            break;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(ft) = entry.file_type() else { continue };
        let is_dir = ft.is_dir();
        if (is_dir && SKIP_DIRS.contains(&name.as_str())) || (!show_hidden && name.starts_with('.')) {
            continue;
        }
        let path = entry.path();
        let key = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
        out.push(TreeRow { path: path.clone(), name, is_dir, depth });
        if is_dir && expanded.contains(&key) {
            walk(root, &path, expanded, depth + 1, show_hidden, out);
        }
    }
}

pub fn toggle(state: &mut State) {
    state.git_panel.open = !state.git_panel.open;
    if state.git_panel.open {
        refresh(state);
        rebuild_tree(state);
        state.tasks.ensure(state.cwd.as_deref());
    } else {
        state.git_panel.diff = None;
        state.git_panel.source = None;
    }
    state.touch_chrome();
}

/// Reveals an untracked directory in the Files tree instead of trying to open it as a file
/// (file_viewer would fail with EISDIR).
fn reveal_directory(state: &mut State, rel: &str) {
    let path = rel.trim_end_matches('/').trim_start_matches("./").to_owned();
    state.git_panel.tab = Tab::Files;
    state.git_panel.filter = TextEdit::default();
    let mut prefix = String::new();
    for part in path.split('/').filter(|part| !part.is_empty()) {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        state.git_panel.expanded.insert(prefix.clone());
    }
    rebuild_tree(state);
    state.touch_chrome();
}

fn open_source(state: &mut State, rel: &str) {
    if rel.ends_with('/')
        || state
            .cwd
            .as_deref()
            .map(PathBuf::from)
            .is_some_and(|cwd| cwd.join(rel).is_dir())
    {
        reveal_directory(state, rel);
        return;
    }
    if let Err(err) = crate::file_viewer::open(state, rel) {
        state.note_fault(err, None);
    }
}

pub fn open_diff(state: &mut State, path: &str) {
    let Some(cwd) = state.cwd.as_deref().map(PathBuf::from) else { return };
    if path.ends_with('/') || cwd.join(path).is_dir() {
        reveal_directory(state, path);
        return;
    }
    let before = git(&cwd, &["show", &format!("HEAD:{path}")]).unwrap_or_default();
    let after = std::fs::read_to_string(cwd.join(path)).unwrap_or_default();
    let diff = FileDiff::between(Some(path.to_owned()), Some(path.to_owned()), &before, &after);
    state.git_panel.diff = Some(DiffDocState::new(vec![diff]));
    state.git_panel.diff_title = path.to_owned();
    state.touch_chrome();
}

pub fn switch_branch_menu(state: &mut State, tx: &mut Tx) {
    let Some(cwd) = state.cwd.as_deref().map(PathBuf::from) else { return };
    // Read the branch list and the current branch fresh on every open; a stale panel or an
    // external `git switch` must not leave the checked row behind.
    let choices = branch_choices(&cwd);
    let current = current_branch(&cwd).unwrap_or_else(|| state.git_panel.branch.clone());
    if current != state.git_panel.branch && !current.is_empty() {
        refresh(state);
    }
    if choices.is_empty() {
        return;
    }
    let mut menu = Menu::new(crate::i18n::t("Switch branch"));
    for choice in choices {
        if choice.remote {
            let id = format!("remote:{}", choice.name);
            menu = menu.item(Item::new(id, choice.name).note(crate::i18n::t("Remote branch")).checked(false));
        } else {
            menu = menu.item(Item::new(choice.name.clone(), choice.name.clone()).checked(choice.name == current));
        }
    }
    popup::open_drawn(state, menu, PopupAnchor::Key("git-branch-button".into()), tx, move |s, picked, _tx| {
        if let Some(picked) = picked {
            let outcome = if let Some(remote_ref) = picked.strip_prefix("remote:") {
                switch_remote_branch(s, remote_ref)
            } else {
                switch_branch(s, picked)
            };
            if let Err(err) = outcome {
                s.note_fault(format!("git switch: {err}"), None);
            }
            s.touch_chrome();
        }
    });
}

pub fn keys(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> Option<bool> {
    let is_s = matches!(&ev.key, Key::Command('s')) || matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("s"));
    if ev.mods.ctrl && is_s && state.file_view.is_some() {
        crate::file_viewer::save(state);
        return Some(true);
    }
    if ev.key == Key::Escape {
        if state.active_file.is_some() {
            close_active_tab(state, _tx);
            return Some(true);
        }
        if state.file_view.is_some() {
            state.file_view = None;
            state.touch_chrome();
            return Some(true);
        }
        if state.git_panel.source.is_some() {
            state.git_panel.source = None;
            state.touch_chrome();
            return Some(true);
        }
        if state.git_panel.diff.is_some() {
            state.git_panel.diff = None;
            state.touch_chrome();
            return Some(true);
        }
    }
    None
}


/// Inline commit box pinned at the bottom of the Changes tab.
fn commit_box(state: &State, p: &Pal) -> El {
    let staged_n = state.git_panel.changes.iter().filter(|c| c.staged && !c.conflict).count();
    let label = if staged_n > 0 {
        format!("{} ({staged_n})", crate::i18n::t("Commit"))
    } else {
        crate::i18n::t("Stage all & commit").into_owned()
    };
    let ready = !state.git_panel.commit_msg.text.trim().is_empty();
    let expanded = state.git_panel.commit_expanded;
    let min_h = if expanded { 132.0 } else { 64.0 };
    let max_h = if expanded { 260.0 } else { 140.0 };
    let expand_tip = crate::i18n::t(if expanded { "Collapse editor" } else { "Expand editor" });
    col()
        .key("git-commit-box")
        .w_full()
        .fill(p.layer1.alpha(0.3))
        .child(
            // Flat editor integrated into the panel (inspired by IDE source-control boxes): no
            // inner rounded box, placeholder top-left, expand toggle pinned top-right.
            col()
                .key("git-commit-input-zone")
                .w_full()
                .child(
                    col()
                        .key("git-commit-scroll")
                        .w_full()
                        .min_h(min_h)
                        .max_h(max_h)
                        .pl(12.0)
                        .pr(34.0)
                        .pt(10.0)
                        .pb(4.0)
                        .scroll(rune::ScrollSpec { stick_bottom: false })
                        .child(
                            opencode_ui::style::field(&state.git_panel.commit_msg, BODY)
                                .key("git-commit-input")
                                .w_full()
                                .min_h(min_h - 16.0)
                                .wrap()
                                .wrap_anywhere()
                                .return_inserts_newline(true)
                                .color(p.text)
                                .caret(p.text, p.selection)
                                .placeholder(crate::i18n::t("Commit message…"), p.faint)
                                .on_edit(|s: &mut State| &mut s.git_panel.commit_msg),
                        ),
                )
                .child(
                    row()
                        .key("git-commit-expand")
                        .role("button")
                        .label(expand_tip.clone())
                        .help(expand_tip)
                        .pin(None, Some(8.0), Some(8.0), None)
                        .size(22.0, 22.0)
                        .radius(5.0)
                        .center()
                        .hover(p.hover)
                        .hit()
                        .on_press(|s: &mut State| {
                            s.git_panel.commit_expanded = !s.git_panel.commit_expanded;
                            s.touch_chrome();
                        })
                        .child(
                            rune::icon(
                                if expanded {
                                    &rune_theme_opencode::icons::COLLAPSE
                                } else {
                                    &rune_theme_opencode::icons::EXPAND
                                },
                                14.0,
                            )
                            .color(p.faint),
                        ),
                ),
        )
        .child(
            row()
                .key("git-commit-foot")
                .w_full()
                .px(12.0)
                .pt(2.0)
                .pb(10.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(crate::i18n::t("Ctrl+Enter to commit"))
                        .font(LABEL)
                        .color(p.faint)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate_fade(),
                )
                .child(
                    row()
                        .key("git-commit-submit")
                        .role("button")
                        .label(label.clone())
                        .h(28.0)
                        .px(12.0)
                        .center_y()
                        .radius(6.0)
                        .fill(if ready { p.layer3.alpha(0.85) } else { p.layer2.alpha(0.45) })
                        .hover(if ready { p.layer3 } else { p.hover.alpha(0.5) })
                        .hit()
                        .on_press(|s: &mut State| submit_inline_commit(s))
                        .child(
                            text(label)
                                .font(opencode_ui::style::UI_MED)
                                .color(if ready { p.text } else { p.muted }),
                        ),
                ),
        )
}

fn submit_inline_commit(state: &mut State) {
    if state.git_panel.changes.is_empty() {
        return;
    }
    let msg = state.git_panel.commit_msg.text.trim().to_owned();
    if msg.is_empty() {
        state.note_fault(crate::i18n::t("Commit message is required."), None);
        return;
    }
    let staged = state.git_panel.changes.iter().any(|c| c.staged && !c.conflict);
    if !staged {
        crate::git_ops::run_async(state, "git add -A", vec!["add".into(), "-A".into()]);
    }
    crate::git_ops::run_async(state, "git commit", vec!["commit".into(), "-m".into(), msg]);
    state.git_panel.commit_msg = TextEdit::default();
    state.touch_chrome();
}
fn status_color(p: &Pal, status: char) -> rune::Color {
    match status {
        'M' => p.warning,
        '!' => p.danger,
        'A' => p.success,
        'D' => p.danger,
        _ => p.muted,
    }
}

pub fn panel(state: &State, p: &Pal, side_max: f32) -> El {
    let gp = &state.git_panel;
    let plugin_tabs = crate::plugins::panel_tabs(state);
    let active_plugin = gp
        .plugin_tab
        .as_deref()
        .filter(|key| plugin_tabs.iter().any(|(candidate, _)| candidate == key))
        .map(str::to_owned);
    let has_plugin = active_plugin.is_some();
    // At the 240 pt minimum the five labels need compact spacing to clear the history button;
    // a normal/wide panel gets comfortable 6 pt pills and visible gaps instead of crushed text.
    let panel_w = state.prefs.side_panel_width.clamp(240.0, side_max.max(240.0));
    let compact = panel_w < 280.0;
    let (tab_gap, tab_px) = if compact { (1.0, 1.5) } else { (2.0, 6.0) };
    let mut tabs = row().key("git-tabs").gap(tab_gap).center_y();
    let todo_tab_label = if state.todos.items.is_empty() {
        crate::i18n::t("Todo").into_owned()
    } else {
        format!(
            "{} {}/{}",
            crate::i18n::t("Todo"),
            state.todos.done(),
            state.todos.items.len()
        )
    };
    for (label, tab) in [
        (crate::i18n::t("Changes").into_owned(), Tab::Changes),
        (crate::i18n::t("Files").into_owned(), Tab::Files),
        (crate::i18n::t("Search").into_owned(), Tab::Search),
        (crate::i18n::t("Run").into_owned(), Tab::Run),
        (todo_tab_label, Tab::Todo),
        ("文档".to_owned(), Tab::Docs),
    ] {
        let active = gp.tab == tab && !has_plugin;
        // A row, not the text itself: `center_y` centres children, and a bare text leaf has
        // none, so its glyphs sat at the top of the 26 pt pill instead of the middle.
        tabs = tabs.child(
            row()
                .key(format!("git-tab-{}", match tab {
                    Tab::Changes => "changes",
                    Tab::Files => "files",
                    Tab::Search => "search",
                    Tab::Run => "run",
                    Tab::Todo => "todo",
                    Tab::Docs => "docs",
                }))
                .h(24.0)
                .px(tab_px)
                .center_y()
                .radius(5.0)
                .shrink()
                .fill(if active { p.row_active.alpha(0.4) } else { rune::Color::TRANSPARENT })
                .hover(p.hover.alpha(0.5))
                .hit()
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.git_panel.tab = tab;
                    s.git_panel.plugin_tab = None;
                    if tab == Tab::Files { rebuild_tree(s); }
                    if tab == Tab::Run { s.tasks.ensure(s.cwd.as_deref()); }
                    if tab == Tab::Search { s.project_search.mark_changed(s.clock); }
                    s.touch_chrome();
                })
                .child(
                    text(label)
                        .font(if active { UI_MED } else { UI_SMALL })
                        .color(if active { p.text } else { p.muted }),
                ),
        );
    }
    // Plugin tabs get their own second-row strip so 6+ plugin titles never squeeze or clip the
    // five built-in tabs; horizontal scrolling applies only inside this strip.
    // Plugin tabs share the SAME row as 变更/文件/搜索/运行/待办 (inside git-tabs-scroll, horizontally
    // scrollable when many plugins are installed). Long titles truncate and keep a full tooltip.
    for (key, title) in &plugin_tabs {
        let active = active_plugin.as_deref() == Some(key.as_str());
        let key_for_press = key.clone();
        tabs = tabs.child(
            row()
                .key(format!("git-plugin-tab-{}", key.replace(['/', '.'], "-")))
                .role("button")
                .label(title.clone())
                .h(24.0)
                .px(tab_px)
                .center_y()
                .radius(5.0)
                .shrink()
                .max_w(140.0)
                .fill(if active { p.row_active.alpha(0.4) } else { rune::Color::TRANSPARENT })
                .hover(p.hover.alpha(0.5))
                .hit()
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.git_panel.open = true;
                    s.git_panel.plugin_tab = Some(key_for_press.clone());
                    s.touch_chrome();
                })
                .child(
                    text(title.clone())
                        .max_w(104.0)
                        .font(if active { UI_MED } else { UI_SMALL })
                        .color(if active { p.text } else { p.muted })
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .help(title.clone()),
        );
    }

    let mut list = col().key("git-list").w_full().gap(1.0).padding(8.0);
    if gp.tab == Tab::Todo {
        list = list.child(crate::todos::panel(state, p));
    } else if gp.tab == Tab::Search {
        // Rendered below as its own scrollable body.
    } else if gp.tab == Tab::Changes {
        if !gp.is_repo {
            list = list.child(text(crate::i18n::t("Not a git repository")).font(UI).color(p.muted).padding(8.0));
        } else if gp.changes.is_empty() {
            list = list.child(text(crate::i18n::t("Working tree clean")).font(UI).color(p.muted).padding(8.0));
        }
        let staged_n = gp.changes.iter().filter(|c| c.staged && !c.conflict).count();
        let unstaged_n = gp.changes.iter().filter(|c| !c.staged && !c.conflict).count();
        let conflicts: Vec<&Change> = gp.changes.iter().filter(|c| c.conflict).collect();
        let staged: Vec<&Change> = gp.changes.iter().filter(|c| c.staged && !c.conflict).collect();
        let unstaged: Vec<&Change> = gp.changes.iter().filter(|c| !c.staged && !c.conflict).collect();
        let mut at = 0usize;
        for (group, items) in [(1u8, conflicts), (2u8, staged), (3u8, unstaged)] {
            if items.is_empty() {
                continue;
            }
            let title = match group {
                1 => crate::i18n::t("Conflicts — resolve then git add").into_owned(),
                2 => format!("{} ({staged_n})", crate::i18n::t("Staged")),
                _ => format!("{} ({unstaged_n})", crate::i18n::t("Unstaged")),
            };
            list = list.child(row().w_full().h(24.0).pl(8.0).center_y().child(text(title).font(LABEL).color(if group == 1 { p.danger } else { p.muted })));
            if gp.changes_tree {
                for row_entry in build_change_rows(group, &items, &gp.changes_collapsed) {
                    let key_id = row_entry.path.replace('/', "-");
                    if row_entry.is_dir {
                        let fold_key = format!("{group}:{}", row_entry.path);
                        let arrow = if gp.changes_collapsed.contains(&fold_key) { "▸" } else { "▾" };
                        list = list.child(
                            row()
                                .key(format!("git-change-dir-{group}-{key_id}"))
                                .w_full()
                                .h(28.0)
                                .pl((8 + row_entry.depth * 14) as f32)
                                .pr(8.0)
                                .gap(6.0)
                                .center_y()
                                .radius(6.0)
                                .hover(p.hover.alpha(0.4))
                                .hit()
                                .on_press(move |s: &mut State| {
                                    if !s.git_panel.changes_collapsed.remove(&fold_key) {
                                        s.git_panel.changes_collapsed.insert(fold_key.clone());
                                    }
                                    s.touch_chrome();
                                })
                                .child(text(arrow).font(UI).color(p.faint))
                                .child(text(row_entry.name.clone()).font(UI_MED).color(p.text).grow(1.0).shrink().min_w(0.0).truncate_fade()),
                        );
                    } else if let Some(change) = row_entry.change {
                        let path = change.path.clone();
                        let menu_path = path.clone();
                        let status = change.status;
                        list = list.child(
                            row()
                                .key(format!("git-change-file-{group}-{key_id}"))
                                .w_full()
                                .h(30.0)
                                .pl((8 + row_entry.depth * 14) as f32)
                                .pr(8.0)
                                .gap(6.0)
                                .center_y()
                                .radius(6.0)
                                .hover(p.hover.alpha(0.4))
                                .hit()
                                .help(path.clone())
                                .on_press(move |s: &mut State| open_diff(s, &path))
                                .on_secondary_press(move |s: &mut State, press, tx: &mut Tx| {
                                    crate::git_ops::open_change_menu(s, menu_path.clone(), status, [press.x, press.y], tx);
                                })
                                .child(text(if change.staged { format!("{}s", change.status) } else { change.status.to_string() }).font(LABEL).color(if change.conflict { p.danger } else { status_color(p, change.status) }).w(16.0))
                                .child(text(row_entry.name.clone()).font(UI).color(p.text).grow(1.0).shrink().min_w(0.0).truncate_fade())
                                .children(change.conflict.then(|| {
                                    let resolve_rel = row_entry.path.clone();
                                    row()
                                        .key(format!("git-resolve-{group}-{key_id}"))
                                        .h(22.0)
                                        .px(6.0)
                                        .center_y()
                                        .radius(4.0)
                                        .fill(p.warning.alpha(0.2))
                                        .hit()
                                        .help("Open guided conflict resolution")
                                        .on_press(move |s: &mut State| {
                                            s.conflict_card_open = true;
                                            let _ = crate::file_viewer::open(s, &resolve_rel);
                                        })
                                        .child(text(crate::i18n::t("Resolve")).font(LABEL).color(p.warning))
                                }))
                                .children((change.added > 0).then(|| text(format!("+{}", change.added)).font(LABEL).color(p.accent)))
                                .children((change.deleted > 0).then(|| text(format!("−{}", change.deleted)).font(LABEL).color(p.danger))),
                        );
                    }
                }
            } else {
                for change in items {
                    let path = change.path.clone();
                    let menu_path = path.clone();
                    let status = change.status;
                    list = list.child(
                        row()
                            .key(format!("git-change-{at}"))
                            .w_full()
                            .h(30.0)
                            .pl(8.0)
                            .pr(8.0)
                            .gap(6.0)
                            .center_y()
                            .radius(6.0)
                            .hover(p.hover.alpha(0.4))
                            .hit()
                            .on_press(move |s: &mut State| open_diff(s, &path))
                            .on_secondary_press(move |s: &mut State, press, tx: &mut Tx| {
                                crate::git_ops::open_change_menu(s, menu_path.clone(), status, [press.x, press.y], tx);
                            })
                            .child(text(if change.staged { format!("{}s", change.status) } else { change.status.to_string() }).font(LABEL).color(if change.conflict { p.danger } else { status_color(p, change.status) }).w(16.0))
                            .child(text(change.path.clone()).font(UI).color(p.text).grow(1.0).shrink().min_w(0.0).truncate_fade())
                            .children(change.conflict.then(|| {
                                let resolve_rel = change.path.clone();
                                row()
                                    .key(format!("git-resolve-flat-{at}"))
                                    .h(22.0)
                                    .px(6.0)
                                    .center_y()
                                    .radius(4.0)
                                    .fill(p.warning.alpha(0.2))
                                    .hit()
                                    .help("Open guided conflict resolution")
                                    .on_press(move |s: &mut State| {
                                        s.conflict_card_open = true;
                                        let _ = crate::file_viewer::open(s, &resolve_rel);
                                    })
                                    .child(text(crate::i18n::t("Resolve")).font(LABEL).color(p.warning))
                            }))
                            .children((change.added > 0).then(|| text(format!("+{}", change.added)).font(LABEL).color(p.accent)))
                            .children((change.deleted > 0).then(|| text(format!("−{}", change.deleted)).font(LABEL).color(p.danger))),
                    );
                    at += 1;
                }
            }
        }
    } else {
        let query = gp.filter.text.trim().to_lowercase();
        let files: &[String] = if gp.show_hidden { &gp.hidden_files } else { &state.files };
        if gp.files_list {
            for (idx, path) in files
                .iter()
                .filter(|f| query.is_empty() || f.to_lowercase().contains(&query))
                .take(MAX_TREE_ROWS)
                .enumerate()
            {
                let target = path.clone();
                let menu_target = target.clone();
                list = list.child(
                    row()
                        .key(format!("git-file-{idx}"))
                        .w_full()
                        .h(28.0)
                        .pl(8.0)
                        .pr(8.0)
                        .center_y()
                        .radius(6.0)
                        .hover(p.hover.alpha(0.4))
                        .hit()
                        .on_press(move |s: &mut State| open_source(s, &target))
                        .on_secondary_press(move |s: &mut State, press, tx: &mut Tx| {
                            let full = s.cwd.as_deref().map(PathBuf::from).map(|c| c.join(&menu_target)).unwrap_or_else(|| PathBuf::from(&menu_target));
                            crate::file_ops::open_menu(s, full, false, [press.x, press.y], tx);
                        })
                        .child(text(path.clone()).font(UI).color(p.text).grow(1.0).shrink().min_w(0.0).truncate_fade()),
                );
            }
        } else if !query.is_empty() {
            let mut hits = 0usize;
            for path in files
                .iter()
                .filter(|f| !f.ends_with('/') && f.to_lowercase().contains(&query))
                .take(MAX_FILTER_ROWS)
            {
                hits += 1;
                let target = path.clone();
                let menu_target = target.clone();
                list = list.child(
                    row()
                        .key(format!("git-filter-{hits}"))
                        .w_full()
                        .h(28.0)
                        .pl(8.0)
                        .pr(8.0)
                        .center_y()
                        .radius(6.0)
                        .hover(p.hover.alpha(0.4))
                        .hit()
                        .on_press(move |s: &mut State| open_source(s, &target))
                        .on_secondary_press(move |s: &mut State, press, tx: &mut Tx| {
                            let full = s.cwd.as_deref().map(PathBuf::from).map(|c| c.join(&menu_target)).unwrap_or_else(|| PathBuf::from(&menu_target));
                            crate::file_ops::open_menu(s, full, false, [press.x, press.y], tx);
                        })
                        .child(text(path.clone()).font(UI).color(p.text).grow(1.0).shrink().min_w(0.0).truncate_fade()),
                );
            }
            if hits == 0 {
                list = list.child(text(crate::i18n::t("No matching files")).font(UI).color(p.muted).padding(8.0));
            }
        } else {
            for (at, row_entry) in gp.rows.iter().enumerate() {
                let target = row_entry.path.clone();
                let rel = state.cwd.as_deref().map(Path::new).and_then(|root| target.strip_prefix(root).ok()).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
                let is_dir = row_entry.is_dir;
                let arrow = if !is_dir { "  " } else if gp.expanded.contains(&rel) { "▾ " } else { "▸ " };
                let open_rel = rel.clone();
                list = list.child(
                    row()
                        .key(format!("tree-row-{at}"))
                        .w_full()
                        .h(28.0)
                        .pl((8 + row_entry.depth * 16) as f32)
                        .pr(8.0)
                        .gap(4.0)
                        .center_y()
                        .radius(6.0)
                        .hover(p.hover.alpha(0.4))
                        .hit()
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            tx.instant();
                            if is_dir {
                                if !s.git_panel.expanded.remove(&rel) {
                                    s.git_panel.expanded.insert(rel.clone());
                                }
                                rebuild_tree(s);
                            } else {
                                open_source(s, &open_rel);
                            }
                            s.touch_chrome();
                        })
                        .on_secondary_press(move |s: &mut State, press, tx: &mut Tx| {
                            crate::file_ops::open_menu(s, target.clone(), is_dir, [press.x, press.y], tx);
                        })
                        .child(text(arrow).font(UI).color(p.faint))
                        .child(text(row_entry.name.clone()).font(if is_dir { UI_MED } else { UI }).color(p.text).grow(1.0).shrink().min_w(0.0).truncate_fade()),
                );
            }
        }
    }

    let sync = format!(
        "{}{}",
        if gp.ahead > 0 { format!(" ↑{}", gp.ahead) } else { String::new() },
        if gp.behind > 0 { format!(" ↓{}", gp.behind) } else { String::new() },
    );
    let branch_label = if gp.branch.is_empty() { crate::i18n::t("Files") } else { format!("⎇ {}{sync}", gp.branch).into() };

    // Same card surface as the session list and the session column, including a solid session
    // colour, so the right rail reads as a third card of the shell, not a lighter box beside it.
    let base = crate::settings::session_base(&state.prefs, p.bg_base);
    let (surface, blur) = crate::settings::panel_look(&state.prefs, base);
    let mut frame = col()
        .key("git-panel")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .radius(10.0)
        .fill(surface)
        .border(1.0, p.border)
        .clip_rounded(10.0);
    if blur > 0.0 {
        frame = frame.backdrop_blur(blur);
    }

    // The 24 pt viewport is centered by the 40 pt header: a 34 pt scroll box aligned its child at
    // the top, leaving the tab row ~5 pt higher than the history button on the right.
    let tabs_scroll = col()
        .key("git-tabs-scroll")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h(24.0)
        .scroll_xy()
        .child(tabs);
    let card = frame
        .child(
            row()
                .key("git-head")
                .w_full()
                .h(40.0)
                .pl(12.0)
                .pr(6.0)
                .gap(2.0)
                .center_y()
                .child(tabs_scroll)
                .children((!has_plugin && gp.tab == Tab::Changes && gp.is_repo).then(|| {
                    el()
                        .key("git-history-open")
                        .role("button")
                        .label(crate::i18n::t("History"))
                        .help(crate::i18n::t("History"))
                        .size(26.0, 26.0)
                        .radius(5.0)
                        .center()
                        .hover(p.hover)
                        .hit()
                        .on_press(|s: &mut State| crate::git_history::open(s, None))
                        .child(rune::icon(&HISTORY, 15.0).color(p.icon_muted))
                }))
                .children((!has_plugin && gp.tab == Tab::Files).then(|| {
                    row()
                        .key("git-new-item")
                        .w(26.0)
                        .h(26.0)
                        .justify_center()
                        .center_y()
                        .radius(6.0)
                        .hover(p.hover)
                        .hit()
                        .on_press(|s: &mut State, tx: &mut Tx| {
                            let cwd = s.cwd.clone().map(PathBuf::from).unwrap_or_default();
                            crate::file_ops::open_menu_anchored(s, cwd, true, popup::PopupAnchor::Key("git-new-item".into()), tx);
                        })
                        .child(text("+").font(UI).color(p.muted))
                }))

        )
        .children((!has_plugin && !matches!(gp.tab, Tab::Run | Tab::Todo | Tab::Search | Tab::Docs)).then(|| {
            row()
                .key("git-branch-bar")
                .w_full()
                .h(34.0)
                .pl(12.0)
                .pr(12.0)
                .center_y()
                .child(
                    row()
                        .key("git-branch-button")
                        .h(24.0)
                        .px(8.0)
                        .gap(4.0)
                        .center_y()
                        .radius(6.0)
                        .fill(if gp.is_repo { p.layer2.alpha(0.55) } else { rune::Color::TRANSPARENT })
                        .hover(if gp.is_repo { p.hover.alpha(0.6) } else { rune::Color::TRANSPARENT })
                        .hit()
                        .on_press(|s: &mut State, tx: &mut Tx| if s.git_panel.is_repo { crate::git_ops::open_git_menu(s, tx) })
                        .child(text(branch_label).font(LABEL).color(if gp.is_repo { p.text } else { p.faint }))
                        .children(gp.is_repo.then(|| text("▾").font(LABEL).color(p.faint))),
                )
                .child(el().grow(1.0))
                .children((gp.tab == Tab::Changes).then(|| {
                    let tree = gp.changes_tree;
                    row()
                        .key("git-changes-view-mode")
                        .role("button")
                        .label(crate::i18n::t(if tree { "Tree view" } else { "List view" }))
                        .help(crate::i18n::t(if tree { "Tree view" } else { "List view" }))
                        .w(26.0)
                        .h(24.0)
                        .justify_center()
                        .center_y()
                        .radius(5.0)
                        .hover(p.hover)
                        .hit()
                        .on_press(|s: &mut State| {
                            s.git_panel.changes_tree = !s.git_panel.changes_tree;
                            s.touch_chrome();
                        })
                        .child(rune::icon(
                            if tree {
                                &rune_theme_opencode::icons::FILE_TREE
                            } else {
                                &rune_theme_opencode::icons::MENU
                            },
                            15.0,
                        ).color(p.icon_muted))
                }))
                .children((gp.tab == Tab::Files).then(|| {
                    let show = gp.show_hidden;
                    row()
                        .key("git-files-show-hidden")
                        .role("button")
                        .label(crate::i18n::t(if show { "Hide hidden files" } else { "Show hidden files" }))
                        .help(crate::i18n::t(if show { "Hide hidden files" } else { "Show hidden files" }))
                        .w(26.0)
                        .h(24.0)
                        .justify_center()
                        .center_y()
                        .radius(5.0)
                        .hover(p.hover)
                        .hit()
                        .on_press(|s: &mut State| {
                            s.git_panel.show_hidden = !s.git_panel.show_hidden;
                            rebuild_tree(s);
                            s.touch_chrome();
                        })
                        .child(
                            rune::icon(if show { &EYE_OFF } else { &EYE }, 15.0)
                                .color(if show { p.accent } else { p.icon_muted }),
                        )
                }))
                .children((gp.tab == Tab::Files).then(|| {
                    let list_mode = gp.files_list;
                    row()
                        .key("git-files-view-mode")
                        .role("button")
                        .label(crate::i18n::t(if list_mode { "List view" } else { "Tree view" }))
                        .help(crate::i18n::t(if list_mode { "List view" } else { "Tree view" }))
                        .w(26.0)
                        .h(24.0)
                        .justify_center()
                        .center_y()
                        .radius(5.0)
                        .hover(p.hover)
                        .hit()
                        .on_press(|s: &mut State| {
                            s.git_panel.files_list = !s.git_panel.files_list;
                            rebuild_tree(s);
                            s.touch_chrome();
                        })
                        .child(rune::icon(
                            if list_mode {
                                &rune_theme_opencode::icons::MENU
                            } else {
                                &rune_theme_opencode::icons::FILE_TREE
                            },
                            15.0,
                        ).color(p.icon_muted))
                }))
        }))
        .children(matches!(state.session_origin, crate::servers::SessionOrigin::Server { .. }).then(|| {
            row().key("remote-panel-banner").w_full().shrink_by(0.0).px(10.0).py(4.0).child(
                text(crate::i18n::t("Active session runs on a remote server; Files/Git panels show the local workspace.")).font(UI_SMALL).color(p.warning).wrap(),
            )
        }))
        .children((!has_plugin && gp.tab == Tab::Files).then(|| {
            row().key("git-filter-bar").w_full().px(12.0).pb(6.0).child(
                row()
                    .w_full()
                    .h(28.0)
                    .px(8.0)
                    .radius(6.0)
                    .fill(p.layer2.alpha(0.45))
                    .center_y()
                    .child(
                        opencode_ui::style::field(&gp.filter, BODY)
                            .key("git-filter-input")
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .color(p.text)
                            .caret(p.text, p.selection)
                            .placeholder(crate::i18n::t("Filter files…"), p.faint)
                            .on_edit(|s: &mut State| &mut s.git_panel.filter),
                    ),
            )
        }))
        .children((!has_plugin && gp.tab == Tab::Run).then(|| crate::tasks_ui::panel(state, p)))
        .children((!has_plugin && gp.tab == Tab::Search).then(|| crate::project_search::panel(state, p)))
        .children((!has_plugin && gp.tab == Tab::Docs).then(|| crate::docs::panel(state, p)))
        .children((!has_plugin && !matches!(gp.tab, Tab::Run | Tab::Search | Tab::Docs)).then(|| {
            col()
                .key("git-scroll")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(rune::ScrollSpec { stick_bottom: false })
                .child(list)
        }))
        .children((!has_plugin && gp.tab == Tab::Changes && gp.is_repo).then(|| el().w_full().h(0.5).fill(p.border.alpha(0.45))))
        .children((!has_plugin && gp.tab == Tab::Changes && gp.is_repo).then(|| commit_box(state, p)))
        .children(active_plugin.clone().map(|key| {
            col()
                .key("plugin-panel-slot")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .child(crate::plugins::panel(state, p, &key))
        }));

    // Unclipped outer slot holds the card plus a handle that overlaps the 8 pt shell gap to its
    // left (same `.w(8).ml(-8)` geometry as `terminal-splitter`): handle spans [card_left-8, card_left]
    // instead of covering the card's first 8 pt of tabs.
    row()
        .key("side-panel-slot")
        .live_width(&state.side_panel_w_live)
        .h_full()
        .child(
            rune::el()
                .key("side-panel-resize")
                .w(8.0)
                .ml(-8.0)
                .h_full()
                .cursor(rune::Cursor::ResizeColumn)
                .hit()
                .on_drag(move |s: &mut State, drag, tx: &mut Tx| match drag.phase {
                    rune::Phase::Down => s.side_panel_drag_start = Some(s.side_panel_w_live.get()),
                    rune::Phase::Move => {
                        if let Some(start) = s.side_panel_drag_start {
                            let w = (start - drag.dx).round().clamp(crate::settings::SIDE_PANEL_MIN_W, side_max);
                            s.side_panel_w_live.set(w);
                            tx.live_only();
                        }
                    }
                    rune::Phase::Up => {
                        s.side_panel_drag_start = None;
                        s.prefs.side_panel_width = s.side_panel_w_live.get();
                        crate::settings::save_prefs(s);
                        s.touch_chrome();
                    }
                }),
        )
        .child(card)
}

fn viewer_modal(
    state: &State,
    cx: &mut Cx<State>,
    key: &str,
    title: &str,
    body: El,
    on_open_file: Option<fn(&mut State)>,
) -> El {
    let pal = crate::view::palette();
    let p = &*pal;
    let win = cx.layout_size("window").unwrap_or([1100.0, 760.0]);
    let open_rel = title.to_owned();
    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::List)
        .key(format!("{key}-card"))
        .role("dialog")
        .label(title.to_owned())
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| {
            s.git_panel.diff = None;
            s.git_panel.source = None;
            s.touch_chrome();
        })
        .child(
            row()
                .key(format!("{key}-head"))
                .w_full()
                .h(36.0)
                .pl(12.0)
                .pr(8.0)
                .gap(8.0)
                .center_y()
                .child(text(title.to_owned()).font(UI_MED).color(p.text).grow(1.0).shrink().truncate_fade())
                .children(on_open_file.map(|_| {
                    let rel = open_rel.clone();
                    button(crate::i18n::t("Open file"), rune_kit::ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| open_source(s, &rel))
                        .build(&opencode_ui::palette::kit(p))
                        .key("git-view-open")
                }))
                .child(
                    row()
                        .key(format!("{key}-close"))
                        .w(32.0)
                        .h(32.0)
                        .justify_center()
                        .center_y()
                        .pb(4.0)
                        .radius(5.0)
                        .hover(p.hover)
                        .hit()
                        .on_press(|s: &mut State| {
                            s.git_panel.diff = None;
                            s.git_panel.source = None;
                            s.touch_chrome();
                        })
                        .child(text("×").font(UI).color(p.muted)),
                ),
        )
        .child(col().key(format!("{key}-body")).w_full().grow(1.0).shrink().min_h(0.0).px(4.0).pb(4.0).child(body));
    let _ = state;
    let children = sized_modal(key, p, DialogSize::XLarge, Fit::Fixed, win, card);
    col()
        .key(format!("{key}-overlay"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .children(children)
}

pub fn close_active_tab(state: &mut State, tx: &mut Tx) {
    tx.instant();
    let Some(at) = state.active_file else { return };
    if at < state.open_files.len() {
        state.open_files.remove(at);
    }
    state.active_file = match (state.open_files.len(), at) {
        (0, _) => None,
        (len, i) if i >= len => Some(len - 1),
        (_, i) => Some(i),
    };
    state.touch_chrome();
}

pub fn diff_layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    if let Some(view) = state.file_view.as_ref() {
        let pal = crate::view::palette();
        let p = &*pal;
        let win = cx.layout_size("window").unwrap_or([1100.0, 760.0]);
        let [def_w, def_h] = [(win[0] * 0.74).clamp(520.0, 960.0), (win[1] * 0.78).clamp(340.0, 720.0)];
        let [w, h] = state.viewer_size.unwrap_or([def_w, def_h]);
        let w = w.clamp(420.0, (win[0] - 24.0).max(420.0));
        let h = h.clamp(280.0, (win[1] - 24.0).max(280.0));
        let title = if view.is_dirty() { format!("{} •", view.rel) } else { view.rel.clone() };
        let mut actions = crate::file_viewer::header_actions(view, state, p);
        actions.push(
            row()
                .key("file-view-close")
                .w(32.0)
                .h(32.0)
                .justify_center()
                .center_y()
                .pb(4.0)
                .radius(5.0)
                .hover(p.hover)
                .hit()
                .on_press(|s: &mut State| { s.file_view = None; s.touch_chrome(); })
                .child(text("×").font(UI).color(p.muted)),
        );
        let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::List)
            .key("file-view-card")
            .w(w)
            .h(h)
            .shrink()
            .min_h(0.0)
            // A painted dialog face without a hit region lets pointer presses and hover fall
            // through to the workspace panels under the modal (notably its Markdown preview).
            .hit()
            .border(1.0, p.border)
            // Keep the 1 px border outside the layout box: the opaque Markdown/code body would
            // otherwise paint over the left, right and bottom sides, leaving only the top edge.
            .border_layout()
            .clip_rounded(12.0)
            .child(
                row()
                    .key("file-view-head")
                    .w_full()
                    .h(38.0)
                    .pl(12.0)
                    .pr(8.0)
                    .gap(8.0)
                    .center_y()
                    .child(text(title).font(UI_MED).color(p.text).grow(1.0).shrink().truncate_fade())
                    .children(actions),
            )
            .child(
                col()
                    .key("file-view-body")
                    .w_full()
                    .grow(1.0)
                    .shrink()
                    .min_h(0.0)
                    .child(crate::file_viewer::body(view, p, state, cx)),
            )
            // Floating bottom-right corner grip: no extra layout row under the code.
            .child(
                row()
                    .key("file-view-resize")
                    .absolute(w - 20.0, h - 20.0)
                    .w(20.0)
                    .h(20.0)
                    .justify_end()
                    .items_end()
                    .pr(2.0)
                    .pb(1.0)
                    .radius(4.0)
                    .hover(p.hover)
                    .hit()
                    .child(text("◢").font(LABEL).color(p.muted))
                    .on_drag(move |s: &mut State, d: &mut rune::Drag, tx: &mut Tx| {
                        tx.instant();
                        let max_w = (win[0] - 24.0).max(420.0);
                        let max_h = (win[1] - 24.0).max(280.0);
                        match d.phase {
                            rune::Phase::Down => {
                                let cur = s.viewer_size.unwrap_or([w, h]);
                                s.viewer_drag_start = Some(cur);
                            }
                            rune::Phase::Move => {
                                if let Some([w0, h0]) = s.viewer_drag_start {
                                    s.viewer_size = Some([
                                        (w0 + d.dx).clamp(420.0, max_w),
                                        (h0 + d.dy).clamp(280.0, max_h),
                                    ]);
                                    s.touch_chrome();
                                }
                            }
                            rune::Phase::Up => s.viewer_drag_start = None,
                        }
                    }),
            );
        let _ = state;
        return Some(
            col()
                .key("file-view-overlay")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(p.bg_deep.alpha(0.45))
                .hit()
                .justify_center()
                .center_y()
                .child(card),
        );
    }
    if let Some(doc) = state.git_panel.source.as_ref() {
        let viewer = CodeViewer::new(
            "git-source-viewer",
            |s: &State| s.git_panel.source.as_ref().unwrap_or(&s.git_panel.empty_source),
            |s: &mut State| s.git_panel.source.as_mut().unwrap_or(&mut s.git_panel.empty_source),
        )
        .build(state, &crate::view::palette());
        let _ = doc;
        return Some(viewer_modal(state, cx, "git-source-modal", &state.git_panel.source_title, viewer, None));
    }
    state.git_panel.diff.as_ref()?;
    let viewer = DiffViewer::new(
        "git-panel-diff",
        |s: &State| s.git_panel.diff.as_ref().unwrap_or(&s.git_panel.empty_diff),
        |s: &mut State| s.git_panel.diff.as_mut().unwrap_or(&mut s.git_panel.empty_diff),
    )
    .notes(crate::diff_notes::controller())
    .build(state, &crate::view::palette())
    .w_full()
    .grow(1.0)
    .min_h(0.0);
    let body = col()
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(crate::diff_notes::toolbar(state, &crate::view::palette()))
        .child(viewer);
    Some(viewer_modal(state, cx, "git-diff-modal", &state.git_panel.diff_title, body, Some(|_| {})))
}

#[cfg(test)]
mod tests {
    #[test]
    fn async_refresh_runs_off_thread_and_poll_applies_results() {
        let dir = std::env::temp_dir().join(format!("pi-git-async-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let g = |args: &[&str]| {
            std::process::Command::new("git").arg("-C").arg(&dir).args(args).output().unwrap().status.success()
        };
        assert!(g(&["init", "-q", "-b", "main"]));
        assert!(g(&["-c", "user.name=T", "-c", "user.email=t@e", "commit", "--allow-empty", "-q", "-m", "init"]));
        std::fs::write(dir.join("untracked.txt"), "a\nb\n").unwrap();
        let mut state = crate::state::State::default();
        state.cwd = Some(dir.to_string_lossy().into_owned());
        super::refresh(&mut state);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !state.git_panel.changes.iter().any(|c| c.path == "untracked.txt" && c.added == 2)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
            super::poll(&mut state);
        }
        assert_eq!(state.git_panel.branch, "main");
        assert!(state.git_panel.changes.iter().any(|c| c.path == "untracked.txt" && c.added == 2));
        assert!(!super::poll(&mut state), "no new result -> poll returns false without extra repaints");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn count_file_lines_matches_str_lines() {
        let dir = std::env::temp_dir().join(format!("pi-rune-lines-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        for (i, content) in ["", "a", "a\n", "a\nb\n", "a\r\nb\r\n", "\n\n", "a\nb"].iter().enumerate() {
            let path = dir.join(format!("case-{i}.txt"));
            std::fs::write(&path, content).unwrap();
            assert_eq!(super::count_file_lines(&path), Some(content.lines().count()), "{content:?}");
        }
        assert_eq!(super::count_file_lines(&dir), None, "directories are not counted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_quoted_unicode_paths_are_decoded() {
        let raw = "## main\n M \"docs/dev/25-\\344\\272\\272\\345\\221\\230\\345\\256\\232\\344\\275\\215\\345\\256\\236\\346\\227\\266\\345\\220\\214\\346\\255\\245.md\"\n?? plain.md\n";
        let (_, _, _, _, changes) = super::parse_status(raw);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].path, "docs/dev/25-人员定位实时同步.md");
        assert_eq!(changes[1].path, "plain.md");
        assert_eq!(super::decode_git_path("\"a\\\"b\\n.md\""), "a\"b\n.md");
        let stats = super::parse_numstat("1\t2\t\"docs/dev/25-\\344\\272\\272.md\"\n");
        assert_eq!(stats["docs/dev/25-人.md"], (1, 2));
    }

    #[test]
    fn opening_an_untracked_directory_reveals_it_in_files_tree() {
        let dir = std::env::temp_dir().join(format!("pi-rune-git-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("demo/sub")).unwrap();
        std::fs::write(dir.join("demo/a.txt"), "a").unwrap();
        let mut state = crate::state::State::default();
        state.cwd = Some(dir.display().to_string());
        state.git_panel.tab = super::Tab::Changes;
        super::open_diff(&mut state, "demo/");
        assert!(state.faults.is_empty(), "directory open must not record a fault");
        assert_eq!(state.git_panel.tab, super::Tab::Files);
        assert!(state.git_panel.expanded.contains("demo"));
        super::open_source(&mut state, "demo/");
        assert!(state.faults.is_empty(), "open_source on a directory must not error");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn change_tree_shows_untracked_directories_with_their_name() {
        let demo = super::Change { path: "demo/".into(), status: '?', staged: false, conflict: false, added: 0, deleted: 0 };
        let nested = super::Change { path: "packages/demo/".into(), status: '?', staged: false, conflict: false, added: 0, deleted: 0 };
        let rows = super::build_change_rows(3, &[&demo, &nested], &Default::default());
        let demo_row = rows.iter().find(|r| r.path == "demo/").expect("demo directory row");
        assert_eq!(demo_row.name, "demo/");
        assert_eq!(demo_row.depth, 0);
        let nested_dir = rows.iter().find(|r| r.is_dir && r.path == "packages").expect("packages directory");
        assert_eq!(nested_dir.name, "packages");
        let nested_row = rows.iter().find(|r| r.path == "packages/demo/").expect("nested demo directory row");
        assert_eq!(nested_row.name, "demo/");
        assert_eq!(nested_row.depth, 1);
        assert!(rows.iter().all(|r| !r.name.is_empty()), "no blank change rows: {rows:?}");
    }

    #[test]
    fn change_tree_groups_directories_and_hides_collapsed_children() {
        let a = super::Change { path: "docs/dev/readme.md".into(), status: 'M', staged: false, conflict: false, added: 1, deleted: 0 };
        let b = super::Change { path: "docs/dev/api.md".into(), status: 'M', staged: false, conflict: false, added: 0, deleted: 1 };
        let c = super::Change { path: "src/main.rs".into(), status: 'M', staged: false, conflict: false, added: 1, deleted: 0 };
        let rows = super::build_change_rows(3, &[&a, &b, &c], &Default::default());
        let dirs: Vec<&str> = rows.iter().filter(|r| r.is_dir).map(|r| r.path.as_str()).collect();
        assert_eq!(dirs, vec!["docs", "docs/dev", "src"]);
        assert!(rows.iter().any(|r| !r.is_dir && r.name == "readme.md" && r.depth == 2));
        let mut collapsed = std::collections::HashSet::new();
        collapsed.insert("3:docs".into());
        let rows = super::build_change_rows(3, &[&a, &b, &c], &collapsed);
        assert!(!rows.iter().any(|r| r.path == "docs/dev"));
        assert!(rows.iter().any(|r| !r.is_dir && r.name == "main.rs"));
    }

    #[test]
    fn porcelain_parses_branch_sync_and_numstat() {
        let raw = "## main...origin/main [ahead 2, behind 1]\n M src/view.rs\n?? new.rs\nR  old.rs -> new_name.rs\n";
        let (branch, ahead, behind, is_repo, changes) = super::parse_status(raw);
        assert!(is_repo);
        assert_eq!((branch.as_str(), ahead, behind), ("main", 2, 1));
        assert_eq!(changes.len(), 3);
        assert_eq!(changes[2].path, "new_name.rs");
        let stats = super::parse_numstat("12\t3\tsrc/view.rs\n-\t-\timg.png\n");
        assert_eq!(stats["src/view.rs"], (12, 3));
        assert_eq!(stats["img.png"], (0, 0));
    }
}
