//! Resolving timeline links and tool-row file references into pi-rune's own file viewer.
//!
//! Pi 1.11 made Markdown file links clickable and kept leading `@` in real filenames; upstream
//! `session-view` routes link presses to `TimelineHost::open_link` (whose default is a no-op).
//! Here external web links open via `Tx::open_url`, workspace files open in pi-rune's file viewer
//! (reusing an already-open tab/modal so unsaved edits are never clobbered, and selecting the
//! referenced line when present), and out-of-workspace local paths open via `Tx::open_path`.

use std::path::{Component, Path, PathBuf};

use rune::Tx;
use serde_json::Value;

use crate::state::State;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    External(String),
    Internal { rel: String, line: Option<u32> },
    System(PathBuf),
    Ignored,
}

/// Percent-decoding wrapper that never drops a malformed escape sequence.
fn decode_pct(raw: &str) -> String {
    crate::file_viewer::percent_decode(raw).unwrap_or_else(|| raw.to_owned())
}

/// Splits trailing `:line` or `:line:col` from a path, or a GitHub `#L<line>` anchor.
pub fn split_line_suffix(raw: &str) -> (String, Option<u32>) {
    if let Some((base, frag)) = raw.rsplit_once("#L")
        && !base.is_empty()
        && let Ok(n) = frag.parse::<u32>()
        && n > 0
    {
        return (base.to_owned(), Some(n));
    }
    // Try `:line:col` first, then `:line`. A single-letter segment before `:` (Windows drive `C:`)
    // is never treated as a line number.
    if let Some(colon1) = raw.rfind(':') {
        let tail1 = &raw[colon1 + 1..];
        let head1 = &raw[..colon1];
        if let Ok(n1) = tail1.parse::<u32>()
            && n1 > 0
            && !head1.is_empty()
        {
            if let Some(colon2) = head1.rfind(':') {
                let mid = &head1[colon2 + 1..];
                let head2 = &head1[..colon2];
                if !head2.is_empty()
                    && head2.chars().count() > 1
                    && let Ok(n2) = mid.parse::<u32>()
                    && n2 > 0
                {
                    return (head2.to_owned(), Some(n2));
                }
            }
            if head1.chars().count() > 1 {
                return (head1.to_owned(), Some(n1));
            }
        }
    }
    (raw.to_owned(), None)
}

/// Lexical path cleanup (`a/./b` → `a/b`) without touching the filesystem.
fn clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Pure classification of a clicked link target. Only http/https/mailto are treated as external
/// URLs; non-file schemes (`javascript:`, `data:`) are ignored rather than opened.
pub fn classify_link(cwd: Option<&Path>, raw: &str) -> LinkTarget {
    let trimmed = raw.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") || trimmed.starts_with("mailto:") {
        return LinkTarget::External(trimmed.to_owned());
    }
    let stripped = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    let decoded = decode_pct(stripped);
    let (path_part, line) = split_line_suffix(&decoded);
    if path_part.trim().is_empty() {
        return LinkTarget::Ignored;
    }
    // Reject non-file URL schemes (contains `:` before the first `/`, excluding Windows `C:`).
    if let Some(colon) = path_part.find(':')
        && path_part[..colon].chars().count() > 1
        && path_part[..colon].find('/').is_none()
        && !path_part.starts_with("//")
    {
        return LinkTarget::Ignored;
    }
    let p = PathBuf::from(&path_part);
    let joined = match cwd {
        Some(dir) if p.is_relative() => dir.join(&p),
        _ => p,
    };
    let clean = clean_path(&joined);
    if let Some(cwd_path) = cwd {
        let clean_cwd = clean_path(cwd_path);
        if let Ok(rel) = clean.strip_prefix(&clean_cwd)
            && !rel.as_os_str().is_empty()
        {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            return LinkTarget::Internal { rel: rel_str, line };
        }
    }
    LinkTarget::System(clean)
}

/// Target file and optional line (`read` offset is 1-based) from a tool call's JSON input.
pub fn tool_file_target(tool_name: &str, input: &Value) -> Option<(String, Option<u32>)> {
    let kind = tool_name.rsplit("__").next().unwrap_or(tool_name).to_ascii_lowercase();
    if !matches!(kind.as_str(), "read" | "edit" | "write") {
        return None;
    }
    let path = input.get("path").and_then(Value::as_str)?.trim();
    if path.is_empty() {
        return None;
    }
    let line = if kind == "read" {
        input
            .get("offset")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0 && *n <= u32::MAX as u64)
            .map(|n| n as u32)
    } else {
        None
    };
    Some((path.to_owned(), line))
}

/// Byte offset of the first byte of 1-based `line` (clamped to buffer length).
pub fn line_byte_offset(text: &str, line: u32) -> usize {
    let want = line.max(1) as usize - 1;
    if want == 0 {
        return 0;
    }
    let mut seen = 0usize;
    for (idx, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            seen += 1;
            if seen == want {
                return idx + 1;
            }
        }
    }
    text.len()
}

/// Opens a workspace-relative path in an existing or new viewer and optionally selects `line`.
/// Mirrors `project_search::open_match`'s tab/modal reuse so dirty buffers stay untouched.
/// Vertical scroll offset that places `line` comfortably in view (a few lines of context above).
pub fn reveal_scroll_y_for_line(line: u32) -> f32 {
    let line_h = crate::file_viewer::mono_line_h();
    ((line.saturating_sub(1)) as f32 * line_h - line_h * 4.0).max(0.0)
}

/// Scrolls the outer viewer container (`file-code-scroll`) so `line` is visible. `TextEdit`
/// uses `internal_scroll(false)` here, so setting a selection alone never moves the viewport.
pub fn scroll_to_line_in_viewer(tx: &mut Tx, line: u32) {
    tx.scroll_to_instant("file-code-scroll", 0.0, reveal_scroll_y_for_line(line));
}

pub fn open_rel_in_viewer(state: &mut State, rel: &str, line: Option<u32>, tx: &mut Tx) -> Result<(), String> {
    if crate::pi::active_is_remote_server(state) && crate::file_viewer::open_remote_path(state, rel, line) {
        tx.instant();
        return Ok(());
    }
    let rel = rel.replace('\\', "/");
    tx.instant();
    let already_tab = state.open_files.iter().position(|v| v.rel == rel);
    let already_modal = state.file_view.as_ref().is_some_and(|v| v.rel == rel);
    if let Some(at) = already_tab {
        state.active_file = Some(at);
    } else if !already_modal {
        crate::file_viewer::open(state, &rel)?;
    }
    let view = if let Some(i) = state.active_file {
        state.open_files.get_mut(i)
    } else {
        state.file_view.as_mut()
    };
    if let (Some(view), Some(line)) = (view, line) {
        // Markdown/CSV preview renders a non-source layout whose line indices differ from source
        // lines (and uses a separate scroll container). Switch to source view so `line` is exact,
        // matching `file_find`'s jump behavior.
        if matches!(view.kind, crate::file_viewer::Kind::Markdown | crate::file_viewer::Kind::Csv) {
            view.preview = false;
        }
        let offset = line_byte_offset(&view.edit.text, line);
        view.edit.set_selection(offset, offset);
        tx.focus("input", true);
        scroll_to_line_in_viewer(tx, line);
        state.viewer_scroll_retry = Some((line, 4));
    }
    state.touch_chrome();
    Ok(())
}

/// Entry point for `TimelineHost::open_link` / `open_external`.
pub fn open_link(state: &mut State, raw: &str, tx: &mut Tx) {
    // Inline-code links emitted by `TimelineHost::code_links` arrive with the internal
    // `opencode-code-path:` prefix. Re-resolve the code text with our own resolver (never treat
    // the prefix as a filesystem path or external URL).
    if let Some(code) = raw.strip_prefix(opencode_ui::style::CODE_LINK) {
        crate::code_ref_links::open_code_target(state, code, tx);
        return;
    }
    if crate::pi::active_is_remote_server(state) {
        let trimmed = raw.trim();
        if !(trimmed.starts_with("http://") || trimmed.starts_with("https://") || trimmed.starts_with("mailto:")) {
            let (path_part, line) = split_line_suffix(trimmed);
            if !path_part.trim().is_empty() && crate::file_viewer::open_remote_path(state, &path_part, line) {
                tx.instant();
                return;
            }
        }
    }
    let cwd = state.cwd.as_deref().map(PathBuf::from);
    match classify_link(cwd.as_deref(), raw) {
        LinkTarget::External(url) => {
            let _ = tx.open_url(&url);
        }
        LinkTarget::Internal { rel, line } => {
            if let Err(error) = open_rel_in_viewer(state, &rel, line, tx) {
                state.note_fault(format!("could not open {rel}: {error}"), None);
            }
        }
        LinkTarget::System(abs) => {
            // Outside the workspace: open in the OS default handler (or report a clean fault).
            if !abs.exists() {
                state.note_fault(format!("file not found: {}", abs.display()), None);
            } else {
                let _ = tx.open_path(abs);
            }
        }
        LinkTarget::Ignored => {}
    }
}

/// Opens a tool call's target file (read/edit/write) in the internal viewer.
pub fn open_tool_file(state: &mut State, path: &str, line: Option<u32>, tx: &mut Tx) {
    if crate::pi::active_is_remote_server(state) && crate::file_viewer::open_remote_path(state, path, line.or(Some(1))) {
        tx.instant();
        return;
    }
    let cwd = state.cwd.as_deref().map(PathBuf::from);
    let target = classify_link(cwd.as_deref(), path);
    match target {
        LinkTarget::Internal { rel, .. } => {
            if let Err(error) = open_rel_in_viewer(state, &rel, line.or(Some(1)), tx) {
                state.note_fault(format!("could not open {rel}: {error}"), None);
            }
        }
        LinkTarget::System(abs) => {
            let _ = tx.open_path(abs);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_line_col_fragments_and_windows_drives_correctly() {
        assert_eq!(split_line_suffix("src/a.rs:12"), ("src/a.rs".into(), Some(12)));
        assert_eq!(split_line_suffix("src/a.rs:12:5"), ("src/a.rs".into(), Some(12)));
        assert_eq!(split_line_suffix("src/a.rs#L20"), ("src/a.rs".into(), Some(20)));
        assert_eq!(split_line_suffix("src/a.rs"), ("src/a.rs".into(), None));
        assert_eq!(split_line_suffix("src/a.rs:0"), ("src/a.rs:0".into(), None));
        assert_eq!(split_line_suffix(r"C:\foo\bar"), (r"C:\foo\bar".into(), None));
    }

    #[test]
    fn classifies_web_local_and_dangerous_links_without_traversal() {
        let cwd = Path::new("/work/project");
        assert_eq!(
            classify_link(Some(cwd), "https://example.com/a"),
            LinkTarget::External("https://example.com/a".into())
        );
        assert_eq!(
            classify_link(Some(cwd), "src/my%20file.rs#L4"),
            LinkTarget::Internal { rel: "src/my file.rs".into(), line: Some(4) }
        );
        assert_eq!(
            classify_link(Some(cwd), "file:///work/project/src/b.rs:7"),
            LinkTarget::Internal { rel: "src/b.rs".into(), line: Some(7) }
        );
        assert_eq!(
            classify_link(Some(cwd), "javascript:alert(1)"),
            LinkTarget::Ignored
        );
        assert!(matches!(
            classify_link(Some(cwd), "/etc/hosts"),
            LinkTarget::System(_)
        ));
        assert!(matches!(
            classify_link(Some(cwd), "../outside.txt"),
            LinkTarget::System(_)
        ));
    }

    #[test]
    fn line_offset_and_tool_input_target() {
        let text = "one\ntwo\n三行\nfour\n";
        assert_eq!(line_byte_offset(text, 1), 0);
        assert_eq!(line_byte_offset(text, 3), 8);
        assert_eq!(line_byte_offset(text, 99), text.len());
        assert_eq!(
            tool_file_target("read", &serde_json::json!({"path":"src/lib.rs","offset":12})),
            Some(("src/lib.rs".into(), Some(12)))
        );
        assert_eq!(
            tool_file_target("edit", &serde_json::json!({"path":"src/lib.rs"})),
            Some(("src/lib.rs".into(), None))
        );
        assert_eq!(tool_file_target("bash", &serde_json::json!({"path":"x"})), None);
    }

    #[test]
    fn opening_internal_link_opens_tab_and_selects_requested_line() {
        let dir = std::env::temp_dir().join(format!("pi-rune-filelinks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "l1\nl2\nl3\nl4\n").unwrap();
        let mut state = State::default();
        state.cwd = Some(dir.to_string_lossy().into_owned());
        state.prefs.file_open_mode = crate::settings::FileOpenMode::Tab;
        open_link(&mut state, "src/a.rs:3", &mut Tx::default());
        let at = state.active_file.expect("a file tab active");
        let view = &state.open_files[at];
        assert_eq!(view.edit.anchor, 6, "line 3 starts after 'l1\\nl2\\n' (6 bytes)");
        assert_eq!(view.edit.focus, 6);
        std::fs::remove_dir_all(dir).ok();
    }
}
