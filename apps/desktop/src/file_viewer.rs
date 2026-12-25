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

fn code_base(state: &State, p: &Pal) -> rune::Color {
    if state.prefs.code_follow_theme {
        p.bg_base
    } else {
        crate::settings::parse_hex(&state.prefs.code_hex).unwrap_or(p.bg_base)
    }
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
                            .child(editor.build(&kit))
                    },
                ),
            );
            crate::file_find::wrap(content, crate::file_find::bar(view, p))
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
pub fn header_actions(view: &FileView, p: &Pal) -> Vec<El> {
    let mut out = Vec::new();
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
