//! Workspace file viewer shared by the resizable modal and main-window tabs: rendered Markdown
//! & CSV tables with a source toggle, image/SVG fitting, an editable `CodeEditor` with save
//! (`Ctrl+S`), and a graceful binary placeholder.

use std::path::{Path, PathBuf};

use opencode_code_view::data::delimited::Table;
use opencode_ui::palette::Pal;
use opencode_ui::style::{UI, UI_MED};
use rune::{Align, El, GrowthSpec, SurfaceFit, TextEdit, Tx, col, el, rich, row, text};

use crate::state::State;

/// File metadata captured when a view last read or wrote the file; used to reload unmodified
/// views when an external editor or the agent changes the file on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskStamp {
    modified: Option<std::time::SystemTime>,
    len: u64,
}

fn disk_stamp(path: &Path) -> Option<DiskStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(DiskStamp { modified: meta.modified().ok(), len: meta.len() })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Markdown,
    Csv,
    Image,
    Text,
    Binary,
}

/// Files above this size / line count use the virtualized read-only viewer instead of the
/// non-virtualized `CodeEditor`. `CodeEditor` lays out the whole document in Parley, whose
/// u16 style-run ceiling can panic on multi-megabyte mixed-script logs (and takes seconds to
/// build); virtual rows build only the visible lines and keep wrap + highlighting.
const LARGE_PREVIEW_BYTES: usize = 512 * 1024;
const LARGE_PREVIEW_LINES: usize = 5_000;

pub struct BlameOutcome {
    pub generation: u64,
    pub line: usize,
    pub rel: String,
    pub fingerprint: String,
    pub result: Result<crate::git_blame::BlameLine, String>,
}

#[derive(Default)]
pub struct BlameUiState {
    pub rel: String,
    pub line: usize,
    pub fingerprint: String,
    pub text: String,
    pub commit: String,
    pub pending: bool,
    pub generation: u64,
    pub rx: Option<std::sync::mpsc::Receiver<BlameOutcome>>,
}

pub struct FileView {
    pub rel: String,
    pub abs: PathBuf,
    pub kind: Kind,
    pub edit: TextEdit,
    pub saved_text: String,
    pub preview: bool,
    pub image: Option<rune::Image>,
    pub bytes: usize,
    /// For a large text file: byte offset of each logical line start (virtualized view).
    pub large_lines: Option<Vec<usize>>,
    /// Bumped whenever the large-view content is reloaded from disk.
    pub large_rev: u64,
    /// Whether inline git blame strip is shown for this file's cursor line.
    pub blame_open: bool,
    /// Read-only preview fetched from a remote `pi-rune-server` (`/api/file-content`); never written locally.
    pub remote_readonly: bool,
    /// This file's Ctrl+F / Ctrl+H find-and-replace state.
    pub find: crate::file_find::FileFindState,
    /// The code editor's vertical scroll offset, shared with the wheel viewport so a press can
    /// correct Rune's text-hit point (which ignores the fast-scroll translation).
    pub scroll_y: rune::Live<f32>,
    /// Selection anchor while a pointer drag started in a scrolled editor is selecting.
    pub drag_anchor: Option<usize>,
    /// Whether Rune's text-hit mapping ignored the editor's scroll offset on this platform
    /// (native retained scrolling) so queries must apply the offset themselves.
    pub scroll_hit_needs_correction: bool,
    /// Multi-click run for the scrolled editor (claimed presses bypass Rune's click run).
    pub click_run: Option<(std::time::Instant, [f32; 2], u32)>,
    /// Last observed on-disk metadata, for auto-reloading an unmodified open view.
    pub disk_stamp: Option<DiskStamp>,
}

fn needs_large_preview(text: &str) -> bool {
    text.len() > LARGE_PREVIEW_BYTES
        || text.bytes().filter(|&b| b == b'\n').take(LARGE_PREVIEW_LINES + 1).count() > LARGE_PREVIEW_LINES
}

fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' && i + 1 < text.len() {
            starts.push(i + 1);
        }
    }
    starts
}

impl FileView {
    pub fn is_dirty(&self) -> bool {
        self.edit.text != self.saved_text
    }

    /// Recomputes the virtualized-view line index after replacing the buffer text.
    pub fn refresh_large_lines(&mut self) {
        self.large_lines = (self.kind == Kind::Text && needs_large_preview(&self.saved_text))
            .then(|| line_starts(&self.saved_text));
        self.large_rev = self.large_rev.wrapping_add(1);
    }

    pub fn load(cwd: &Path, rel: &str, cache: &rune::ImageCache) -> Result<Self, String> {
        let abs = cwd.join(rel);
        let stamp = disk_stamp(&abs);
        let bytes = std::fs::read(&abs).map_err(|e| format!("{rel}: {e}"))?;
        let text = std::str::from_utf8(&bytes).ok();
        let kind = classify(&abs, text.is_some());
        let image = if kind == Kind::Image { Some(cache.file(&abs, 1024.0, 1.0)) } else { None };
        let preview = matches!(kind, Kind::Markdown | Kind::Csv);
        let saved_text = text.unwrap_or_default().to_owned();
        let large = (kind == Kind::Text && needs_large_preview(&saved_text)).then(|| line_starts(&saved_text));
        Ok(Self {
            rel: rel.to_owned(),
            abs,
            kind,
            edit: TextEdit::new(saved_text.clone()),
            saved_text,
            preview,
            image,
            bytes: bytes.len(),
            large_lines: large,
            large_rev: 0,
            blame_open: false,
            remote_readonly: false,
            find: crate::file_find::FileFindState::default(),
            scroll_y: rune::Live::new(0.0),
            drag_anchor: None,
            scroll_hit_needs_correction: false,
            click_run: None,
            disk_stamp: stamp,
        })
    }
}

pub fn classify(path: &Path, utf8: bool) -> Kind {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "svg" | "avif" => Kind::Image,
        "md" | "markdown" if utf8 => Kind::Markdown,
        "csv" | "tsv" if utf8 => Kind::Csv,
        _ if utf8 => Kind::Text,
        _ => Kind::Binary,
    }
}

fn image_cache(state: &State) -> std::sync::Arc<rune::ImageCache> {
    state.view.media.image_cache()
}

/// Opens in the user's preferred surface (`Settings › General › Open files in`).
pub fn open(state: &mut State, rel: &str) -> Result<(), String> {
    let cwd = state.cwd.as_deref().map(PathBuf::from).ok_or("no project open")?;
    let cache = image_cache(state);
    let view = FileView::load(&cwd, rel, &cache)?;
    crate::plugins::open_file_viewer(state, rel, &view.abs);
    if state.prefs.file_open_mode == crate::settings::FileOpenMode::Tab {
        if let Some(at) = state.open_files.iter().position(|v| v.rel == rel) {
            state.active_file = Some(at);
        } else {
            state.open_files.push(view);
            state.active_file = Some(state.open_files.len() - 1);
        }
        state.file_view = None;
        state.git_panel.diff = None;
    } else {
        state.file_view = Some(view);
    }
    state.touch_chrome();
    Ok(())
}

fn write_back(view: &mut FileView) -> Result<(), String> {
    if view.remote_readonly {
        return Err("远端文件为只读预览，不能保存到本地磁盘".into());
    }
    let tmp = view.abs.with_extension("pi-rune-edit.tmp");
    std::fs::write(&tmp, view.edit.text.as_bytes())
        .and_then(|()| std::fs::rename(&tmp, &view.abs))
        .map_err(|e| format!("save: {e}"))?;
    view.saved_text = view.edit.text.clone();
    view.disk_stamp = disk_stamp(&view.abs);
    Ok(())
}

/// Reloads `view` from disk when the file changed externally and the user has not edited it.
/// Preserves caret/selection/focus and keeps the user's dirty buffer untouched.
fn refresh_from_disk(view: &mut FileView) -> bool {
    if matches!(view.kind, Kind::Image | Kind::Binary) {
        return false;
    }
    let Some(stamp) = disk_stamp(&view.abs) else { return false };
    if view.disk_stamp.as_ref() == Some(&stamp) {
        return false;
    }
    if view.is_dirty() {
        // Never clobber edits in progress; keep the old stamp so a later revert/reload can still
        // pick up the external change once the buffer is clean again.
        return false;
    }
    let Ok(bytes) = std::fs::read(&view.abs) else { return false };
    let Ok(text) = String::from_utf8(bytes) else {
        view.disk_stamp = Some(stamp);
        return false;
    };
    let changed = text != view.edit.text;
    view.bytes = text.len();
    view.disk_stamp = Some(stamp);
    if !changed {
        return false;
    }
    let (anchor, focus, focused) = (view.edit.anchor, view.edit.focus, view.edit.focused);
    let mut edit = TextEdit::new(text.clone());
    edit.set_selection(anchor, focus);
    edit.focused = focused;
    view.edit = edit;
    view.saved_text = text;
    view.refresh_large_lines();
    crate::file_find::refresh(view);
    true
}

/// Polls open file views (modal and tabs) for external disk changes. One metadata check every
/// ~400ms while at least one file is open keeps the UI cheap and lets the agent's edits appear live.
pub fn poll(state: &mut State) -> bool {
    if state.file_view.is_none() && state.open_files.is_empty() {
        state.file_refresh_at = None;
        return false;
    }
    let now = std::time::Instant::now();
    if state
        .file_refresh_at
        .is_some_and(|at| now.duration_since(at) < std::time::Duration::from_millis(400))
    {
        return false;
    }
    state.file_refresh_at = Some(now);
    let mut changed = false;
    if let Some(view) = state.file_view.as_mut() {
        changed |= refresh_from_disk(view);
    }
    for view in &mut state.open_files {
        changed |= refresh_from_disk(view);
    }
    if changed {
        state.touch_chrome();
    }
    changed
}

pub fn save(state: &mut State) {
    if active_view_ref_in(state).is_some_and(|v| v.remote_readonly) {
        state.note_said("远端文件只读", "该文件通过 HTTP 从远端服务器读取，仅用于预览，不在本机写盘");
        return;
    }
    let in_tab = state.active_file.is_some();
    let saved = if in_tab {
        state.active_file.and_then(|i| state.open_files.get_mut(i)).and_then(|view| {
            if !view.is_dirty() || matches!(view.kind, Kind::Image | Kind::Binary) { return None; }
            Some((view.rel.clone(), write_back(view)))
        })
    } else {
        state.file_view.as_mut().and_then(|view| {
            if !view.is_dirty() || matches!(view.kind, Kind::Image | Kind::Binary) { return None; }
            Some((view.rel.clone(), write_back(view)))
        })
    };
    if let Some((rel, Ok(()))) = saved {
        crate::git_panel::refresh(state);
        state.note_said("File saved", rel);
    } else if let Some((_, Err(err))) = saved {
        state.note_fault(err, None);
    }
    state.touch_chrome();
}


#[derive(Clone, Debug)]
pub struct RemoteFileData {
    pub path: String,
    pub content: String,
    pub binary: bool,
    pub truncated: bool,
}

/// Fetches a remote file via `/api/file-content` in a background thread (never touches local disk).
pub fn open_remote_path(state: &mut crate::state::State, path: &str, line: Option<u32>) -> bool {
    let Some(profile) = crate::pi::active_server_profile(state) else { return false };
    let rp = crate::remote_backend::RemoteServerProfile {
        base_url: profile.base_url.clone(),
        token: profile.token.clone(),
        workspace: profile.default_workspace.clone(),
    };
    let cwd = state.remote_cwd.clone().unwrap_or(profile.default_workspace.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    state.remote_file_rx = Some(rx);
    state.touch_chrome();
    let path_owned = path.to_owned();
    let waker = state.pi_waker.clone();
    let spawned = std::thread::Builder::new()
        .name("pi-remote-file".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            let res = crate::remote_backend::fetch_file_content(&rp, &path_owned, &cwd, std::time::Duration::from_secs(15));
            let _ = tx.send((path_owned, line, res));
            if let Some(w) = waker {
                w();
            }
        });
    spawned.is_ok()
}

pub fn poll_remote_file(state: &mut crate::state::State) -> bool {
    let outcome = state.remote_file_rx.as_ref().and_then(|rx| rx.try_recv().ok());
    let Some((path, line, res)) = outcome else { return false };
    state.remote_file_rx = None;
    match res {
        Ok(data) if data.binary => {
            state.note_said("远端二进制文件", "二进制文件暂不支持文本预览");
            true
        }
        Ok(data) => {
            let content = data.content;
            let mut view = FileView {
                rel: data.path.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("remote-file").to_owned(),
                abs: std::path::PathBuf::from(&data.path),
                kind: Kind::Text,
                edit: TextEdit::new(&content),
                saved_text: content,
                preview: false,
                image: None,
                bytes: data.path.len(),
                large_lines: None,
                large_rev: 0,
                blame_open: false,
                remote_readonly: true,
                find: Default::default(),
                scroll_y: rune::Live::new(0.0),
                drag_anchor: None,
                scroll_hit_needs_correction: false,
                click_run: None,
                disk_stamp: None,
            };
            view.rel = format!("remote/{}", view.rel);
            if let Some(l) = line {
                let off = crate::file_links::line_byte_offset(&view.edit.text, l);
                let end = crate::file_links::line_byte_offset(&view.edit.text, l + 1).min(view.edit.text.len());
                view.edit.set_selection(off, end.max(off));
                // Signal pi::poll to scroll the outer viewer container to this line on the next frame.
                state.viewer_scroll_retry = Some((l, 4));
            }
            if state.file_view.as_ref().is_none_or(|v| !v.is_dirty()) {
                state.file_view = Some(view);
                state.active_file = None;
            } else {
                state.open_files.push(view);
                state.active_file = Some(state.open_files.len() - 1);
            }
            if data.truncated {
                state.note_said("已打开远端文件（前 512 KiB）", "内容过大已截断预览");
            }
            state.touch_chrome();
            true
        }
        Err(err) => {
            state.note_fault(format!("读取远端文件失败 {path}: {err}"), None);
            true
        }
    }
}

fn active_view_ref_in(state: &State) -> Option<&FileView> {
    if let Some(i) = state.active_file {
        state.open_files.get(i)
    } else {
        state.file_view.as_ref()
    }
}

fn active_view_mut_in(state: &mut State) -> Option<&mut FileView> {
    if let Some(i) = state.active_file {
        state.open_files.get_mut(i)
    } else {
        state.file_view.as_mut()
    }
}

fn cursor_line(text: &str, focus: usize) -> usize {
    let upto = focus.min(text.len());
    text.get(..upto).unwrap_or("").bytes().filter(|&b| b == b'\n').count() + 1
}

fn line_byte_offset(text: &str, line_1based: usize) -> usize {
    if line_1based <= 1 {
        return 0;
    }
    let mut line = 1usize;
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            line += 1;
            if line == line_1based {
                return idx + 1;
            }
        }
    }
    text.len()
}

fn file_fingerprint(view: &FileView) -> String {
    match std::fs::metadata(&view.abs).and_then(|m| m.modified()) {
        Ok(t) => t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0).to_string(),
        Err(_) => String::new(),
    }
}

fn age_label(author_time: Option<i64>) -> String {
    let Some(t) = author_time else { return String::new() };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(t);
    let age = (now - t).max(0);
    if age < 3600 { format!("{}m", age / 60) }
    else if age < 86_400 { format!("{}h", age / 3600) }
    else if age < 30 * 86_400 { format!("{}d", age / 86_400) }
    else { format!("{}mo", age / (30 * 86_400)) }
}

/// Polls cursor-line inline blame (background `git blame` worker + bounded cache). Zero blocking.
pub fn poll_blame(state: &mut State) -> bool {
    // Deliver finished background result first.
    let mut finished = None;
    if let Some(rx) = state.blame_ui.rx.as_ref()
        && let Ok(res) = rx.try_recv() {
            finished = Some(res);
        }
    let mut changed = false;
    if let Some(BlameOutcome { generation, line, rel, fingerprint: fp, result: res }) = finished
        && generation == state.blame_ui.generation {
            state.blame_ui.pending = false;
            if rel == state.blame_ui.rel {
                match res {
                    Ok(bl) => {
                        if let Some(cwd) = state.cwd.as_deref() {
                            state.blame_cache.insert(
                                Path::new(cwd),
                                &rel,
                                &fp,
                                line,
                                line,
                                vec![bl.clone()],
                            );
                        }
                        state.blame_ui.line = line;
                        state.blame_ui.text = crate::git_blame::format_summary(&bl, &age_label(bl.author_time));
                        state.blame_ui.commit = bl.commit;
                        changed = true;
                    }
                    Err(err) => {
                        state.blame_ui.text = format!("blame: {err}");
                        changed = true;
                    }
                }
            }
        }

    let Some(view) = active_view_ref_in(state) else { return changed };
    if !view.blame_open || matches!(view.kind, Kind::Image | Kind::Binary) || view.large_lines.is_some() {
        return changed;
    }
    let line = cursor_line(&view.edit.text, view.edit.focus).min(view.edit.text.lines().count().max(1));
    let rel = view.rel.clone();
    let fp = file_fingerprint(view);
    if state.blame_ui.rel == rel && state.blame_ui.line == line && state.blame_ui.fingerprint == fp && (state.blame_ui.pending || !state.blame_ui.text.is_empty()) {
        return changed;
    }
    if state.blame_ui.pending {
        return changed;
    }
    // Cache lookup before spawning git.
    if let Some(cwd) = state.cwd.as_deref()
        && let Some(hit) = state.blame_cache.get(Path::new(cwd), &rel, &fp, line, line)
        && let Some(bl) = hit.first()
    {
        state.blame_ui.text = crate::git_blame::format_summary(bl, &age_label(bl.author_time));
        state.blame_ui.commit = bl.commit.clone();
        state.blame_ui.rel = rel;
        state.blame_ui.line = line;
        state.blame_ui.fingerprint = fp;
        state.blame_ui.pending = false;
        return true;
    }
    let Some(cwd) = state.cwd.as_deref().map(PathBuf::from) else { return changed };
    state.blame_ui.rel = rel.clone();
    state.blame_ui.line = line;
    state.blame_ui.fingerprint = fp.clone();
    state.blame_ui.text = "blame: loading…".to_owned();
    state.blame_ui.generation = state.blame_ui.generation.wrapping_add(1);
    let generation = state.blame_ui.generation;
    let (tx, rx) = std::sync::mpsc::channel();
    state.blame_ui.rx = Some(rx);
    state.blame_ui.pending = true;
    let waker = state.pi_waker.clone();
    let spawned = std::thread::Builder::new()
        .name("pi-git-blame".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let res = crate::git_blame::run_blame(&cwd, &rel, line, line).and_then(|mut v| {
                if v.is_empty() { Err("no blame line".into()) } else { Ok(v.remove(0)) }
            });
            let _ = tx.send(BlameOutcome { generation, line, rel, fingerprint: fp, result: res });
            if let Some(w) = waker {
                w();
            }
        });
    if spawned.is_err() {
        state.blame_ui.pending = false;
        state.blame_ui.text = "blame: worker unavailable".into();
    }
    true
}

fn editor_with_extras(view: &FileView, p: &Pal, state: &State, inner: El) -> El {
    let mut out = col().key("file-editor-extras").w_full().h_full().shrink().min_h(0.0);
    if view.blame_open {
        let label = if state.blame_ui.text.is_empty() { "blame: …".to_owned() } else { state.blame_ui.text.clone() };
        out = out.child(
            row()
                .key("file-blame-strip")
                .w_full()
                .shrink_by(0.0)
                .h(24.0)
                .px(12.0)
                .gap(8.0)
                .center_y()
                .fill(p.layer2.alpha(0.85))
                .border(0.5, p.border)
                .help("Click to copy commit hash (uncommitted lines have no commit)")
                .on_press(|s: &mut State, tx: &mut Tx| {
                    if !s.blame_ui.commit.is_empty() {
                        tx.copy(s.blame_ui.commit.clone());
                        s.note_said("Commit hash copied", s.blame_ui.commit.chars().take(8).collect::<String>());
                    }
                })
                .child(text(label).font(opencode_ui::style::CODE).color(p.muted).grow(1.0).shrink().truncate_fade()),
        );
    }
    if let Some(card) = conflict_resolution_card(view, p, state) {
        out = out.child(card.shrink_by(0.0));
    }
    out.child(col().w_full().grow(1.0).shrink().min_h(0.0).child(inner))
}

fn cbtn(p: &Pal, key: &str, label: &str, f: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    row()
        .key(key.to_owned())
        .h(24.0)
        .px(7.0)
        .center_y()
        .radius(4.0)
        .fill(p.layer2)
        .border(0.5, p.border)
        .hover(p.hover)
        .hit()
        .on_press(f)
        .child(text(label.to_owned()).font(opencode_ui::style::UI_SMALL).color(p.text))
}

fn snippet_preview(s: &str, max_lines: usize) -> String {
    let lines: Vec<String> = s.lines().take(max_lines).map(|l| {
        if l.chars().count() > 110 { format!("{}…", l.chars().take(110).collect::<String>()) } else { l.to_owned() }
    }).collect();
    if s.lines().count() > max_lines { format!("{}\n…", lines.join("\n")) } else { lines.join("\n") }
}

/// Applies a guided resolution choice to the active editor buffer (`hunk_idx: None` = all hunks).
pub fn resolve_conflict_in_view(view: &mut FileView, hunk_idx: Option<usize>, choice: crate::git_conflict::HunkChoice) -> bool {
    let next = match hunk_idx {
        Some(i) => crate::git_conflict::resolve_selected(&view.edit.text, &[(i, choice)]),
        None => crate::git_conflict::resolve_all(&view.edit.text, &choice),
    };
    if next == view.edit.text {
        return false;
    }
    view.edit.replace_text(next);
    crate::file_find::refresh(view);
    true
}

fn conflict_resolution_card(view: &FileView, p: &Pal, state: &State) -> Option<El> {
    if !state.conflict_card_open || !crate::git_conflict::has_unresolved_markers(&view.edit.text) {
        return None;
    }
    use crate::git_conflict::{HunkChoice, Segment, parse_conflict_segments};
    let segs = parse_conflict_segments(&view.edit.text);
    let hunks: Vec<crate::git_conflict::ConflictHunk> = segs.into_iter().filter_map(|s| match s { Segment::Conflict(h) => Some(h), _ => None }).collect();
    if hunks.is_empty() {
        return None;
    }
    let active = state.conflict_active_hunk.min(hunks.len() - 1);
    let h = &hunks[active];
    let rel = view.rel.clone();

    let jump_btn = {
        let start_line = h.start_line;
        let end_line = h.end_line;
        cbtn(p, "conf-jump", &crate::i18n::t("Jump"), move |s, _tx| {
            if let Some(v) = active_view_mut_in(s) {
                let start = line_byte_offset(&v.edit.text, start_line);
                let end = line_byte_offset(&v.edit.text, end_line + 1);
                v.edit.set_selection(start.min(v.edit.text.len()), end.min(v.edit.text.len()));
            }
            s.touch_chrome();
        })
    };

    let choice_button = |key: &str, label: &str, choice: HunkChoice, help: &str| {
        let rel_check = rel.clone();
        let c = choice.clone();
        cbtn(p, key, label, move |s, _tx| {
            if let Some(v) = active_view_mut_in(s).filter(|v| v.rel == rel_check) {
                let _ = resolve_conflict_in_view(v, Some(active), c.clone());
            }
            s.touch_chrome();
        })
        .help(help.to_owned())
    };

    let all_button = |key: &str, label: &str, choice: HunkChoice, help: &str| {
        let c = choice.clone();
        cbtn(p, key, label, move |s, _tx| {
            if let Some(v) = active_view_mut_in(s) {
                let _ = resolve_conflict_in_view(v, None, c.clone());
            }
            s.touch_chrome();
        })
        .help(help.to_owned())
    };

    let row1 = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(choice_button("conf-cur", "Ours", HunkChoice::Ours, "Keep current branch (ours) for this hunk"))
        .child(choice_button("conf-th", "Theirs", HunkChoice::Theirs, "Keep incoming (theirs) for this hunk"))
        .child(choice_button("conf-both1", "Ours→Theirs", HunkChoice::BothOursThenTheirs, "Keep both sides in order ours then theirs"))
        .child(choice_button("conf-both2", "Theirs→Ours", HunkChoice::BothTheirsThenOurs, "Keep both sides in order theirs then ours"))
        .child(jump_btn)
        .child(
            cbtn(p, "conf-prev", "‹", move |s, _tx| {
                let n = crate::git_conflict::hunk_count(active_view_ref_in(s).map(|v| v.edit.text.as_str()).unwrap_or(""));
                if n > 0 { s.conflict_active_hunk = (active + n - 1) % n; }
                s.touch_chrome();
            }).help("Previous conflict hunk"),
        )
        .child(
            cbtn(p, "conf-next", "›", move |s, _tx| {
                let n = crate::git_conflict::hunk_count(active_view_ref_in(s).map(|v| v.edit.text.as_str()).unwrap_or(""));
                if n > 0 { s.conflict_active_hunk = (active + 1) % n; }
                s.touch_chrome();
            }).help("Next conflict hunk"),
        )
        .child(el().grow(1.0).w(4.0))
        .child(
            row().h(22.0).px(4.0).center_y().hit().help("Hide conflict helper").on_press(|s: &mut State| {
                s.conflict_card_open = false;
                s.touch_chrome();
            }).child(text("×").font(UI).color(p.muted)),
        );

    let ai_current = rel.clone();
    let ai_all = rel.clone();
    let row2 = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(all_button("conf-all-cur", "All Ours", HunkChoice::Ours, "Resolve all hunks in this file to ours (still needs Save & git add)"))
        .child(all_button("conf-all-th", "All Theirs", HunkChoice::Theirs, "Resolve all hunks in this file to theirs (still needs Save & git add)"))
        .child(
            cbtn(p, "conf-save-add", "Save & git add", move |s, _tx| {
                let mut done_rel = None;
                let mut err = None;
                if let Some(v) = active_view_mut_in(s) {
                    if crate::git_conflict::has_unresolved_markers(&v.edit.text) {
                        err = Some("Unresolved conflict markers remain; resolve them first".to_owned());
                    } else {
                        match write_back(v) {
                            Ok(()) => done_rel = Some(v.rel.clone()),
                            Err(e) => err = Some(e),
                        }
                    }
                }
                if let Some(e) = err {
                    s.note_fault(e, None);
                } else if let Some(rel) = done_rel {
                    crate::git_ops::run_async(s, "git add (resolved)", vec!["add".into(), "--".into(), rel]);
                    s.conflict_card_open = false;
                }
                s.touch_chrome();
            }).help("Write resolved buffer atomically and run `git add` in background (refuses leftover markers)"),
        );
    let row3 = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            cbtn(p, "conf-ai-one", "AI current hunk", move |s, _tx| {
                let saved_rel = ai_current.clone();
                let mut prompt = None;
                if let Some(v) = active_view_mut_in(s).filter(|v| v.rel == saved_rel) {
                    if v.is_dirty() && write_back(v).is_err() { return; }
                    prompt = Some(crate::git_conflict::build_ai_conflict_prompt(&v.rel, &v.edit.text, &[active]));
                }
                if let Some(p) = prompt
                    && crate::pi::send_prompt_text(s, p) {
                        s.note_said("Conflict sent to AI", format!("hunk #{}", active + 1));
                    }
                s.touch_chrome();
            }).help("Save buffer, then ask AI to explain & resolve the selected conflict hunk in the file"),
        )
        .child(
            cbtn(p, "conf-ai-all", "AI all conflicts", move |s, _tx| {
                let mut prompt = None;
                if let Some(v) = active_view_mut_in(s).filter(|v| v.rel == ai_all) {
                    if v.is_dirty() && write_back(v).is_err() { return; }
                    prompt = Some(crate::git_conflict::build_ai_conflict_prompt(&v.rel, &v.edit.text, &[]));
                }
                if let Some(p) = prompt
                    && crate::pi::send_prompt_text(s, p) {
                        s.note_said("Conflicts sent to AI", "all hunks");
                    }
                s.touch_chrome();
            }).help("Save buffer, then ask AI to explain & resolve all conflicts in this file"),
        );

    Some(
        col()
            .key("file-conflict-card")
            .w_full()
            .px(12.0)
            .py(6.0)
            .gap(5.0)
            .fill(p.warning.alpha(0.08))
            .border(1.0, p.warning.alpha(0.5))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(text(format!("Merge conflict · {} hunks · #{} (lines {}–{})", hunks.len(), active + 1, h.start_line, h.end_line)).font(opencode_ui::style::UI_SMALL).color(p.warning))
                    .child(text(format!("Ours: {}   |   Theirs: {}", h.ours_label, h.theirs_label)).font(opencode_ui::style::UI_SMALL).color(p.muted).grow(1.0).shrink().truncate_fade()),
            )
            .child(
                row()
                    .w_full()
                    .gap(14.0)
                    .child(col().grow(1.0).child(text(format!("Ours: {}", snippet_preview(&h.ours, 2))).font(opencode_ui::style::CODE).color(p.text)))
                    .child(col().grow(1.0).child(text(format!("Theirs: {}", snippet_preview(&h.theirs, 2))).font(opencode_ui::style::CODE).color(p.text))),
            )
            .child(row1)
            .child(row2)
            .child(row3),
    )
}

fn code_base(state: &State, p: &Pal) -> rune::Color {
    if state.prefs.code_follow_theme {
        p.bg_base
    } else {
        crate::settings::parse_hex(&state.prefs.code_hex).unwrap_or(p.bg_base)
    }
}

static MONO_LINE_H_BITS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(20.0f32.to_bits());

/// Current viewer code line height in points (measured from `kit.ty.mono.line_px()` on render).
pub fn mono_line_h() -> f32 {
    f32::from_bits(MONO_LINE_H_BITS.load(std::sync::atomic::Ordering::Relaxed))
}

fn code_surface(view: &FileView, state: &State, content: El) -> El {
    let mut surface = col()
        .key("file-code-surface")
        .w_full()
        .h_full()
        .shrink()
        .min_h(0.0)
        .fill(rune::Color::TRANSPARENT)
        .child(content);
    if state.prefs.code_blur > 0.5 {
        surface = surface.backdrop_blur(state.prefs.code_blur);
    }
    let _ = view;
    surface
}

/// Read-only virtualized viewer for large text/log files: only mounted line rows are shaped, so a
/// multi-megabyte log opens instantly and never reaches Parley's full-document style limit. Logs
/// keep timestamp/level/JSON highlighting per row, wrap long lines, select/copy text, and show
/// line numbers.
fn large_file_body(view: &FileView, state: &State, p: &Pal, kit: &rune_kit::Kit, starts: &[usize]) -> El {
    let count = starts.len().max(1);
    let font = kit.ty.mono;
    let line_h = font.line_px();
    let digits = count.to_string().len().max(3);
    let num_w = digits as f32 * 7.8 + 4.0;
    let theme = rune_kit::syntax::SyntaxTheme::from_kit(kit);
    let log = crate::log_highlight::is_log_path(&view.rel);
    let lang = (!log).then(|| rune_kit::syntax::lang_for_path(&view.rel)).flatten();
    let builtin = rune_kit::syntax::Highlighter::builtin();
    let ink = p.text;
    let number_ink = p.faint;
    let selection = p.timeline_selection;
    let rev = (view.large_rev, state.chrome_version);
    let rows = col()
        .key("file-log-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .selection_group(true)
        .virtual_rows(
            count,
            line_h,
            |_: &State, i| format!("file-log-row-{i}").into(),
            move |s: &State, i| {
                let Some(view) = crate::file_find::active_view(s) else { return el() };
                let Some(starts) = view.large_lines.as_deref() else { return el() };
                let start = starts.get(i).copied().unwrap_or(0).min(view.edit.text.len());
                let raw_end = view.edit.text[start..].find('\n').map_or(view.edit.text.len(), |j| start + j);
                let raw = &view.edit.text[start..raw_end];
                let line = raw.strip_suffix('\r').unwrap_or(raw);
                let highlights = if log {
                    crate::log_highlight::highlights(line)
                } else if let Some(lang) = lang {
                    builtin.highlight(Some(lang), line).to_vec()
                } else {
                    Vec::new()
                };
                let spans = theme.spans(&highlights, 0);
                row()
                    .key(format!("file-log-line-{i}"))
                    .w_full()
                    .items_start()
                    .gap(8.0)
                    .pl(16.0)
                    .pr(16.0)
                    .py(1.0)
                    .child(
                        text(format!("{}", i + 1))
                            .font(font)
                            .color(number_ink)
                            .w(num_w)
                            .shrink()
                            .align(Align::End),
                    )
                    .child(
                        rich(line.to_owned(), spans)
                            .font(font)
                            .color(ink)
                            .wrap_anywhere()
                            .selectable(true)
                            .selection_color(selection)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    )
            },
        )
        .virtual_rows_version(rev)
        .virtual_overscan(0.5, 0.25);
    col()
        .key("file-log-scroll")
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .child(col().key("file-log-list").w_full().padding(6.0).child(rows))
}

pub fn body(view: &FileView, p: &Pal, state: &State, _cx: &mut rune::Cx<State>) -> El {
    if let Some(key) = crate::plugins::file_view_key(state, &view.rel) {
        return crate::plugins::panel(state, p, &key);
    }
    // `kit(p)` caches by theme generation, so overriding `Pal` colours never reaches the editor.
    // Mutate the `Kit` surfaces directly: the gutter paints `layer_01` and the code pane `bg_base`.
    let alpha = state.prefs.code_alpha.clamp(0.3, 1.0);
    let base = code_base(state, p).alpha(alpha);
    let mut kit = opencode_ui::palette::kit(p);
    {
        let c = &mut std::sync::Arc::make_mut(&mut kit).c;
        c.bg_base = base;
        c.page = base;
        c.layer_01 = base;
        c.layer_02 = base;
        // Give the gutter divider normal border ink so the line-number column boundary is visible.
        c.border_muted = p.border;
    }
    if let Some(starts) = view.large_lines.as_deref() {
        return code_surface(view, state, large_file_body(view, state, p, &kit, starts));
    }
    let src = view.edit.text.as_str();
    match view.kind {
        Kind::Image => {
            let canvas = row().w_full().h_full().justify_center().center_y();
            match view.image.as_ref() {
                Some(image) => canvas.child(
                    el()
                        .key("file-image")
                        .w_full()
                        .h_full()
                        .padding(12.0)
                        .pixels_fit(image.pixels(), SurfaceFit::Fit),
                ),
                None => canvas.child(text(crate::i18n::t("Could not decode image")).font(UI).color(p.muted)),
            }
        }
        Kind::Markdown if view.preview => code_surface(view, state,
            opencode_ui::scroller::scroller("file-md-scroll")
                .bar(opencode_ui::scroller::Bar::ScrollView)
                .always_visible()
                .build::<State>(
                    p,
                    col().key("file-md-viewport").w_full().grow(1.0).shrink().min_h(0.0),
                    col()
                        .w_full()
                        .px(20.0)
                        .py(16.0)
                        .child(markdown_body(view, state, p, &kit, src)),
                ),
        ),
        Kind::Csv if view.preview => match Table::parse(&view.rel, src) {
            Some(table) => {
                let widths = table.widths();
                let mut grid = col().key("file-csv-grid").gap(0.0).padding(10.0);
                let rows = table.shown().min(500);
                for r in 0..rows {
                    let mut line = row().key(format!("csv-r-{r}")).gap(0.0);
                    for c in 0..table.columns {
                        let w = (widths.get(c).copied().unwrap_or(12) as f32 * 7.5).clamp(72.0, 260.0);
                        let header = r == 0;
                        line = line.child(
                            el()
                                .key(format!("csv-c-{r}-{c}"))
                                .w(w)
                                .min_h(26.0)
                                .px(8.0)
                                .py(4.0)
                                .fill(if header { p.layer2 } else if r % 2 == 0 { p.layer1.alpha(0.4) } else { rune::Color::TRANSPARENT })
                                .border(0.5, p.border)
                                .child(
                                    text(table.cell(r, c).unwrap_or(""))
                                        .font(if header { UI_MED } else { UI })
                                        .color(if header { p.text } else { p.muted })
                                        .wrap(),
                                ),
                        );
                    }
                    grid = grid.child(line);
                }
                // Horizontal + vertical scrolling so wide CSVs never push past the window.
                col()
                    .key("file-csv-preview")
                    .w_full()
                    .h_full()
                    .scroll(rune::ScrollSpec { stick_bottom: false })
                    .child(grid)
            }
            None => text(crate::i18n::t("Could not parse table")).font(UI).color(p.muted).padding(16.0),
        },
        Kind::Binary => col()
            .key("file-binary")
            .w_full()
            .h_full()
            .justify_center()
            .items_center()
            .gap(6.0)
            .child(text(crate::i18n::t("Binary file")).font(UI_MED).color(p.text))
            .child(text(format!("{} bytes", view.bytes)).font(UI).color(p.muted)),
        _ => {
            let highlights = crate::file_find::highlights(view, p);
            let scroll_y = view.scroll_y.clone();
            MONO_LINE_H_BITS.store(kit.ty.mono.line_px().to_bits(), std::sync::atomic::Ordering::Relaxed);
            let content = code_surface(view, state,
                col()
                .key("file-code-editor")
                .w_full()
                .h_full()
                .shrink()
                .min_h(0.0)
                .pl(16.0)
                .pr(16.0)
                .py(6.0)
                .on_pointer_move_local(|s: &mut State, p: rune::PointerEvent, tx: &mut Tx| {
                    if let Some(view) = crate::file_find::active_view_mut(s) {
                        if !p.pressing {
                            view.drag_anchor = None;
                            return;
                        }
                        let Some(anchor) = view.drag_anchor else { return };
                        let sy = view.scroll_y.get();
                        let adjust = if view.scroll_hit_needs_correction { sy } else { 0.0 };
                        let (wx, wy) = (p.window_x, p.window_y);
                        tx.text_offset_at("input", wx, wy + adjust, move |s: &mut State, off, _tx| {
                            let Some(off) = off else { return };
                            let Some(view) = crate::file_find::active_view_mut(s) else { return };
                            let len = view.edit.text.len();
                            view.edit.set_selection(anchor.min(len), off.min(len));
                            s.touch_chrome();
                        });
                    }
                })
                .child(
                    {
                        let mut editor = rune_kit::code_editor::CodeEditor::new(&view.edit)
                            // Outer container draws a full non-clipped border instead of field outline.
                            .plain()
                            // The editor's own internal viewport hides its scroll offset from
                            // the client. An app-owned viewport exposes it through
                            // `on_scroll_offset`, which the press handler needs: Rune's press-time
                            // text-hit mapping ignores the scroll offset on native retained
                            // scrolling, so clicking line 48 after scrolling otherwise placed the
                            // caret on line 28.
                            .internal_scroll(false)
                            // Horizontal padding lives on the outer container: Rune's wrapped
                            // continuation rows ignore the code pane's own px padding and would
                            // start left of the first line (pitfalls).
                            .padding(0.0, 8.0)
                            .wrap(true)
                            .wrap_anywhere(true)
                            .tab_width(4)
                            .indent_with_tab(true)
                            .highlight_active_line(true)
                            .reveal_caret_on_focus(true)
                            .text_highlights(highlights)
                            .on_edit_opt(|s: &mut State| {
                                if let Some(i) = s.active_file {
                                    s.open_files.get_mut(i).map(|v| &mut v.edit)
                                } else {
                                    s.file_view.as_mut().map(|v| &mut v.edit)
                                }
                            })
                            .on_change(|s: &mut State, _tx: &mut Tx| {
                                if let Some(v) = crate::file_find::active_view_mut(s) {
                                    crate::file_find::refresh(v);
                                }
                                s.touch_chrome();
                            })
                            .on_input_press(|s: &mut State, press, tx| {
                                let Some(view) = crate::file_find::active_view_mut(s) else { return false };
                                let sy = view.scroll_y.get();
                                // At the top Rune's own hit-test is exact; only the scrolled case
                                // needs the offset check (native retained scrolling leaves the
                                // text-hit layout at the unscrolled origin).
                                if sy <= 0.5 {
                                    return false;
                                }
                                let Some(builtin) = press.offset() else { return false };
                                let p = press.pointer();
                                let (wx0, wy0) = (p.window_x, p.window_y);
                                let now = std::time::Instant::now();
                                let mut clicks = 1u32;
                                if let Some((at, pos, n)) = view.click_run
                                    && now.duration_since(at) <= std::time::Duration::from_millis(500)
                                    && (wx0 - pos[0]).abs() <= 4.0
                                    && (wy0 - pos[1]).abs() <= 4.0
                                {
                                    clicks = (n + 1).min(3);
                                }
                                view.click_run = Some((now, [wx0, wy0], clicks));
                                let shift = press.mods().shift;
                                let anchor = view.edit.anchor;
                                let focused = view.edit.focused;
                                if !focused {
                                    tx.focus("input", false);
                                }
                                let (wx, wy) = (p.window_x, p.window_y);
                                tx.text_line("input", builtin, move |s: &mut State, line, tx| {
                                    // `TextLine` is positioned after scrolling; compare its box
                                    // with the pointer window y to see whether `builtin` (computed
                                    // by Rune's own hit-test) already reflects the scroll offset.
                                    let needs = !line.is_some_and(|l| {
                                        wy >= l.rect[1] - 1.0 && wy <= l.rect[1] + l.rect[3] + 1.0
                                    });
                                    if let Some(view) = crate::file_find::active_view_mut(s) {
                                        view.scroll_hit_needs_correction = needs;
                                    }
                                    if !needs {
                                        apply_code_press(s, builtin, clicks, shift, anchor);
                                    } else {
                                        // Rune's press-time hit-test just missed the scroll
                                        // translation; the next frame's layout has it, so query
                                        // the same window point after a refresh and apply there.
                                        s.touch_chrome();
                                        tx.text_offset_at("input", wx, wy, move |s: &mut State, off, _tx| {
                                            if let Some(off) = off {
                                                apply_code_press(s, off, clicks, shift, anchor);
                                            }
                                        });
                                    }
                                });
                                true
                            });
                        if crate::log_highlight::is_log_path(&view.rel) {
                            editor = editor.highlight_with(|_, code| crate::log_highlight::highlights(code));
                        } else if let Some(lang) = rune_kit::syntax::lang_for_path(&view.rel) {
                            editor = editor.language(lang);
                        }
                        // Non-scrolling outer frame owns the full 4-sided border: drawing inside
                        // `.scroll` clipped the editor's external focus outline on 3 sides (left/top/bottom),
                        // which also left the gutter's outer edge looking borderless.
                        col()
                            .key("file-code-frame")
                            .w_full()
                            .grow(1.0)
                            .shrink()
                            .min_h(0.0)
                            .radius(6.0)
                            .border(1.0, if view.edit.focused { kit.c.border_focus } else { p.border })
                            .border_layout()
                            .child(
                                col()
                                    .key("file-code-scroll")
                                    .w_full()
                                    .grow(1.0)
                                    .shrink()
                                    .min_h(0.0)
                                    .scroll(rune::ScrollSpec { stick_bottom: false })
                                    .on_scroll_offset(move |pos: rune::ScrollPos| {
                                        scroll_y.set(pos.offset[1]);
                                    })
                                    .child(editor.build(&kit)),
                            )
                    },
                ),
            );
            editor_with_extras(view, p, state, crate::file_find::wrap(content, crate::file_find::bar(view, p)))
        }
    }
}

/// Applies a click/double/triple-click selection at a corrected editor byte offset.
fn apply_code_press(s: &mut State, off: usize, clicks: u32, shift: bool, anchor: usize) {
    let Some(view) = crate::file_find::active_view_mut(s) else { return };
    let len = view.edit.text.len();
    let off = off.min(len);
    match clicks {
        1 => {
            let start = if shift { anchor.min(len) } else { off };
            view.edit.set_selection(start, off);
            view.drag_anchor = (!shift).then_some(off);
        }
        2 => {
            let (a, b) = word_bounds(&view.edit.text, off);
            view.edit.set_selection(a, b);
            view.drag_anchor = None;
        }
        _ => {
            let (a, b) = line_bounds(&view.edit.text, off);
            view.edit.set_selection(a, b);
            view.drag_anchor = None;
        }
    }
    s.touch_chrome();
}

/// The word around a byte offset, for a double click in a scrolled editor.
fn word_bounds(text: &str, off: usize) -> (usize, usize) {
    let mut off = off.min(text.len());
    while !text.is_char_boundary(off) {
        off -= 1;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let start = text[..off].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(off, |(i, _)| i);
    let end = text[off..].char_indices().take_while(|(_, c)| is_word(*c)).last().map_or(off, |(i, c)| off + i + c.len_utf8());
    if start == end { (off, off) } else { (start, end) }
}

/// The whole source line around a byte offset, for a triple click in a scrolled editor.
fn line_bounds(text: &str, off: usize) -> (usize, usize) {
    let mut off = off.min(text.len());
    while !text.is_char_boundary(off) {
        off -= 1;
    }
    let start = text[..off].rfind('\n').map_or(0, |i| i + 1);
    let end = text[off..].find('\n').map_or(text.len(), |i| off + i);
    (start, end)
}

/// Resolves a Markdown image source (`![alt](src)`) against the open file's folder. Remote and
/// data URLs are deliberately left to Rune's missing-image fallback: the file viewer has no web
/// loader, and `ImageCache::file` only handles local paths.
fn markdown_image_path(base: &Path, src: &str) -> Option<PathBuf> {
    let src = src.trim();
    if src.is_empty() || src.starts_with("//") || src.starts_with("data:") || src.contains("://") {
        return None;
    }
    let src = src.split(['#', '?']).next().unwrap_or(src);
    let src = percent_decode(src)?;
    let path = Path::new(&src);
    let abs = if path.is_absolute() { path.to_path_buf() } else { base.join(path) };
    abs.is_file().then_some(abs)
}

pub(crate) fn percent_decode(src: &str) -> Option<String> {
    if !src.contains('%') {
        return Some(src.to_owned());
    }
    let bytes = src.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let byte = u8::from_str_radix(hex, 16).ok()?;
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Markdown preview with local relative images resolved from the Markdown file's directory
/// (README screenshots etc.). The cache wakes the Rune view when a picture finishes decoding.
fn markdown_image(
    base: &Path,
    src: &str,
    cache: &rune::ImageCache,
    retained: &std::sync::Arc<std::sync::Mutex<std::collections::HashMap<PathBuf, rune::Image>>>,
) -> Option<rune::Image> {
    let path = markdown_image_path(base, src)?;
    if let Ok(images) = retained.lock()
        && let Some(image) = images.get(&path)
    {
        return Some(image.clone());
    }
    // `ImageCache` keeps only weak handles: an `Image` dropped while it is still decoding is
    // cancelled, and the next frame asks for it again forever. Holding it in state until the
    // decode lands lets the cache waker redraw the Markdown preview with the picture.
    let image = cache.file(&path, 1024.0, 1.0);
    if let Ok(mut images) = retained.lock() {
        if images.len() >= 64 {
            images.clear();
        }
        images.insert(path, image.clone());
    }
    Some(image)
}

fn markdown_body(view: &FileView, state: &State, p: &Pal, kit: &rune_kit::Kit, src: &str) -> El {
    let base = view.abs.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new(".")).to_path_buf();
    let cache = image_cache(state);
    let retained = std::sync::Arc::clone(&state.markdown_images);
    // Do NOT use `opencode_ui::style::markdown_style` here: its `shell_code(..)` look renders
    // every bash/sh fence as one plain ink and drops syntax highlighting, which is wrong for a
    // README reader. The kit-derived style keeps the built-in highlighter; only the selection
    // colour is overridden to match the timeline.
    let style = rune_kit::MarkdownStyle::from_kit(kit).selection(p.timeline_selection);
    rune_kit::markdown::Markdown::borrowed()
        .style(style)
        // Virtualise long documents (>32 blocks) inside the `file-md-scroll` viewport so only
        // visible blocks + overscan mount on open. Default `windowed(false)` mounts every block
        // (code fences highlighted, tables laid out) on frame 1: a ~375 KB doc mounted ~6,100
        // elements and blocked the UI ~0.9-1.5s, whereas windowed mounts ~80 elements (~30ms).
        .windowed(true)
        // Reading mode is real selectable text, not a painted label: without this the Markdown
        // is not a hit target and presses/drags pass through the modal to the panel behind it.
        .selectable(true)
        .images(move |src| markdown_image(&base, src, &cache, &retained))
        .build_str(kit, src)
}

pub fn toggle_preview(view: &mut FileView) {
    view.preview = !view.preview;
    if view.preview {
        view.find.open = false;
        view.find.replace_open = false;
        view.find.matches.clear();
    }
}

/// Preview/Source toggle + Save button for a given open view.
pub fn header_actions(view: &FileView, state: &State, p: &Pal) -> Vec<El> {
    let mut out = Vec::new();
    if view.remote_readonly {
        out.push(
            row().key("remote-readonly-badge").h(24.0).px(8.0).radius(6.0).center_y()
                .fill(p.accent.alpha(0.15))
                .child(text("远端 · 只读").font(opencode_ui::style::UI_SMALL).color(p.accent)),
        );
    }
    if !matches!(view.kind, Kind::Image | Kind::Binary) && view.large_lines.is_none() {
        let rel = view.rel.clone();
        out.push(
            row()
                .key("file-annotate-selection")
                .h(26.0)
                .px(10.0)
                .center_y()
                .radius(6.0)
                .fill(p.layer2)
                .border(1.0, p.border)
                .hover(p.hover)
                .hit()
                .help("把选中的源码文字（未选中则为整篇文档）带到「文档」面板写批注发给 AI")
                .on_press(move |s: &mut State| {
                    let sel = s.active_file
                        .and_then(|i| s.open_files.get(i))
                        .filter(|v| v.rel == rel)
                        .map(|v| v.edit.selected().to_owned())
                        .or_else(|| s.file_view.as_ref().filter(|v| v.rel == rel).map(|v| v.edit.selected().to_owned()))
                        .unwrap_or_default();
                    crate::docs::start_annotation(s, &rel, sel);
                })
                .child(text("批注选中").font(UI).color(p.text)),
        );
    }
    if !matches!(view.kind, Kind::Image | Kind::Binary) && view.large_lines.is_none() {
        let blame_on = view.blame_open;
        out.push(
            row()
                .key("file-blame-toggle")
                .h(26.0)
                .px(10.0)
                .center_y()
                .radius(6.0)
                .fill(if blame_on { p.accent.alpha(0.2) } else { p.layer2 })
                .border(1.0, p.border)
                .hover(p.hover)
                .hit()
                .help(crate::i18n::t("Toggle inline git blame for the current cursor line"))
                .on_press(move |s: &mut State| {
                    if let Some(v) = active_view_mut_in(s) {
                        v.blame_open = !v.blame_open;
                        s.blame_ui.rel.clear();
                    }
                    s.touch_chrome();
                })
                .child(text(crate::i18n::t("Blame")).font(UI).color(p.text)),
        );
        if crate::git_conflict::has_unresolved_markers(&view.edit.text) {
            out.push(
                row()
                    .key("file-conflict-toggle")
                    .h(26.0)
                    .px(10.0)
                    .center_y()
                    .radius(6.0)
                    .fill(if state.conflict_card_open { p.warning.alpha(0.2) } else { p.layer2 })
                    .border(1.0, p.warning)
                    .hover(p.hover)
                    .hit()
                    .help("Guided merge/rebase conflict resolution")
                    .on_press(|s: &mut State| {
                        s.conflict_card_open = !s.conflict_card_open;
                        s.touch_chrome();
                    })
                    .child(text(format!("{} ({})", crate::i18n::t("Conflict"), crate::git_conflict::hunk_count(&view.edit.text))).font(UI).color(p.warning)),
            );
        }
    }
    if matches!(view.kind, Kind::Markdown | Kind::Csv) {
        let preview = view.preview;
        out.push(
            row()
                .key("file-view-mode")
                .h(26.0)
                .px(10.0)
                .center_y()
                .radius(6.0)
                .fill(p.layer2)
                .border(1.0, p.border)
                .hover(p.hover)
                .hit()
                .on_press(|s: &mut State| {
                    if let Some(i) = s.active_file {
                        if let Some(v) = s.open_files.get_mut(i) { toggle_preview(v); }
                    } else if let Some(v) = s.file_view.as_mut() {
                        toggle_preview(v);
                    }
                    s.touch_chrome();
                })
                .child(text(if preview { crate::i18n::t("Source") } else { crate::i18n::t("Preview") }).font(UI).color(p.text)),
        );
    }
    if view.large_lines.is_some() {
        out.push(
            row()
                .key("file-large-badge")
                .h(26.0)
                .px(10.0)
                .center_y()
                .radius(6.0)
                .fill(p.layer2)
                .child(
                    text(crate::i18n::t("Large file — read-only preview"))
                        .font(UI)
                        .color(p.muted),
                ),
        );
    } else if !matches!(view.kind, Kind::Image | Kind::Binary) {
        let dirty = view.is_dirty();
        out.push(
            row()
                .key("file-save")
                .h(26.0)
                .px(10.0)
                .center_y()
                .radius(6.0)
                .fill(if dirty { p.accent } else { p.layer2 })
                .hover(p.hover)
                .hit()
                .on_press(|s: &mut State| save(s))
                .child(
                    text(if dirty { crate::i18n::t("Save (Ctrl+S)") } else { crate::i18n::t("Saved") })
                        .font(UI)
                        .color(if dirty { p.bg_base } else { p.muted }),
                ),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn markdown_images_are_retained_until_they_decode() {
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
        let retained = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let first = super::markdown_image(&assets, "icon.png", &cache, &retained).expect("local image");
        drop(first);
        let held = retained
            .lock()
            .unwrap()
            .get(&assets.join("icon.png"))
            .cloned()
            .expect("the decoding image must stay alive in state");
        let size = held.wait().expect("decode icon.png");
        assert!(size[0] > 0 && size[1] > 0 && held.error().is_none());
    }

    #[test]
    fn markdown_images_resolve_local_paths_and_skip_remote_sources() {
        let dir = std::env::temp_dir().join(format!("pi-rune-md-img-{}", std::process::id()));
        let assets = dir.join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        let png = assets.join("shot one.png");
        std::fs::write(&png, b"not-decoded-here").unwrap();
        assert_eq!(super::markdown_image_path(&dir, "assets/shot%20one.png"), Some(png.clone()));
        assert_eq!(super::markdown_image_path(&dir, "assets/shot one.png#top"), Some(png.clone()));
        assert_eq!(super::markdown_image_path(&dir, "assets/shot one.png?raw=1"), Some(png));
        assert_eq!(super::markdown_image_path(&dir, "missing.png"), None);
        assert_eq!(super::markdown_image_path(&dir, "https://example.com/a.png"), None);
        assert_eq!(super::markdown_image_path(&dir, "data:image/png;base64,AAAA"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn classifies_markdown_csv_images_and_binary() {
        use super::Kind;
        assert_eq!(super::classify(Path::new("a.md"), true), Kind::Markdown);
        assert_eq!(super::classify(Path::new("a.csv"), true), Kind::Csv);
        assert_eq!(super::classify(Path::new("a.svg"), true), Kind::Image);
        assert_eq!(super::classify(Path::new("a.png"), false), Kind::Image);
        assert_eq!(super::classify(Path::new("a.rs"), true), Kind::Text);
        assert_eq!(super::classify(Path::new("a.zip"), false), Kind::Binary);
    }

    #[test]
    fn scrolled_editor_word_and_line_bounds_handle_utf8() {
        assert_eq!(super::word_bounds("return null;", 3), (0, 6));
        assert_eq!(super::word_bounds("故障 FAULT", 4), (0, "故障".len()));
        assert_eq!(super::word_bounds("故障 FAULT", 8), ("故障 ".len(), "故障 FAULT".len()));
        assert_eq!(super::line_bounds("one\ntwo\nthree", 5), (4, 7));
        assert_eq!(super::line_bounds("one\ntwo", 99), (4, 7));
    }
}


#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod blame_and_conflict_tests {
    use super::*;

    #[test]
    fn resolve_conflict_in_view_resolves_selected_or_all_and_marks_dirty() {
        let content = "head\n<<<<<<< ours\nkeep me\n=======\ntake incoming\n>>>>>>> inc\ntail\n";
        let dir = std::env::temp_dir().join(format!("pi-conflict-view-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("c.txt");
        std::fs::write(&path, content).unwrap();
        let mut view = FileView {
            rel: "c.txt".into(), abs: path.clone(), kind: Kind::Text, edit: TextEdit::new(content),
            saved_text: content.into(), preview: false, image: None, bytes: content.len(),
            large_lines: None, large_rev: 0, blame_open: false, remote_readonly: false, find: Default::default(),
            scroll_y: rune::Live::new(0.0), drag_anchor: None, scroll_hit_needs_correction: false,
            click_run: None, disk_stamp: None,
        };
        assert_eq!(cursor_line(&view.edit.text, 8), 2);
        assert!(resolve_conflict_in_view(&mut view, Some(0), crate::git_conflict::HunkChoice::Theirs));
        assert!(view.edit.text.contains("take incoming") && !view.edit.text.contains("keep me"));
        assert!(!crate::git_conflict::has_unresolved_markers(&view.edit.text));
        assert!(view.is_dirty(), "resolution in editor marks buffer dirty for review before saving");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inline_blame_background_lookup_and_cache_work_end_to_end() {
        let dir = std::env::temp_dir().join(format!("pi-blame-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let g = |args: &[&str]| {
            assert!(std::process::Command::new("git").arg("-C").arg(&dir).args(args).output().unwrap().status.success(), "git {args:?}");
        };
        g(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a.txt"), "hello\nworld\n").unwrap();
        g(&["add", "a.txt"]);
        g(&["-c", "user.name=Blame Author", "-c", "user.email=b@e", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "first"]);

        let mut state = crate::state::State::default();
        state.cwd = Some(dir.to_string_lossy().into_owned());
        crate::file_viewer::open(&mut state, "a.txt").unwrap();
        assert!(active_view_mut_in(&mut state).is_some());
        active_view_mut_in(&mut state).unwrap().blame_open = true;
        state.blame_ui.rel.clear();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        poll_blame(&mut state);
        while state.blame_ui.pending && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(25));
            poll_blame(&mut state);
        }
        assert!(!state.blame_ui.pending, "background blame finished within deadline");
        assert!(state.blame_ui.text.contains("Blame Author"), "got blame text: {}", state.blame_ui.text);
        assert!(!state.blame_ui.commit.is_empty());
        let cached_commit = state.blame_ui.commit.clone();
        // Force lookup again with empty summary: cache serves immediately without pending worker.
        state.blame_ui.text.clear();
        poll_blame(&mut state);
        assert!(!state.blame_ui.pending && state.blame_ui.commit == cached_commit, "served from BlameCache");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod md_open_bench_tests {
    #[test]
    fn large_markdown_preview_uses_windowed_virtual_blocks() {
        use rune::{Env, Runtime, ScrollSpec};
        let mut md_text = String::new();
        for i in 0..400 {
            md_text.push_str(&format!("## Section {i}\n\nParagraph with `code` and **bold** text for block {i}.\n\n```rust\nlet value_{i} = {i} * 2;\n```\n\n"));
        }
        let style = rune_kit::MarkdownStyle::neutral(true);
        let build = |windowed: bool| {
            let mut rt = Runtime::new(
                (md_text.clone(), style.clone(), windowed),
                |(src, s, w): &(String, rune_kit::MarkdownStyle, bool), _| {
                    rune::col()
                        .key("file-md-scroll")
                        .size(900.0, 700.0)
                        .scroll(ScrollSpec { stick_bottom: false })
                        .child(
                            rune_kit::markdown::Markdown::new(src.as_str())
                                .style(s.clone())
                                .selectable(true)
                                .windowed(*w)
                                .render(s),
                        )
                },
                (900.0, 700.0),
                Env::new(true, 1.0),
            );
            rt.frame(0.0);
            rt.elements().len()
        };
        let eager_n = build(false);
        let win_n = build(true);
        assert!(win_n < 200, "windowed preview mounts only visible blocks + overscan, got {win_n} (eager was {eager_n})");
        assert!(eager_n > win_n * 5, "eager control mounts the whole document ({eager_n} vs {win_n})");
    }
}
