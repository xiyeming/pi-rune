//! Clickable inline-code references in assistant replies: files (with line / range) and code symbols.
//!
//! `session-view` exposes `TimelineHost::code_links`: for each non-streaming reply containing inline
//! code (`` `...` ``), returning a `HashMap<code_text, Option<tooltip>>` renders matching backticked
//! tokens as clickable links. On click upstream calls `TimelineHost::open_link` with
//! `opencode_ui::style::CODE_LINK + code_text` after verifying `code_text` was in our map. We resolve
//! that prefix in `file_links::open_link` by re-running the same pure resolver (stateless, cache-safe).
//!
//! Threading contract: `code_links` runs during view build and **never** touches disk or network on
//! the main thread. File names resolve against in-memory file indexes (`state.files` locally, cached
//! remote results for remote sessions). Symbol definitions and missing remote file listings are
//! resolved by a coalesced background worker; results land in a mutex-protected cache and wake the UI
//! via `pi_waker` plus a bumped `version()` returned by `TimelineHost::code_links_version`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use pi_protocol::symbol_defs::{SymbolDef, extract_symbol_name, is_symbol_candidate, scan_workspace, split_path_lines};
use rune::Tx;

use crate::remote_backend::{RemoteServerProfile, fetch_remote_files, fetch_symbol_defs_batch};
use crate::state::State;

const MAX_INLINE_PER_REPLY: usize = 60;
const MAX_INLINE_LEN: usize = 160;

const FILE_EXTS: &[&str] = &[
    "py", "pyi", "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "json", "toml", "yaml", "yml", "md",
    "go", "java", "kt", "kts", "c", "h", "cpp", "cc", "hpp", "cs", "sql", "html", "css", "scss",
    "sh", "bash", "zsh", "xml", "ini", "cfg", "conf", "env", "txt", "rb", "php", "swift", "vue",
    "svelte", "gradle", "mk", "cmake", "tf", "dockerfile",
];

enum Resolved {
    Files { rels: Vec<String>, line: Option<u32>, end_line: Option<u32> },
    Symbols { name: String, defs: Vec<SymbolDef> },
}

enum JobKind {
    LocalIndex { root: PathBuf },
    LocalSym { root: PathBuf, sym: String },
    RemoteSym { profile: RemoteServerProfile, cwd: String, sym: String },
    RemoteFile { profile: RemoteServerProfile, cwd: String, query: String },
}

struct Job {
    scope: String,
    kind: JobKind,
}

impl Job {
    fn dedup_key(&self) -> String {
        match &self.kind {
            JobKind::LocalIndex { root } => format!("lidx:{}", root.display()),
            JobKind::LocalSym { sym, .. } => format!("lsym:{}:{sym}", self.scope),
            JobKind::RemoteSym { sym, .. } => format!("rsym:{}:{sym}", self.scope),
            JobKind::RemoteFile { query, .. } => format!("rfile:{}:{query}", self.scope),
        }
    }
}

#[derive(Default)]
struct FileIndex {
    root_key: String,
    len: usize,
    first: String,
    last: String,
    files: Vec<String>,
    all_set: HashSet<String>,
    by_name: HashMap<String, Vec<String>>,
}

impl FileIndex {
    fn build(root_key: String, files: &[String]) -> Self {
        let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
        let mut all_set = HashSet::with_capacity(files.len());
        for f in files {
            if f.is_empty() || f.ends_with('/') {
                continue;
            }
            all_set.insert(f.clone());
            if let Some(base) = f.rsplit('/').next() {
                by_name.entry(base.to_owned()).or_default().push(f.clone());
            }
        }
        Self {
            root_key,
            len: files.len(),
            first: files.first().cloned().unwrap_or_default(),
            last: files.last().cloned().unwrap_or_default(),
            files: files.iter().filter(|f| !f.ends_with('/')).cloned().collect(),
            all_set,
            by_name,
        }
    }

    fn matches_src(&self, root_key: &str, files: &[String]) -> bool {
        self.root_key == root_key
            && self.len == files.len()
            && self.first == files.first().map(String::as_str).unwrap_or("")
            && self.last == files.last().map(String::as_str).unwrap_or("")
    }
}

#[derive(Default)]
struct Cache {
    epoch: u64,
    local_index: Option<FileIndex>,
    // Remote basename search results from `/api/files?q=...` (raw relative paths from server).
    remote_lookup: HashMap<(String, String), Vec<String>>,
    remote_failed_until: HashMap<String, Instant>,
    // Symbol definition results per (scope, symbol); empty Vec means "searched, no definition found".
    syms: HashMap<(String, String), Vec<SymbolDef>>,
    sym_failed_until: HashMap<(String, String), Instant>,
    jobs: VecDeque<Job>,
    inflight: HashSet<String>,
    worker_running: bool,
    waker: Option<rune::Waker>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache::default()))
}

fn lock() -> std::sync::MutexGuard<'static, Cache> {
    cache().lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone)]
struct MenuChoice {
    rel: String,
    line: Option<u32>,
    end_line: Option<u32>,
    token: Option<String>,
    label: String,
}

fn menu_choices() -> &'static Mutex<Vec<MenuChoice>> {
    static M: OnceLock<Mutex<Vec<MenuChoice>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn version(state: &State) -> u64 {
    let epoch = lock().epoch;
    epoch.wrapping_mul(1_000_003) ^ (state.files.len() as u64).wrapping_mul(31) ^ (state.remote_files_cache.len() as u64)
}

/// Extracts backtick inline-code spans outside fenced code blocks (```` ``` ```` / `~~~`).
pub fn extract_inline_codes(body: &str) -> Vec<String> {
    let mut text_lines = String::with_capacity(body.len());
    let mut in_fence: Option<&str> = None;
    for line in body.split_inclusive('\n') {
        let t = line.trim_start();
        if let Some(tag) = in_fence {
            if t.starts_with(tag) {
                in_fence = None;
            }
            continue;
        }
        if t.starts_with("```") {
            in_fence = Some("```");
            continue;
        }
        if t.starts_with("~~~") {
            in_fence = Some("~~~");
            continue;
        }
        text_lines.push_str(line);
    }

    let bytes = text_lines.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let start_ticks = i;
        while i < bytes.len() && bytes[i] == b'`' {
            i += 1;
        }
        let n = i - start_ticks; // 1 or 2 backticks (3+ are fences handled above)
        if n > 2 {
            continue;
        }
        // Find matching run of exactly `n` backticks.
        let mut j = i;
        let mut found_end: Option<usize> = None;
        while j < bytes.len() {
            if bytes[j] != b'`' {
                j += 1;
                continue;
            }
            let s = j;
            while j < bytes.len() && bytes[j] == b'`' {
                j += 1;
            }
            if j - s == n {
                found_end = Some(s);
                break;
            }
        }
        if let Some(end) = found_end {
            let content = text_lines[i..end].trim();
            if !content.is_empty() && content.len() <= MAX_INLINE_LEN && !content.contains('\n') {
                out.push(content.to_owned());
            }
            i = end + n;
        }
    }
    let mut seen = HashSet::new();
    out.retain(|s| seen.insert(s.clone()));
    out.truncate(MAX_INLINE_PER_REPLY);
    out
}

fn scope_for(state: &State, remote: bool) -> String {
    if remote {
        let base = crate::pi::active_server_profile(state).map(|p| p.base_url).unwrap_or_default();
        format!("remote:{base}:{}", remote_cwd_of(state))
    } else {
        format!("local:{}", state.cwd.clone().unwrap_or_default())
    }
}

fn remote_cwd_of(state: &State) -> String {
    let profile = crate::pi::active_server_profile(state);
    state
        .remote_cwd
        .clone()
        .or_else(|| profile.as_ref().map(|p| p.default_workspace.clone()))
        .unwrap_or_default()
}

fn looks_like_file_path(p: &str) -> bool {
    if p.is_empty() || p.starts_with("http://") || p.starts_with("https://") || p.ends_with(')') {
        return false;
    }
    if p.contains('/') || p.contains('\\') {
        return true;
    }
    Path::new(p)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| FILE_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Pure in-memory matching of a path or bare filename against a relative file list.
fn match_file_index(files: &[String], all_set: &HashSet<String>, by_name: &HashMap<String, Vec<String>>, p: &str) -> Vec<String> {
    let mut norm = p.trim().replace('\\', "/");
    while let Some(rest) = norm.strip_prefix("./") {
        norm = rest.to_owned();
    }
    if norm.is_empty() {
        return Vec::new();
    }
    if all_set.contains(&norm) {
        return vec![norm];
    }
    if norm.contains('/') {
        let suffix = format!("/{norm}");
        let mut hits: Vec<String> = files.iter().filter(|f| f.ends_with(&suffix)).cloned().collect();
        hits.sort();
        hits.dedup();
        hits
    } else {
        by_name.get(&norm).cloned().unwrap_or_default()
    }
}

fn build_index_from_vec(root_key: &str, files: &[String]) -> FileIndex {
    FileIndex::build(root_key.to_owned(), files)
}

/// Local in-memory file index (rebuilt from `state.files` or cached background index, never disk on UI thread).
fn local_index_snapshot(state: &State, enqueue: bool) -> FileIndex {
    let cwd = state.cwd.clone().unwrap_or_default();
    if !state.files.is_empty() {
        let mut g = lock();
        if !g.local_index.as_ref().is_some_and(|idx| idx.matches_src(&cwd, &state.files)) {
            g.local_index = Some(build_index_from_vec(&cwd, &state.files));
        }
        if let Some(idx) = &g.local_index {
            return clone_index(idx);
        }
    }
    let fallback = {
        let mut g = lock();
        if let Some(idx) = &g.local_index
            && idx.root_key == cwd
            && !idx.files.is_empty()
        {
            return clone_index(idx);
        }
        let already = g.inflight.contains(&format!("lidx:{cwd}"));
        if enqueue && !already && !cwd.is_empty() {
            let job = Job { scope: format!("local:{cwd}"), kind: JobKind::LocalIndex { root: PathBuf::from(&cwd) } };
            let key = job.dedup_key();
            g.inflight.insert(key);
            g.jobs.push_back(job);
            ensure_worker_locked(&mut g, state);
        }
        None::<FileIndex>
    };
    fallback.unwrap_or_default()
}

fn clone_index(idx: &FileIndex) -> FileIndex {
    FileIndex {
        root_key: idx.root_key.clone(),
        len: idx.len,
        first: idx.first.clone(),
        last: idx.last.clone(),
        files: idx.files.clone(),
        all_set: idx.all_set.clone(),
        by_name: idx.by_name.clone(),
    }
}

fn resolve(state: &State, code: &str, enqueue: bool) -> Option<Resolved> {
    let t = code.trim();
    if t.is_empty() || t.len() > MAX_INLINE_LEN {
        return None;
    }
    let (path_part, line, end_line) = split_path_lines(t);

    if looks_like_file_path(&path_part) {
        let remote = crate::pi::active_is_remote_server(state);
        if !remote {
            // Absolute path inside local cwd -> convert to workspace-relative for matching.
            let rel_candidate = if let Some(cwd) = state.cwd.as_deref() {
                if Path::new(&path_part).is_absolute() {
                    Path::new(&path_part)
                        .strip_prefix(cwd)
                        .ok()
                        .map(|r| r.to_string_lossy().replace('\\', "/"))
                        .unwrap_or(path_part.clone())
                } else {
                    path_part.clone()
                }
            } else {
                path_part.clone()
            };
            let idx = local_index_snapshot(state, enqueue);
            let rels = match_file_index(&idx.files, &idx.all_set, &idx.by_name, &rel_candidate);
            if !rels.is_empty() {
                return Some(Resolved::Files { rels, line, end_line });
            }
            return None;
        } else {
            // Remote: try cached file list first, then background `/api/files` basename lookup.
            let cwd = remote_cwd_of(state);
            let scope = scope_for(state, true);
            let basename = path_part.rsplit(['/', '\\']).next().unwrap_or(&path_part).to_owned();
            {
                let list = &state.remote_files_cache;
                if !list.is_empty() {
                    let all_set: HashSet<String> = list.iter().filter(|s| !s.ends_with('/')).cloned().collect();
                    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
                    for f in &all_set {
                        if let Some(b) = f.rsplit('/').next() {
                            by_name.entry(b.to_owned()).or_default().push(f.clone());
                        }
                    }
                    let rels = match_file_index(list, &all_set, &by_name, &path_part);
                    if !rels.is_empty() {
                        return Some(Resolved::Files { rels, line, end_line });
                    }
                }
            }
            let key = (scope.clone(), basename.clone());
            {
                let g = lock();
                if let Some(raw_list) = g.remote_lookup.get(&key) {
                    let all_set: HashSet<String> = raw_list.iter().cloned().collect();
                    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
                    for f in raw_list {
                        if let Some(b) = f.rsplit('/').next() {
                            by_name.entry(b.to_owned()).or_default().push(f.clone());
                        }
                    }
                    let rels = match_file_index(raw_list, &all_set, &by_name, &path_part);
                    return if rels.is_empty() { None } else { Some(Resolved::Files { rels, line, end_line }) };
                }
                let cooling_key = format!("{scope}:{basename}");
                let cooling = g.remote_failed_until.get(&cooling_key).is_some_and(|t| *t > Instant::now());
                if cooling || !basename.is_empty() && !enqueue {
                    return None;
                }
            }
            if enqueue
                && !cwd.is_empty()
                && let Some(profile) = crate::pi::active_server_profile(state)
            {
                let rp = RemoteServerProfile {
                    base_url: profile.base_url.clone(),
                    token: profile.token.clone(),
                    workspace: profile.default_workspace.clone(),
                };
                let mut g = lock();
                let job = Job { scope: scope.clone(), kind: JobKind::RemoteFile { profile: rp, cwd, query: basename } };
                let jk = job.dedup_key();
                if !g.inflight.contains(&jk) {
                    g.inflight.insert(jk);
                    g.jobs.push_back(job);
                    ensure_worker_locked(&mut g, state);
                }
            }
            return None;
        }
    }

    // Symbol candidate (function / method / type name).
    let sym = extract_symbol_name(t)?;
    if !is_symbol_candidate(&sym) {
        return None;
    }
    let remote = crate::pi::active_is_remote_server(state);
    let scope = scope_for(state, remote);
    let key = (scope.clone(), sym.clone());
    {
        let g = lock();
        if let Some(defs) = g.syms.get(&key) {
            return if defs.is_empty() {
                None
            } else {
                Some(Resolved::Symbols { name: sym.clone(), defs: defs.clone() })
            };
        }
        if !enqueue || g.sym_failed_until.get(&key).is_some_and(|t| *t > Instant::now()) {
            return None;
        }
    }

    // Enqueue background lookup.
    if remote {
        if let Some(profile) = crate::pi::active_server_profile(state) {
            let cwd = remote_cwd_of(state);
            if !cwd.is_empty() {
                let rp = RemoteServerProfile {
                    base_url: profile.base_url.clone(),
                    token: profile.token.clone(),
                    workspace: profile.default_workspace.clone(),
                };
                let mut g = lock();
                let job = Job { scope, kind: JobKind::RemoteSym { profile: rp, cwd, sym } };
                let jk = job.dedup_key();
                if !g.inflight.contains(&jk) {
                    g.inflight.insert(jk);
                    g.jobs.push_back(job);
                    ensure_worker_locked(&mut g, state);
                }
            }
        }
    } else if let Some(cwd) = state.cwd.clone().filter(|c| !c.is_empty()) {
        let mut g = lock();
        let job = Job { scope, kind: JobKind::LocalSym { root: PathBuf::from(cwd), sym } };
        let jk = job.dedup_key();
        if !g.inflight.contains(&jk) {
            g.inflight.insert(jk);
            g.jobs.push_back(job);
            ensure_worker_locked(&mut g, state);
        }
    }
    None
}

fn ensure_worker_locked(g: &mut Cache, state: &State) {
    if state.pi_waker.is_some() {
        g.waker = state.pi_waker.clone();
    }
    if g.worker_running {
        return;
    }
    g.worker_running = true;
    let spawned = std::thread::Builder::new()
        .name("code-ref-worker".into())
        .stack_size(2 * 1024 * 1024)
        .spawn(worker_loop);
    if spawned.is_err() {
        g.worker_running = false;
    }
}

fn worker_loop() {
    loop {
        let batch: Vec<Job> = {
            let mut g = lock();
            if g.jobs.is_empty() {
                g.worker_running = false;
                return;
            }
            g.jobs.drain(..).collect()
        };
        run_batch(&batch);
        {
            let mut g = lock();
            for job in &batch {
                g.inflight.remove(&job.dedup_key());
            }
            g.epoch = g.epoch.wrapping_add(1);
        }
        let waker = lock().waker.clone();
        if let Some(w) = waker {
            w();
        }
    }
}

fn run_batch(batch: &[Job]) {
    // 1) Local file index builds (dedup by root).
    let mut local_roots: HashMap<String, PathBuf> = HashMap::new();
    // 2) Local symbol lookups grouped by root.
    let mut local_syms: BTreeMap<String, (PathBuf, Vec<String>)> = BTreeMap::new();
    // 3) Remote symbol lookups grouped by (server, cwd).
    let mut remote_syms: BTreeMap<String, (RemoteServerProfile, String, Vec<String>)> = BTreeMap::new();
    let mut remote_files: Vec<(String, RemoteServerProfile, String, String)> = Vec::new();
    let mut seen_rfiles: HashSet<String> = HashSet::new();

    for job in batch {
        match &job.kind {
            JobKind::LocalIndex { root } => {
                local_roots.insert(root.to_string_lossy().into_owned(), root.clone());
            }
            JobKind::LocalSym { root, sym } => {
                let k = root.to_string_lossy().into_owned();
                let entry = local_syms.entry(k).or_insert_with(|| (root.clone(), Vec::new()));
                if !entry.1.contains(sym) {
                    entry.1.push(sym.clone());
                }
            }
            JobKind::RemoteSym { profile, cwd, sym } => {
                let tag = format!("{}|{}", profile.base_url, cwd);
                let entry = remote_syms.entry(tag).or_insert_with(|| (profile.clone(), cwd.clone(), Vec::new()));
                if !entry.2.contains(sym) {
                    entry.2.push(sym.clone());
                }
            }
            JobKind::RemoteFile { profile, cwd, query } => {
                let k = job.dedup_key();
                if seen_rfiles.insert(k) {
                    remote_files.push((job.scope.clone(), profile.clone(), cwd.clone(), query.clone()));
                }
            }
        }
    }

    for (key, (root, syms)) in local_syms {
        let scope = format!("local:{key}");
        let found = scan_workspace(&syms, &root, 15, Duration::from_millis(3000));
        let mut g = lock();
        for (sym, defs) in found {
            g.syms.insert((scope.clone(), sym), defs);
        }
    }

    // Remote symbols: one HTTP request per chunk of up to 16 symbols per server/cwd.
    for (_tag, (profile, cwd, syms)) in remote_syms {
        let mut chunks: Vec<Vec<String>> = Vec::new();
        for ch in syms.chunks(16) {
            chunks.push(ch.to_vec());
        }
        for chunk in chunks {
            match fetch_symbol_defs_batch(&profile, &chunk, &cwd, Duration::from_secs(12)) {
                Ok(found) => {
                    let mut g = lock();
                    for sym in &chunk {
                        let defs = found.get(sym).cloned().unwrap_or_default();
                        let scope = scope_from_job_remote(&profile, &cwd);
                        g.syms.insert((scope, sym.clone()), defs);
                    }
                }
                Err(err) => {
                    eprintln!("[code-links] remote symbol lookup failed: {err}");
                    let mut g = lock();
                    let until = Instant::now() + Duration::from_secs(60);
                    let scope = scope_from_job_remote(&profile, &cwd);
                    for sym in &chunk {
                        g.sym_failed_until.insert((scope.clone(), sym.clone()), until);
                    }
                }
            }
        }
    }

    for (scope, profile, cwd, query) in remote_files {
        match fetch_remote_files(&profile, &cwd, &query, Duration::from_secs(10)) {
            Ok(paths) => {
                let mut g = lock();
                g.remote_lookup.insert((scope, query), paths);
            }
            Err(err) => {
                eprintln!("[code-links] remote file lookup failed: {err}");
                let mut g = lock();
                g.remote_failed_until.insert(format!("{scope}:{query}"), Instant::now() + Duration::from_secs(60));
            }
        }
    }

    for (key, root) in local_roots {
        let files = crate::files::index(&root);
        let mut g = lock();
        g.local_index = Some(build_index_from_vec(&key, &files));
    }
}

fn scope_from_job_remote(profile: &RemoteServerProfile, cwd: &str) -> String {
    // Remote scope key matches `scope_for` which uses server profile id when available; store by
    // base_url + cwd as well is fragile, so cache lookups for remote symbols should use the SAME key
    // constructor. We include profile id in scope_for's `remote:` prefix? Simpler: use base_url:cwd
    // consistently in BOTH `scope_for` and here.
    format!("remote:{}:{cwd}", profile.base_url)
}

pub fn code_links(state: &State, body: &str, live: bool) -> Option<Rc<HashMap<String, Option<String>>>> {
    if live {
        return None;
    }
    let mut map: HashMap<String, Option<String>> = HashMap::new();
    for raw in extract_inline_codes(body) {
        if map.contains_key(&raw) {
            continue;
        }
        if let Some(res) = resolve(state, &raw, true) {
            let tip = match &res {
                Resolved::Files { rels, .. } => rels.first().cloned(),
                Resolved::Symbols { defs, .. } => defs.first().map(|d| format!("{}:{}", d.path, d.line)),
            };
            map.insert(raw, tip);
        }
    }
    if map.is_empty() { None } else { Some(Rc::new(map)) }
}

/// Called from `file_links::open_link` for `opencode-code-path:` links (inline-code presses).
pub fn open_code_target(state: &mut State, code: &str, tx: &mut Tx) {
    let Some(resolved) = resolve(state, code, false) else { return };
    match resolved {
        Resolved::Files { rels, line, end_line } if rels.len() == 1 => {
            if let Some(first) = rels.first() {
                open_file_target(state, first, line, end_line, None, tx);
            }
        }
        Resolved::Files { rels, line, end_line } => {
            let choices: Vec<MenuChoice> = rels
                .iter()
                .map(|rel| MenuChoice {
                    rel: rel.clone(),
                    line,
                    end_line,
                    token: None,
                    label: line.map(|l| format!("{rel}:{l}")).unwrap_or_else(|| rel.clone()),
                })
                .collect();
            open_choices_menu(state, "Choose file", choices, tx);
        }
        Resolved::Symbols { name, defs } if defs.len() == 1 => {
            if let Some(d) = defs.first() {
                open_file_target(state, &d.path, Some(d.line), None, Some(&name), tx);
            }
        }
        Resolved::Symbols { defs, .. } => {
            let choices: Vec<MenuChoice> = defs
                .iter()
                .map(|d| {
                    let preview: String = d.text.chars().take(56).collect();
                    MenuChoice {
                        rel: d.path.clone(),
                        line: Some(d.line),
                        end_line: None,
                        token: Some(d.text[d.column.min(d.text.len())..].split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or("").to_owned()).filter(|s| !s.is_empty()),
                        label: format!("{}:{}  {}", d.path, d.line, preview),
                    }
                })
                .collect();
            open_choices_menu(state, "Choose definition", choices, tx);
        }
    }
}

fn open_choices_menu(state: &mut State, title: &str, choices: Vec<MenuChoice>, tx: &mut Tx) {
    if choices.is_empty() {
        return;
    }
    {
        let mut m = menu_choices().lock().unwrap_or_else(|e| e.into_inner());
        *m = choices.clone();
    }
    let mut menu = opencode_ui::popup::Menu::new(title.to_owned());
    for (i, c) in choices.iter().enumerate() {
        menu = menu.item(opencode_ui::popup::Item::new(i.to_string(), c.label.clone()));
    }
    opencode_ui::popup::open_drawn(
        state,
        menu,
        opencode_ui::popup::PopupAnchor::Point(420.0, 260.0),
        tx,
        |s, picked, tx| {
            let Some(idx) = picked.and_then(|p| p.parse::<usize>().ok()) else { return };
            let choice = menu_choices().lock().unwrap_or_else(|e| e.into_inner()).get(idx).cloned();
            if let Some(c) = choice {
                open_file_target(s, &c.rel, c.line, c.end_line, c.token.as_deref(), tx);
            }
        },
    );
}

fn open_file_target(
    state: &mut State,
    rel: &str,
    line: Option<u32>,
    end_line: Option<u32>,
    token: Option<&str>,
    tx: &mut Tx,
) {
    if crate::pi::active_is_remote_server(state) {
        // Remote paths from /api/files or /api/symbol-defs are relative to the session's remote cwd
        // (the same cwd used when querying them), and open_remote_path passes that cwd to the server.
        if !crate::file_viewer::open_remote_path(state, rel, line.or(Some(1))) {
            state.note_fault(format!("could not open remote file {rel}"), None);
        }
        tx.instant();
        state.touch_chrome();
        return;
    }

    if crate::file_links::open_rel_in_viewer(state, rel, line, tx).is_err() {
        state.note_fault(format!("could not open {rel}"), None);
        return;
    }
    // Refine selection to the line range or target symbol token so the target line is visibly highlighted.
    let view = if let Some(i) = state.active_file {
        state.open_files.get_mut(i)
    } else {
        state.file_view.as_mut()
    };
    if let (Some(view), Some(l)) = (view, line) {
        let text = &view.edit.text;
        let total_lines = text.bytes().filter(|b| *b == b'\n').count() + 1;
        let start = crate::file_links::line_byte_offset(text, l);
        let line_end = crate::file_links::line_byte_offset(text, l + 1).min(text.len());
        let (s, e) = if let Some(el) = end_line.filter(|e| *e > l) {
            (start, crate::file_links::line_byte_offset(text, el + 1).min(text.len()))
        } else if let Some(tok) = token.filter(|t| !t.is_empty()) {
            if let Some(pos) = text.get(start..line_end).and_then(|seg| seg.find(tok)) {
                (start + pos, start + pos + tok.len())
            } else {
                (start, line_end)
            }
        } else {
            (start, line_end)
        };
        view.edit.set_selection(s.min(text.len()), e.min(text.len()));
        if (l as usize) > total_lines {
            state.note_said("Line out of range", format!("line {l} > {total_lines}"));
        }
    }
    tx.focus("input", true);
    state.touch_chrome();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_inline_codes_outside_fences() {
        let body = "1. 修改 `force_offline_appr_service.py` 和 `admin/hosts.py:558-600`\n\n```python\ndef execute_approved():\n    pass\n```\n再调用 `execute_approved` 和 `execute_approved`（重复只出现一次）";
        let codes = extract_inline_codes(body);
        assert_eq!(codes, vec!["force_offline_appr_service.py", "admin/hosts.py:558-600", "execute_approved"]);
    }

    #[test]
    fn file_index_matching_prefers_exact_then_suffix_then_basename() {
        let files = vec![
            "app/service/config.py".to_owned(),
            "other/config.py".to_owned(),
            "src/lib.rs".to_owned(),
        ];
        let idx = build_index_from_vec("t", &files);
        assert_eq!(match_file_index(&idx.files, &idx.all_set, &idx.by_name, "src/lib.rs"), vec!["src/lib.rs"]);
        // Path with directory that matches exactly one suffix.
        assert_eq!(match_file_index(&idx.files, &idx.all_set, &idx.by_name, "service/config.py"), vec!["app/service/config.py"]);
        // Bare filename with 2 candidates returns both for menu selection.
        assert_eq!(match_file_index(&idx.files, &idx.all_set, &idx.by_name, "config.py").len(), 2);
        assert!(match_file_index(&idx.files, &idx.all_set, &idx.by_name, "missing.py").is_empty());
    }

    #[test]
    fn local_symbol_and_file_resolution_end_to_end_without_config_writes() {
        let dir = std::env::temp_dir().join(format!("code-ref-links-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        std::fs::write(dir.join("pkg/worker.py"), "def execute_approved():\n    pass\n").unwrap();

        // Local worker scan writes definitions cache directly (unit-testing scan, not spawning UI).
        let scope = format!("local:{}", dir.to_string_lossy());
        let found = scan_workspace(&["execute_approved".to_owned()], &dir, 15, Duration::from_secs(3));
        lock().syms.insert((scope.clone(), "execute_approved".to_owned()), found.get("execute_approved").cloned().unwrap_or_default());

        let mut s = State::default();
        s.cwd = Some(dir.to_string_lossy().into_owned());
        s.files = vec!["pkg/worker.py".to_owned()];
        s.prefs.file_open_mode = crate::settings::FileOpenMode::Tab;

        // Symbol code resolves to a definition entry.
        let res = resolve(&s, "execute_approved", false);
        assert!(matches!(res, Some(Resolved::Symbols { .. })));
        let map = code_links(&s, "调用 `execute_approved` 和文件 `pkg/worker.py`", false).expect("links map");
        assert!(map.contains_key("execute_approved"));
        assert!(map.contains_key("pkg/worker.py"));

        // Click symbol -> opens pkg/worker.py and selects the symbol token on line 1.
        let mut tx = Tx::default();
        open_code_target(&mut s, "execute_approved", &mut tx);
        assert!(s.active_file.is_some());
        let view = &s.open_files[s.active_file.unwrap()];
        assert_eq!(view.rel, "pkg/worker.py");
        assert_eq!(view.edit.text.get(view.edit.anchor..view.edit.focus), Some("execute_approved"));

        // Click file with range `pkg/worker.py:1-2` -> selection covers lines 1..=2.
        open_code_target(&mut s, "pkg/worker.py:1-2", &mut tx);
        let view = &s.open_files[s.active_file.unwrap()];
        assert_eq!(view.edit.focus, view.edit.text.len());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn background_worker_resolves_symbol_without_blocking_ui_call() {
        let dir = std::env::temp_dir().join(format!("code-ref-async-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mod.py"), "class ApprovalRouter:\n    pass\n\ndef route_force_offline(ids):\n    return ids\n").unwrap();

        let mut s = State::default();
        s.cwd = Some(dir.to_string_lossy().into_owned());
        s.pi_waker = None;

        // First call enqueues background work and returns without blocking (symbol not yet lit).
        let _ = code_links(&s, "使用 `route_force_offline` 函数", false);
        // Poll for background completion (up to 4s).
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut lit = false;
        while Instant::now() < deadline {
            if code_links(&s, "使用 `route_force_offline` 函数", false).is_some_and(|m| m.contains_key("route_force_offline")) {
                lit = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(lit, "background worker wrote symbol definitions and bumped epoch so code_links now lights the symbol");
        let _ = std::fs::remove_dir_all(dir);
    }
}
