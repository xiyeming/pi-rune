//! Shared lightweight definition locator for code references in assistant replies.
//!
//! Used by both the desktop's background symbol worker (local workspaces) and `pi-rune-server`'s
//! `/api/symbol-defs` endpoint (remote workspaces), so local and remote definition matching behave
//! identically. This is heuristic lexical matching (not an LSP): definition keywords and signatures
//! are recognised and call sites/comments are filtered out; ambiguous multi-hit results are left
//! for the UI to offer as choices. Pure std + serde only, with explicit work and time budgets.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolDef {
    /// Path relative to the scanned root, with `/` separators.
    pub path: String,
    /// 1-based line number.
    pub line: u32,
    /// 0-based byte column of the symbol in that line.
    pub column: usize,
    /// Trimmed preview of the source line (at most 120 chars).
    pub text: String,
}

const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_FILES: usize = 20_000;
const MAX_WALK_DEPTH: usize = 16;

const SKIP_DIRS: &[&str] = &[
    ".git", ".hg", ".svn", "node_modules", "target", "dist", "build", ".next", ".nuxt", ".cache",
    ".venv", "venv", "__pycache__", ".turbo", "coverage",
];

const CODE_EXTS: &[&str] = &[
    "py", "pyi", "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "go", "java", "kt", "kts", "c", "h",
    "cc", "cpp", "cxx", "hpp", "cs", "rb", "php", "swift", "scala", "lua", "zig",
];

/// Splits trailing `:start-end`, `:line:col`, `:line` or `#Lline` into `(path, start, end)`.
pub fn split_path_lines(raw: &str) -> (String, Option<u32>, Option<u32>) {
    let s = raw.trim();
    if let Some((base, frag)) = s.rsplit_once("#L")
        && let Ok(n) = frag.parse::<u32>()
        && n > 0
    {
        return (base.to_owned(), Some(n), None);
    }
    // Bare or space-separated hash line suffix: `foo.md#254` or `docs/pitfalls.md #254` (`# 254`).
    if let Some(hash) = s.rfind('#') {
        let frag = s[hash + 1..].trim().strip_prefix('L').unwrap_or(s[hash + 1..].trim()).trim();
        let head = s[..hash].trim_end();
        if let Ok(n) = frag.parse::<u32>()
            && n > 0
            && !head.is_empty()
            && !head.ends_with('#')
        {
            return (head.to_owned(), Some(n), None);
        }
    }
    if let Some(colon) = s.rfind(':') {
        let tail = s[colon + 1..].trim();
        let head = &s[..colon];
        // `:start-end` line range.
        if let Some((a, b)) = tail.split_once('-')
            && let (Ok(start), Ok(end)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>())
            && start > 0
            && end >= start
            && !head.is_empty()
        {
            return (head.to_owned(), Some(start), Some(end));
        }
        if let Ok(n) = tail.parse::<u32>()
            && n > 0
            && !head.is_empty()
        {
            // `:line:col` -> take line part (`mid`), not the trailing column `n`.
            if let Some(c2) = head.rfind(':') {
                let mid = &head[c2 + 1..];
                let h2 = &head[..c2];
                if !h2.is_empty() && h2.chars().count() > 1
                    && let Ok(line_n) = mid.parse::<u32>() && line_n > 0 {
                    return (h2.to_owned(), Some(line_n), None);
                }
            }
            if head.chars().count() > 1 {
                return (head.to_owned(), Some(n), None);
            }
        }
    }
    (s.to_owned(), None, None)
}

pub fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else { return false };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Words too generic to treat as a function/type jump target inside backticks.
const COMMON_WORD_BLACKLIST: &[&str] = &[
    "status", "error", "message", "config", "type", "value", "result", "results", "data", "list",
    "dict", "tuple", "str", "int", "bool", "float", "None", "True", "False", "null", "true", "false",
    "commit", "session", "request", "response", "params", "options", "args", "kwargs", "self",
    "this", "init", "main", "name", "path", "dir", "file", "time", "date", "test", "get", "set",
    "return", "public", "private", "static", "const", "func", "def", "class", "import", "from",
];

/// Extracts a pure identifier from an inline-code token for symbol lookup, or `None` if the token
/// is not a plausible function/type/method reference (paths and multi-word expressions return None).
pub fn extract_symbol_name(code: &str) -> Option<String> {
    let mut s = code.trim();
    if s.is_empty() || s.len() > 160 || s.contains('\n') || s.contains('/') || s.contains('\\') {
        return None;
    }
    if let Some(p) = s.find('(') {
        if !s.ends_with(')') {
            return None;
        }
        s = s[..p].trim();
    }
    if s.contains(char::is_whitespace) {
        return None;
    }
    if let Some(idx) = s.rfind("::") {
        s = &s[idx + 2..];
    } else if let Some(idx) = s.rfind('.') {
        s = &s[idx + 1..];
    }
    if s.len() < 2 || s.len() > 80 || !is_ident(s) {
        return None;
    }
    Some(s.to_owned())
}

/// High-signal heuristic to avoid turning ordinary English words (`config`, `report`) into links:
/// require snake_case with `_` or camelCase/PascalCase with an uppercase letter, and no blacklist hit.
pub fn is_symbol_candidate(sym: &str) -> bool {
    if COMMON_WORD_BLACKLIST.contains(&sym) {
        return false;
    }
    sym.len() >= 4 && (sym.contains('_') || sym.chars().any(|c| c.is_ascii_uppercase()))
}

fn ends_word(before: &str, word: &str) -> bool {
    if before == word {
        return true;
    }
    if let Some(rest) = before.strip_suffix(word)
        && let Some(last) = rest.chars().next_back()
        && (!last.is_ascii_alphanumeric() && last != '_')
    {
        return true;
    }
    false
}

fn last_word(before: &str) -> &str {
    let b = before.trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    let start = b.rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_').map_or(0, |i| i + 1);
    &b[start..]
}

/// After a `(` at byte 0 of `after`, return the slice following its matching `)`.
fn after_balanced_parens(after: &str) -> Option<&str> {
    let mut depth = 0usize;
    let mut in_str: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in after.char_indices() {
        if let Some(q) = in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_str = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => in_str = Some(ch),
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&after[i + 1..]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Returns the 0-based byte column of `sym` if `line` looks like its definition (not a call site).
pub fn find_definition_column(line: &str, sym: &str) -> Option<usize> {
    if sym.is_empty() {
        return None;
    }
    let lead = line.trim_start();
    if lead.starts_with("//") || lead.starts_with('#') || lead.starts_with('*') || lead.starts_with("/*") {
        return None;
    }
    let mut search_from = 0usize;
    while let Some(rel) = line[search_from..].find(sym) {
        let idx = search_from + rel;
        search_from = idx + sym.len().max(1);
        // Identifier boundaries (exclude `.sym` member calls and `prefix_sym` partial matches).
        if let Some(prev) = line[..idx].chars().next_back()
            && (prev.is_ascii_alphanumeric() || prev == '_' || prev == '.' || prev == '$')
        {
            continue;
        }
        if let Some(next) = line[idx + sym.len()..].chars().next()
            && (next.is_ascii_alphanumeric() || next == '_')
        {
            continue;
        }
        let before = line[..idx].trim_end();
        let after = line[idx + sym.len()..].trim_start();

        // Python `def name(` / `async def name(`.
        if ends_word(before, "def") && after.starts_with('(') {
            return Some(idx);
        }
        // Rust `fn name(` / `fn name<T>(`, JS/TS `function name(`, Go `func name(`.
        if (ends_word(before, "fn") || ends_word(before, "func") || ends_word(before, "function"))
            && (after.starts_with('(') || after.starts_with('<'))
        {
            return Some(idx);
        }
        // Type definitions: `class Name`, `struct Name`, `enum Name`, `trait Name`, `interface Name`.
        for kw in ["class", "struct", "enum", "trait", "interface"] {
            if ends_word(before, kw) && !after.is_empty() {
                return Some(idx);
            }
        }
        // TS/JS `const name = ...` / `let name =` (arrow functions and bound functions).
        if (ends_word(before, "const") || ends_word(before, "let") || ends_word(before, "var"))
            && after.strip_prefix('=').is_some_and(|r| !r.starts_with('='))
        {
            return Some(idx);
        }
        // Go method with receiver: `func (s *T) Name(`.
        if ends_word(before, "func") && before.contains(')') && after.starts_with('(') {
            return Some(idx);
        }
        // Generic Java / C / C++ / C# / Kotlin method signature: `RetType Name(...) {` or `->` / `:` / `throws`.
        if after.starts_with('(') && !before.is_empty() {
            let control = ["if", "while", "for", "switch", "catch", "return", "new", "else", "do", "match", "with", "assert", "await", "unless"];
            let lw = last_word(before);
            let last_char = before.chars().next_back().unwrap_or(' ');
            if !control.contains(&lw)
                && !matches!(last_char, '=' | '.' | '(' | ',' | '&' | '!' | '?')
                && let Some(tail) = after_balanced_parens(after)
            {
                let tail = tail.trim_start();
                if !tail.starts_with(';') && (tail.is_empty() || tail.starts_with('{') || tail.starts_with("->") || tail.starts_with(':') || tail.starts_with("throws") || tail.starts_with("where") || tail.starts_with("const")) {
                    return Some(idx);
                }
            }
        }
    }
    None
}

fn is_code_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| CODE_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn collect_code_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_WALK_DEPTH || out.len() >= MAX_FILES {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                stack.push((entry.path(), depth + 1));
            } else if ft.is_file() && is_code_file(&entry.path()) {
                if entry.metadata().map(|m| m.len() > MAX_FILE_BYTES).unwrap_or(true) {
                    continue;
                }
                out.push(entry.path());
                if out.len() >= MAX_FILES {
                    break;
                }
            }
        }
    }
    out.sort();
    out
}

/// Scans workspace code files for definition sites of `symbols`.
///
/// The returned map contains an entry for **every** requested symbol (empty `Vec` when no definition
/// was found), so callers can cache negative results without re-searching. Respects `budget` as a
/// soft wall-clock budget (checked every 128 files) and stops early for any symbol past `max_per`.
pub fn scan_workspace(symbols: &[String], root: &Path, max_per: usize, budget: Duration) -> BTreeMap<String, Vec<SymbolDef>> {
    let unique: BTreeSet<String> = symbols.iter().filter(|s| is_ident(s)).cloned().collect();
    let mut out: BTreeMap<String, Vec<SymbolDef>> = unique.iter().map(|s| (s.clone(), Vec::new())).collect();
    if unique.is_empty() || root.as_os_str().is_empty() {
        return out;
    }
    let start = Instant::now();
    let files = collect_code_files(root);
    for (i, file) in files.iter().enumerate() {
        if i % 128 == 0 && start.elapsed() > budget {
            break;
        }
        if out.values().all(|v| v.len() >= max_per) {
            break;
        }
        let Ok(bytes) = fs::read(file) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        let rel = file.strip_prefix(root).unwrap_or(file).to_string_lossy().replace('\\', "/");
        let mut candidates: Vec<&String> = Vec::with_capacity(unique.len());
        for (line_idx, line) in text.lines().enumerate() {
            // Skip minified / giant single lines; reuse `candidates` Vec to avoid per-line heap alloc.
            if line.len() > 16 * 1024 {
                continue;
            }
            candidates.clear();
            for sym in &unique {
                if out.get(sym).is_some_and(|v| v.len() < max_per) && line.contains(sym.as_str()) {
                    candidates.push(sym);
                }
            }
            if candidates.is_empty() {
                continue;
            }
            let line_no = (line_idx + 1) as u32;
            let preview: String = line.trim().chars().take(120).collect();
            for sym in &candidates {
                if let Some(col) = find_definition_column(line, sym)
                    && let Some(entry) = out.get_mut(sym.as_str())
                    && entry.len() < max_per
                {
                    entry.push(SymbolDef { path: rel.clone(), line: line_no, column: col, text: preview.clone() });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_path_lines_and_ranges() {
        assert_eq!(split_path_lines("admin/hosts.py:558-600"), ("admin/hosts.py".into(), Some(558), Some(600)));
        assert_eq!(split_path_lines("src/a.rs:12"), ("src/a.rs".into(), Some(12), None));
        assert_eq!(split_path_lines("src/a.rs:12:5"), ("src/a.rs".into(), Some(12), None));
        assert_eq!(split_path_lines("src/a.rs#L20"), ("src/a.rs".into(), Some(20), None));
        assert_eq!(split_path_lines("force_offline.py"), ("force_offline.py".into(), None, None));
        assert_eq!(split_path_lines("docs/pitfalls.md #254"), ("docs/pitfalls.md".into(), Some(254), None));
        assert_eq!(split_path_lines("docs/pitfalls.md#254"), ("docs/pitfalls.md".into(), Some(254), None));
        assert_eq!(split_path_lines("docs/pitfalls.md: 254"), ("docs/pitfalls.md".into(), Some(254), None));
    }

    #[test]
    fn extracts_symbols_and_filters_generic_words() {
        assert_eq!(extract_symbol_name("execute_approved").as_deref(), Some("execute_approved"));
        assert_eq!(extract_symbol_name("apply_force_offline_in_tx(session, id)").as_deref(), Some("apply_force_offline_in_tx"));
        assert_eq!(extract_symbol_name("AdminHostApproveResponse.results").as_deref(), Some("results"));
        assert_eq!(extract_symbol_name("foo::bar").as_deref(), Some("bar"));
        assert_eq!(extract_symbol_name("app/core/config.py"), None, "paths are not symbols");
        assert!(!is_symbol_candidate("config"));
        assert!(!is_symbol_candidate("status"));
        assert!(is_symbol_candidate("execute_approved"));
        assert!(is_symbol_candidate("AdminHostApproveResponse"));
    }

    #[test]
    fn definition_lines_match_and_calls_comments_do_not() {
        assert!(find_definition_column("def execute_approved(session):", "execute_approved").is_some());
        assert!(find_definition_column("async def _apply_force_offline_in_tx(session):", "_apply_force_offline_in_tx").is_some());
        assert!(find_definition_column("pub fn approve_hosts(&self) -> bool {", "approve_hosts").is_some());
        assert!(find_definition_column("export function approveHosts(ids: string[]) {", "approveHosts").is_some());
        assert!(find_definition_column("const approveHosts = async () => {", "approveHosts").is_some());
        assert!(find_definition_column("class AdminHostApproveResponse(BaseModel):", "AdminHostApproveResponse").is_some());
        assert!(find_definition_column("    public boolean approveOfflineHost(int id) {", "approveOfflineHost").is_some());
        assert!(find_definition_column("func (s *Svc) OfflineNotify(ctx context.Context) {", "OfflineNotify").is_some());

        // Calls, member accesses, comments must not match.
        assert!(find_definition_column("    execute_approved(session)", "execute_approved").is_none());
        assert!(find_definition_column("    return self.execute_approved(session)", "execute_approved").is_none());
        assert!(find_definition_column("# def execute_approved(x):", "execute_approved").is_none());
        assert!(find_definition_column("const x = approveHosts(ids);", "approveHosts").is_none());
        assert!(find_definition_column("approveHosts(ids);", "approveHosts").is_none());
    }

    #[test]
    fn workspace_scan_finds_definitions_and_ignores_noise_dirs() {
        let dir = std::env::temp_dir().join(format!("pi-symdefs-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("app/service")).unwrap();
        fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
        fs::write(dir.join("app/service/svc.py"), "x = 1\n\ndef force_offline_appr_service(a):\n    return a\n\nforce_offline_appr_service(2)\n").unwrap();
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/lib.rs"), "pub fn approve_hosts() {}\nfn approve_hosts() {}\n").unwrap();
        fs::write(dir.join("node_modules/pkg/ignore.js"), "function execute_approved() {}\n").unwrap();

        let syms = vec!["force_offline_appr_service".to_owned(), "approve_hosts".to_owned(), "execute_approved".to_owned(), "not_here_anywhere".to_owned()];
        let found = scan_workspace(&syms, &dir, 10, Duration::from_secs(5));
        let s = found.get("force_offline_appr_service").unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].path, "app/service/svc.py");
        assert_eq!(s[0].line, 3);
        assert_eq!(found.get("approve_hosts").unwrap().len(), 2, "two overloads/defs returned as candidates");
        assert!(found.get("execute_approved").unwrap().is_empty(), "node_modules ignored");
        assert!(found.get("not_here_anywhere").unwrap().is_empty(), "negative result included in map");
        let _ = fs::remove_dir_all(dir);
    }
}
