//! The terminal panel: a local PTY ([`crate::pty::Pty`]) fed into the reference's VT engine
//! (`opencode-rune/crates/terminal`'s `spawn_stream`).
//!
//! pi has no PTY service, so the bytes come from a shell this client spawns; everything above the
//! byte stream — escape sequences, scrolling regions, alt screen, wide glyphs — is the reference's
//! Ghostty VT, not ours.

use std::sync::Arc;

use terminal::{RestoreState, StreamHandle, TerminalConfig, TerminalSession, TerminalSnapshot};

use crate::pty::Pty;

/// One running terminal: the shell, the VT engine, and the pipe between them.
pub struct Terminal {
    pty: Pty,
    session: TerminalSession,
    handle: StreamHandle,
    size: std::sync::Mutex<(u16, u16)>,
}

impl Terminal {
    /// Starts a shell in `cwd`, sized `cols × rows`.
    pub fn start(
        cwd: Option<&std::path::Path>,
        cols: u16,
        rows: u16,
        waker: rune::Waker,
    ) -> Result<Self, String> {
        let cell = (8u32, 18u32);
        let pty = Pty::spawn(None, cwd, cols, rows, cell, waker.clone())?;
        let config = TerminalConfig { cols, rows, cell_w_px: cell.0, cell_h_px: cell.1, ..TerminalConfig::default() };
        let (session, handle) = TerminalSession::spawn_stream(config, Some(RestoreState::default()), waker)?;
        Ok(Terminal { pty, session, handle, size: std::sync::Mutex::new((cols, rows)) })
    }

    /// Pumps shell output into the VT engine. Returns whether the screen changed.
    pub fn tick(&self) -> bool {
        let bytes = self.pty.take_output();
        if bytes.is_empty() {
            return false;
        }
        self.handle.feed(&bytes);
        true
    }

    pub fn snapshot(&self) -> Arc<TerminalSnapshot> {
        self.session.snapshot()
    }

    pub fn write(&self, text: &str) -> std::io::Result<()> {
        self.pty.write(text.as_bytes())
    }

    /// Tells the shell the panel's new cell size, when it actually changed.
    pub fn resize_if_changed(&self, cols: u16, rows: u16, cell: (u32, u32)) {
        let mut guard = self.size.lock().unwrap_or_else(|e| e.into_inner());
        let cols = cols.max(8);
        let rows = rows.max(2);
        if *guard == (cols, rows) {
            return;
        }
        *guard = (cols, rows);
        let _ = self.pty.resize(cols, rows, cell);
        // The VT engine keeps its own grid size: tell it too, or the screen stays at the old cols.
        self.session.resize(cols, rows, cell.0, cell.1);
    }

    pub fn write_bytes(&self, bytes: &[u8]) -> std::io::Result<()> {
        self.pty.write(bytes)
    }

    pub fn alive(&self) -> bool {
        self.pty.alive()
    }
}

/// Shows or hides the terminal panel; the first show starts the shell.
pub fn toggle(state: &mut crate::state::State) {
    state.terminal_open = !state.terminal_open;
    if state.terminal_open && state.terminal.is_none() {
        let cwd = state.cwd.clone().map(std::path::PathBuf::from);
        let waker = state
            .pi_waker
            .clone()
            .unwrap_or_else(|| std::sync::Arc::new(|| {}) as rune::Waker);
        match Terminal::start(cwd.as_deref(), 80, 20, waker) {
            Ok(term) => state.terminal = Some(term),
            Err(error) => state.note_fault(format!("terminal: {error}"), None),
        }
    }
    state.touch_chrome();
}

/// The panel's view: one line per screen row, in the reference's monospace style.
pub const CELL: (u32, u32) = (8, 18);

/// Cell metrics for a terminal font size: the 13 pt default is exactly `(8, 18)`.
pub fn cell_size(size_pt: f32) -> (u32, u32) {
    let scale = (size_pt.clamp(9.0, 24.0)) / 13.0;
    ((8.0 * scale).round().max(4.0) as u32, (18.0 * scale).round().max(10.0) as u32)
}

fn code_style(size_pt: f32) -> rune::TextStyle {
    rune::TextStyle::new(size_pt.clamp(9.0, 24.0), 440.0).mono().lh(cell_size(size_pt).1 as f32)
}
const PANEL_PAD: f32 = 16.0;

pub fn panel(state: &crate::state::State, p: &opencode_ui::palette::Pal, win: [f32; 2]) -> Option<rune::El> {
    if !state.terminal_open {
        return None;
    }
    let term = state.terminal.as_ref()?;
    // The panel's cell grid follows the panel's own size: side is a column of `terminal_width`,
    // bottom is the column's width over 220 pt.
    let (w, h) = match state.prefs.terminal {
        crate::settings::TerminalPlacement::Side => (state.prefs.terminal_width, win[1] - PANEL_PAD),
        crate::settings::TerminalPlacement::Bottom => (win[0] - 240.0 - 32.0, 220.0),
    };
    let cell = cell_size(state.prefs.terminal_font_size);
    let cols = (((w - PANEL_PAD) / cell.0 as f32).floor() as i64).clamp(8, 400) as u16;
    let rows = (((h - PANEL_PAD) / cell.1 as f32).floor() as i64).clamp(2, 200) as u16;
    term.resize_if_changed(cols, rows, cell);
    let snap = term.snapshot();
    let mut body = rune::col()
        .key("terminal-rows")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .padding(8.0)
        .scroll(rune::ScrollSpec { stick_bottom: false });
    // Per-cell colour, as the VT engine computed it: `row.cells[i].fg` as text spans, `row.bg_spans`
    // as blocks behind them, and the cursor's cell marked. Drawing the row as one string lost every
    // colour a prompt like powerlevel10k paints (pitfalls #119).
    let cell = cell_size(state.prefs.terminal_font_size);
    let term_font = code_style(state.prefs.terminal_font_size);
    let (cw, ch) = (cell.0 as f32, cell.1 as f32);
    let default_bg = snap.bg.to_rune();
    let cursor = &snap.cursor;
    for (at, row) in snap.screen_rows.iter().take(snap.rows as usize).enumerate() {
        // The last cell that has a glyph: trailing blanks need no nodes (the row's fill is the
        // background).
        let width = (snap.cols as usize).min(row.cells.len());
        let cells = &row.cells[..width];
        let last = cells
            .iter()
            .rposition(|cell| !row.cell_string(cell).trim().is_empty())
            .map_or(0, |at| at + 1);
        if last == 0 && !(cursor.visible && cursor.in_viewport && cursor.row as usize == at) {
            continue;
        }
        let mut row_el = rune::el()
            .key(format!("term-row-{at}"))
            .w_full()
            .h(ch)
            .fill(default_bg);
        for span in &row.bg_spans {
            if let Some(rgb) = span.color {
                let colour = rgb.to_rune();
                if colour != default_bg {
                    let start = span.start_col as f32 * cw;
                    let width = (span.end_col.saturating_sub(span.start_col)) as f32 * cw;
                    row_el = row_el.child(
                        rune::el().absolute(start, 0.0).w(width).h(ch).fill(colour),
                    );
                }
            }
        }
        // One run per stretch of single-width cells sharing a colour: a prompt has a handful of
        // segments, not one node per column. Wide glyphs are placed by themselves so the grid
        // column is what positions them — a flowing string drifts against the background spans.
        let mut col = 0usize;
        while col < last {
            let cell = &cells[col];
            let glyph = row.cell_string(cell);
            if cell.width > 1 {
                row_el = row_el.child(
                    rune::el()
                        .absolute(col as f32 * cw, 0.0)
                        .w(cell.width as f32 * cw)
                        .h(ch)
                        .child(rune::text(glyph).font(term_font).color(cell.fg.to_rune())),
                );
                col += cell.width as usize;
                continue;
            }
            let fg = cell.fg;
            let mut text_run = String::new();
            let start = col;
            while col < last {
                let next = &cells[col];
                if next.width != 1 || next.fg.r != fg.r || next.fg.g != fg.g || next.fg.b != fg.b {
                    break;
                }
                text_run.push_str(&row.cell_string(next));
                col += 1;
            }
            row_el = row_el.child(
                rune::el()
                    .absolute(start as f32 * cw, 0.0)
                    .h(ch)
                    .child(rune::text(text_run).font(term_font).color(fg.to_rune())),
            );
        }
        if cursor.visible && cursor.in_viewport && cursor.row as usize == at {
            row_el = row_el.child(
                rune::el()
                    .key("term-cursor")
                    .absolute(cursor.col as f32 * cw, 0.0)
                    .w(cw)
                    .h(ch)
                    .fill(snap.cursor_color.to_rune().alpha(0.45)),
            );
        }
        body = body.child(row_el);
    }
    Some(
        rune::col()
            .key("terminal-panel")
            .w_full()
            .h_full()
            .radius(10.0)
            .fill(p.layer1.alpha(state.prefs.panel_alpha))
            // A press inside takes the keyboard; the ring says who has it.
            .border(if state.terminal_focused { 1.5 } else { 1.0 }, if state.terminal_focused { p.accent } else { p.border })
            .on_press(|s: &mut crate::state::State| {
                s.terminal_focused = true;
                s.touch_chrome();
            })
            // Paste goes straight to the shell while the terminal has the keyboard.
            .on_paste(|s: &mut crate::state::State, text: &str, _tx: &mut rune::Tx| {
                if s.terminal_focused
                    && let Some(term) = s.terminal.as_ref()
                {
                    let _ = term.write(text);
                }
            })
            // 32 pt header: title + close, then the grid. Clicking close hides the panel and
            // hands the keyboard back to the composer.
            .child(
                rune::row()
                    .key("terminal-header")
                    .w_full()
                    .h(32.0)
                    .pl(12.0).pr(8.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        rune::text(crate::i18n::t("Terminal"))
                            .font(opencode_ui::style::UI_MED)
                            .color(p.muted)
                            .grow(1.0),
                    )
                    .child(
                        rune::row()
                            .key("terminal-close")
                            .w(24.0)
                            .h(24.0)
                            .radius(6.0)
                            .hover(p.hover)
                            .hit()
                            .pl(5.0)
                            .pt(0.0)
                            .child(rune::text("×").font(opencode_ui::style::UI).color(p.muted))
                            .on_press(|s: &mut crate::state::State| toggle(s)),
                    ),
            )
            .child(rune::el().w_full().h(0.5).fill(p.border))
            .child(body),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizing_the_panel_resizes_the_shell_grid() {
        let term = Terminal::start(None, 60, 12, std::sync::Arc::new(|| {}) as rune::Waker).expect("a terminal");
        assert_eq!(term.snapshot().cols, 60);
        term.resize_if_changed(90, 30, CELL);
        term.tick();
        term.resize_if_changed(90, 30, CELL); // a second call with the same size is a no-op
        let _ = term.write("echo resized-marker-3\n");
        let mut cols = 0;
        let mut text = String::new();
        for _ in 0..300 {
            term.tick();
            let snap = term.snapshot();
            cols = snap.cols;
            text = snap.screen_rows.iter().map(|r| r.trimmed_text().to_owned()).collect::<Vec<_>>().join("\n");
            if text.contains("resized-marker-3") { break; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(cols, 90, "the VT engine follows the panel's columns");
        assert!(text.contains("resized-marker-3"), "{text:?}");
    }

    #[test]
    fn a_shell_started_through_the_vt_engine_shows_its_output() {
        let term = Terminal::start(None, 60, 12, std::sync::Arc::new(|| {}) as rune::Waker).expect("a terminal");
        term.write("echo vt-marker-9\n").expect("a command");
        let mut text = String::new();
        for _ in 0..300 {
            term.tick();
            text = term
                .snapshot()
                .screen_rows
                .iter()
                .map(|row| row.trimmed_text().to_owned())
                .collect::<Vec<_>>()
                .join("\n");
            if text.contains("vt-marker-9") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(text.contains("vt-marker-9"), "screen was {text:?}");
    }
}
