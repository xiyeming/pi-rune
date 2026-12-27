//! Project-wide file-content search / replace for the right-hand Search tab.
//!
//! Scans the workspace on a background thread using `ignore` (gitignore-aware, hidden files
//! skipped) and the shared [`crate::text_search`] matcher, streams grouped file results into the
//! panel, and applies replacements atomically. Unsaved open files are skipped by project replace
//! so the scan cannot overwrite edits the user has not saved.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;

use opencode_ui::palette::Pal;
use opencode_ui::style::{CODE, UI, UI_SMALL};
use opencode_ui::widgets::LABEL;
use rune::{El, Span, TextEdit, Tx, col, el, row, text};

use crate::state::State;
use crate::text_search::{Match, Matcher, Options};

const DEBOUNCE_SECS: f64 = 0.15;
/// How many match rows the panel mounts at once; the rest sit behind "Show more matches" so a
/// broad query in a large workspace never freezes Rune's layout over thousands of text rows.
pub const DEFAULT_VISIBLE_MATCHES: usize = 120;
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_FILES: usize = 5_000;
pub const MAX_MATCHES: usize = 2_000;
pub const MAX_PER_FILE: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineMatch {
    pub line_number: usize,
    pub line: String,
    pub start_in_line: usize,
    pub end_in_line: usize,
    pub file_start: usize,
    pub file_end: usize,
    pub matched_hash: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileMatches {
    pub rel: String,
    pub matches: Vec<LineMatch>,
}

#[derive(Clone, Debug)]
struct ExecutedQuery {
    query: String,
    options: Options,
}

enum WorkerMsg {
    File { generation: u64, file: FileMatches, truncated: bool },
    Done { generation: u64, truncated: bool },
}

pub struct SearchState {
    pub query: TextEdit,
    pub replacement: TextEdit,
    pub types: TextEdit,
    pub replace_open: bool,
    pub regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub results: Vec<FileMatches>,
    pub match_count: usize,
    pub truncated: bool,
    pub error: Option<String>,
    pub scanning: bool,
    pub generation: u64,
    pub active: Option<(usize, usize)>,
    pub visible_limit: usize,
    pub collapsed: HashSet<String>,
    rx: Option<Receiver<WorkerMsg>>,
    cancel: Option<Arc<AtomicBool>>,
    last_signature: String,
    dirty: bool,
    due: f64,
    executed: Option<ExecutedQuery>,
}

impl Default for SearchState {
    fn default() -> Self {
        Self {
            query: TextEdit::default(),
            replacement: TextEdit::default(),
            types: TextEdit::default(),
            replace_open: false,
            regex: false,
            case_sensitive: false,
            whole_word: false,
            results: Vec::new(),
            match_count: 0,
            truncated: false,
            error: None,
            scanning: false,
            generation: 0,
            active: None,
            visible_limit: DEFAULT_VISIBLE_MATCHES,
            collapsed: HashSet::new(),
            rx: None,
            cancel: None,
            last_signature: "\x1f\x1ffalse\x1ffalse\x1ffalse".to_owned(),
            dirty: false,
            due: 0.0,
            executed: None,
        }
    }
}

impl SearchState {
    fn signature(&self) -> String {
        format!(
            "{}\x1f{}\x1f{}\x1f{}\x1f{}",
            self.query.text,
            self.types.text,
            self.regex,
            self.case_sensitive,
            self.whole_word
        )
    }

    fn options(&self) -> Options {
        Options { regex: self.regex, case_sensitive: self.case_sensitive, whole_word: self.whole_word }
    }

    pub fn is_busy(&self) -> bool {
        self.scanning || self.dirty
    }

    pub fn needs_timer(&self) -> bool {
        self.dirty
    }

    fn cancel_current(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.rx = None;
        self.scanning = false;
    }

    /// Called by field/toggle callbacks: debounce the next scan rather than starting one per key.
    pub fn mark_changed(&mut self, clock: f64) {
        let sig = self.signature();
        if sig == self.last_signature {
            return;
        }
        self.last_signature = sig;
        self.dirty = true;
        self.due = clock + DEBOUNCE_SECS;
        self.generation = self.generation.wrapping_add(1);
        self.cancel_current();
    }
}

/// The parsed include-type filter from the panel's file-types field.
pub fn parse_type_tokens(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c.is_whitespace())
        .map(|part| part.trim().to_ascii_lowercase())
        .filter(|part| !part.is_empty())
        .map(|part| part.trim_start_matches("*.").trim_start_matches('.').to_owned())
        .filter(|part| !part.is_empty())
        .collect()
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(star_at) = star {
            pi = star_at + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Whether project-relative `rel` passes the include-type filter. Empty tokens = all files.
pub fn file_type_matches(rel: &str, tokens: &[String]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    let rel = rel.replace('\\', "/").to_ascii_lowercase();
    let name = rel.rsplit('/').next().unwrap_or(&rel);
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    tokens.iter().any(|token| {
        if token.contains('/') || token.contains('*') || token.contains('?') {
            // `*.rs` / `*.test.ts` / `src/**/*.ts`: bare leading `*.` patterns match a suffix.
            let bare = token.trim_start_matches('*');
            if token.starts_with('*') && !token.contains('/') {
                glob_match(token, name) || name.ends_with(bare)
            } else {
                glob_match(token, &rel) || glob_match(token, name)
            }
        } else if token.contains('.') {
            name == token || name.ends_with(&format!(".{token}"))
        } else {
            ext == token || name == token
        }
    })
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn mark_changed(state: &mut State) {
    let clock = state.clock;
    state.project_search.mark_changed(clock);
    state.touch_chrome();
}

fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
    starts
}

const SNIPPET_BEFORE: usize = 60;
const SNIPPET_LEN: usize = 200;

fn snippet(raw: &str, start: usize, end: usize) -> (String, usize, usize) {
    if raw.len() <= SNIPPET_LEN {
        return (raw.to_owned(), start, end);
    }
    let mut from = start.saturating_sub(SNIPPET_BEFORE);
    while from > 0 && !raw.is_char_boundary(from) {
        from -= 1;
    }
    let mut to = (from + SNIPPET_LEN).min(raw.len());
    while to < raw.len() && !raw.is_char_boundary(to) {
        to += 1;
    }
    if to < end && end <= raw.len() {
        to = end.min(from + SNIPPET_LEN);
        while to < raw.len() && !raw.is_char_boundary(to) {
            to += 1;
        }
    }
    let prefix = if from > 0 { "…" } else { "" };
    let suffix = if to < raw.len() { "…" } else { "" };
    let shown = format!("{prefix}{}{suffix}", &raw[from..to]);
    let s = prefix.len() + start.saturating_sub(from).min(to.saturating_sub(from));
    let e = prefix.len() + end.saturating_sub(from).min(to.saturating_sub(from)).max(s.saturating_sub(prefix.len()));
    (shown, s, e)
}

fn line_matches(rel: &str, text: &str, matcher: &Matcher, truncated: &mut bool) -> Option<FileMatches> {
    let starts = line_starts(text);
    let mut matches = Vec::new();
    for m in matcher.find_all(text, MAX_PER_FILE + 1) {
        if matches.len() >= MAX_PER_FILE {
            *truncated = true;
            break;
        }
        matches.push(to_line_match(text, m, &starts));
    }
    (!matches.is_empty()).then(|| FileMatches { rel: rel.to_owned(), matches })
}

fn to_line_match(text: &str, m: Match, starts: &[usize]) -> LineMatch {
    let idx = starts.partition_point(|&start| start <= m.start).saturating_sub(1);
    let line_start = starts.get(idx).copied().unwrap_or(0);
    let line_end = starts.get(idx + 1).map_or(text.len(), |&next| next.saturating_sub(1));
    let line_number = idx + 1;
    let raw = text[line_start..line_end].strip_suffix('\r').unwrap_or(&text[line_start..line_end]);
    let lead = raw.len() - raw.trim_start().len();
    let trimmed = &raw[lead..];
    let s_in_raw = m.start.saturating_sub(line_start).saturating_sub(lead).min(trimmed.len());
    let e_in_raw = if m.end > line_end {
        trimmed.len()
    } else {
        m.end.saturating_sub(line_start).saturating_sub(lead).min(trimmed.len()).max(s_in_raw)
    };
    let (line, start_in_line, end_in_line) = snippet(trimmed, s_in_raw, e_in_raw);
    LineMatch {
        line_number,
        line,
        start_in_line,
        end_in_line,
        file_start: m.start,
        file_end: m.end,
        matched_hash: hash_bytes(&text.as_bytes()[m.start..m.end]),
    }
}

fn wake(waker: &Option<rune::Waker>) {
    if let Some(waker) = waker {
        waker();
    }
}

fn start_scan(state: &mut State) {
    let cwd = state.cwd.as_deref().map(PathBuf::from);
    let query = state.project_search.query.text.clone();
    let options = state.project_search.options();
    let tokens = parse_type_tokens(&state.project_search.types.text);
    let generation = state.project_search.generation;
    state.project_search.cancel_current();
    state.project_search.results.clear();
    state.project_search.match_count = 0;
    state.project_search.truncated = false;
    state.project_search.error = None;
    state.project_search.active = None;
    state.project_search.visible_limit = DEFAULT_VISIBLE_MATCHES;
    state.project_search.collapsed.clear();
    state.project_search.dirty = false;
    if query.is_empty() {
        state.project_search.executed = None;
        return;
    }
    let matcher = match Matcher::new(&query, options) {
        Ok(matcher) => matcher,
        Err(err) => {
            state.project_search.error = (!err.is_empty()).then_some(err);
            state.project_search.executed = None;
            state.touch_chrome();
            return;
        }
    };
    let Some(cwd) = cwd else {
        state.project_search.error = Some(crate::i18n::t("No project open").into_owned());
        return;
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    let waker = state.pi_waker.clone();
    state.project_search.rx = Some(rx);
    state.project_search.cancel = Some(Arc::clone(&cancel));
    state.project_search.scanning = true;
    state.project_search.executed = Some(ExecutedQuery { query, options });
    state.touch_chrome();
    let _ = std::thread::Builder::new().name("pi-rune-search".into()).spawn(move || {
        let mut truncated = false;
        let mut files = 0usize;
        let mut total = 0usize;
        let mut unsent = 0usize;
        let mut last_wake = std::time::Instant::now();
        let mut builder = ignore::WalkBuilder::new(&cwd);
        builder
            .hidden(true)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .parents(true)
            .require_git(false)
            .follow_links(false)
            .threads(1);
        for entry in builder.build() {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let Ok(entry) = entry else { continue };
            let Some(ft) = entry.file_type() else { continue };
            if !ft.is_file() {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(&cwd) else { continue };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if rel.is_empty() || !file_type_matches(&rel, &tokens) {
                continue;
            }
            files += 1;
            if files > MAX_FILES {
                truncated = true;
                break;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.len() > MAX_FILE_BYTES {
                continue;
            }
            let Ok(bytes) = std::fs::read(entry.path()) else { continue };
            if bytes.contains(&0) {
                continue;
            }
            let Ok(text) = String::from_utf8(bytes) else { continue };
            let Some(file) = line_matches(&rel, &text, &matcher, &mut truncated) else {
                continue;
            };
            total += file.matches.len();
            let stop = total >= MAX_MATCHES;
            if stop {
                truncated = true;
            }
            if tx.send(WorkerMsg::File { generation, file, truncated }).is_err() {
                return;
            }
            unsent += 1;
            if unsent >= 16 || last_wake.elapsed() >= std::time::Duration::from_millis(50) {
                wake(&waker);
                unsent = 0;
                last_wake = std::time::Instant::now();
            }
            if stop {
                break;
            }
        }
        let _ = tx.send(WorkerMsg::Done { generation, truncated });
        wake(&waker);
    });
}

/// Synchronous scan used by deterministic scenes/tests; the UI uses [`poll`] + worker threads.
pub fn scan_sync(state: &mut State) {
    let cwd = state.cwd.clone().map(PathBuf::from);
    let query = state.project_search.query.text.clone();
    let options = state.project_search.options();
    let tokens = parse_type_tokens(&state.project_search.types.text);
    state.project_search.cancel_current();
    state.project_search.results.clear();
    state.project_search.match_count = 0;
    state.project_search.truncated = false;
    state.project_search.error = None;
    state.project_search.active = None;
    state.project_search.visible_limit = DEFAULT_VISIBLE_MATCHES;
    state.project_search.collapsed.clear();
    state.project_search.dirty = false;
    state.project_search.last_signature = state.project_search.signature();
    if query.is_empty() {
        state.project_search.executed = None;
        return;
    }
    let matcher = match Matcher::new(&query, options) {
        Ok(matcher) => matcher,
        Err(err) => {
            state.project_search.error = (!err.is_empty()).then_some(err);
            state.project_search.executed = None;
            return;
        }
    };
    let Some(cwd) = cwd else {
        state.project_search.error = Some(crate::i18n::t("No project open").into_owned());
        return;
    };
    state.project_search.executed = Some(ExecutedQuery { query, options });
    let mut builder = ignore::WalkBuilder::new(&cwd);
    builder
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .parents(true)
        .require_git(false)
        .follow_links(false)
        .threads(1);
    let mut files = 0usize;
    let mut total = 0usize;
    for entry in builder.build() {
        let Ok(entry) = entry else { continue };
        let Some(ft) = entry.file_type() else { continue };
        if !ft.is_file() {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(&cwd) else { continue };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if rel.is_empty() || !file_type_matches(&rel, &tokens) {
            continue;
        }
        files += 1;
        if files > MAX_FILES {
            state.project_search.truncated = true;
            break;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else { continue };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else { continue };
        let mut truncated = false;
        let Some(file) = line_matches(&rel, &text, &matcher, &mut truncated) else { continue };
        state.project_search.truncated |= truncated;
        total += file.matches.len();
        if total >= MAX_MATCHES {
            state.project_search.truncated = true;
        }
        state.project_search.match_count += file.matches.len();
        state.project_search.results.push(file);
        if total >= MAX_MATCHES {
            break;
        }
    }
    state.project_search.results.sort_by(|a, b| a.rel.cmp(&b.rel));
    state.touch_chrome();
}

/// Starts an immediate rescan (used after replace / manual refresh) without waiting for debounce.
pub fn refresh_now(state: &mut State) {
    state.project_search.mark_changed(state.clock);
    state.project_search.due = state.clock;
    state.project_search.dirty = true;
    if let Some(cancel) = state.project_search.cancel.take() {
        cancel.store(true, Ordering::Relaxed);
    }
    state.project_search.rx = None;
    state.project_search.scanning = false;
    state.project_search.generation = state.project_search.generation.wrapping_add(1);
    start_scan(state);
}

/// Per-frame pump: detects field changes, drains worker results, returns whether UI changed.
pub fn poll(state: &mut State, now: f64) -> bool {
    let mut changed = false;
    let sig = state.project_search.signature();
    if sig != state.project_search.last_signature {
        state.project_search.mark_changed(now);
        changed = true;
    }
    if state.project_search.dirty && now >= state.project_search.due {
        start_scan(state);
        changed = true;
    }
    let mut messages = Vec::new();
    if let Some(rx) = state.project_search.rx.as_ref() {
        loop {
            match rx.try_recv() {
                Ok(msg) => messages.push(msg),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
    }
    if !messages.is_empty() {
        let generation = state.project_search.generation;
        for msg in messages {
            match msg {
                WorkerMsg::File { generation: g, file, truncated } if g == generation => {
                    state.project_search.truncated |= truncated;
                    state.project_search.match_count += file.matches.len();
                    state.project_search.results.push(file);
                    changed = true;
                }
                WorkerMsg::Done { generation: g, truncated } if g == generation => {
                    state.project_search.truncated |= truncated;
                    state.project_search.results.sort_by(|a, b| a.rel.cmp(&b.rel));
                    state.project_search.rx = None;
                    state.project_search.cancel = None;
                    state.project_search.scanning = false;
                    changed = true;
                }
                _ => {}
            }
        }
        if changed {
            state.touch_chrome();
        }
    }
    changed
}

fn open_dirty(state: &State, rel: &str) -> bool {
    if state.file_view.as_ref().is_some_and(|v| v.rel == rel && v.is_dirty())
        || state.open_files.iter().any(|v| v.rel == rel && v.is_dirty())
    {
        return true;
    }
    false
}

fn sync_open_file(state: &mut State, rel: &str, text: &str) {
    let update = |view: &mut crate::file_viewer::FileView| {
        if view.rel == rel && !view.is_dirty() {
            view.edit = TextEdit::new(text.to_owned());
            view.saved_text = text.to_owned();
            view.refresh_large_lines();
            crate::file_find::refresh(view);
        }
    };
    if let Some(view) = state.file_view.as_mut() {
        update(view);
    }
    for view in &mut state.open_files {
        update(view);
    }
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(".{name}.pi-rune-replace-{}.tmp", std::process::id()));
    std::fs::write(&tmp, text.as_bytes()).map_err(|e| format!("{tmp:?}: {e}"))?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{path:?}: {e}")
    })
}

fn matcher_for(state: &State) -> Result<Option<Matcher>, String> {
    let Some(executed) = state.project_search.executed.as_ref() else {
        return Ok(None);
    };
    if executed.query.is_empty() {
        return Ok(None);
    }
    Matcher::new(&executed.query, executed.options).map(Some)
}

fn note_said_or_fault(state: &mut State, result: Result<String, String>) {
    match result {
        Ok(message) => state.note_said("Search replace", message),
        Err(err) => state.note_fault(format!("Search replace: {err}"), None),
    }
}

/// Replaces the active project-search match (one occurrence in one file).
pub fn replace_current(state: &mut State) {
    if state.project_search.scanning || state.project_search.dirty {
        return;
    }
    let Some((fi, mi)) = state.project_search.active else {
        return;
    };
    let Some((rel, start, end, matched_hash)) = state
        .project_search
        .results
        .get(fi)
        .and_then(|file| {
            file.matches
                .get(mi)
                .map(|m| (file.rel.clone(), m.file_start, m.file_end, m.matched_hash))
        })
    else { return };
    let result = (|| -> Result<String, String> {
        let matcher = matcher_for(state)?.ok_or_else(|| "empty search query".to_owned())?;
        if open_dirty(state, &rel) {
            return Err(format!("skipped unsaved file {rel}"));
        }
        let cwd = state.cwd.as_deref().map(PathBuf::from).ok_or("no project open")?;
        let path = cwd.join(&rel);
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
        if text
            .get(start..end)
            .is_none_or(|current| hash_bytes(current.as_bytes()) != matched_hash)
        {
            return Err(format!("{rel} changed since the search; refreshed"));
        }
        let Some((next, _)) = matcher.replace_at(
            &text,
            Match { start, end },
            &state.project_search.replacement.text,
        ) else {
            return Err(format!("{rel} changed since the search; refreshed"));
        };
        write_atomic(&path, &next)?;
        sync_open_file(state, &rel, &next);
        Ok(format!("Replaced 1 match in {rel}"))
    })();
    let failed = result.is_err();
    note_said_or_fault(state, result);
    if state.git_panel.open && !failed {
        crate::git_panel::refresh(state);
    }
    refresh_now(state);
}

fn replace_files(state: &mut State, only: Option<&str>) -> Result<String, String> {
    let matcher = matcher_for(state)?.ok_or_else(|| "empty search query".to_owned())?;
    let cwd = state.cwd.as_deref().map(PathBuf::from).ok_or("no project open")?;
    let files: Vec<String> = state
        .project_search
        .results
        .iter()
        .map(|f| f.rel.clone())
        .filter(|rel| only.is_none_or(|only| only == rel))
        .collect();
    if files.is_empty() {
        return Ok("No matches to replace".to_owned());
    }
    let replacement = state.project_search.replacement.text.clone();
    let mut changed_files = 0usize;
    let mut replaced = 0usize;
    let mut skipped = 0usize;
    let mut errors = Vec::new();
    for rel in files {
        if open_dirty(state, &rel) {
            skipped += 1;
            continue;
        }
        let path = cwd.join(&rel);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => {
                errors.push(format!("{rel}: {err}"));
                continue;
            }
        };
        let (next, count) = matcher.replace_all(&text, &replacement);
        if count == 0 || next == text {
            continue;
        }
        match write_atomic(&path, &next) {
            Ok(()) => {
                changed_files += 1;
                replaced += count;
                sync_open_file(state, &rel, &next);
            }
            Err(err) => errors.push(err),
        }
    }
    if state.git_panel.open {
        crate::git_panel::refresh(state);
    }
    let mut summary = format!("Replaced {replaced} matches in {changed_files} files");
    if skipped > 0 {
        summary.push_str(&format!(" · skipped {skipped} unsaved files"));
    }
    if !errors.is_empty() {
        summary.push_str(&format!(" · {} errors", errors.len()));
        for err in errors.iter().take(3) {
            state.note_fault(format!("Search replace: {err}"), None);
        }
    }
    Ok(summary)
}

pub fn replace_file(state: &mut State, rel: &str) {
    let result = replace_files(state, Some(rel));
    note_said_or_fault(state, result);
    refresh_now(state);
}

pub fn replace_all(state: &mut State) {
    let result = replace_files(state, None);
    note_said_or_fault(state, result);
    refresh_now(state);
}

/// Opens the replace-all confirmation or runs immediately after the user chose "don't ask again".
pub fn request_replace_all(state: &mut State, rel: Option<String>) {
    if state.project_search.query.text.is_empty()
        || state.project_search.results.is_empty()
        || state.project_search.scanning
        || state.project_search.dirty
    {
        return;
    }
    if state.skip_replace_all_confirm {
        match rel {
            Some(rel) => replace_file(state, &rel),
            None => replace_all(state),
        }
        return;
    }
    state.confirm_remember = false;
    let matches: usize = match &rel {
        Some(rel) => state
            .project_search
            .results
            .iter()
            .find(|f| &f.rel == rel)
            .map_or(0, |f| f.matches.len()),
        None => state.project_search.results.iter().map(|f| f.matches.len()).sum(),
    };
    let files = match &rel {
        Some(_) => 1,
        None => state.project_search.results.len(),
    };
    let (title, subject, detail, action) = match rel {
        Some(rel) => (
            "Replace all in this file?",
            rel.clone(),
            format!("{} {}", crate::i18n::tf("Matches", &matches.to_string()), crate::i18n::t("will be replaced")),
            crate::state::ConfirmAction::ProjectReplaceFile(rel),
        ),
        None => (
            "Replace all project matches?",
            format!("{} · {}", crate::i18n::tf("Files", &files.to_string()), crate::i18n::tf("Matches", &matches.to_string())),
            crate::i18n::t("Unsaved open files are skipped. Files are written atomically.").into_owned(),
            crate::state::ConfirmAction::ProjectReplaceAll,
        ),
    };
    state.confirm = Some(crate::state::Confirm {
        title: title.to_owned(),
        subject,
        detail,
        note: "This changes files on disk and cannot be undone from the search panel.".to_owned(),
        ok: "Replace all".to_owned(),
        danger: true,
        action,
    });
    state.touch_chrome();
}

/// Opens a result in the file viewer and selects its match. The query/options are copied into the
/// file's own find bar so F3 / next / replace continue from the same match set.
pub fn open_match(state: &mut State, fi: usize, mi: usize, tx: &mut Tx) {
    let Some((rel, file_start, file_end)) = state
        .project_search
        .results
        .get(fi)
        .and_then(|file| {
            file.matches
                .get(mi)
                .map(|m| (file.rel.clone(), m.file_start, m.file_end))
        })
    else { return };
    state.project_search.active = Some((fi, mi));
    tx.instant();
    // Already open in the active tab or modal: reuse it (keeps unsaved edits intact).
    let already_modal = state.file_view.as_ref().is_some_and(|v| v.rel == rel);
    let already_tab = state.open_files.iter().position(|v| v.rel == rel);
    if let Some(at) = already_tab {
        state.active_file = Some(at);
    } else if !already_modal && let Err(err) = crate::file_viewer::open(state, &rel) {
        state.note_fault(err, None);
        return;
    }
    let query = state.project_search.query.text.clone();
    let options = state.project_search.options();
    let replacement = state.project_search.replacement.text.clone();
    let view = if let Some(i) = state.active_file {
        state.open_files.get_mut(i)
    } else {
        state.file_view.as_mut()
    };
    if let Some(view) = view {
        crate::file_find::from_project(view, &query, options, &replacement, file_start, file_end);
        view.edit.set_selection(file_start.min(view.edit.text.len()), file_end.min(view.edit.text.len()));
    }
    tx.focus("input", true);
    state.touch_chrome();
}

/// Opens the right-hand Search tab and focuses its query field (`Ctrl+Shift+F` / `Ctrl+Shift+H`).
pub fn open(state: &mut State, replace: bool, tx: &mut Tx) {
    state.git_panel.open = true;
    state.git_panel.tab = crate::git_panel::Tab::Search;
    if replace {
        state.project_search.replace_open = true;
    }
    tx.instant();
    tx.focus("project-search-input", true);
    state.touch_chrome();
}

/// Moves the active project match forward/backward, wrapping across files, and opens it.
pub fn step_match(state: &mut State, forward: bool, tx: &mut Tx) {
    // Allocation-free ordinal lookup instead of materialising every `(fi, mi)` pair per F3 press.
    let ps = &state.project_search;
    let mut current = None;
    let mut total = 0usize;
    for (fi, file) in ps.results.iter().enumerate() {
        if ps.collapsed.contains(&file.rel) {
            continue;
        }
        if let Some(at) = ps.active
            && at.0 == fi
            && at.1 < file.matches.len()
        {
            current = Some(total + at.1);
        }
        total += file.matches.len();
    }
    if total == 0 {
        return;
    }
    let next = match (current, forward) {
        (Some(i), true) => (i + 1) % total,
        (Some(i), false) => (i + total - 1) % total,
        (None, true) => 0,
        (None, false) => total - 1,
    };
    let mut remaining = next;
    for (fi, file) in ps.results.iter().enumerate() {
        if ps.collapsed.contains(&file.rel) {
            continue;
        }
        if remaining < file.matches.len() {
            open_match(state, fi, remaining, tx);
            return;
        }
        remaining -= file.matches.len();
    }
}

/// Esc in the Search panel leaves replace mode first, otherwise returns keyboard focus to the editor.
pub fn escape(state: &mut State, tx: &mut Tx) -> bool {
    if state.git_panel.open && state.git_panel.tab == crate::git_panel::Tab::Search {
        if state.project_search.replace_open {
            state.project_search.replace_open = false;
            state.touch_chrome();
            return true;
        }
        tx.focus("input", true);
        state.touch_chrome();
        return true;
    }
    false
}

/// Right-panel Search tab body.
pub fn panel(state: &State, p: &Pal) -> El {
    let ps = &state.project_search;

    let search_row = row()
        .key("project-search-row")
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            row()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h(32.0)
                .px(8.0)
                .gap(6.0)
                .radius(6.0)
                .fill(p.layer1.alpha(0.55))
                .border(1.0, p.border.alpha(0.75))
                .center_y()
                .child(rune::icon(&rune_theme_opencode::icons::MAGNIFYING_GLASS, 15.0).color(p.icon_muted))
                .child(
                    opencode_ui::style::field(&ps.query, UI)
                        .key("project-search-input")
                        .label(crate::i18n::t("Search project contents"))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .color(p.text)
                        .caret(p.text, p.selection)
                        .placeholder(crate::i18n::t("Search project contents…"), p.faint)
                        .on_edit(|s: &mut State| &mut s.project_search.query)
                        .on_input_change(|s: &mut State, _tx: &mut Tx| mark_changed(s))
                        .on_input_key(|s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
                            if ev.key == rune::Key::Enter {
                                step_match(s, !ev.mods.shift, tx);
                                return true;
                            }
                            if ev.key == rune::Key::Escape {
                                return escape(s, tx);
                            }
                            false
                        }),
                ),
        )
        .child(
            row()
                .key("project-search-replace-toggle")
                .role("button")
                .label(crate::i18n::t("Toggle replace"))
                .help(crate::i18n::t("Toggle replace"))
                .size(26.0, 26.0)
                .center()
                .radius(5.0)
                .fill(if ps.replace_open { p.accent.alpha(0.16) } else { rune::Color::TRANSPARENT })
                .hover(p.hover)
                .hit()
                .on_press(|s: &mut State| {
                    s.project_search.replace_open = !s.project_search.replace_open;
                    s.touch_chrome();
                })
                .child(text("⇄").font(UI_SMALL).color(if ps.replace_open { p.accent } else { p.muted })),
        );

    let toggles = {
        let button = |key: &'static str, label: &'static str, active: bool, help: &'static str| {
            row()
                .key(key)
                .role("button")
                .label(crate::i18n::t(help))
                .help(crate::i18n::t(help))
                .h(24.0)
                .px(6.0)
                .center_y()
                .radius(5.0)
                .fill(if active { p.accent.alpha(0.16) } else { rune::Color::TRANSPARENT })
                .border(1.0, if active { p.accent.alpha(0.35) } else { p.border.alpha(0.55) })
                .hover(p.hover)
                .hit()
                .child(text(label).font(LABEL).color(if active { p.accent } else { p.muted }))
        };
        row()
            .key("project-search-toggles")
            .w_full()
            .gap(4.0)
            .center_y()
            .child(button("project-search-case", "Aa", ps.case_sensitive, "Match case").on_press(|s: &mut State| {
                s.project_search.case_sensitive = !s.project_search.case_sensitive;
                mark_changed(s);
            }))
            .child(button("project-search-regex", ".*", ps.regex, "Use regular expression").on_press(|s: &mut State| {
                s.project_search.regex = !s.project_search.regex;
                mark_changed(s);
            }))
            .child(button("project-search-word", "Ab", ps.whole_word, "Match whole word").on_press(|s: &mut State| {
                s.project_search.whole_word = !s.project_search.whole_word;
                mark_changed(s);
            }))
            .child(el().grow(1.0))
            .child(
                row()
                    .key("project-search-refresh")
                    .role("button")
                    .label(crate::i18n::t("Refresh search"))
                    .help(crate::i18n::t("Refresh search"))
                    .w(24.0)
                    .h(24.0)
                    .justify_center()
                    .center_y()
                    .radius(5.0)
                    .hover(p.hover)
                    .hit()
                    .on_press(|s: &mut State| refresh_now(s))
                    .child(text("↻").font(UI).color(p.muted)),
            )
    };

    let types_row = row()
        .key("project-search-types-row")
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            text(crate::i18n::t("File types"))
                .font(LABEL)
                .color(p.muted)
                .shrink(),
        )
        .child(
            row()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h(28.0)
                .px(8.0)
                .radius(6.0)
                .fill(p.layer2.alpha(0.45))
                .center_y()
                .child(
                    opencode_ui::style::field(&ps.types, UI_SMALL)
                        .key("project-search-types")
                        .label(crate::i18n::t("File types"))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .color(p.text)
                        .caret(p.text, p.selection)
                        .placeholder(crate::i18n::t("e.g. rs, ts, md, *.toml"), p.faint)
                        .on_edit(|s: &mut State| &mut s.project_search.types)
                        .on_input_change(|s: &mut State, _tx: &mut Tx| mark_changed(s)),
                ),
        )
        .children((!ps.types.text.trim().is_empty()).then(|| {
            row()
                .key("project-search-types-clear")
                .role("button")
                .label(crate::i18n::t("Clear file types"))
                .help(crate::i18n::t("Clear file types"))
                .w(22.0)
                .h(22.0)
                .justify_center()
                .center_y()
                .radius(4.0)
                .hover(p.hover)
                .hit()
                .on_press(|s: &mut State| {
                    s.project_search.types = TextEdit::default();
                    mark_changed(s);
                })
                .child(text("×").font(UI_SMALL).color(p.muted))
        }));

    let replace_row = ps.replace_open.then(|| {
        let enabled = ps.active.is_some() && !ps.scanning && !ps.dirty;
        let all_enabled = !ps.scanning && !ps.dirty && !ps.results.is_empty();
        row()
            .key("project-replace-row")
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                row()
                    .w_full()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .h(28.0)
                    .px(8.0)
                    .radius(6.0)
                    .fill(p.layer2.alpha(0.45))
                    .center_y()
                    .child(
                        opencode_ui::style::field(&ps.replacement, UI_SMALL)
                            .key("project-replace-input")
                            .label(crate::i18n::t("Replace with"))
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .color(p.text)
                            .caret(p.text, p.selection)
                            .placeholder(crate::i18n::t("Replace with…"), p.faint)
                            .on_edit(|s: &mut State| &mut s.project_search.replacement),
                    ),
            )
            .child(
                row()
                    .key("project-replace-current")
                    .role("button")
                    .label(crate::i18n::t("Replace"))
                    .help(crate::i18n::t("Replace current match"))
                    .h(26.0)
                    .px(8.0)
                    .center_y()
                    .radius(5.0)
                    .fill(if enabled { p.layer2.alpha(0.65) } else { p.layer2.alpha(0.3) })
                    .hover(if enabled { p.hover } else { p.layer2.alpha(0.3) })
                    .hit()
                    .on_press(|s: &mut State| replace_current(s))
                    .child(text(crate::i18n::t("Replace")).font(UI_SMALL).color(if enabled { p.text } else { p.faint })),
            )
            .child(
                row()
                    .key("project-replace-all")
                    .role("button")
                    .label(crate::i18n::t("Replace all"))
                    .help(crate::i18n::t("Replace all matches"))
                    .h(26.0)
                    .px(8.0)
                    .center_y()
                    .radius(5.0)
                    .fill(if all_enabled { p.accent.alpha(0.16) } else { p.accent.alpha(0.07) })
                    .hover(if all_enabled { p.accent.alpha(0.24) } else { p.accent.alpha(0.07) })
                    .hit()
                    .on_press(|s: &mut State| request_replace_all(s, None))
                    .child(text(crate::i18n::t("Replace all")).font(UI_SMALL).color(if all_enabled { p.accent } else { p.faint })),
            )
    });

    let status = if ps.scanning || ps.dirty {
        let mut r = row().key("project-search-status").w_full().gap(6.0).center_y()
            .child(session_view::style::activity_ring_static(p, 13.0))
            .child(text(crate::i18n::t("Searching…")).font(UI_SMALL).color(p.muted));
        if ps.scanning {
            r = r.child(
                row()
                    .key("project-search-cancel")
                    .role("button")
                    .label(crate::i18n::t("Cancel"))
                    .h(22.0)
                    .px(6.0)
                    .center_y()
                    .radius(4.0)
                    .hover(p.hover)
                    .hit()
                    .on_press(|s: &mut State| {
                        s.project_search.mark_changed(s.clock);
                        s.project_search.generation = s.project_search.generation.wrapping_add(1);
                        s.project_search.cancel_current();
                        s.project_search.dirty = false;
                        s.touch_chrome();
                    })
                    .child(text(crate::i18n::t("Cancel")).font(UI_SMALL).color(p.muted)),
            );
        }
        r
    } else if let Some(err) = ps.error.as_deref() {
        row().key("project-search-status").w_full().gap(6.0).center_y()
            .child(text(format!("{}: {err}", crate::i18n::t("Invalid regex"))).font(UI_SMALL).color(p.danger))
    } else if ps.query.text.is_empty() {
        row().key("project-search-status").w_full()
            .child(text(crate::i18n::t("Type to search file contents in this project.")).font(UI_SMALL).color(p.faint))
    } else {
        let mut r = row().key("project-search-status").w_full().gap(6.0).center_y()
            .child(
                text(format!(
                    "{} · {}",
                    crate::i18n::tf("Files", &ps.results.len().to_string()),
                    crate::i18n::tf("Matches", &ps.match_count.to_string())
                ))
                .font(UI_SMALL)
                .color(p.muted),
            )
            .child(el().grow(1.0));
        if ps.truncated {
            r = r.child(text(crate::i18n::t("Results truncated")).font(UI_SMALL).color(p.warning));
        }
        r
    };

    let head = col()
        .key("project-search-head")
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .child(search_row)
        .child(toggles)
        .children(replace_row)
        .child(types_row)
        .child(status);

    let mut list = col().key("project-search-results").w_full().padding(8.0).gap(2.0);
    if ps.results.is_empty() && !ps.scanning && ps.error.is_none() && !ps.query.text.is_empty() {
        list = list.child(
            text(crate::i18n::t("No matches in project"))
                .font(UI_SMALL)
                .color(p.faint)
                .padding(8.0),
        );
    }
    let total_matches: usize = ps.results.iter().map(|f| f.matches.len()).sum();
    let mut rendered_matches = 0usize;
    'files: for (fi, file) in ps.results.iter().enumerate() {
        if rendered_matches >= ps.visible_limit && !file.matches.is_empty() {
            break;
        }
        let collapsed = ps.collapsed.contains(&file.rel);
        let rel = file.rel.clone();
        let count = file.matches.len();
        let mut header = row()
            .key(format!("project-search-file-{fi}"))
            .role("button")
            .label(rel.clone())
            .w_full()
            .h(26.0)
            .px(4.0)
            .gap(5.0)
            .center_y()
            .radius(5.0)
            .hover(p.hover.alpha(0.5))
            .hit()
            .on_press(move |s: &mut State| {
                if !s.project_search.collapsed.remove(&rel) {
                    s.project_search.collapsed.insert(rel.clone());
                }
                s.touch_chrome();
            })
            .child(text(if collapsed { "▸" } else { "▾" }).font(UI_SMALL).color(p.faint))
            .child(
                text(file.rel.clone())
                    .font(UI_SMALL)
                    .color(p.text)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate_fade(),
            )
            .child(text(count.to_string()).font(LABEL).color(p.faint));
        if ps.replace_open {
            let rel = file.rel.clone();
            header = header.child(
                row()
                    .key(format!("project-search-file-replace-{fi}"))
                    .role("button")
                    .label(crate::i18n::t("Replace all in this file"))
                    .help(crate::i18n::t("Replace all in this file"))
                    .w(22.0)
                    .h(22.0)
                    .justify_center()
                    .center_y()
                    .radius(4.0)
                    .hover(p.accent.alpha(0.16))
                    .hit()
                    .on_press(move |s: &mut State| request_replace_all(s, Some(rel.clone())))
                    .child(text("↻").font(UI_SMALL).color(p.accent)),
            );
        }
        list = list.child(header);
        if collapsed {
            continue;
        }
        for (mi, m) in file.matches.iter().enumerate() {
            if rendered_matches >= ps.visible_limit {
                break 'files;
            }
            rendered_matches += 1;
            let active = ps.active == Some((fi, mi));
            let line = m.line.clone();
            let mut snippet = text(line.clone()).font(CODE).color(if active { p.text } else { p.muted });
            if m.end_in_line > m.start_in_line && m.end_in_line <= line.len() {
                snippet = snippet.spans(vec![
                    Span::new(m.start_in_line, m.end_in_line).bg(p.accent.alpha(0.28), 1.0).color(p.text),
                ]);
            }
            list = list.child(
                row()
                    .key(format!("project-search-match-{fi}-{mi}"))
                    .role("button")
                    .label(format!("{} {}", m.line_number, m.line))
                    .w_full()
                    .h(24.0)
                    .pl(20.0)
                    .pr(4.0)
                    .gap(8.0)
                    .center_y()
                    .radius(4.0)
                    .fill(if active { p.row_active.alpha(0.5) } else { rune::Color::TRANSPARENT })
                    .hover(p.hover.alpha(0.45))
                    .hit()
                    .on_press(move |s: &mut State, tx: &mut Tx| open_match(s, fi, mi, tx))
                    .child(
                        text(m.line_number.to_string())
                            .font(LABEL)
                            .color(p.faint)
                            .w(34.0)
                            .shrink(),
                    )
                    .child(snippet.grow(1.0).shrink().min_w(0.0).truncate_fade()),
            );
        }
    }

    let show_more = (total_matches > rendered_matches).then(|| {
        let remaining = total_matches - rendered_matches;
        row()
            .key("project-search-show-more")
            .role("button")
            .label(crate::i18n::t("Show more matches"))
            .help(crate::i18n::t("Show more matches"))
            .w_full()
            .h(28.0)
            .center()
            .radius(5.0)
            .hover(p.hover)
            .hit()
            .on_press(|s: &mut State| {
                s.project_search.visible_limit = s
                    .project_search
                    .visible_limit
                    .saturating_add(crate::project_search::DEFAULT_VISIBLE_MATCHES);
                s.touch_chrome();
            })
            .child(
                text(format!("{} ({remaining})", crate::i18n::t("Show more matches")))
                    .font(UI_SMALL)
                    .color(p.muted),
            )
    });

    let scroller = session_view::scroller::scroller("project-search-scroll")
        .bar(session_view::scroller::Bar::ScrollView)
        .build::<State>(
            p,
            col().key("project-search-viewport").w_full().grow(1.0).shrink().min_h(0.0),
            list,
        );

    col()
        .key("project-search-panel")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(head)
        .child(scroller)
        .children(show_more)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn default_state_is_not_dirty() {
        let state = SearchState::default();
        assert_eq!(state.signature(), state.last_signature);
        assert!(!state.is_busy());
        assert!(!poll(&mut State::default(), 1.0));
    }

    #[test]
    fn type_filters_cover_extensions_and_globs() {
        let tokens = parse_type_tokens("rs, .ts, *.md, Dockerfile");
        assert_eq!(tokens, vec!["rs", "ts", "md", "dockerfile"]);
        assert!(file_type_matches("src/main.rs", &tokens));
        assert!(file_type_matches("src/app.ts", &tokens));
        assert!(file_type_matches("README.md", &tokens));
        assert!(file_type_matches("Dockerfile", &tokens));
        assert!(!file_type_matches("src/app.js", &tokens));
        assert!(file_type_matches("src/app.js", &parse_type_tokens("*.js")));
        assert!(file_type_matches("src/test/foo.test.ts", &parse_type_tokens("*.test.ts")));
        assert!(!file_type_matches("src/foo.ts", &parse_type_tokens("*.test.ts")));
        assert!(file_type_matches("anything.json", &[]));
    }

    #[test]
    fn line_matches_find_line_number_and_trimmed_snippet() {
        let matcher = Matcher::new("needle", Options::default()).unwrap();
        let text = "first\n    let needle = 1;\nlast needle";
        let mut truncated = false;
        let file = line_matches("a.rs", text, &matcher, &mut truncated).unwrap();
        assert_eq!(file.matches.len(), 2);
        assert_eq!(file.matches[0].line_number, 2);
        assert_eq!(file.matches[0].line, "let needle = 1;");
        assert_eq!(&file.matches[0].line[file.matches[0].start_in_line..file.matches[0].end_in_line], "needle");
        assert_eq!(file.matches[1].line_number, 3);
    }

    #[test]
    fn long_single_line_files_store_only_bounded_snippets() {
        let mut text = String::new();
        for index in 0..80 {
            text.push_str(&"a".repeat(20_000));
            text.push_str(&format!("needle{index}"));
        }
        let matcher = Matcher::new("needle", Options::default()).unwrap();
        let mut truncated = false;
        let file = line_matches("bundle.js", &text, &matcher, &mut truncated).unwrap();
        assert_eq!(file.matches.len(), 80);
        for m in &file.matches {
            assert!(m.line.len() <= 230, "snippet grew to {} bytes", m.line.len());
            assert!(m.end_in_line <= m.line.len() && m.start_in_line <= m.end_in_line);
            assert!(m.line.is_char_boundary(m.start_in_line) && m.line.is_char_boundary(m.end_in_line));
            assert_eq!(&m.line[m.start_in_line..m.end_in_line], "needle");
        }
        assert_eq!(file.matches[1].line_number, 1);
    }

    #[test]
    fn replace_current_changes_one_match_in_the_active_file() {
        let dir = std::env::temp_dir().join(format!("pi-rune-search-one-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "old one\nold two\n").unwrap();
        let mut state = State::default();
        state.cwd = Some(dir.display().to_string());
        state.project_search.query = TextEdit::new("old");
        state.project_search.replacement = TextEdit::new("new");
        scan_sync(&mut state);
        state.project_search.active = Some((0, 1));
        replace_current(&mut state);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "old one\nnew two\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_all_skips_dirty_open_files_and_writes_clean_ones() {
        let dir = std::env::temp_dir().join(format!("pi-rune-search-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "let old = 1;\nold();\n").unwrap();
        std::fs::write(dir.join("src/b.rs"), "let old = 2;\n").unwrap();
        std::fs::write(dir.join("src/c.js"), "old();\n").unwrap();
        let mut state = State::default();
        state.cwd = Some(dir.display().to_string());
        state.project_search.query = TextEdit::new("old");
        state.project_search.replacement = TextEdit::new("new");
        state.project_search.types = TextEdit::new("rs");
        state.project_search.last_signature = state.project_search.signature();
        state.project_search.dirty = true;
        state.project_search.due = 0.0;
        // Run the scan synchronously through the poll/worker loop.
        start_scan(&mut state);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while state.project_search.scanning && std::time::Instant::now() < deadline {
            poll(&mut state, 0.2);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!state.project_search.scanning);
        assert_eq!(state.project_search.results.len(), 2, "only .rs files are searched");
        // Opening a.rs with an unsaved edit makes replace skip it.
        let mut dirty = crate::file_viewer::FileView::load(&dir, "src/a.rs", &rune::ImageCache::new(Arc::new(|| {}))).unwrap();
        dirty.edit = TextEdit::new("unsaved edit");
        state.file_view = Some(dirty);
        replace_all(&mut state);
        assert_eq!(std::fs::read_to_string(dir.join("src/a.rs")).unwrap(), "let old = 1;\nold();\n");
        assert_eq!(std::fs::read_to_string(dir.join("src/b.rs")).unwrap(), "let new = 2;\n");
        assert_eq!(std::fs::read_to_string(dir.join("src/c.js")).unwrap(), "old();\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
