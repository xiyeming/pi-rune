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
enum TermBackend {
    Local(Pty),
    AttachedTask { pty: Arc<Pty>, sub: crate::pty::PtySubscription },
}

pub struct Terminal {
    pty: TermBackend,
    pub task_run_id: Option<u64>,
    session: TerminalSession,
    handle: StreamHandle,
    size: std::sync::Mutex<(u16, u16)>,
    last_generation: std::sync::atomic::AtomicU64,
    theme_dark: std::sync::atomic::AtomicBool,
    pub tmux_session: Option<String>,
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
        Ok(Terminal { pty: TermBackend::Local(pty), task_run_id: None, session, handle, size: std::sync::Mutex::new((cols, rows)), last_generation: std::sync::atomic::AtomicU64::new(0), theme_dark: std::sync::atomic::AtomicBool::new(true), tmux_session: None })
    }

    /// Starts (or attaches to) a persistent tmux session; closing the client PTY detaches only.
    pub fn start_tmux(
        session_name: &str,
        cwd: Option<&std::path::Path>,
        cols: u16,
        rows: u16,
        waker: rune::Waker,
    ) -> Result<Self, String> {
        crate::tmux::ensure_session(session_name, cwd)?;
        let cell = (8u32, 18u32);
        let args = vec!["attach-session".to_owned(), "-t".to_owned(), session_name.to_owned()];
        let pty = Pty::spawn_command("tmux", &args, cwd, cols, rows, cell, waker.clone())?;
        let config = TerminalConfig { cols, rows, cell_w_px: cell.0, cell_h_px: cell.1, ..TerminalConfig::default() };
        let (session, handle) = TerminalSession::spawn_stream(config, Some(RestoreState::default()), waker)?;
        Ok(Terminal { pty: TermBackend::Local(pty), task_run_id: None, session, handle, size: std::sync::Mutex::new((cols, rows)), last_generation: std::sync::atomic::AtomicU64::new(0), theme_dark: std::sync::atomic::AtomicBool::new(true), tmux_session: Some(session_name.to_owned()) })
    }

    pub fn start_program(program: &str, args: &[String], cwd: Option<&std::path::Path>, cols: u16, rows: u16, waker: rune::Waker) -> Result<Self, String> {
        let cell = (8u32, 18u32);
        let pty = Pty::spawn_command(program, args, cwd, cols, rows, cell, waker.clone())?;
        let config = TerminalConfig { cols, rows, cell_w_px: cell.0, cell_h_px: cell.1, ..TerminalConfig::default() };
        let (session, handle) = TerminalSession::spawn_stream(config, Some(RestoreState::default()), waker)?;
        Ok(Terminal { pty: TermBackend::Local(pty), task_run_id: None, session, handle, size: std::sync::Mutex::new((cols, rows)), last_generation: std::sync::atomic::AtomicU64::new(0), theme_dark: std::sync::atomic::AtomicBool::new(true), tmux_session: None })
    }

    /// Pumps shell output into the VT engine. Returns whether the published VT snapshot advanced.
    ///
    /// Feeding bytes returns *before* the worker has parsed them: the frame that feeds must not
    /// claim the screen changed (it would draw the old snapshot), and the frame the worker's waker
    /// triggers afterwards must see `generation` advance so Rune actually repaints.
    /// Attaches a viewer tab to an existing task PTY without spawning another process. Closing
    /// this tab drops only its subscription/reference, never the task process.
    pub fn start_attached_task(run_id: u64, pty: Arc<Pty>, waker: rune::Waker) -> Result<Self, String> {
        let sub = pty.subscribe(true);
        let cell = (8u32, 18u32);
        let config = TerminalConfig { cols: 120, rows: 30, cell_w_px: cell.0, cell_h_px: cell.1, ..TerminalConfig::default() };
        let (session, handle) = TerminalSession::spawn_stream(config, Some(RestoreState::default()), waker)?;
        Ok(Terminal { pty: TermBackend::AttachedTask { pty, sub }, task_run_id: Some(run_id), session, handle, size: std::sync::Mutex::new((120, 30)), last_generation: std::sync::atomic::AtomicU64::new(0), theme_dark: std::sync::atomic::AtomicBool::new(true), tmux_session: None })
    }

    fn pty_write(&self, bytes: &[u8]) -> std::io::Result<()> {
        match &self.pty {
            TermBackend::Local(pty) => pty.write(bytes),
            TermBackend::AttachedTask { pty, .. } => pty.write(bytes),
        }
    }

    pub fn tick(&self) -> bool {
        let bytes = match &self.pty {
            TermBackend::Local(pty) => pty.take_output(),
            TermBackend::AttachedTask { sub, .. } => sub.take_output(),
        };
        if !bytes.is_empty() {
            self.handle.feed(&bytes);
        }
        let generation = self.session.generation();
        let last = self.last_generation.swap(generation, std::sync::atomic::Ordering::Relaxed);
        generation != last
    }

    /// Writes pasted text straight to the shell PTY. `WorkerCmd::Paste` only fills the VT
    /// worker's internal `out_bytes` (for server-owned PTYs), which goes nowhere in `spawn_stream`
    /// mode — so we encode bracketed paste ourselves from the snapshot's mode flag.
    pub fn paste(&self, text: &str) {
        self.session.scroll(terminal::ScrollOp::Bottom);
        let bracketed = self.session.snapshot().bracketed_paste;
        if bracketed {
            let _ = self.pty_write(b"\x1b[200~");
        }
        let _ = self.pty_write(text.as_bytes());
        if bracketed {
            let _ = self.pty_write(b"\x1b[201~");
        }
    }

    fn sync_theme(&self, p: &opencode_ui::palette::Pal) {
        use std::sync::atomic::Ordering;
        if self.theme_dark.load(Ordering::Relaxed) == p.dark {
            return;
        }
        self.theme_dark.store(p.dark, Ordering::Relaxed);
        let base = if p.dark { terminal::TerminalTheme::opencode_dark() } else { terminal::TerminalTheme::opencode_light() };
        let fg = terminal::Rgb::from_rune(p.term_fg);
        self.session.set_theme(terminal::TerminalTheme {
            dark: p.dark,
            fg,
            bg: terminal::Rgb::from_rune(p.bg_base),
            cursor: fg,
            selection_alpha: if p.dark { 0.25 } else { 0.20 },
            ansi_base: base.ansi_base,
        });
    }

    pub fn select(&self, op: terminal::SelectionOp) {
        self.session.select(op);
    }

    pub fn selected_text(&self) -> Option<String> {
        self.session.selected_text()
    }

    pub fn scroll(&self, op: terminal::ScrollOp) {
        self.session.scroll(op);
    }

    pub fn shell_pid(&self) -> Option<u32> {
        match &self.pty {
            TermBackend::Local(pty) => pty.process_id(),
            TermBackend::AttachedTask { pty, .. } => pty.process_id(),
        }
    }

    pub fn generation(&self) -> u64 {
        self.session.generation()
    }

    pub fn snapshot(&self) -> Arc<TerminalSnapshot> {
        self.session.snapshot()
    }

    pub fn write(&self, text: &str) -> std::io::Result<()> {
        self.session.scroll(terminal::ScrollOp::Bottom);
        self.pty_write(text.as_bytes())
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
        match &self.pty {
            TermBackend::Local(pty) => { let _ = pty.resize(cols, rows, cell); }
            TermBackend::AttachedTask { pty, .. } => { let _ = pty.resize(cols, rows, cell); }
        }
        // The VT engine keeps its own grid size: tell it too, or the screen stays at the old cols.
        self.session.resize(cols, rows, cell.0, cell.1);
    }

    pub fn write_bytes(&self, bytes: &[u8]) -> std::io::Result<()> {
        self.session.scroll(terminal::ScrollOp::Bottom);
        self.pty_write(bytes)
    }

    pub fn alive(&self) -> bool {
        match &self.pty {
            TermBackend::Local(pty) => pty.alive(),
            TermBackend::AttachedTask { pty, .. } => pty.alive(),
        }
    }

    /// Whether the shell produced output that has not been fed into the VT yet.
    pub fn has_pending_output(&self) -> bool {
        match &self.pty {
            TermBackend::Local(pty) => pty.has_pending(),
            TermBackend::AttachedTask { sub, .. } => sub.has_pending(),
        }
    }
}


/// One terminal tab: a shell + VT engine with its own scrollback and title.
pub struct TerminalTab {
    pub id: u64,
    pub title: String,
    /// New output arrived while this tab was in the background.
    pub unread: bool,
    pub term: Terminal,
}

/// Inline rename card for a terminal tab.
pub struct RenamePrompt {
    pub id: u64,
    pub name: rune::TextEdit,
}

/// Multiple terminal tabs; hiding the panel keeps every shell alive in the background.
#[derive(Default)]
pub struct TerminalTabs {
    pub tabs: Vec<TerminalTab>,
    pub active: usize,
    pub next_id: u64,
    pub rename: Option<RenamePrompt>,
    /// Persistent sessions the user detached by closing a tab (don't auto-reattach them right away).
    pub manual_detached: std::collections::HashSet<String>,
    pub last_discover: std::cell::Cell<Option<std::time::Instant>>,
}

impl TerminalTabs {
    pub fn active(&self) -> Option<&Terminal> {
        self.tabs.get(self.active).map(|t| &t.term)
    }

    pub fn new_tab(&mut self, cwd: Option<&std::path::Path>, waker: rune::Waker) -> Result<(), String> {
        self.new_tab_mode(cwd, waker, false)
    }

    pub fn new_tab_mode(&mut self, cwd: Option<&std::path::Path>, waker: rune::Waker, persistent: bool) -> Result<(), String> {
        let use_tmux = persistent && crate::tmux::available();
        let tmux_name = if use_tmux { Some(crate::tmux::new_unique_name()) } else { None };
        let term = if let Some(name) = &tmux_name {
            Terminal::start_tmux(name, cwd, 80, 20, waker)?
        } else {
            Terminal::start(cwd, 80, 20, waker)?
        };
        let id = self.next_id;
        self.next_id += 1;
        let base = cwd
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .or_else(|| {
                std::env::var("SHELL").ok().and_then(|shell| {
                    std::path::Path::new(&shell)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
            })
            .unwrap_or_else(|| "Terminal".to_owned());
        let title = if self.tabs.iter().all(|tab| tab.title != base) {
            base
        } else {
            (2..)
                .map(|n| format!("{base} {n}"))
                .find(|candidate| self.tabs.iter().all(|tab| &tab.title != candidate))
                .unwrap_or(base)
        };
        self.tabs.push(TerminalTab { id, title, unread: false, term });
        self.active = self.tabs.len() - 1;
        Ok(())
    }

    /// Attaches (or switches to an already attached) persistent tmux session. Background attaches
    /// do not steal focus from the active terminal tab.
    pub fn attach_tmux_session(&mut self, name: &str, cwd: Option<&std::path::Path>, waker: rune::Waker, activate: bool) -> Result<(), String> {
        if !crate::tmux::is_valid_session_name(name) {
            return Err(format!("not a shared pi-rune terminal session: {name}"));
        }
        if let Some(idx) = self.tabs.iter().position(|t| t.term.tmux_session.as_deref() == Some(name)) {
            if activate {
                self.switch(idx);
            }
            return Ok(());
        }
        let term = Terminal::start_tmux(name, cwd, 80, 20, waker)?;
        let id = self.next_id;
        self.next_id += 1;
        let short = name.strip_prefix(crate::tmux::SESSION_PREFIX).unwrap_or(name);
        let title = cwd
            .and_then(|p| p.file_name())
            .map(|n| format!("{} · {}", n.to_string_lossy(), &short[short.len().saturating_sub(4)..]))
            .unwrap_or_else(|| format!("TM·{short}"));
        self.tabs.push(TerminalTab { id, title, unread: !activate, term });
        if activate {
            self.active = self.tabs.len() - 1;
        }
        self.manual_detached.remove(name);
        Ok(())
    }

    /// Opens an interactive SSH terminal tab (`ssh -tt`), allowing password prompts on TTY.
    pub fn start_ssh_terminal(&mut self, host: &str, waker: rune::Waker) -> Result<(), String> {
        if !crate::ssh::is_valid_host(host) {
            return Err(format!("invalid SSH host: {host}"));
        }
        let args = vec!["-tt".to_owned(), "-o".to_owned(), "ConnectTimeout=10".to_owned(), host.to_owned()];
        let term = Terminal::start_program("ssh", &args, None, 80, 24, waker)?;
        let id = self.next_id;
        self.next_id += 1;
        let base = format!("SSH {host}");
        let title = if self.tabs.iter().all(|t| t.title != base) {
            base
        } else {
            (2..).map(|n| format!("{base} {n}")).find(|c| self.tabs.iter().all(|t| &t.title != c)).unwrap_or(base)
        };
        self.tabs.push(TerminalTab { id, title, unread: false, term });
        self.active = self.tabs.len() - 1;
        Ok(())
    }

    /// Explicitly kills the tmux session (shell/program inside too), then closes its tab.
    pub fn kill_persistent_at(&mut self, index: usize) {
        if let Some(tab) = self.tabs.get(index)
            && let Some(name) = tab.term.tmux_session.clone() {
                crate::tmux::kill_session(&name);
                self.manual_detached.remove(&name);
            }
        self.close_where(|i, _| i == index);
    }

    /// Discovers surviving `pirune-*` tmux sessions (reopen after app restart, or terminals the
    /// agent opened via `term_open`) and attaches them as tabs without stealing focus.
    pub fn discover_persistent(&mut self, cwd: Option<&std::path::Path>, waker: rune::Waker, force: bool) -> bool {
        if !crate::tmux::available() {
            return false;
        }
        let now = std::time::Instant::now();
        if !force
            && let Some(last) = self.last_discover.get()
                && now.duration_since(last) < std::time::Duration::from_millis(2500) {
                    return false;
                }
        self.last_discover.set(Some(now));
        let mut changed = false;
        for s in crate::tmux::list_sessions() {
            if self.manual_detached.contains(&s.name) {
                continue;
            }
            if self.tabs.iter().any(|t| t.term.tmux_session.as_deref() == Some(s.name.as_str())) {
                continue;
            }
            if self.attach_tmux_session(&s.name, cwd, waker.clone(), false).is_ok() {
                changed = true;
            }
        }
        changed
    }


    /// Activates a tab and clears its unread marker.
    pub fn switch(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active = index;
            self.tabs[index].unread = false;
        }
    }

    /// Closes every tab matching the predicate and falls back to the nearest remaining tab.
    pub fn close_where(&mut self, should_close: impl Fn(usize, usize) -> bool) {
        let len = self.tabs.len();
        let active = self.active;
        let flags: Vec<bool> = (0..len).map(|i| should_close(i, len)).collect();
        for (i, tab) in self.tabs.iter().enumerate() {
            if flags[i]
                && let Some(name) = &tab.term.tmux_session {
                    self.manual_detached.insert(name.clone());
                }
        }
        let mut kept = Vec::with_capacity(len);
        let mut active_new = None;
        for (i, tab) in std::mem::take(&mut self.tabs).into_iter().enumerate() {
            if flags[i] {
                continue;
            }
            if i == active {
                active_new = Some(kept.len());
            }
            kept.push(tab);
        }
        if active_new.is_none() && !kept.is_empty() {
            active_new = Some(active.min(kept.len() - 1));
        }
        self.tabs = kept;
        self.active = active_new.unwrap_or(0);
    }

    /// Non-persistent default used by unit tests and bare tab initialisation.
    pub fn ensure_started(&mut self, cwd: Option<&std::path::Path>, waker: rune::Waker) -> Result<(), String> {
        self.ensure_started_mode(cwd, waker, false)
    }

    pub fn ensure_started_mode(&mut self, cwd: Option<&std::path::Path>, waker: rune::Waker, persistent: bool) -> Result<(), String> {
        self.discover_persistent(cwd, waker.clone(), true);
        if self.tabs.is_empty() {
            self.new_tab_mode(cwd, waker, persistent && crate::tmux::available())?;
        }
        Ok(())
    }

    /// Opens (or switches to) a terminal tab attached to a running task's own PTY.
    pub fn attach_task_pty(&mut self, run_id: u64, pty: Arc<Pty>, label: &str, waker: rune::Waker) -> Result<usize, String> {
        if let Some(idx) = self.tabs.iter().position(|t| t.term.task_run_id == Some(run_id)) {
            self.switch(idx);
            return Ok(idx);
        }
        let term = Terminal::start_attached_task(run_id, pty, waker)?;
        let id = self.next_id;
        self.next_id += 1;
        let base = format!("Task · {label}");
        let title = if self.tabs.iter().all(|t| t.title != base) {
            base
        } else {
            (2..).map(|n| format!("{base} {n}")).find(|c| self.tabs.iter().all(|t| &t.title != c)).unwrap_or_else(|| base.clone())
        };
        self.tabs.push(TerminalTab { id, title, unread: false, term });
        self.active = self.tabs.len() - 1;
        Ok(self.active)
    }

    pub fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.close_where(|i, _| i == index);
    }
}

/// Shows or hides the terminal panel; the first show starts the shell.
pub fn toggle(state: &mut crate::state::State) {
    state.terminal_open = !state.terminal_open;
    if state.terminal_open {
        let cwd = state.cwd.clone().map(std::path::PathBuf::from);
        let waker = state
            .pi_waker
            .clone()
            .unwrap_or_else(|| std::sync::Arc::new(|| {}) as rune::Waker);
        if let Err(error) = state.terminals.ensure_started_mode(cwd.as_deref(), waker, state.prefs.terminal_persistent) {
            state.note_fault(format!("terminal: {error}"), None);
        }
    }
    state.touch_chrome();
}

fn point_at(x: f32, y: f32, cell: (u32, u32), v_inset: f32, snap: &terminal::TerminalSnapshot) -> terminal::GridPoint {
    let col = ((x - 8.0) / cell.0 as f32).floor().clamp(0.0, snap.cols.saturating_sub(1) as f32) as u16;
    let row = ((y - v_inset) / cell.1 as f32).floor().clamp(0.0, snap.rows.saturating_sub(1) as f32) as u16;
    terminal::GridPoint::Viewport { col, row }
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

pub fn panel(state: &crate::state::State, p: &opencode_ui::palette::Pal, win: [f32; 2], cx: &mut rune::Cx<crate::state::State>) -> Option<rune::El> {
    if !state.terminal_open {
        return None;
    }
    let term = state.terminals.active()?;
    // The panel's cell grid follows the panel's own size: side is a column of `terminal_width`,
    // bottom is the column's width over 220 pt.
    // Measure the actual rows container instead of hardcoding 220 pt / sidebar widths: the panel
    // is user-resizable, the sidebar may be collapsed, and the header takes 32.5 pt.
    let fallback = match state.prefs.terminal {
        crate::settings::TerminalPlacement::Side => [state.prefs.terminal_width - 6.0, win[1] - 64.5],
        crate::settings::TerminalPlacement::Bottom => [win[0] - 260.0, state.prefs.terminal_height - 48.5],
    };
    let [w, h] = cx.layout_size("terminal-viewport").unwrap_or(fallback);
    let cell = cell_size(state.prefs.terminal_font_size);
    let cols = (((w - PANEL_PAD) / cell.0 as f32).floor() as i64).clamp(8, 400) as u16;
    let rows = (((h - 4.0) / cell.1 as f32).floor() as i64).clamp(2, 200) as u16;
    term.resize_if_changed(cols, rows, cell);
    let ch = cell.1 as f32;
    let v_inset = ((h - rows as f32 * ch) / 2.0).clamp(2.0, 12.0);
    term.sync_theme(p);
    let snap = term.snapshot();
    let mut body = rune::col()
        .key("terminal-rows")
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .fill(rune::Color::TRANSPARENT)
        .pl(8.0)
        .pr(8.0)
        .pt(v_inset)
        .pb(v_inset)
            // Mouse selection: drag = range, double-click = word, triple-click = line.
            .on_drag(move |s: &mut crate::state::State, d: &mut rune::Drag, _tx: &mut rune::Tx| {
                let Some(term) = s.terminals.active() else { return };
                let snap = term.snapshot();
                let cell = cell_size(s.prefs.terminal_font_size);
                let start_pt = point_at(d.start_x, d.start_y, cell, v_inset, &snap);
                let end_pt = point_at(d.x, d.y, cell, v_inset, &snap);
                let terminal::GridPoint::Viewport { col: c0, row: r0 } = start_pt else { return };
                let terminal::GridPoint::Viewport { col: c1, row: r1 } = end_pt else { return };
                match d.phase {
                    rune::Phase::Down => {
                        s.terminal_focused = true;
                        match d.clicks {
                            2 => term.select(terminal::SelectionOp::Word(start_pt)),
                            3.. => term.select(terminal::SelectionOp::Line(start_pt)),
                            _ => {
                                term.select(terminal::SelectionOp::Clear);
                                s.terminal_sel_anchor = Some((c0, r0));
                            }
                        }
                    }
                    rune::Phase::Move => {
                        if let Some((ac, ar)) = s.terminal_sel_anchor {
                            term.select(terminal::SelectionOp::Range {
                                start: terminal::GridPoint::Viewport { col: ac, row: ar },
                                end: terminal::GridPoint::Viewport { col: c1, row: r1 },
                                rectangular: false,
                            });
                        }
                    }
                    rune::Phase::Up => s.terminal_sel_anchor = None,
                }
            });
    // Per-cell colour, as the VT engine computed it: `row.cells[i].fg` as text spans, `row.bg_spans`
    // as blocks behind them, and the cursor's cell marked. Drawing the row as one string lost every
    // colour a prompt like powerlevel10k paints (pitfalls #119).
    let cell = cell_size(state.prefs.terminal_font_size);
    let term_font = code_style(state.prefs.terminal_font_size);
    let (cw, ch) = (cell.0 as f32, cell.1 as f32);
    let term_bg = snap.bg.to_rune();
    // Default cells stay transparent so the panel's glass shows through; only explicit bg spans paint.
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
        // Keep the row's `ch` box even when blank: skipping blank rows packed later rows upward
        // while the VT selection kept original row indices, shifting the highlight off the pointer.
        let mut row_el = rune::el()
            .key(format!("term-row-{at}"))
            .w_full()
            .h(ch)
            .fill(rune::Color::TRANSPARENT);
        if last == 0 {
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
            continue;
        }
        for span in &row.bg_spans {
            if let Some(rgb) = span.color {
                let colour = rgb.to_rune();
                if colour != term_bg {
                    let start = span.start_col as f32 * cw;
                    let width = (span.end_col.saturating_sub(span.start_col)) as f32 * cw;
                    row_el = row_el.child(
                        rune::el().absolute(start, 0.0).w(width).h(ch).fill(colour),
                    );
                }
            }
        }
        // Selection highlight from the VT engine's per-cell `selected` flag.
        let mut sel_col = 0usize;
        while sel_col < last {
            if cells[sel_col].selected {
                let start = sel_col;
                while sel_col < last && cells[sel_col].selected {
                    sel_col += 1;
                }
                row_el = row_el.child(
                    rune::el()
                        .absolute(start as f32 * cw, 0.0)
                        .w((sel_col - start) as f32 * cw)
                        .h(ch)
                        .fill(p.selection),
                );
            } else {
                sel_col += 1;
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
            let cur = snap.cursor_color.to_rune();
            let cell_cur = rune::el()
                .key("term-cursor")
                .absolute(cursor.col as f32 * cw, 0.0)
                .w(cw)
                .h(ch);
            row_el = row_el.child(if state.terminal_focused {
                cell_cur.fill(cur.alpha(0.55))
            } else {
                cell_cur.border(1.0, cur.alpha(0.6))
            });
        }
        body = body.child(row_el);
    }
    // Focus is shown by the shell cursor (solid vs hollow), not by recolouring the card frame.
    let border_w = 1.0f32;
    let border_color = p.border;
    Some(
        // Draw the 1 pt ring on an outer frame and clip the opaque terminal canvas inside it,
        // so the canvas and scrollbar never paint over the left/bottom/right border.
        rune::col()
            .key("terminal-panel-frame")
            .w_full()
            .h_full()
            .min_w(0.0)
            .min_h(0.0)
            .radius(10.0)
            .clip_rounded(10.0)
            .padding(border_w)
            .fill(border_color)
            .child(
        rune::col()
            .key("terminal-panel")
            .w_full()
            .h_full()
            .min_w(0.0)
            .min_h(0.0)
            .radius(9.0)
            .clip_rounded(9.0)
            .fill(crate::settings::panel_look(&state.prefs, p.layer1).0)
            .backdrop_blur(crate::settings::panel_look(&state.prefs, p.layer1).1)
            .on_press(|s: &mut crate::state::State| {
                s.terminal_focused = true;
                s.touch_chrome();
            })
            // Paste goes straight to the shell while the terminal has the keyboard.
            // Wheel scroll drives the VT scrollback buffer (not a DOM-style scroll of visible rows).
            .on_wheel(|s: &mut crate::state::State, ev: rune::WheelEvent, tx: &mut rune::Tx| {
                // Leave wheel events over the header/tab strip to the tab strip's scroll viewport.
                if let Some([_, hy, _, _]) = rune::memo::layout_with("terminal-header", |r| r)
                    && ev.y >= hy
                    && ev.y <= hy + 34.0
                {
                    return false;
                }
                tx.instant();
                let Some(term) = s.terminals.active() else { return false };
                let snap = term.snapshot();
                if snap.mouse_tracking && !ev.mods.shift {
                    return false;
                }
                let step = if ev.precise { 18.0 } else { 9.0 };
                let accum = s.terminal_scroll_px + ev.dy;
                let lines = (accum / step).trunc() as isize;
                s.terminal_scroll_px = accum - (lines as f32) * step;
                if lines != 0 {
                    term.scroll(terminal::ScrollOp::Delta(-lines));
                }
                true
            })
            .on_paste(|s: &mut crate::state::State, text: &str, _tx: &mut rune::Tx| {
                if s.terminal_focused
                    && let Some(term) = s.terminals.active()
                {
                    let _ = term.write(text);
                }
            })
            // 34 pt header: pinned Terminal label, underline tabs centred in the strip, then the
            // overflow list, new-tab and close controls. Closing hides the panel and hands the
            // keyboard back to the composer.
            .child(
                rune::row()
                    .key("terminal-header")
                    .w_full()
                    .h(34.0)
                    .pl(12.0)
                    .pr(6.0)
                    .gap(0.0)
                    .center_y()
                    .child(
                        rune::text(crate::i18n::t("Terminal"))
                            .font(opencode_ui::style::UI_MED)
                            .color(p.text)
                            .pr(10.0),
                    )
                    .child(rune::el().key("terminal-header-rule").w(1.0).h(14.0).fill(p.border))
                    .child(tab_strip(state, p))
                    .child(
                        rune::row()
                            .key("terminal-tab-more")
                            .w(30.0)
                            .h(34.0)
                            .justify_center()
                            .center_y()
                            .hover(p.hover.alpha(0.45))
                            .hit()
                            .on_press(|s: &mut crate::state::State, tx: &mut rune::Tx| {
                                open_tab_list(s, tx);
                            })
                            .child(
                                rune::icon(&rune_theme_opencode::icons::CHEVRON_DOWN, 16.0)
                                    .color(p.muted),
                            ),
                    )
                    .child(
                        rune::row()
                            .key("terminal-new-tab")
                            .w(28.0)
                            .h(34.0)
                            .justify_center()
                            .center_y()
                            .hover(p.hover.alpha(0.45))
                            .hit()
                            .on_press(|s: &mut crate::state::State, tx: &mut rune::Tx| {
                                let cwd = s.cwd.clone().map(std::path::PathBuf::from);
                                let waker = s.pi_waker.clone().unwrap_or_else(|| std::sync::Arc::new(|| {}) as rune::Waker);
                                if let Err(err) = s.terminals.new_tab_mode(cwd.as_deref(), waker, s.prefs.terminal_persistent) {
                                    s.note_fault(err, None);
                                }
                                if let Some(id) = s.terminals.tabs.last().map(|tab| tab.id) {
                                    tx.scroll_into_view_in("terminal-tab-area", format!("terminal-tab-{id}"));
                                }
                                s.terminal_focused = true;
                                s.touch_chrome();
                            })
                            .child(rune::text("+").font(opencode_ui::style::UI_MED).color(p.muted)),
                    )
                    .child(
                        rune::row()
                            .key("terminal-close")
                            .w(28.0)
                            .h(34.0)
                            .justify_center()
                            .center_y()
                            .pb(3.0)
                            .hover(p.hover.alpha(0.45))
                            .hit()
                            .child(rune::text("×").font(opencode_ui::style::UI).color(p.muted))
                            .on_press(|s: &mut crate::state::State| toggle(s)),
                    ),
            )
            .child(rune::el().w_full().h(0.5).fill(p.border))
            .child(
                rune::row()
                    .key("terminal-viewport")
                    .w_full()
                    .grow(1.0)
                    .shrink()
                    .min_h(0.0)
                    .child(body)
                    .children(scrollbar(&snap, p, h)),
            ),
            ),
    )
}


fn tab_strip(state: &crate::state::State, p: &opencode_ui::palette::Pal) -> rune::El {
    let active = state.terminals.active;
    let mut strip = rune::row().key("terminal-tab-strip").h_full().gap(2.0).center_y();
    for (i, tab) in state.terminals.tabs.iter().enumerate() {
        let on = i == active;
        let tab_id = tab.id;
        let title = tab.title.clone();
        let close = rune::row()
            .key(format!("terminal-tab-close-{}", tab.id))
            .w(18.0)
            .h(18.0)
            .justify_center()
            .center_y()
            .pb(2.0)
            .radius(4.0)
            .hover(p.hover)
            .hit()
            .on_press(move |s: &mut crate::state::State, _tx: &mut rune::Tx| {
                request_close_tabs(s, vec![tab_id]);
            })
            .child(rune::text("×").font(opencode_ui::style::UI_SMALL).color(p.faint));
        // Close is always shown on the active tab and revealed on hover for the rest.
        let close = if on { close } else { opencode_ui::style::hover_reveal(close) };
        let unread = tab.unread && !on;
        strip = strip.child(
            rune::col()
                .key(format!("terminal-tab-{}", tab.id))
                .h_full()
                .shrink()
                .child(
                    rune::row()
                        .h(32.0)
                        .pl(10.0)
                        .pr(4.0)
                        .gap(4.0)
                        .center_y()
                        .hover(p.hover.alpha(0.45))
                        .hover_group()
                        .hit()
                        .help(title.clone())
                        .on_press(move |s: &mut crate::state::State, tx: &mut rune::Tx| {
                            tx.instant();
                            s.terminals.switch(i);
                            s.terminal_focused = true;
                            tx.scroll_into_view_in(
                                "terminal-tab-area",
                                format!("terminal-tab-{tab_id}"),
                            );
                            s.touch_chrome();
                        })
                        .on_secondary_press(move |s: &mut crate::state::State, press, tx: &mut rune::Tx| {
                            open_tab_menu(s, i, [press.x, press.y], tx);
                        })
                        .child(
                            rune::text(tab.title.clone())
                                .font(if on { opencode_ui::style::UI_MED } else { opencode_ui::style::UI })
                                .color(if on { p.text } else { p.muted }),
                        )
                        .children(unread.then(|| {
                            rune::el()
                                .key(format!("terminal-tab-unread-{}", tab.id))
                                .size(6.0, 6.0)
                                .radius(3.0)
                                .fill(p.accent)
                        }))
                        .child(close),
                )
                .child(
                    rune::el()
                        .w_full()
                        .h(2.0)
                        .fill(if on { p.accent } else { rune::Color::TRANSPARENT }),
                ),
        );
    }
    let base = crate::settings::panel_look(&state.prefs, p.layer1).0;
    let fade = rune::el()
        .key("terminal-tab-fade")
        .inert()
        .pin(None, Some(0.0), Some(0.0), Some(0.0))
        .w(24.0)
        .h_full()
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0.0, base.alpha(0.0)), (1.0, base)],
        );
    let viewport = rune::col()
        .key("terminal-tab-viewport")
        .w_full()
        .h_full()
        .scroll_xy()
        .on_wheel(|s: &mut crate::state::State, ev: rune::WheelEvent, tx: &mut rune::Tx| {
            // Horizontal wheel / trackpad swipe (`dx`), or plain wheel, scrolls the strip.
            let sign = if s.prefs.invert_horizontal_scroll { -1.0 } else { 1.0 };
            let delta = sign * if ev.dx.abs() >= 0.01 { ev.dx } else { ev.dy };
            if delta.abs() < 0.01 {
                return false;
            }
            let next = (s.terminal_tab_scroll_x + delta).max(0.0);
            if (next - s.terminal_tab_scroll_x).abs() < 0.01 {
                return false;
            }
            s.terminal_tab_scroll_x = next;
            tx.instant();
            tx.scroll_to_x("terminal-tab-viewport", next);
            true
        })
        .child(strip);
    rune::col()
        .key("terminal-tab-area")
        .h_full()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(viewport)
        .child(fade)
}

/// The `▾` dropdown listing every terminal tab for quick jumps.
fn open_tab_list(state: &mut crate::state::State, tx: &mut rune::Tx) {
    use opencode_ui::popup::{Item, Menu, PopupAnchor};
    let mut menu = Menu::new(crate::i18n::t("Terminal tabs"));
    for (i, tab) in state.terminals.tabs.iter().enumerate() {
        menu = menu.item(
            Item::new(format!("terminal-pick-{i}"), tab.title.clone())
                .checked(i == state.terminals.active),
        );
    }
    opencode_ui::popup::open_drawn(
        state,
        menu,
        PopupAnchor::Key("terminal-tab-more".into()),
        tx,
        |s, picked, tx| {
            if let Some(i) = picked
                .and_then(|id| id.strip_prefix("terminal-pick-"))
                .and_then(|n| n.parse::<usize>().ok())
                && i < s.terminals.tabs.len()
            {
                tx.instant();
                let id = s.terminals.tabs[i].id;
                s.terminals.switch(i);
                s.terminal_focused = true;
                tx.scroll_into_view_in("terminal-tab-area", format!("terminal-tab-{id}"));
                s.touch_chrome();
            }
        },
    );
}

/// Right-click menu for a terminal tab: rename, detach (keep running), or close with confirmation.
fn open_tab_menu(state: &mut crate::state::State, index: usize, at: [f32; 2], tx: &mut rune::Tx) {
    use opencode_ui::popup::{Item, Menu, PopupAnchor};
    let len = state.terminals.tabs.len();
    let is_persistent = state.terminals.tabs.get(index).and_then(|t| t.term.tmux_session.as_ref()).is_some();
    let is_task_view = state.terminals.tabs.get(index).and_then(|t| t.term.task_run_id).is_some();
    let mut menu = Menu::new(crate::i18n::t("Tab actions"));
    menu = menu.item(Item::new("rename", crate::i18n::t("Rename…")));
    menu = menu.separator();
    if is_persistent {
        menu = menu.item(Item::new("detach-current", crate::i18n::t("Detach only (keep running in background)")));
        menu = menu.separator();
    } else if is_task_view {
        menu = menu.item(Item::new("detach-task-current", crate::i18n::t("Detach viewer (keep task running)")));
        menu = menu.separator();
    }
    if crate::tmux::available() {
        menu = menu.item(Item::new("attach-sessions", "Attach persistent terminal…"));
        if !is_persistent {
            menu = menu.item(Item::new("new-persistent", "New persistent terminal (tmux)"));
            menu = menu.separator();
        }
    }
    menu = menu.item(Item::new("close-current", crate::i18n::t("Close terminal…")));
    menu = menu.item(Item::new("close-others", crate::i18n::t("Close others")).enabled(len > 1));
    menu = menu.item(Item::new("close-left", crate::i18n::t("Close to the left")).enabled(index > 0));
    menu = menu.item(Item::new("close-right", crate::i18n::t("Close to the right")).enabled(index + 1 < len));
    menu = menu.item(Item::new("close-all", crate::i18n::t("Close all")));
    opencode_ui::popup::open_drawn(state, menu, PopupAnchor::Point(at[0], at[1]), tx, move |s, picked, tx| {
        match picked {
            Some("rename") => {
                if let Some(tab) = s.terminals.tabs.get(index) {
                    s.terminals.rename = Some(RenamePrompt {
                        id: tab.id,
                        name: rune::TextEdit::new(tab.title.clone()),
                    });
                    s.touch_chrome();
                }
            }
            // Explicit detach actions keep background processes alive and do not prompt.
            Some("detach-current") | Some("detach-task-current") => {
                close_tabs_where(s, |i, _| i == index);
            }
            Some("close-current") => request_close_ids_matching(s, |i, _| i == index),
            Some("new-persistent") => {
                let cwd = s.cwd.clone().map(std::path::PathBuf::from);
                let waker = s.pi_waker.clone().unwrap_or_else(|| std::sync::Arc::new(|| {}) as rune::Waker);
                if let Err(err) = s.terminals.new_tab_mode(cwd.as_deref(), waker, true) {
                    s.note_fault(err, None);
                }
                s.touch_chrome();
            }
            Some("attach-sessions") => open_persistent_sessions_menu(s, tx),
            Some("close-others") => request_close_ids_matching(s, |i, _| i != index),
            Some("close-left") => request_close_ids_matching(s, |i, _| i < index),
            Some("close-right") => request_close_ids_matching(s, |i, _| i > index),
            Some("close-all") => request_close_ids_matching(s, |_, _| true),
            _ => {}
        }
    });
}

fn request_close_ids_matching(state: &mut crate::state::State, pred: impl Fn(usize, usize) -> bool) {
    let len = state.terminals.tabs.len();
    let ids: Vec<u64> = state.terminals.tabs.iter().enumerate().filter(|(i, _)| pred(*i, len)).map(|(_, t)| t.id).collect();
    request_close_tabs(state, ids);
}

/// Opens the confirmation card for closing the specified terminal tab ids without touching any
/// process yet. Nothing is terminated until the user confirms the card.
pub fn request_close_tabs(state: &mut crate::state::State, ids: Vec<u64>) {
    let targets: Vec<&TerminalTab> = state.terminals.tabs.iter().filter(|t| ids.contains(&t.id)).collect();
    if targets.is_empty() {
        return;
    }
    let (title, subject, detail, note) = if targets.len() == 1 {
        let t = targets[0];
        if let Some(name) = &t.term.tmux_session {
            (
                "Close terminal?".to_owned(),
                t.title.clone(),
                format!("tmux · {name}"),
                "Closing will terminate this persistent tmux session and end its shell and all processes running inside it (not just detach). To keep it running in the background, cancel and choose Detach from the right-click menu.".to_owned(),
            )
        } else if let Some(run_id) = t.term.task_run_id {
            (
                "Close terminal?".to_owned(),
                t.title.clone(),
                format!("Run task #{run_id}"),
                "Closing will stop this running task and end its process tree, then close the window. To only close the viewer while the task keeps running, cancel and choose Detach viewer from the right-click menu.".to_owned(),
            )
        } else {
            (
                "Close terminal?".to_owned(),
                t.title.clone(),
                String::new(),
                "Closing this terminal tab will end its shell and every child process running inside it. Running programs in this terminal will be stopped.".to_owned(),
            )
        }
    } else {
        let mut names: Vec<String> = targets.iter().take(4).map(|t| t.title.clone()).collect();
        if targets.len() > 4 {
            names.push(format!("… +{}", targets.len() - 4));
        }
        (
            "Close multiple terminals?".to_owned(),
            names.join("、"),
            crate::i18n::t("Close terminal").into_owned() + &format!(" × {}", targets.len()),
            "Closing these terminal tabs will end the shells, persistent sessions, and child processes inside them (and stop attached running tasks).".to_owned(),
        )
    };
    state.confirm_remember = false;
    state.confirm = Some(crate::state::Confirm {
        title,
        subject,
        detail,
        note,
        ok: "Close & terminate".to_owned(),
        danger: true,
        action: crate::state::ConfirmAction::CloseTerminals(targets.iter().map(|t| t.id).collect()),
    });
    state.touch_chrome();
}

/// Runs after the user confirms the card: terminates the processes inside each targeted terminal
/// (local PTY process trees, tmux sessions, or attached running tasks) and removes the tabs.
pub fn close_terminals_confirmed(state: &mut crate::state::State, ids: &[u64], tx: &mut rune::Tx) {
    if ids.is_empty() {
        return;
    }
    // Resolve indices from stable ids at execution time so intervening tab changes cannot mis-target.
    let target_set: std::collections::HashSet<u64> = ids.iter().copied().collect();
    let idx_set: std::collections::HashSet<usize> = state.terminals.tabs.iter()
        .enumerate()
        .filter(|(_, t)| target_set.contains(&t.id))
        .map(|(i, _)| i)
        .collect();
    if idx_set.is_empty() {
        return;
    }

    // Collect kill actions before dropping tabs (pty descendants must be snapshotted while the
    // shell is still alive to parent them).
    let mut local_trees: Vec<&Pty> = Vec::new();
    let mut tmux_names: Vec<String> = Vec::new();
    let mut task_runs: Vec<u64> = Vec::new();
    for (i, tab) in state.terminals.tabs.iter().enumerate() {
        if !idx_set.contains(&i) { continue }
        if let Some(name) = &tab.term.tmux_session {
            tmux_names.push(name.clone());
        } else if let Some(run_id) = tab.term.task_run_id {
            task_runs.push(run_id);
        } else if let TermBackend::Local(pty) = &tab.term.pty {
            local_trees.push(pty);
        }
    }
    for name in tmux_names {
        crate::tmux::kill_session(&name);
    }
    for pty in local_trees {
        pty.terminate_tree();
    }
    for run_id in task_runs {
        crate::tasks_ui::stop(state, run_id);
    }

    state.terminals.close_where(|i, _| idx_set.contains(&i));
    if state.terminals.tabs.is_empty() {
        state.terminal_open = false;
        state.terminal_focused = false;
    }
    tx.instant();
    state.touch_chrome();
}

fn open_persistent_sessions_menu(state: &mut crate::state::State, tx: &mut rune::Tx) {
    use opencode_ui::popup::{Item, Menu, PopupAnchor};
    let sessions = crate::tmux::list_sessions();
    let mut menu = Menu::new("Persistent terminals (tmux)");
    if sessions.is_empty() {
        menu = menu.item(Item::new("__empty", "No running shared terminals").enabled(false));
    }
    for s in &sessions {
        let attached = if s.attached > 0 { format!("attached ({})", s.attached) } else { "detached".to_owned() };
        menu = menu.item(Item::new(s.name.clone(), format!("{} · {}", s.name, attached)));
    }
    opencode_ui::popup::open_drawn(state, menu, PopupAnchor::Point(140.0, 220.0), tx, move |s, picked, _tx| {
        if let Some(name) = picked {
            let cwd = s.cwd.clone().map(std::path::PathBuf::from);
            let waker = s.pi_waker.clone().unwrap_or_else(|| std::sync::Arc::new(|| {}) as rune::Waker);
            s.terminal_open = true;
            if let Err(err) = s.terminals.attach_tmux_session(name, cwd.as_deref(), waker, true) {
                s.note_fault(err, None);
            }
            s.touch_chrome();
        }
    });
}

fn close_tabs_where(state: &mut crate::state::State, should_close: impl Fn(usize, usize) -> bool) {
    state.terminals.close_where(should_close);
    if state.terminals.tabs.is_empty() {
        state.terminal_open = false;
        state.terminal_focused = false;
    }
    state.touch_chrome();
}

/// Keys for the rename card: Enter saves, Escape cancels.
pub fn keys(state: &mut crate::state::State, ev: &rune::KeyEvent, _tx: &mut rune::Tx) -> bool {
    if state.terminals.rename.is_none() {
        return false;
    }
    match ev.key {
        rune::Key::Enter => {
            submit_rename(state);
            true
        }
        rune::Key::Escape => {
            state.terminals.rename = None;
            state.touch_chrome();
            true
        }
        _ => false,
    }
}

fn submit_rename(state: &mut crate::state::State) {
    let Some(prompt) = state.terminals.rename.take() else {
        return;
    };
    let title = prompt.name.text.trim().to_owned();
    if !title.is_empty()
        && let Some(tab) = state.terminals.tabs.iter_mut().find(|tab| tab.id == prompt.id)
    {
        tab.title = title;
    }
    state.touch_chrome();
}

/// The rename card, drawn over the window like the file-name prompt.
pub fn rename_layer(state: &crate::state::State, cx: &mut rune::Cx<crate::state::State>) -> Option<rune::El> {
    use opencode_ui::dialog::DialogSize;
    use opencode_ui::palette::Pal;
    use opencode_ui::widgets::{BODY, Fit, button, sized_modal};
    let prompt = state.terminals.rename.as_ref()?;
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let input = opencode_ui::style::field(&prompt.name, BODY)
        .key("terminal-rename-input")
        .w_full()
        .color(p.text)
        .caret(p.text, p.selection)
        .placeholder(crate::i18n::t("Tab name"), p.faint)
        .on_edit_opt(|s: &mut crate::state::State| {
            s.terminals.rename.as_mut().map(|r| &mut r.name)
        })
        .on_submit(|s: &mut crate::state::State, _tx: &mut rune::Tx| submit_rename(s));
    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::Form)
        .key("terminal-rename-card")
        .w(340.0)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut crate::state::State, _tx: &mut rune::Tx| {
            s.terminals.rename = None;
            s.touch_chrome();
        })
        .child(
            rune::col()
                .key("terminal-rename-body")
                .w_full()
                .padding(16.0)
                .gap(8.0)
                .child(
                    rune::text(crate::i18n::t("Rename terminal tab"))
                        .font(opencode_ui::dialog::TITLE)
                        .color(p.text),
                )
                .child(input)
                .child(
                    rune::row()
                        .w_full()
                        .gap(8.0)
                        .justify_end()
                        .child(
                            button(crate::i18n::t("Cancel"), rune_kit::ButtonVariant::Ghost)
                                .on_press(|s: &mut crate::state::State| {
                                    s.terminals.rename = None;
                                    s.touch_chrome();
                                })
                                .build(&opencode_ui::palette::kit(p)),
                        )
                        .child(
                            button(crate::i18n::t("Confirm"), rune_kit::ButtonVariant::Contrast)
                                .on_press(|s: &mut crate::state::State| submit_rename(s))
                                .build(&opencode_ui::palette::kit(p)),
                        ),
                ),
        );
    let children = sized_modal(
        "terminal-rename-modal",
        p,
        DialogSize::Normal,
        Fit::Content,
        win,
        card,
    );
    Some(
        rune::col()
            .key("terminal-rename-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(children),
    )
}

/// Scrollbar for the VT scrollback (`snapshot.scrollbar`): hidden when everything fits on screen.
/// `viewport_h` is the measured height of the terminal rows area.
fn scrollbar(snap: &terminal::TerminalSnapshot, p: &opencode_ui::palette::Pal, viewport_h: f32) -> Option<rune::El> {
    let sb = snap.scrollbar;
    if sb.total <= sb.len || sb.len == 0 || viewport_h <= 40.0 {
        return None;
    }
    let thumb_h = (viewport_h * sb.len as f32 / sb.total as f32).clamp(24.0, viewport_h);
    let travel = (viewport_h - thumb_h).max(1.0);
    let max_offset = (sb.total - sb.len).max(1) as f32;
    let thumb_y = travel * (sb.offset as f32 / max_offset).clamp(0.0, 1.0);
    Some(
        rune::el()
            .key("terminal-scrollbar")
            .w(6.0)
            .h_full()
            .fill(p.border.alpha(0.25))
            .child(
                rune::el()
                    .key("terminal-scrollbar-thumb")
                    .absolute(0.0, thumb_y)
                    .w(6.0)
                    .h(thumb_h)
                    .radius(3.0)
                    .fill(p.muted.alpha(0.7))
                    .hover(p.accent)
                    .hit()
                    .on_drag(move |s: &mut crate::state::State, drag, tx: &mut rune::Tx| {
                        tx.instant();
                        if drag.phase == rune::Phase::Move
                            && let Some(term) = s.terminals.active()
                        {
                            let sb = term.snapshot().scrollbar;
                            if sb.total > sb.len {
                                let delta_rows = (drag.dy / travel * (sb.total - sb.len) as f32).round() as i64;
                                let target = (sb.offset as i64 + delta_rows).clamp(0, (sb.total - sb.len) as i64) as u32;
                                term.scroll(terminal::ScrollOp::Row(target as usize));
                            }
                        }
                    }),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_persistent_tab_detaches_and_keeps_tmux_session_alive() {
        if !crate::tmux::available() {
            return;
        }
        let mut tabs = TerminalTabs::default();
        tabs.new_tab_mode(None, std::sync::Arc::new(|| {}), true).expect("persistent tmux tab");
        let name = tabs.tabs[0].term.tmux_session.clone().expect("tmux session name");
        assert!(crate::tmux::session_exists(&name));
        tabs.close_tab(0);
        assert!(tabs.tabs.is_empty());
        assert!(tabs.manual_detached.contains(&name));
        assert!(crate::tmux::session_exists(&name), "closing tab only detaches client; tmux session survives");
        crate::tmux::kill_session(&name);
        assert!(!crate::tmux::session_exists(&name));
    }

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
        let _ = term.write("stty size\n");
        let mut out = String::new();
        for _ in 0..300 {
            term.tick();
            let snap = term.snapshot();
            out = snap.screen_rows.iter().map(|r| r.trimmed_text().to_owned()).collect::<Vec<_>>().join("\n");
            if out.contains("30 90") { break; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(out.contains("30 90"), "shell sees 30 rows x 90 cols: {out:?}");
    }

    #[test]
    fn changing_only_rows_updates_the_shell_winsize() {
        let term = Terminal::start(Some(std::path::Path::new("/bin")), 60, 12, std::sync::Arc::new(|| {}) as rune::Waker).expect("a terminal");
        std::thread::sleep(std::time::Duration::from_millis(150));
        term.tick();
        term.resize_if_changed(60, 31, CELL);
        let _ = term.write("stty size\n");
        let mut out = String::new();
        for _ in 0..300 {
            term.tick();
            let snap = term.snapshot();
            out = snap.screen_rows.iter().map(|r| r.trimmed_text().to_owned()).collect::<Vec<_>>().join("\n");
            if out.contains("31 60") { break; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(term.snapshot().rows, 31);
        assert!(out.contains("31 60"), "{out:?}");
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
