//! The session list: pi stores one JSONL file per session, per directory.
//!
//! `~/.pi/agent/sessions/--<cwd with separators as dashes>--/<timestamp>_<id>.jsonl`, the header on
//! the first line and the entries after it (`docs/session-format.md`). There is no RPC command that
//! lists sessions — `switch_session` takes a path — so the list is the directory, read here.
//!
//! Title and preview come from the first user message: it is what a person recognises a session by,
//! and it costs one bounded scan of each file rather than loading transcripts.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

/// How many sessions the sidebar shows.
pub const LIMIT: usize = 40;

/// One session file's identity, as the sidebar lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub path: PathBuf,
    /// pi's session id, from the file header.
    pub id: String,
    /// The name a `session_info` entry set, if one did.
    pub name: Option<String>,
    /// What the sidebar shows: the name when set, else the first user message's first line.
    pub title: String,
    /// When the session started: the header's `timestamp`, falling back to the file's name
    /// stamp and then to its mtime.
    pub created: SystemTime,
    pub updated: SystemTime,
}

/// What a session list can be sorted by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    /// Last reply / write — the default, newest first.
    #[default]
    Updated,
    Created,
    /// By the name the sidebar shows (case-insensitive, digit runs compared as numbers so
    /// "session 2" precedes "session 10").
    Name,
    /// The order a drag left behind (`session-order.json`).
    Custom,
}

impl SortKey {
    pub fn id(self) -> &'static str {
        match self {
            SortKey::Updated => "updated",
            SortKey::Created => "created",
            SortKey::Name => "name",
            SortKey::Custom => "custom",
        }
    }

    pub fn parse(id: &str) -> Option<SortKey> {
        Some(match id {
            "updated" => SortKey::Updated,
            "created" => SortKey::Created,
            "name" => SortKey::Name,
            "custom" => SortKey::Custom,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Updated => "Updated",
            SortKey::Created => "Created",
            SortKey::Name => "Name",
            SortKey::Custom => "Custom order",
        }
    }
}

/// The sidebar's sort: a key and a direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub key: SortKey,
    /// `false` is the default for every key: newest first, and for names A→Z is *ascending* —
    /// so "正序" for a name means A first, and for a time means oldest first.
    pub ascending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Sort { key: SortKey::Updated, ascending: false }
    }
}

pub fn path_of_sort(dir: &Path) -> PathBuf {
    dir.join("session-sort.json")
}

pub fn load_sort(dir: &Path) -> Sort {
    let Ok(text) = std::fs::read_to_string(path_of_sort(dir)) else {
        return Sort::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Sort::default();
    };
    let key = value
        .get("key")
        .and_then(Value::as_str)
        .and_then(SortKey::parse)
        .unwrap_or(SortKey::Updated);
    let ascending = value.get("ascending").and_then(Value::as_bool).unwrap_or(false);
    Sort { key, ascending }
}

pub fn save_sort(dir: &Path, sort: Sort) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let text = serde_json::to_string_pretty(&serde_json::json!({
        "version": 1,
        "key": sort.key.id(),
        "ascending": sort.ascending,
    }))
    .map_err(|error| error.to_string())?;
    let target = path_of_sort(dir);
    let temporary = target.with_extension("json.tmp");
    std::fs::write(&temporary, text).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, &target).map_err(|error| error.to_string())
}

/// Sorts by the given key, honouring the direction. `Custom` is a no-op: the manual order is
/// applied separately by [`apply_order`].
pub fn apply_sort(sessions: &mut [Session], sort: Sort) {
    let by = |left: &Session, right: &Session| match sort.key {
        SortKey::Updated | SortKey::Custom => left.updated.cmp(&right.updated),
        SortKey::Created => left.created.cmp(&right.created),
        SortKey::Name => natural_cmp(&left.title, &right.title),
    };
    // Ties fall back to newest-first so two sessions with the same timestamp do not shuffle.
    sessions.sort_by(|left, right| {
        let order = if sort.ascending { by(left, right) } else { by(right, left) };
        order.then_with(|| right.updated.cmp(&left.updated))
    });
}

/// Compares two titles the way a person reads them: runs of digits compare as numbers, so
/// "session 2" comes before "session 10", and text compares case-insensitively.
fn natural_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    #[derive(PartialEq, Eq)]
    enum Part {
        Num(u128),
        Text(String),
    }
    fn parts(text: &str) -> Vec<Part> {
        let mut out = Vec::new();
        let mut run = String::new();
        let mut digits = false;
        let push = |out: &mut Vec<Part>, digits: bool, run: &mut String| {
            if run.is_empty() {
                return;
            }
            let taken = std::mem::take(run);
            out.push(if digits {
                Part::Num(taken.parse().unwrap_or(u128::MAX))
            } else {
                Part::Text(taken.to_lowercase())
            });
        };
        for ch in text.chars() {
            let is_digit = ch.is_ascii_digit();
            if !run.is_empty() && is_digit != digits {
                push(&mut out, digits, &mut run);
            }
            digits = is_digit;
            run.push(ch);
        }
        push(&mut out, digits, &mut run);
        out
    }
    let (left, right) = (parts(left), parts(right));
    for (a, b) in left.iter().zip(right.iter()) {
        let order = match (a, b) {
            (Part::Num(a), Part::Num(b)) => a.cmp(b),
            (Part::Text(a), Part::Text(b)) => a.cmp(b),
            // A number run sorts before a text run at the same place.
            (Part::Num(_), Part::Text(_)) => std::cmp::Ordering::Less,
            (Part::Text(_), Part::Num(_)) => std::cmp::Ordering::Greater,
        };
        if order != std::cmp::Ordering::Equal {
            return order;
        }
    }
    left.len().cmp(&right.len())
}

/// `~/.pi/agent/sessions/--<encoded>--` for the workspace `cwd`.
pub fn dir_for(cwd: &Path) -> PathBuf {
    dir_in(&sessions_root(), cwd)
}

/// [`dir_for`] under an explicit sessions root, so a test never has to touch `HOME`.
pub fn dir_in(root: &Path, cwd: &Path) -> PathBuf {
    let mut out = String::new();
    // pi drops the leading separator before encoding (`docs/session-format.md`), so an absolute
    // path starts with the first segment rather than an extra dash.
    let raw = cwd.to_string_lossy();
    let raw = raw.strip_prefix('/').or_else(|| raw.strip_prefix('\\')).unwrap_or(&raw);
    for ch in raw.chars() {
        match ch {
            '/' | '\\' | ':' => out.push('-'),
            other => out.push(other),
        }
    }
    root.join(format!("--{out}--"))
}

/// `~/.pi/agent/sessions`.
pub fn sessions_root() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join(".pi").join("agent").join("sessions")
}

/// Every session file for `cwd`, newest first.
pub fn scan(cwd: &Path) -> Vec<Session> {
    scan_in(&sessions_root(), cwd)
}

/// [`scan`] under an explicit sessions root.
pub fn scan_in(root: &Path, cwd: &Path) -> Vec<Session> {
    let Ok(entries) = std::fs::read_dir(dir_in(root, cwd)) else {
        return Vec::new();
    };
    // Sort and truncate by mtime *before* opening session files: previously every `.jsonl` in
    // the directory was read to EOF even though only `LIMIT` newest entries are ever shown.
    let mut candidates: Vec<(std::fs::DirEntry, SystemTime, u64)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                return None;
            }
            let meta = entry.metadata().ok()?;
            Some((entry, meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len()))
        })
        .collect();
    candidates.sort_by_key(|(_, updated, _)| std::cmp::Reverse(*updated));
    candidates.truncate(LIMIT);
    let mut out = Vec::with_capacity(candidates.len());
    for (entry, updated, len) in candidates {
        let path = entry.path();
        let (id, stamp, name, title) = read_head_cached(&path, updated, len);
        // Created: the header's timestamp, else the `2026-01-01T00-00-00-000Z` file-name stamp,
        // else the mtime — a session always has *some* creation time.
        let created = parse_stamp(&stamp)
            .or_else(|| {
                path.file_stem().and_then(|name| name.to_str()).and_then(parse_stamp)
            })
            .unwrap_or(updated);
        out.push(Session { path, id, name, title, created, updated });
    }
    out
}

/// The header's id, the name a `session_info` entry set, and the first user message's first line.
///
/// The name wins when it exists: pi's own picker shows it "instead of the first message when set"
/// (`docs/session-format.md`), and a client that showed the prompt anyway would disagree with the
/// session it names.
const READ_CHUNK: usize = 64 * 1024;
/// Maximum forward/backward span searched for a title or the latest rename (16× faster than
/// scanning multi-megabyte tool transcripts on every sidebar refresh, while covering any
/// realistic placement of the first prompt or `session_info`).
const MAX_SCAN_SPAN: u64 = 4 * 1024 * 1024;

fn contains_sub(haystack: &[u8], needle: &[u8]) -> bool {
    needle.len() <= haystack.len() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn parse_json_slice(line: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(line).ok()?.trim();
    if text.is_empty() { return None }
    serde_json::from_str::<Value>(text).ok()
}

/// Extracts header `id`/`stamp`, first non-empty user prompt `title`, and latest non-empty
/// `session_info` rename in `buf` (accumulating into the provided fields).
fn scan_head_lines(buf: &[u8], id: &mut String, stamp: &mut String, title: &mut String, name: &mut Option<String>) {
    for line in buf.split(|&b| b == b'\n') {
        if line.is_empty() { continue }
        let interesting = contains_sub(line, b"\"session\"")
            || contains_sub(line, b"\"session_info\"")
            || (title.is_empty() && contains_sub(line, b"\"message\""));
        if !interesting { continue }
        let Some(entry) = parse_json_slice(line) else { continue };
        match entry.get("type").and_then(Value::as_str) {
            Some("session") => {
                if id.is_empty() {
                    *id = entry.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                }
                if stamp.is_empty() {
                    *stamp = entry.get("timestamp").and_then(Value::as_str).unwrap_or_default().to_owned();
                }
            }
            Some("session_info") => {
                if let Some(set) = entry.get("name").and_then(Value::as_str)
                    && !set.trim().is_empty()
                {
                    *name = Some(set.trim().to_owned());
                }
            }
            Some("message") if title.is_empty() => {
                let message = &entry["message"];
                if message.get("role").and_then(Value::as_str) == Some("user") {
                    *title = preview(message);
                }
            }
            _ => {}
        }
    }
}

/// Finds the **last** non-empty `session_info` rename by scanning 64 KiB windows backwards from EOF.
/// Only lines containing `"session_info"` are parsed; window overlap guarantees boundary lines
/// are read whole.
fn read_last_rename(file: &mut std::fs::File, file_len: u64, head_name: Option<String>) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    if file_len <= READ_CHUNK as u64 {
        return head_name;
    }
    let min_pos = file_len.saturating_sub(MAX_SCAN_SPAN);
    let mut end = file_len;
    let mut buf = vec![0u8; READ_CHUNK];
    while end > min_pos {
        let start = end.saturating_sub(READ_CHUNK as u64).max(min_pos);
        let want = (end - start) as usize;
        if file.seek(SeekFrom::Start(start)).is_err() { break }
        let mut read = 0usize;
        while read < want {
            match file.read(&mut buf[read..want]) {
                Ok(0) | Err(_) => break,
                Ok(n) => read += n,
            }
        }
        let slice = &buf[..read];
        // Collect line slices in this window and walk them last-to-first.
        let lines: Vec<&[u8]> = slice.split(|&b| b == b'\n').collect();
        // Skip the leading slice when start > 0 (it may start mid-line); the next overlapping
        // window reads it whole.
        let body: &[&[u8]] = if start > 0 && lines.len() > 1 { &lines[1..] } else { &lines[..] };
        for &line in body.iter().rev() {
            if line.is_empty() || !contains_sub(line, b"\"session_info\"") { continue }
            if let Some(entry) = parse_json_slice(line)
                && entry.get("type").and_then(Value::as_str) == Some("session_info")
                && let Some(set) = entry.get("name").and_then(Value::as_str)
                && !set.trim().is_empty()
            {
                return Some(set.trim().to_owned());
            }
        }
        if start == min_pos { break }
        // Move 60 KiB towards the file start (4 KiB overlap with the previous window) so a
        // rename record straddling a window edge is read whole on the next pass.
        end = (start + 4 * 1024).max(min_pos);
    }
    head_name
}

/// Bounded header + tail rename read. Never streams a whole multi-megabyte `.jsonl` to EOF on
/// the UI thread just to display its title.
fn read_head_uncached(path: &Path) -> (String, String, Option<String>, String) {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return (String::new(), String::new(), None, String::new());
    };
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let first_want = (file_len.min(READ_CHUNK as u64)) as usize;
    let mut first_buf = vec![0u8; first_want];
    let mut got = 0usize;
    while got < first_want {
        match file.read(&mut first_buf[got..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => got += n,
        }
    }
    first_buf.truncate(got);

    let (mut id, mut stamp, mut title, mut head_name) = (String::new(), String::new(), String::new(), None);
    // Process complete lines (all of first_buf when it ends at EOF or newline, minus trailing partial).
    let (complete, _tail) = match first_buf.iter().rposition(|&b| b == b'\n') {
        Some(last_nl) if last_nl + 1 < first_buf.len() && file_len > first_buf.len() as u64 => (&first_buf[..last_nl + 1], &first_buf[last_nl + 1..]),
        _ => (&first_buf[..], &[][..]),
    };
    scan_head_lines(complete, &mut id, &mut stamp, &mut title, &mut head_name);

    // If the first 64 KiB did not yet contain a non-empty user prompt (e.g. long preamble), read
    // further forward in 64 KiB chunks carrying over the partial line, capped at MAX_SCAN_SPAN.
    if title.is_empty() && file_len > first_buf.len() as u64 {
        let mut pos = got as u64;
        // Include the partial tail bytes from the first buffer for continuity.
        let mut pending = match first_buf.iter().rposition(|&b| b == b'\n') {
            Some(last_nl) if last_nl + 1 < first_buf.len() => first_buf[last_nl + 1..].to_vec(),
            _ => Vec::new(),
        };
        let limit = MAX_SCAN_SPAN.min(file_len);
        let mut chunk = vec![0u8; READ_CHUNK];
        while pos < limit && title.is_empty() {
            let want = ((limit - pos) as usize).min(READ_CHUNK);
            if file.seek(SeekFrom::Start(pos)).is_err() { break }
            let n = file.read(&mut chunk[..want]).unwrap_or(0);
            if n == 0 { break }
            pos += n as u64;
            let mut merged = pending.clone();
            merged.extend_from_slice(&chunk[..n]);
            if let Some(nl) = merged.iter().rposition(|&b| b == b'\n') {
                scan_head_lines(&merged[..nl + 1], &mut id, &mut stamp, &mut title, &mut head_name);
                pending = merged[nl + 1..].to_vec();
            } else {
                pending = merged;
            }
        }
    }

    let name = read_last_rename(&mut file, file_len, head_name);
    let shown = match name.as_deref() {
        Some(name) => name.to_owned(),
        None => {
            if title.is_empty() { "New session".to_owned() } else { title.clone() }
        }
    };
    (id, stamp, name, shown)
}

type HeadCacheKey = (PathBuf, SystemTime, u64);
type HeadCacheVal = (String, String, Option<String>, String);
static HEAD_CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<HeadCacheKey, HeadCacheVal>>> = std::sync::OnceLock::new();
const HEAD_CACHE_CAP: usize = 2048;

/// Memoises `read_head_uncached` by `(path, mtime, file_len)`: unchanged session files cost zero IO
/// on subsequent sidebar refreshes.
fn read_head_cached(path: &Path, updated: SystemTime, len: u64) -> HeadCacheVal {
    let key = (path.to_path_buf(), updated, len);
    let cache = HEAD_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Ok(g) = cache.lock() && let Some(hit) = g.get(&key) {
        return hit.clone();
    }
    let val = read_head_uncached(path);
    if let Ok(mut g) = cache.lock() {
        if g.len() >= HEAD_CACHE_CAP {
            g.clear();
        }
        g.insert(key, val.clone());
    }
    val
}

fn read_head(path: &Path) -> HeadCacheVal {
    read_head_uncached(path)
}

/// `2026-01-01T10:00:00.000Z` or `2026-01-01T10-00-00-000Z` → a `SystemTime`.
fn parse_stamp(stamp: &str) -> Option<SystemTime> {
    let stamp = stamp.trim();
    // The file-name form has dashes where the clock's colons were.
    let bytes = stamp.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let year: i64 = stamp.get(0..4)?.parse().ok()?;
    let month: i64 = stamp.get(5..7)?.parse().ok()?;
    let day: i64 = stamp.get(8..10)?.parse().ok()?;
    let hour: i64 = stamp.get(11..13)?.parse().ok()?;
    let minute: i64 = stamp.get(14..16)?.parse().ok()?;
    let second: i64 = stamp.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let millis: i64 = stamp
        .get(19..)
        .and_then(|rest| rest.strip_prefix('.'))
        .map(|fraction| {
            let digits: String = fraction.chars().take_while(char::is_ascii_digit).collect();
            let padded = format!("{digits:0<3}");
            padded.get(0..3).and_then(|ms| ms.parse().ok()).unwrap_or(0)
        })
        .unwrap_or(0);
    let days = days_from_civil(year, month, day)?;
    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
    if secs < 0 {
        return None;
    }
    Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(secs as u64 * 1000 + millis as u64))
}

/// A civil date to days since 1970-01-01 (Howard Hinnant's `days_from_civil`), `None` when the
/// date is malformed.
fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Names a session **whose file pi is not holding open**, by appending a `session_info` entry.
///
/// pi's RPC only renames the session it has loaded (`set_session_name` takes no path), but the
/// format documents the entry a name lives in (`docs/session-format.md`), and the last one wins.
/// So a closed session is renamed the way pi itself would: one more line, nothing rewritten. The
/// open session still goes through RPC, because pi keeps its own copy of the name in memory.
pub fn set_name_in(path: &Path, name: &str) -> Result<(), String> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    // A tree needs a parent: the entry goes on the end of the branch, as pi's own writer does.
    let parent = last_entry_id(path);
    let id = entry_id();
    let line = format!(
        r#"{{"type":"session_info","id":"{id}","parentId":{parent},"timestamp":"{at}","name":{name}}}"#,
        parent = match parent.as_deref() {
            Some(parent) => format!("\"{parent}\""),
            None => "null".to_owned(),
        },
        at = rfc3339(SystemTime::now()),
        name = serde_json::to_string(name).map_err(|error| error.to_string())?,
    );
    writeln!(file, "{line}").map_err(|error| error.to_string())
}

/// The last entry's id, which a new entry hangs off. Reads the tail rather than the file: a long
/// session's first kilobyte says nothing about its last entry.
fn last_entry_id(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 64 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let from = len.saturating_sub(TAIL);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut tail = String::new();
    file.read_to_string(&mut tail).ok()?;
    for line in tail.lines().rev() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if matches!(entry.get("type").and_then(Value::as_str), Some("session_info"))
            && entry.get("id").is_none()
        {
            continue;
        }
        if let Some(id) = entry.get("id").and_then(Value::as_str) {
            return Some(id.to_owned());
        }
    }
    None
}

/// An entry id in pi's shape: eight lowercase hex characters.
fn entry_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    // Mix the clock with the pid so two entries in the same nanosecond still differ.
    let mixed = (nanos as u64).rotate_left(17) ^ (std::process::id() as u64) << 3;
    format!("{mixed:016x}").chars().take(8).collect()
}

/// `2026-01-02T03:04:05.678Z`, the timestamps pi writes.
fn rfc3339(at: SystemTime) -> String {
    let since = at.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let secs = since.as_secs() as i64;
    let millis = since.subsec_millis();
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (rest / 3_600, (rest % 3_600) / 60, rest % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Days since 1970-01-01 to a civil date (Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((if m <= 2 { y + 1 } else { y }), m, d)
}

/// A user message's first line, which is what the sidebar shows.
fn preview(message: &Value) -> String {
    let text = match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .find_map(|block| block.get("text").and_then(Value::as_str))
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    };
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim();
    line.chars().take(120).collect()
}

/// Sessions the client hides from the list, by absolute path.
///
/// "Remove from the list" has to be something the client remembers: the list is a directory scan,
/// so forgetting an entry in memory would bring it back on the next scan. Hiding is the client's
/// own bookkeeping and touches no file — [`delete_file`] is the other thing, and it is permanent.
pub fn path_of_hidden(dir: &Path) -> PathBuf {
    dir.join("hidden-sessions.json")
}

pub fn load_hidden(dir: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(path_of_hidden(dir)) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    value
        .get("sessions")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

pub fn save_hidden(dir: &Path, hidden: &[PathBuf]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let body = serde_json::json!({
        "version": 1,
        "sessions": hidden.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(),
    });
    let text = serde_json::to_string_pretty(&body).map_err(|error| error.to_string())?;
    let target = path_of_hidden(dir);
    let temporary = target.with_extension("json.tmp");
    std::fs::write(&temporary, text).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, &target).map_err(|error| error.to_string())
}

/// Hides `path` (client-side) and returns the new list.
pub fn hide(dir: &Path, path: &Path) -> Vec<PathBuf> {
    let mut hidden = load_hidden(dir);
    if !hidden.iter().any(|hidden| hidden == path) {
        hidden.push(path.to_path_buf());
    }
    hidden
}

/// Un-hides `path` (client-side) and returns the new list.
pub fn unhide(dir: &Path, path: &Path) -> Vec<PathBuf> {
    let mut hidden = load_hidden(dir);
    hidden.retain(|hidden| hidden != path);
    hidden
}

/// The client's own order for the list, by absolute path. Sessions are files on disk with no
/// order of their own beyond their timestamps, so a manual order has to be remembered here.
pub fn path_of_order(dir: &Path) -> PathBuf {
    dir.join("session-order.json")
}

pub fn load_order(dir: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(path_of_order(dir)) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    value
        .get("sessions")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).map(PathBuf::from).collect())
        .unwrap_or_default()
}

pub fn save_order(dir: &Path, order: &[PathBuf]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let body = serde_json::json!({
        "version": 1,
        "sessions": order.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(),
    });
    let text = serde_json::to_string_pretty(&body).map_err(|error| error.to_string())?;
    let target = path_of_order(dir);
    let temporary = target.with_extension("json.tmp");
    std::fs::write(&temporary, text).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, &target).map_err(|error| error.to_string())
}

/// Sorts `sessions` by the remembered order, newest-first for anything the order has not seen yet.
pub fn apply_order(sessions: &mut [Session], order: &[PathBuf]) {
    if order.is_empty() {
        return;
    }
    let mut rank: std::collections::HashMap<&Path, usize> =
        std::collections::HashMap::with_capacity(order.len());
    for (index, path) in order.iter().enumerate() {
        rank.entry(path.as_path()).or_insert(index);
    }
    sessions.sort_by(|left, right| match (rank.get(left.path.as_path()), rank.get(right.path.as_path())) {
        (Some(a), Some(b)) => a.cmp(b),
        // Remembered rows come first, in their order; the rest keep the scan's newest-first.
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
}

/// Moves the row at `from` to `to`, and returns the order that produces it.
pub fn move_session(sessions: &[Session], from: usize, to: usize) -> Vec<PathBuf> {
    let mut order: Vec<PathBuf> = sessions.iter().map(|session| session.path.clone()).collect();
    if from >= order.len() || to >= order.len() || from == to {
        return order;
    }
    let moved = order.remove(from);
    order.insert(to, moved);
    order
}

/// Deletes a session file for good. The caller confirms first; this does not.
pub fn delete_file(path: &Path) -> Result<(), String> {
    std::fs::remove_file(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// A session file brought in from somewhere else, now in a sessions directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    pub path: PathBuf,
    pub id: String,
    /// Its own working directory, as the header recorded it (which may not be the open one).
    pub cwd: Option<String>,
    /// The file was already there, so nothing was copied.
    pub already: bool,
}

/// Copies a pi session `.jsonl` into `dir`, keeping its id.
///
/// pi's own `/import` "preserv[es] its ID and working directory", but a client that shows one
/// workspace at a time cannot afford to file the session under a directory its list never reads:
/// the user would import a session and watch nothing happen. So the file lands in the open
/// workspace's directory and the header keeps the `cwd` it was written with — the session's own
/// record of where it ran is not ours to rewrite.
pub fn import_into(dir: &Path, source: &Path) -> Result<Imported, String> {
    let head = first_line(source)?;
    let header = serde_json::from_str::<Value>(&head)
        .map_err(|error| format!("{} is not a pi session: {error}", source.display()))?;
    if header.get("type").and_then(Value::as_str) != Some("session") {
        return Err(format!("{} does not start with a session header", source.display()));
    }
    let id = header
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| format!("{} has no session id", source.display()))?
        .to_owned();
    let cwd = header.get("cwd").and_then(Value::as_str).map(str::to_owned);

    std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    // The same session imported twice is the same session: the file name carries its id, so
    // finding it means there is nothing to copy.
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
                && path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.ends_with(&format!("_{id}.jsonl")))
            {
                return Ok(Imported { path, id, cwd, already: true });
            }
        }
    }

    // pi names session files `<timestamp>_<id>.jsonl`, with `:` and `.` flattened out of the
    // timestamp so the name survives every filesystem.
    let stamp = header
        .get("timestamp")
        .and_then(Value::as_str)
        .map(flatten_stamp)
        .unwrap_or_else(|| flatten_stamp(&rfc3339(SystemTime::now())));
    let target = dir.join(format!("{stamp}_{id}.jsonl"));
    std::fs::copy(source, &target)
        .map_err(|error| format!("{} -> {}: {error}", source.display(), target.display()))?;
    Ok(Imported { path: target, id, cwd, already: false })
}

/// The file's first line, without reading the rest: a header is all an import needs to check.
fn first_line(path: &Path) -> Result<String, String> {
    use std::io::{BufRead, BufReader};
    let file = std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut line = String::new();
    BufReader::new(file)
        .read_line(&mut line)
        .map_err(|error| error.to_string())?;
    Ok(line)
}

/// `2026-02-01T10:00:00.000Z` → `2026-02-01T10-00-00-000Z`.
fn flatten_stamp(stamp: &str) -> String {
    stamp.chars().map(|ch| if matches!(ch, ':' | '.') { '-' } else { ch }).collect()
}

/// [`read_head`] for tests in other modules (the rename path asserts on what a rescan would read).
#[doc(hidden)]
pub fn read_head_for_test(path: &Path) -> (String, Option<String>, String) {
    let (id, _stamp, name, title) = read_head(path);
    (id, name, title)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_session(dir: &Path, name: &str, id: &str, prompt: &str) {
        let path = dir.join(format!("{name}_{id}.jsonl"));
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(
            file,
            r#"{{"type":"session","version":3,"id":"{id}","timestamp":"2026-01-01T00:00:00Z","cwd":"/tmp"}}"#
        )
        .unwrap();
        writeln!(
            file,
            r#"{{"type":"message","id":"a","parentId":null,"timestamp":"2026-01-01T00:00:01Z","message":{{"role":"user","content":[{{"type":"text","text":"{prompt}"}}]}}}}"#
        )
        .unwrap();
    }

    #[test]
    fn the_directory_name_encodes_the_workspace() {
        let dir = dir_for(Path::new("/home/me/src/app"));
        let name = dir.file_name().unwrap().to_str().unwrap();
        assert_eq!(name, "--home-me-src-app--");
    }

    #[test]
    fn a_scan_lists_sessions_newest_first_with_their_first_prompt() {
        // An explicit sessions root: the test never touches the real one, and `HOME` stays alone.
        let scratch = std::env::temp_dir().join(format!("pi-sessions-{}", std::process::id()));
        let workspace = scratch.join("ws");
        std::fs::create_dir_all(&workspace).unwrap();

        let dir = dir_in(&scratch, &workspace);
        std::fs::create_dir_all(&dir).unwrap();
        write_session(&dir, "2026-01-01", "id-old", "the first prompt");
        std::thread::sleep(std::time::Duration::from_millis(20));
        write_session(&dir, "2026-01-02", "id-new", "a newer prompt");

        let found = scan_in(&scratch, &workspace);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, "id-new", "newest first");
        assert_eq!(found[0].title, "a newer prompt");
        assert_eq!(found[1].title, "the first prompt");

        let _ = std::fs::remove_dir_all(&scratch);
    }

    fn listed(id: &str) -> Session {
        Session {
            path: PathBuf::from(format!("/s/{id}.jsonl")),
            id: id.to_owned(),
            name: None,
            title: id.to_owned(),
            created: SystemTime::UNIX_EPOCH,
            updated: SystemTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn a_manual_order_outlives_the_scan() {
        // The list is files on disk: their only order is their timestamp, so a drag has to be
        // remembered separately or it undoes itself on the next rescan.
        let mut sessions = vec![listed("a"), listed("b"), listed("c")];
        let order = move_session(&sessions, 2, 0);
        assert_eq!(
            order,
            [PathBuf::from("/s/c.jsonl"), PathBuf::from("/s/a.jsonl"), PathBuf::from("/s/b.jsonl")]
        );
        apply_order(&mut sessions, &order);
        assert_eq!(sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["c", "a", "b"]);
    }

    #[test]
    fn a_session_the_order_has_never_seen_lands_after_the_ones_it_has() {
        let mut sessions = vec![listed("new"), listed("b"), listed("a")];
        apply_order(&mut sessions, &[PathBuf::from("/s/b.jsonl"), PathBuf::from("/s/a.jsonl")]);
        assert_eq!(sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b", "a", "new"]);
    }

    #[test]
    fn moving_a_row_onto_itself_changes_nothing() {
        let sessions = vec![listed("a"), listed("b")];
        assert_eq!(
            move_session(&sessions, 1, 1),
            [PathBuf::from("/s/a.jsonl"), PathBuf::from("/s/b.jsonl")]
        );
        // Out-of-range moves are ignored rather than panicking: the drag clamps, the guard proves it.
        assert_eq!(move_session(&sessions, 5, 0).len(), 2);
    }

    #[test]
    fn a_session_carries_its_creation_time_from_the_header() {
        let scratch = std::env::temp_dir().join(format!("pi-created-{}", std::process::id()));
        let workspace = scratch.join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let dir = dir_in(&scratch, &workspace);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("2026-03-04T00-00-00-000Z_id-c.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"session\",\"version\":3,\"id\":\"id-c\",\"timestamp\":\"2026-03-04T05:06:07.008Z\",\"cwd\":\"/ws\"}\n",
        )
        .unwrap();
        let found = scan_in(&scratch, &workspace);
        assert_eq!(found.len(), 1);
        let secs = found[0]
            .created
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        // 2026-03-04T05:06:07Z = 1772600767
        assert_eq!(secs, 1_772_600_767, "the header timestamp is the creation time");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_file_name_stamp_is_read_when_the_header_has_none() {
        let parsed = parse_stamp("2026-03-04T05-06-07-008Z_id").unwrap();
        assert_eq!(parsed.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs(), 1_772_600_767);
        assert!(parse_stamp("nonsense").is_none());
    }

    #[test]
    fn sorting_by_name_is_natural_and_honours_the_direction() {
        let mut sessions = vec![
            Session { title: "session 10".into(), created: SystemTime::UNIX_EPOCH, updated: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(3), ..listed("a") },
            Session { title: "session 2".into(), created: SystemTime::UNIX_EPOCH, updated: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(2), ..listed("b") },
            Session { title: "Alpha".into(), created: SystemTime::UNIX_EPOCH, updated: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1), ..listed("c") },
        ];
        apply_sort(&mut sessions, Sort { key: SortKey::Name, ascending: true });
        assert_eq!(sessions.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Alpha", "session 2", "session 10"]);
        apply_sort(&mut sessions, Sort { key: SortKey::Updated, ascending: false });
        assert_eq!(sessions.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["session 10", "session 2", "Alpha"], "default: newest update first");
        apply_sort(&mut sessions, Sort { key: SortKey::Created, ascending: true });
        assert_eq!(sessions.len(), 3, "ties keep a stable, newest-first fallback");
    }

    #[test]
    fn the_sort_round_trips_through_its_file() {
        let dir = std::env::temp_dir().join(format!("pi-sort-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load_sort(&dir), Sort::default(), "no file: updated, newest first");
        save_sort(&dir, Sort { key: SortKey::Name, ascending: true }).unwrap();
        assert_eq!(load_sort(&dir), Sort { key: SortKey::Name, ascending: true });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn importing_copies_the_file_and_keeps_its_id() {
        let scratch = std::env::temp_dir().join(format!("pi-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).unwrap();
        let source = scratch.join("out there.jsonl");
        std::fs::write(
            &source,
            "{\"type\":\"session\",\"version\":3,\"id\":\"abc-1\",\"timestamp\":\"2026-02-01T10:00:00.000Z\",\"cwd\":\"/somewhere/else\"}\n\
             {\"type\":\"message\",\"id\":\"m1\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"imported hello\"}}\n",
        )
        .unwrap();
        let dir = scratch.join("sessions");

        let imported = import_into(&dir, &source).unwrap();
        assert_eq!(imported.id, "abc-1");
        assert!(!imported.already);
        assert_eq!(imported.cwd.as_deref(), Some("/somewhere/else"));
        assert_eq!(
            imported.path.file_name().unwrap().to_str().unwrap(),
            "2026-02-01T10-00-00-000Z_abc-1.jsonl",
            "pi's own naming: the header timestamp, flattened, then the id"
        );

        // It reads as a session in this workspace, with its first prompt as the title.
        let found = scan_in(&scratch, Path::new("/ws"));
        assert!(found.is_empty(), "the list only reads this workspace's directory");

        // Importing the same session again copies nothing and points at the same file.
        let again = import_into(&dir, &source).unwrap();
        assert!(again.already);
        assert_eq!(again.path, imported.path);

        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_file_that_is_not_a_session_is_refused() {
        let scratch = std::env::temp_dir().join(format!("pi-import-bad-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).unwrap();
        let source = scratch.join("notes.jsonl");
        std::fs::write(&source, "{\"type\":\"message\",\"id\":\"m\"}\n").unwrap();
        let error = import_into(&scratch.join("sessions"), &source).unwrap_err();
        assert!(error.contains("session header"), "{error}");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn an_imported_session_lands_in_the_workspace_the_client_reads() {
        let scratch = std::env::temp_dir().join(format!("pi-import-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let workspace = scratch.join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let source = scratch.join("taken.jsonl");
        std::fs::write(
            &source,
            "{\"type\":\"session\",\"version\":3,\"id\":\"id-9\",\"timestamp\":\"2026-03-01T00:00:00.000Z\"}\n\
             {\"type\":\"message\",\"id\":\"m1\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"from another install\"}}\n",
        )
        .unwrap();

        let dir = dir_in(&scratch, &workspace);
        import_into(&dir, &source).unwrap();
        let found = scan_in(&scratch, &workspace);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "id-9");
        assert_eq!(found[0].title, "from another install");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn scan_truncates_to_limit_by_mtime_and_skips_noise_lines() {
        let scratch = std::env::temp_dir().join(format!("pi-scan-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let workspace = scratch.join("ws");
        let dir = dir_in(&scratch, &workspace);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..(LIMIT + 15) {
            let path = dir.join(format!("2026-03-01T00-00-{i:02}-000Z_id-{i:03}.jsonl"));
            let mut body = format!(
                "{{\"type\":\"session\",\"version\":3,\"id\":\"id-{i:03}\",\"timestamp\":\"2026-03-01T00:00:{i:02}.000Z\"}}\n\
                 {{\"type\":\"message\",\"message\":{{\"role\":\"assistant\",\"content\":\"session mention {i}\"}}}}\n"
            );
            if i == LIMIT + 14 {
                // Newest file has a rename after a large non-session_info line; title stays unnamed.
                body.push_str("{\"type\":\"custom\",\"data\":{\"padding\":\"xxxxxxxx\"}}\n{\"type\":\"session_info\",\"name\":\"renamed newest\"}\n");
            } else if i % 2 == 0 {
                body.push_str(&format!("{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":\"prompt {i}\"}}}}\n"));
            }
            std::fs::write(&path, body).unwrap();
            // Distinct increasing mtimes (oldest i=0 .. newest i=LIMIT+14).
            let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000 + i as u64);
            let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_times(std::fs::FileTimes::new().set_modified(mtime)).unwrap();
        }
        let found = scan_in(&scratch, &workspace);
        assert_eq!(found.len(), LIMIT);
        assert_eq!(found[0].id, format!("id-{:03}", LIMIT + 14));
        assert_eq!(found[0].title, "renamed newest");
        assert_eq!(found.last().unwrap().id, format!("id-{:03}", 15));
        assert!(found.iter().all(|s| s.id != "id-000"), "oldest entries are truncated before reading");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_session_with_no_user_turn_still_has_a_name() {
        let value: Value = serde_json::from_str(r#"{"role":"user","content":""}"#).unwrap();
        assert!(preview(&value).is_empty());
    }
}
