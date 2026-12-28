//! Clickable inline-code references in assistant replies: files (with line / range) and code symbols.
//!
//! Backed by `TimelineHost::code_links` (non-streaming replies only). `code_links` is called during
//! view build so it performs **no disk or network I/O on the UI thread**:
//! - File paths / bare filenames match in-memory indexes under a short lock (only matched path
//!   strings are returned — the full index is never deep-cloned per call).
//! - Symbol definitions and missing remote file listings are resolved by a coalesced background
//!   worker, cached with bounded sizes, and wake the UI via `pi_waker` + `version()` bump.
//! - Resolved link maps are memoised by `(scope, body FNV hash, file stamp, worker epoch)` and stored
//!   behind `Rc`, so steady-state `code_links` calls return in O(1) with zero map/vector rebuilds.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use pi_protocol::symbol_defs::{SymbolDef, extract_symbol_name, is_symbol_candidate, scan_workspace, split_path_lines};
use rune::{El, Key, KeyEvent, Tx, col, el, row, text};

use crate::remote_backend::{RemoteServerProfile, fetch_remote_files, fetch_symbol_defs_batch};
use crate::state::State;

const MAX_INLINE_PER_REPLY: usize = 60;
const MAX_INLINE_LEN: usize = 160;
const MAX_SYMS_CACHE: usize = 2000;
const MAX_REMOTE_LOOKUP_CACHE: usize = 128;
const MAX_LINE_HINTS: usize = 256;

const FILE_EXTS: &[&str] = &[
    "py", "pyi", "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "json", "toml", "yaml", "yml", "md",
    "go", "java", "kt", "kts", "c", "h", "cpp", "cc", "hpp", "cs", "sql", "html", "css", "scss",
    "sh", "bash", "zsh", "xml", "ini", "cfg", "conf", "env", "txt", "rb", "php", "swift", "vue",
    "svelte", "gradle", "mk", "cmake", "tf", "dockerfile",
];

#[derive(Clone, Debug)]
pub struct ChoiceRow {
    pub rel: String,
    pub line: Option<u32>,
    pub end_line: Option<u32>,
    pub token: Option<String>,
    pub code_preview: String,
}

#[derive(Clone, Debug)]
pub struct ChoiceModal {
    pub title: String,
    pub rows: Vec<ChoiceRow>,
    pub selected: usize,
}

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
}

impl FileIndex {
    fn build(root_key: String, files: &[String]) -> Self {
        Self {
            root_key,
            len: files.len(),
            first: files.first().cloned().unwrap_or_default(),
            last: files.last().cloned().unwrap_or_default(),
            files: files.iter().filter(|f| !f.ends_with('/')).cloned().collect(),
        }
    }

    fn matches_src(&self, root_key: &str, files: &[String]) -> bool {
        self.root_key == root_key
            && self.len == files.len()
            && self.first == files.first().map(String::as_str).unwrap_or("")
            && self.last == files.last().map(String::as_str).unwrap_or("")
    }
}

type LinkMap = HashMap<String, Option<String>>;
type MemoMap = HashMap<(String, u64, u64, u64), Option<Rc<LinkMap>>>;

#[derive(Default)]
struct Cache {
    epoch: u64,
    local_index: Option<FileIndex>,
    remote_lookup: HashMap<(String, String), Vec<String>>,
    remote_failed_until: HashMap<String, Instant>,
    syms: HashMap<(String, String), Vec<SymbolDef>>,
    sym_failed_until: HashMap<(String, String), Instant>,
    line_hints: HashMap<String, u32>,
    jobs: VecDeque<Job>,
    inflight: HashSet<String>,
    worker_running: bool,
    waker: Option<rune::Waker>,
}


fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache::default()))
}

thread_local! {
    /// Main-thread-only memo of `code_links` outputs behind `Rc` (Rc is not Send, and view builds run
    /// on the UI thread). Keys include worker epoch & file stamp, so stale entries are never hit.
    static MEMO: std::cell::RefCell<MemoMap> =
        std::cell::RefCell::new(HashMap::new());
}

fn lock() -> std::sync::MutexGuard<'static, Cache> {
    cache().lock().unwrap_or_else(|e| e.into_inner())
}

fn fnv_hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in s.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

pub fn version(state: &State) -> u64 {
    let epoch = lock().epoch;
    epoch.wrapping_mul(1_000_003) ^ (state.files.len() as u64).wrapping_mul(31) ^ (state.remote_files_cache.len() as u64)
}

/// Extracts backtick inline-code spans outside fenced code blocks line-by-line (zero full-body copy).
pub fn extract_inline_codes(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut fence: Option<u8> = None; // b'`' or b'~'

    for line in body.split('\n') {
        let t = line.trim_start();
        if let Some(f) = fence {
            let run = t.bytes().take_while(|&b| b == f).count();
            if run >= 3 {
                fence = None;
            }
            continue;
        }
        let fence_run = t.bytes().take_while(|&b| b == b'`').count();
        if fence_run >= 3 {
            fence = Some(b'`');
            continue;
        }
        if t.bytes().take_while(|&b| b == b'~').count() >= 3 {
            fence = Some(b'~');
            continue;
        }

        // Scan single/double backtick spans within this line slice.
        let b = line.as_bytes();
        let mut i = 0usize;
        while i < b.len() {
            if b[i] != b'`' {
                i += 1;
                continue;
            }
            let s0 = i;
            while i < b.len() && b[i] == b'`' {
                i += 1;
            }
            let n = i - s0;
            if n > 2 {
                continue;
            }
            let mut j = i;
            while j < b.len() {
                if b[j] != b'`' {
                    j += 1;
                    continue;
                }
                let cs = j;
                while j < b.len() && b[j] == b'`' {
                    j += 1;
                }
                if j - cs == n {
                    // Slice only at ASCII backtick boundaries (always char boundaries).
                    let content = line[i..cs].trim();
                    if !content.is_empty() && content.len() <= MAX_INLINE_LEN && seen.insert(content.to_owned()) {
                        out.push(content.to_owned());
                        if out.len() >= MAX_INLINE_PER_REPLY {
                            return out;
                        }
                    }
                    i = j;
                    break;
                }
            }
            if i < b.len() && j >= b.len() {
                break;
            }
            if i == s0 {
                i += 1;
            }
        }
    }
    out
}

/// Finds line numbers written just outside a closing backtick (`` `a.md` #254 `` or `` `a.md` :254 ``).
/// Scans raw bytes so non-UTF-8 boundary panics on adjacent Chinese characters cannot happen.
pub fn trailing_line_hints(body: &str) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let s0 = i;
        while i < bytes.len() && bytes[i] == b'`' {
            i += 1;
        }
        let n = i - s0;
        if n > 2 {
            continue;
        }
        let mut j = i;
        let mut closed = false;
        while j < bytes.len() {
            if bytes[j] == b'`' {
                let cs = j;
                while j < bytes.len() && bytes[j] == b'`' {
                    j += 1;
                }
                if j - cs == n {
                    let raw = body[i..cs].trim().to_owned();
                    let window = &bytes[j..bytes.len().min(j + 12)];
                    let mut k = 0usize;
                    while k < window.len() && (window[k] == b' ' || window[k] == b'\t') {
                        k += 1;
                    }
                    if k < window.len() && (window[k] == b'#' || window[k] == b':') {
                        k += 1;
                        while k < window.len() && (window[k] == b' ' || window[k] == b'\t') {
                            k += 1;
                        }
                        if k < window.len() && window[k] == b'L' {
                            k += 1;
                        }
                        while k < window.len() && (window[k] == b' ' || window[k] == b'\t') {
                            k += 1;
                        }
                        let ds = k;
                        while k < window.len() && window[k].is_ascii_digit() {
                            k += 1;
                        }
                        if !raw.is_empty() && k > ds
                            && let Ok(num_str) = std::str::from_utf8(&window[ds..k])
                            && let Ok(l) = num_str.parse::<u32>()
                            && l > 0
                        {
                            out.push((raw, l));
                        }
                    }
                    i = j;
                    closed = true;
                    break;
                }
            } else {
                j += 1;
            }
        }
        if !closed {
            break;
        }
    }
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

/// Matches against a local `FileIndex` (call under lock; only matched paths are cloned).
fn match_index(index: &FileIndex, p: &str) -> Vec<String> {
    match_small_list(&index.files, p)
}

/// Pure slice matching with zero HashMap allocations (for small lists or locked indexes).
fn match_small_list(files: &[String], p: &str) -> Vec<String> {
    let mut norm = p.trim().replace('\\', "/");
    while let Some(rest) = norm.strip_prefix("./") {
        norm = rest.to_owned();
    }
    if norm.is_empty() {
        return Vec::new();
    }
    if !norm.contains('/') {
        let mut hits: Vec<String> = files.iter()
            .filter(|f| !f.ends_with('/') && f.rsplit('/').next() == Some(norm.as_str()))
            .cloned()
            .collect();
        hits.sort();
        hits.dedup();
        return hits;
    }
    if files.iter().any(|f| f == &norm) {
        return vec![norm];
    }
    let suffix = format!("/{norm}");
    let mut hits: Vec<String> = files.iter()
        .filter(|f| !f.ends_with('/') && f.ends_with(&suffix))
        .cloned()
        .collect();
    hits.sort();
    hits.dedup();
    hits
}

fn local_match(state: &State, rel_candidate: &str, enqueue: bool) -> Vec<String> {
    let cwd = state.cwd.clone().unwrap_or_default();
    if !state.files.is_empty() {
        let mut g = lock();
        if !g.local_index.as_ref().is_some_and(|idx| idx.matches_src(&cwd, &state.files)) {
            g.local_index = Some(FileIndex::build(cwd.clone(), &state.files));
        }
        return g.local_index.as_ref().map(|idx| match_index(idx, rel_candidate)).unwrap_or_default();
    }
    let mut g = lock();
    if let Some(idx) = &g.local_index
        && idx.root_key == cwd
        && !idx.files.is_empty()
    {
        return match_index(idx, rel_candidate);
    }
    let key = format!("lidx:{cwd}");
    if enqueue && !cwd.is_empty() && !g.inflight.contains(&key) {
        let job = Job { scope: format!("local:{cwd}"), kind: JobKind::LocalIndex { root: PathBuf::from(&cwd) } };
        g.inflight.insert(key);
        g.jobs.push_back(job);
        ensure_worker_locked(&mut g, state);
    }
    Vec::new()
}

fn resolve(state: &State, code: &str, enqueue: bool) -> Option<Resolved> {
    let t = code.trim();
    if t.is_empty() || t.len() > MAX_INLINE_LEN {
        return None;
    }
    let (path_part, mut line, mut end_line) = split_path_lines(t);
    if line.is_none() && let Some(hint_l) = lock().line_hints.get(t).copied() {
        line = Some(hint_l);
        end_line = None;
    }

    if looks_like_file_path(&path_part) {
        let remote = crate::pi::active_is_remote_server(state);
        if !remote {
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
            let rels = local_match(state, &rel_candidate, enqueue);
            return if rels.is_empty() { None } else { Some(Resolved::Files { rels, line, end_line }) };
        }

        let cwd = remote_cwd_of(state);
        let scope = scope_for(state, true);
        let basename = path_part.rsplit(['/', '\\']).next().unwrap_or(&path_part).to_owned();
        // Fast path: existing small remote file list slice (no HashMap allocation).
        if !state.remote_files_cache.is_empty() {
            let rels = match_small_list(&state.remote_files_cache, &path_part);
            if !rels.is_empty() {
                return Some(Resolved::Files { rels, line, end_line });
            }
        }
        {
            let g = lock();
            if let Some(raw_list) = g.remote_lookup.get(&(scope.clone(), basename.clone())) {
                let rels = match_small_list(raw_list, &path_part);
                return if rels.is_empty() { None } else { Some(Resolved::Files { rels, line, end_line }) };
            }
            let cooling = g.remote_failed_until.get(&format!("{scope}:{basename}")).is_some_and(|t| *t > Instant::now());
            if cooling || !enqueue {
                return None;
            }
        }
        if !cwd.is_empty() && let Some(profile) = crate::pi::active_server_profile(state) {
            let rp = RemoteServerProfile {
                base_url: profile.base_url.clone(),
                token: profile.token.clone(),
                workspace: profile.default_workspace.clone(),
            };
            let mut g = lock();
            let job = Job { scope, kind: JobKind::RemoteFile { profile: rp, cwd, query: basename } };
            let jk = job.dedup_key();
            if !g.inflight.contains(&jk) {
                g.inflight.insert(jk);
                g.jobs.push_back(job);
                ensure_worker_locked(&mut g, state);
            }
        }
        return None;
    }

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
            // Bound long-running memory: drop non-recent scopes' symbol results once cache is huge.
            if g.syms.len() > MAX_SYMS_CACHE {
                g.syms.clear();
            }
            if g.remote_lookup.len() > MAX_REMOTE_LOOKUP_CACHE {
                g.remote_lookup.clear();
            }
            if g.sym_failed_until.len() > 256 {
                let now = Instant::now();
                g.sym_failed_until.retain(|_, t| *t > now);
            }
        }
        let waker = lock().waker.clone();
        if let Some(w) = waker {
            w();
        }
    }
}

fn run_batch(batch: &[Job]) {
    let mut local_roots: HashMap<String, PathBuf> = HashMap::new();
    let mut local_syms: BTreeMap<String, (PathBuf, Vec<String>)> = BTreeMap::new();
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

    for (_tag, (profile, cwd, syms)) in remote_syms {
        for chunk in syms.chunks(16) {
            match fetch_symbol_defs_batch(&profile, chunk, &cwd, Duration::from_secs(12)) {
                Ok(found) => {
                    let mut g = lock();
                    for sym in chunk {
                        let defs = found.get(sym).cloned().unwrap_or_default();
                        let scope = format!("remote:{}:{}", profile.base_url, cwd);
                        g.syms.insert((scope, sym.clone()), defs);
                    }
                }
                Err(err) => {
                    eprintln!("[code-links] remote symbol lookup failed: {err}");
                    let mut g = lock();
                    let until = Instant::now() + Duration::from_secs(60);
                    for sym in chunk {
                        g.sym_failed_until.insert((scope_for_remote(&profile.base_url, &cwd), sym.clone()), until);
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
        g.local_index = Some(FileIndex::build(key, &files));
    }
}

fn scope_for_remote(base_url: &str, cwd: &str) -> String {
    format!("remote:{base_url}:{cwd}")
}

pub fn code_links(state: &State, body: &str, live: bool) -> Option<Rc<LinkMap>> {
    if live {
        return None;
    }
    let scope = scope_for(state, crate::pi::active_is_remote_server(state));
    let body_h = fnv_hash(body);
    let file_stamp = (state.files.len() as u64) ^ ((state.remote_files_cache.len() as u64) << 40);
    let epoch_now = lock().epoch;
    if let Some(hit) = MEMO.with(|m| m.borrow().get(&(scope.clone(), body_h, file_stamp, epoch_now)).cloned()) {
        return hit;
    }

    let hints = trailing_line_hints(body);
    if !hints.is_empty() {
        let mut g = lock();
        if g.line_hints.len() > MAX_LINE_HINTS {
            g.line_hints.clear();
        }
        for (code, l) in hints {
            g.line_hints.insert(code, l);
        }
    }

    let mut map: LinkMap = HashMap::new();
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
    let result = if map.is_empty() { None } else { Some(Rc::new(map)) };
    MEMO.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() >= 64 {
            m.clear();
        }
        m.insert((scope, body_h, file_stamp, epoch_now), result.clone());
    });
    result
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
            let rows: Vec<ChoiceRow> = rels
                .into_iter()
                .map(|rel| ChoiceRow { rel, line, end_line, token: None, code_preview: String::new() })
                .collect();
            state.code_choice_modal = Some(ChoiceModal {
                title: crate::i18n::t("Choose file").into_owned(),
                rows,
                selected: 0,
            });
            state.touch_chrome();
        }
        Resolved::Symbols { name, defs } if defs.len() == 1 => {
            if let Some(d) = defs.first() {
                open_file_target(state, &d.path, Some(d.line), None, Some(&name), tx);
            }
        }
        Resolved::Symbols { defs, .. } => {
            let rows: Vec<ChoiceRow> = defs
                .into_iter()
                .map(|d| {
                    let code_preview: String = d.text.trim().chars().take(110).collect();
                    ChoiceRow {
                        rel: d.path,
                        line: Some(d.line),
                        end_line: None,
                        token: Some(d.text[d.column.min(d.text.len())..]
                            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                            .next()
                            .unwrap_or("")
                            .to_owned())
                            .filter(|s| !s.is_empty()),
                        code_preview,
                    }
                })
                .collect();
            state.code_choice_modal = Some(ChoiceModal {
                title: crate::i18n::t("Choose definition").into_owned(),
                rows,
                selected: 0,
            });
            state.touch_chrome();
        }
    }
}

fn open_modal_row_idx(state: &mut State, idx: usize, tx: &mut Tx) {
    let Some(modal) = state.code_choice_modal.take() else { return };
    let Some(row) = modal.rows.get(idx).cloned() else { return };
    state.touch_chrome();
    open_file_target(state, &row.rel, row.line, row.end_line, row.token.as_deref(), tx);
}

/// Keyboard handler for the open picker card (called from `keys::on_capture`).
pub fn on_modal_key(state: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Escape => {
            state.code_choice_modal = None;
            state.touch_chrome();
            true
        }
        Key::Up | Key::Down => {
            if let Some(m) = state.code_choice_modal.as_mut() {
                let n = m.rows.len().max(1);
                m.selected = if ev.key == Key::Up {
                    if m.selected == 0 { n - 1 } else { m.selected - 1 }
                } else {
                    (m.selected + 1) % n
                };
                state.touch_chrome();
            }
            true
        }
        Key::Enter => {
            let sel = state.code_choice_modal.as_ref().map(|m| m.selected).unwrap_or(0);
            open_modal_row_idx(state, sel, tx);
            true
        }
        _ => true, // modal stays modal: swallow other keys while open
    }
}

/// Styled modal card for choosing among matching files or symbol definitions.
pub fn modal_layer(state: &State, p: &opencode_ui::palette::Pal) -> Option<El> {
    let modal = state.code_choice_modal.as_ref()?;
    let win_w = rune::memo::layout_with("window", |r| r[2]).unwrap_or(1100.0);
    let card_w = (win_w - 48.0).clamp(420.0, 740.0);

    let mut items_col = col().key("code-choice-items").w_full().gap(6.0).padding(10.0);
    let mut total_rows_h = 0.0f32;
    for (i, r) in modal.rows.iter().enumerate() {
        let active = i == modal.selected;
        let file_name = r.rel.rsplit('/').next().unwrap_or(&r.rel).to_owned();
        let dir_part = r.rel.rsplit_once('/').map(|(d, _)| format!("{d}/")).unwrap_or_default();
        let has_code = !r.code_preview.is_empty();
        let item_h = if has_code { 58.0 } else { 38.0 };
        total_rows_h += item_h + 6.0;

        let mut top_line = row().w_full().gap(8.0).center_y()
            .child(el().key(format!("code-choice-dot-{i}")).size(7.0, 7.0).radius(3.5).fill(if active { p.accent } else { p.muted }))
            .child(text(file_name).key(format!("code-choice-name-{i}")).font(opencode_ui::style::UI_MED).color(if active { p.accent } else { p.text }));
        if !dir_part.is_empty() {
            top_line = top_line.child(text(dir_part).font(opencode_ui::style::UI_SMALL).color(p.muted).shrink().min_w(0.0).truncate_fade());
        }
        top_line = top_line.child(el().grow(1.0));
        if let Some(l) = r.line {
            let line_label = r.end_line.filter(|e| *e > l).map(|e| format!("L{l}-{e}")).unwrap_or_else(|| format!("L{l}"));
            top_line = top_line.child(
                row()
                    .key(format!("code-choice-line-{i}"))
                    .px(7.0)
                    .py(1.0)
                    .radius(4.0)
                    .fill(p.accent.alpha(0.15))
                    .child(text(line_label).font(opencode_ui::style::UI_SMALL).color(p.accent)),
            );
        }

        let mut item_col = col()
            .key(format!("code-choice-row-{i}"))
            .w_full()
            .h(item_h)
            .gap(3.0)
            .px(12.0)
            .py(7.0)
            .radius(8.0)
            .fill(if active { p.accent.alpha(0.14) } else { p.layer2.alpha(0.45) })
            .border(1.0, if active { p.accent.alpha(0.55) } else { rune::Color::TRANSPARENT })
            .hover(p.hover)
            .hit()
            .cursor(rune::Cursor::Pointer)
            .on_press(move |s: &mut State, tx: &mut Tx| open_modal_row_idx(s, i, tx))
            .child(top_line);

        if has_code {
            item_col = item_col.child(
                row()
                    .w_full()
                    .pl(15.0)
                    .child(text(r.code_preview.clone()).key(format!("code-choice-code-{i}")).font(opencode_ui::style::CODE).color(p.muted).shrink().min_w(0.0).truncate_fade()),
            );
        }
        items_col = items_col.child(item_col);
    }

    let list_h = total_rows_h.clamp(48.0, 430.0);
    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::List)
        .key("code-choice-card")
        .w(card_w)
        .shrink()
        .min_h(0.0)
        .hit()
        .border(1.0, p.border)
        .border_layout()
        .clip_rounded(12.0)
        .child(
            row()
                .w_full()
                .h(44.0)
                .px(16.0)
                .center_y()
                .gap(10.0)
                .child(text(modal.title.clone()).font(opencode_ui::style::UI_MED).color(p.text))
                .child(
                    row()
                        .px(7.0)
                        .py(1.0)
                        .radius(10.0)
                        .fill(p.layer2)
                        .child(text(modal.rows.len().to_string()).font(opencode_ui::style::UI_SMALL).color(p.muted)),
                )
                .child(el().grow(1.0))
                .child(text(crate::i18n::t("↑↓ select · Enter open · Esc close").into_owned()).font(opencode_ui::style::UI_SMALL).color(p.faint))
                .child(
                    row()
                        .key("code-choice-close")
                        .w(24.0)
                        .h(24.0)
                        .justify_center()
                        .center_y()
                        .radius(5.0)
                        .hover(p.hover)
                        .hit()
                        .on_press(|s: &mut State, _tx: &mut Tx| {
                            s.code_choice_modal = None;
                            s.touch_chrome();
                        })
                        .child(text("×").font(opencode_ui::style::UI).color(p.muted)),
                ),
        )
        .child(el().w_full().h(1.0).fill(p.border))
        .child(
            col()
                .key("code-choice-list")
                .w_full()
                .h(list_h)
                .scroll(rune::ScrollSpec { stick_bottom: false })
                .child(items_col),
        );

    Some(
        col()
            .key("code-choice-backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(rune::Color::BLACK.alpha(0.30))
            .justify_center()
            .items_center()
            .on_press(|s: &mut State, _tx: &mut Tx| {
                s.code_choice_modal = None;
                s.touch_chrome();
            })
            .child(card),
    )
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
        crate::file_links::scroll_to_line_in_viewer(tx, l);
        state.viewer_scroll_retry = Some((l, 4));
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
    fn extracts_inline_codes_outside_fences_and_parses_line_forms() {
        let body = "1. 修改 `force_offline_appr_service.py` 和 `admin/hosts.py:558-600`\n\n```python\ndef execute_approved():\n    pass\n```\n再调用 `execute_approved` 和 `execute_approved`（重复只出现一次）";
        let codes = extract_inline_codes(body);
        assert_eq!(codes, vec!["force_offline_appr_service.py", "admin/hosts.py:558-600", "execute_approved"]);

        let (p254, l254, _) = split_path_lines("docs/pitfalls.md #254");
        assert_eq!((p254.as_str(), l254), ("docs/pitfalls.md", Some(254)));
        let hints = trailing_line_hints("已记录到 `docs/pitfalls.md` #254。另见 `src/a.rs` :12。");
        assert_eq!(hints, vec![("docs/pitfalls.md".to_owned(), 254), ("src/a.rs".to_owned(), 12)]);
    }

    #[test]
    fn small_list_matching_zero_map_allocations() {
        let files = vec![
            "app/service/config.py".to_owned(),
            "other/config.py".to_owned(),
            "src/lib.rs".to_owned(),
        ];
        assert_eq!(match_small_list(&files, "src/lib.rs"), vec!["src/lib.rs"]);
        assert_eq!(match_small_list(&files, "service/config.py"), vec!["app/service/config.py"]);
        assert_eq!(match_small_list(&files, "config.py").len(), 2);
        assert!(match_small_list(&files, "missing.py").is_empty());
    }

    #[test]
    fn local_symbol_and_file_resolution_end_to_end_without_config_writes() {
        let dir = std::env::temp_dir().join(format!("code-ref-links-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        std::fs::write(dir.join("pkg/worker.py"), "def execute_approved():\n    pass\n").unwrap();

        let scope = format!("local:{}", dir.to_string_lossy());
        let found = scan_workspace(&["execute_approved".to_owned()], &dir, 15, Duration::from_secs(3));
        lock().syms.insert((scope, "execute_approved".to_owned()), found.get("execute_approved").cloned().unwrap_or_default());

        let mut s = State::default();
        s.cwd = Some(dir.to_string_lossy().into_owned());
        s.files = vec!["pkg/worker.py".to_owned()];
        s.prefs.file_open_mode = crate::settings::FileOpenMode::Tab;

        let map = code_links(&s, "调用 `execute_approved` 和文件 `pkg/worker.py`", false).expect("links map");
        assert!(map.contains_key("execute_approved") && map.contains_key("pkg/worker.py"));
        // Memoised second call returns the same Rc allocation.
        let map2 = code_links(&s, "调用 `execute_approved` 和文件 `pkg/worker.py`", false).unwrap();
        assert!(Rc::ptr_eq(&map, &map2), "steady-state memo returns identical cached Rc without rebuild");

        let mut tx = Tx::default();
        open_code_target(&mut s, "execute_approved", &mut tx);
        let view = &s.open_files[s.active_file.unwrap()];
        assert_eq!(view.rel, "pkg/worker.py");
        assert_eq!(view.edit.text.get(view.edit.anchor..view.edit.focus), Some("execute_approved"));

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

        let _ = code_links(&s, "使用 `route_force_offline` 函数", false);
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut lit = false;
        while Instant::now() < deadline {
            if code_links(&s, "使用 `route_force_offline` 函数", false).is_some_and(|m| m.contains_key("route_force_offline")) {
                lit = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(lit, "background worker wrote symbol definitions and lit the symbol");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn choice_modal_keyboard_navigation_opens_selected_definition() {
        let dir = std::env::temp_dir().join(format!("code-choice-modal-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.py"), "x = 1\ndef pick_me():\n    pass\n").unwrap();
        std::fs::write(dir.join("b.py"), "y = 2\ndef other_fn():\n    pass\n").unwrap();

        let mut s = State::default();
        s.cwd = Some(dir.to_string_lossy().into_owned());
        s.prefs.file_open_mode = crate::settings::FileOpenMode::Tab;
        s.code_choice_modal = Some(ChoiceModal {
            title: "Choose definition".into(),
            selected: 0,
            rows: vec![
                ChoiceRow { rel: "a.py".into(), line: Some(2), end_line: None, token: Some("pick_me".into()), code_preview: "def pick_me():".into() },
                ChoiceRow { rel: "b.py".into(), line: Some(2), end_line: None, token: Some("other_fn".into()), code_preview: "def other_fn():".into() },
            ],
        });

        let mut tx = Tx::default();
        let key_ev = |key: Key| KeyEvent { key, mods: rune::Mods::default() };
        assert!(on_modal_key(&mut s, &key_ev(Key::Down), &mut tx));
        assert_eq!(s.code_choice_modal.as_ref().map(|m| m.selected), Some(1));
        assert!(on_modal_key(&mut s, &key_ev(Key::Enter), &mut tx));
        assert!(s.code_choice_modal.is_none(), "modal closed on Enter");
        let view = &s.open_files[s.active_file.unwrap()];
        assert_eq!(view.rel, "b.py", "selected second candidate opened");
        assert_eq!(view.edit.text.get(view.edit.anchor..view.edit.focus), Some("other_fn"));

        let _ = std::fs::remove_dir_all(dir);
    }
}
