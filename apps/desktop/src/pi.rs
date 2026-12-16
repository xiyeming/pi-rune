//! Wiring between the Rune app and the `pi` child process.
//!
//! `setup` starts the child once and hands it the frame waker; `poll` drains whatever arrived and
//! applies it. Nothing blocks: the reader thread only pushes records and calls the waker.

use std::path::PathBuf;
use std::time::Instant;

use pi_protocol::Command;
use pi_supervisor::{Config, Note, Status, Supervisor};
use rune::{Tx, Waker};

use crate::apply;
use crate::state::State;


/// Starts pi in `dir` (defaulting to the process working directory) and asks for its state.
pub fn start(state: &mut State, waker: Waker, dir: Option<PathBuf>) {
    let wake = {
        let waker = waker.clone();
        move || waker()
    };
    // Kept for the rest of the run: switching projects starts a new child, and `start` is the only
    // place the waker arrives.
    state.pi_waker = Some(waker.clone());
    let cwd = dir.or_else(|| std::env::current_dir().ok());
    // Extra pi flags for a session: a fixture extension, a different model, a scratch session
    // directory. Not a setting — an environment variable a developer sets for one run.
    let extra: Vec<String> = std::env::var("PI_CLIENT_PI_ARGS")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if let Some(cwd) = &cwd {
        state.cwd = Some(cwd.to_string_lossy().into_owned());
        state.prompts.ensure(state.cwd.as_deref());
        state.files = crate::files::index(cwd);
        adopt_project(state, cwd);
        // The project's sessions come with it: the same rescan the sidebar uses (hidden ones out,
        // the chosen sort applied). A raw `scan` here would forget both.
        refresh_sessions(state);
    }
    let mut args = vec!["--mode".to_owned(), "rpc".to_owned()];
    args.extend(extra);
    let guard = crate::guard::launch(&state.prefs);
    if let Some(warning) = guard.warning {
        state.note_fault(warning, None);
    }
    args.extend(guard.args);
    let launch = crate::sandbox::wrap(
        &state.prefs,
        PathBuf::from("pi"),
        args,
        guard.env,
        cwd.as_deref(),
    );
    if let Some(warning) = launch.warning {
        state.note_fault(warning, None);
    }
    let mut supervisor = Supervisor::spawn(
        Config { program: launch.program, args: launch.args, cwd, env: launch.env },
        wake,
    );
    supervisor.send("state", &Command::GetState);
    supervisor.send("messages", &Command::GetMessages);
    supervisor.send("models", &Command::GetAvailableModels);
    supervisor.send("commands", &Command::GetCommands);
    supervisor.send("levels", &Command::GetAvailableThinkingLevels);
    state.history_pending = true;
    state.supervisor = Some(supervisor);
    state.touch_chrome();
}

/// Records `dir` as the active project: the first launch has no list at all, and a `--dir` the
/// list has never seen is still a project worth remembering.
fn adopt_project(state: &mut State, dir: &std::path::Path) {
    let canonical = crate::projects::check_dir(dir).unwrap_or_else(|_| dir.to_path_buf());
    // Names are computed against the list as it stands, so two `app` folders read differently.
    let name = crate::projects::display_name(&canonical, &state.projects.list);
    state.projects.touch(&canonical, name);
    state.projects.active = Some(canonical);
    let dir = crate::projects::config_dir();
    if let Err(error) = crate::projects::save(&dir, &state.projects) {
        state.note_fault(format!("could not save projects: {error}"), None);
    }
}

/// Opens `dir` as this client's only project context: one pi child, running there.
///
/// Switching is a **restart**: pi's working directory is its process `cwd`, and no RPC changes it
/// (`docs/rpc-commands.md`). So the old child is stopped, everything that belonged to it is
/// cleared, and a new child is started in the new directory.
pub fn switch_project(state: &mut State, dir: &std::path::Path) {
    let Ok(canonical) = crate::projects::check_dir(dir) else {
        state.note_said("Project not found", dir.to_string_lossy().into_owned());
        return;
    };
    if state.projects.active.as_deref() == Some(canonical.as_path())
        && state.supervisor.is_some()
    {
        return;
    }

    let Some(waker) = state.pi_waker.clone() else {
        state.note_fault("cannot switch projects: no frame waker", None);
        return;
    };
    let name = crate::projects::display_name(&canonical, &state.projects.list);
    state.projects.touch(&canonical, name.clone());
    match crate::runtime::swap_to(state, &canonical) {
        crate::runtime::SwapOutcome::Live => {
            // Catch up on any messages that finished while this project was in the background.
            if let Some(sup) = state.supervisor.as_mut() {
                sup.send("state", &pi_protocol::Command::GetState);
                sup.send("messages", &pi_protocol::Command::GetMessages);
            }
            state.touch_rows();
            state.touch_chrome();
        }
        crate::runtime::SwapOutcome::Slept(session_file) => {
            start(state, waker, Some(canonical.clone()));
            if let Some(file) = session_file
                && let Some(sup) = state.supervisor.as_mut()
            {
                sup.send("resume", &pi_protocol::Command::SwitchSession { session_path: file });
            }
        }
        crate::runtime::SwapOutcome::Fresh => {
            if state.dialog.is_some() {
                state.defer_cancel_quietly();
                state.dialog = None;
            }
            if let Some(supervisor) = state.supervisor.as_mut() {
                supervisor.shutdown();
            }
            state.supervisor = None;
            reset_for_project(state);
            start(state, waker, Some(canonical));
        }
    }
    let dir = crate::projects::config_dir();
    if let Err(error) = crate::projects::save(&dir, &state.projects) {
        state.note_fault(format!("could not save projects: {error}"), None);
    }
    state.note_said("Switched project", name);
}

/// Adds `dir` to the list and opens it.
pub fn add_project(state: &mut State, dir: &std::path::Path) {
    match crate::projects::check_dir(dir) {
        Ok(canonical) => switch_project(state, &canonical),
        Err(error) => state.note_fault(format!("cannot add project: {error}"), None),
    }
}

/// Drops `project` from the list. The directory is untouched; only the entry goes.
pub fn forget_project(state: &mut State, path: &std::path::Path) {
    let was_active = state.projects.active.as_deref() == Some(path);
    state.projects.forget(path);
    if was_active {
        // The open project's entry is gone, but its child keeps running: clearing `active` would
        // lie about where pi is, so the list simply re-learns it on the next launch.
        state.projects.active = None;
    }
    let dir = crate::projects::config_dir();
    if let Err(error) = crate::projects::save(&dir, &state.projects) {
        state.note_fault(format!("could not save projects: {error}"), None);
    }
    let name = state
        .projects
        .list
        .iter()
        .find(|project| project.path == path)
        .map(|project| project.name.clone())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    state.note_said("Removed from list", format!("{name} · the directory is untouched"));
}

/// Forgets everything that belonged to the previous project's child process.
fn reset_for_project(state: &mut State) {
    state.transcript = opencode_kit::model::Transcript::default();
    state.open_reply = None;
    state.streaming = false;
    state.identity = Default::default();
    state.identity_loaded = false;
    state.queue = Default::default();
    state.compaction = None;
    state.evicted = 0;
    state.history_pending = true;
    state.pending_export = None;
    state.session_selecting = false;
    state.session_selection.clear();
    state.session_id.clear();
    // A draft is the old project's, and its attachments point into the old directory.
    state.composer = rune::TextEdit::default();
    state.attachments.clear();
    state.path_attachments.clear();
    state.pill_values.clear();
    state.faults.clear();
    state.touch_rows();
    state.touch_chrome();
}

/// Per-frame pump. Returns whether anything visible changed.
pub fn poll(state: &mut State, seconds: f64, tx: &mut Tx) -> bool {
    // The reused timeline keeps its own per-frame work: the streamed line reveal's drip, Working's
    // sweep, disclosure springs, projection, image decode. None of it advances without this call.
    state.clock = seconds;
    // A drawn menu's aim and repost timers are the popup system's: tick them with the clock.
    opencode_ui::popup::poll(state, tx);
    // A notice's five seconds run on the same clock; hovering or a hidden window pauses them.
    opencode_ui::toast::poll(state, seconds, tx);
    // A dismissed composer menu reopens as soon as the draft changes, which happens between
    // frames: settle it here, before the view reads it.
    crate::menu::settle_dismissal(state);
    // A session that started or got its first prompt needs a row: the scan is the sidebar's only
    // source, so it is asked for once the flag is set rather than on a timer.
    if state.sessions_dirty {
        state.sessions_dirty = false;
        refresh_sessions(state);
    }
    // Clock-driven chrome: the header's dot while a turn streams, and a background preset that
    // moves. Two things are needed, and both come from Rune's own contract (`Tx::wake_after`):
    //
    //  * ask for the next frame — a poll that steps its own animation from the frame clock keeps
    //    the window drawing this way, until it stops asking;
    //  * **report a change** — a frame only rebuilds the view when `poll` returns `true`
    //    (`CommitWhy::POLL`); the clock is a plain field, so nothing else would dirty it.
    //
    // Without the second half the background froze until a pointer event dirtied something else.
    let clock_driven = state.streaming || crate::settings::animates(state.prefs.background);
    if clock_driven {
        tx.wake_after(std::time::Duration::ZERO);
    }
    let mut changed = session_view::poll(state, seconds, tx);
    changed |= clock_driven;
    // The terminal's VT advances only when its shell produced bytes: feed them, and repaint.
    let active_tab = state.terminals.tabs.get(state.terminals.active).map(|tab| tab.id);
    if let Some(tab) = state.terminals.tabs.get_mut(state.terminals.active) {
        if tab.unread {
            tab.unread = false;
            changed = true;
        }
        if tab.term.tick() {
            tx.instant();
            changed = true;
        }
        // Keep a short tail of frames while the terminal is open: the VT worker parses output
        // asynchronously, and a shell echo (or a blinking cursor) may land between frames.
        if state.terminal_open {
            tx.wake_after(std::time::Duration::from_millis(33));
        }
    }
    // Background tabs: flag output that arrived while they were hidden so the tab shows a dot.
    for tab in &mut state.terminals.tabs {
        if !tab.unread && Some(tab.id) != active_tab && tab.term.has_pending_output() {
            tab.unread = true;
            changed = true;
        }
    }

    // Switching projects reloads the file tree, Git status, and closes stale file tabs.
    if state.git_panel.loaded_cwd.as_deref() != state.cwd.as_deref() {
        state.git_panel.expanded.clear();
        state.git_panel.filter = rune::TextEdit::default();
        state.git_panel.diff = None;
        state.git_panel.source = None;
        state.git_panel.loaded_cwd = state.cwd.clone();
        state.file_view = None;
        state.file_prompt = None;
        state.open_files.clear();
        state.active_file = None;
        if state.git_panel.open {
            crate::git_panel::refresh(state);
            crate::git_panel::rebuild_tree(state);
        }
        changed = true;
    }

    // Opening or switching a file tab reveals it in the underline strip if the strip overflowed.
    if state.file_tab_active_seen != state.active_file {
        state.file_tab_active_seen = state.active_file;
        if let Some(i) = state.active_file {
            tx.scroll_into_view_in("file-tab-strip-bar", format!("file-tab-{i}"));
        }
    }
    if crate::git_ops::poll(state) {
        changed = true;
    }
    if let Some(path) = state.git_panel.open_diff_request.take() {
        crate::git_panel::open_diff(state, &path);
        changed = true;
    }
    crate::runtime::sleep_idle(state);
    for parked in state.parked.values_mut() {
        if let Some(sup) = parked.snapshot.supervisor.as_mut() {
            sup.poll(Instant::now());
            let _ = sup.drain_notes();
        }
    }
    if state.diagnostics.open {
        crate::diagnostics::refresh(state);
    }
    // Sidebar relative stamps (`刚刚`, `45秒`, `3分`) use the wall clock, so request a frame once a
    // second while sessions are listed and mark the view changed when the second ticks.
    if !state.sessions.is_empty() {
        tx.wake_after(std::time::Duration::from_secs(1));
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        if now_secs != state.last_clock_secs {
            state.last_clock_secs = now_secs;
            changed = true;
        }
    }
    // Client-side auto-compaction threshold watcher (idle only, latched once per session).
    if state.prefs.auto_compact && state.identity_loaded {
        let pct = state
            .session_stats
            .as_ref()
            .and_then(|s| s.context_usage.as_ref())
            .and_then(|c| c.percent)
            .or(state.identity.context_percent);
        if let Some(pct) = pct {
            let threshold = state.prefs.compact_threshold as f64;
            if pct < threshold - 10.0 {
                state.compact_latched_session = None;
            } else if pct >= threshold
                && state.compaction.is_none()
                && !state.compact_requested
                && !state.streaming
                && state.compact_latched_session.as_deref() != state.identity.session_id.as_deref()
            {
                state.compact_requested = true;
                state.compact_latched_session = state.identity.session_id.clone();
                if let Some(sup) = state.supervisor.as_mut() {
                    sup.send("auto_compact", &pi_protocol::Command::Compact { custom_instructions: None });
                }
                eprintln!("[auto-compact] triggered at {pct:.1}% (threshold {threshold:.0}%)");
                state.note_said("Auto compaction", format!("{pct:.0}% ≥ {threshold:.0}%"));
            }
        }
    }

    // GitHub release check: once at startup, then every 24 h; About's "Check now" restarts it.
    let day = 24.0 * 3600.0;
    if state.update_rx.is_none()
        && !matches!(state.update_status, crate::updates::UpdateStatus::Checking)
        && state.update_checked_at.is_none_or(|at| seconds - at > day)
    {
        crate::updates::request(state, seconds);
    }
    match state.update_rx.as_ref().map(|rx| rx.try_recv()) {
        Some(Ok(status)) => {
            if let crate::updates::UpdateStatus::Available(found) = &status
                && !state.update_notified
            {
                state.update_notified = true;
                state.note_update(&found.latest, &found.url);
            }
            state.update_status = status;
            state.update_rx = None;
            changed = true;
            state.touch_chrome();
        }
        Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
            state.update_status = crate::updates::UpdateStatus::Failed;
            state.update_rx = None;
            changed = true;
        }
        _ => {}
    }

    if crate::plugins::poll(state, tx) {
        changed = true;
    }
    crate::tasks_ui::sync_history(state);
    // Keep the Run tab's task list in sync with the active project.
    if state.git_panel.open && state.git_panel.tab == crate::git_panel::Tab::Run {
        state.tasks.ensure(state.cwd.as_deref());
    }

    // Auto-refresh the Git panel on turn end and every 2 s while open (no manual button needed).
    let git_poll_due = state
        .git_panel
        .last_poll
        .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(2));
    if state.git_panel.open && !state.streaming && (state.git_panel.needs_refresh || git_poll_due) {
        crate::git_panel::refresh(state);
        state.git_panel.last_poll = Some(std::time::Instant::now());
        changed = true;
    }

    let Some(supervisor) = state.supervisor.as_mut() else {
        return changed;
    };

    let restarted = supervisor.poll(Instant::now());
    let notes = supervisor.drain_notes();
    let records = supervisor.drain();
    let status = supervisor.status().clone();
    let retry_in = supervisor
        .restart_at()
        .map(|at| at.saturating_duration_since(Instant::now()).as_secs_f64());
    // Only a spawn failure needs pi's last words. Cloning the tail every frame would copy up to
    // 200 strings 60 times a second for nothing.
    let stderr = if notes.iter().any(|note| matches!(note, Note::SpawnFailed { .. })) {
        supervisor.stderr_tail()
    } else {
        Vec::new()
    };
    // The queue is bounded on purpose; if it ever had to drop, say so rather than let rows vanish.
    let dropped = supervisor.queue().dropped();

    changed |= restarted;

    if restarted {
        // Everything cached described a process that no longer exists.
        state.transcript.messages.clear();
        state.open_reply = None;
        state.streaming = false;
        state.identity = Default::default();
        state.identity_loaded = false;
        // A dialog from the dead process can never be answered: its id means nothing to the new
        // one, and keeping it on screen would block the composer behind a stale card forever.
        state.dialog = None;
        state.pending_cancels.clear();
        state.evicted = 0;
        if let Some(supervisor) = state.supervisor.as_mut() {
            supervisor.send("state", &Command::GetState);
            supervisor.send("messages", &Command::GetMessages);
            supervisor.send("models", &Command::GetAvailableModels);
            supervisor.send("commands", &Command::GetCommands);
            supervisor.send("levels", &Command::GetAvailableThinkingLevels);
    supervisor.send("levels", &Command::GetAvailableThinkingLevels);
    supervisor.send("commands", &Command::GetCommands);
    supervisor.send("levels", &Command::GetAvailableThinkingLevels);
        }
        state.history_pending = true;
        state.touch_rows();
        state.touch_chrome();
    }

    if dropped > state.dropped_seen {
        state.dropped_seen = dropped;
        state.note_fault(format!("{dropped} stream records dropped (the window fell behind)"), None);
        changed = true;
    }

    for note in notes {
        changed = true;
        match note {
            Note::SpawnFailed { error } => {
                let detail = stderr.last().cloned().unwrap_or(error);
                state.note_fault(format!("cannot start pi: {detail}"), retry_in);
            }
            Note::Exited { code } => {
                let how = match code {
                    Some(code) => format!("pi exited with code {code}"),
                    None => "pi exited".to_owned(),
                };
                state.note_fault(how, retry_in);
            }
            Note::WriteFailed { error } => {
                state.note_fault(format!("cannot write to pi: {error}"), retry_in);
            }
            Note::FrameRejected { error } | Note::RecordRejected { error } => {
                state.note_fault(format!("{}: {error}", crate::i18n::t("bad record")), None);
            }
        }
    }

    if matches!(status, Status::Running) && state.faults.iter().any(|f| f.message.contains("exited")) {
        state.clear_faults();
    }

    for record in records {
        changed |= apply::apply(state, record);
    }

    // Every append can push the transcript past its budget; doing it once per frame keeps the
    // drain cost amortized instead of paying it on the appending record.
    if state.enforce_budget() > 0 {
        changed = true;
    }

    if !state.pending_cancels.is_empty() {
        let ids = std::mem::take(&mut state.pending_cancels);
        if let Some(supervisor) = state.supervisor.as_mut() {
            for id in ids {
                supervisor.reply_ui(&id, pi_protocol::ui::UiResponse::Cancelled);
            }
        }
        changed = true;
    }

    if changed && !state.settled {
        state.settled = true;
        tx.instant();
    }
    changed
}

/// Sends the composer's text and attachments. Mid-run it steers instead of failing: pi rejects a
/// plain prompt while streaming and requires an explicit behaviour.
pub fn submit(state: &mut State) {
    let Some((tag, command)) = command_for(state) else {
        return;
    };
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send(tag, &command);
    }
    state.composer = rune::TextEdit::default();
    // The bytes are on their way to pi; holding them here would only grow the window.
    state.clear_attachments();
    state.touch_chrome();
}

/// `text` with every pill replaced by its wire value.
fn expand_pills(state: &State, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0usize;
    for (range, id) in state.composer.pills() {
        if range.start < at || range.end > text.len() {
            continue;
        }
        out.push_str(&text[at..range.start]);
        match state.pill_values.get(id) {
            Some(value) => out.push_str(value),
            None => out.push_str(&text[range.clone()]),
        }
        at = range.end;
    }
    out.push_str(&text[at..]);
    out
}

/// What the composer's contents become: a shell command, or a prompt (a steer once a turn runs).
///
/// Split from [`submit`] so the mapping is testable without a child process.
pub fn command_for(state: &State) -> Option<(&'static str, Command)> {
    let raw = state.composer.text.trim();
    // `!` runs a shell command through pi's own `bash` command, as the reference's shell mode does
    // (`!` in the composer). Its output joins the conversation context, like a tool result.
    if let Some(command) = raw.strip_prefix('!') {
        let command = command.trim();
        return (!command.is_empty()).then(|| {
            (
                "bash",
                Command::Bash { command: command.to_owned(), exclude_from_context: None },
            )
        });
    }

    let images = crate::attach::images(state);
    // Pills are atoms in the editor and text on the wire: expand each to what pi should read
    // (`@path` for an attached path, `/name` for a command), falling back to its label.
    let mut message = expand_pills(state, raw);
    // Attached paths ride the prompt as `@path` lines: pi has no path channel, and the agent reads
    // what the prompt names. A path already carried by a pill is skipped — the pill's expansion is
    // that same reference.
    let covered: std::collections::HashSet<String> = state
        .composer
        .pills()
        .filter_map(|(_, id)| id.strip_prefix("path:").map(str::to_owned))
        .collect();
    let mentions = crate::attach::path_mentions(state, &covered);
    if !mentions.is_empty() {
        if !message.is_empty() {
            message.push('\n');
        }
        message.push_str(&mentions);
    }
    // An image on its own is a prompt too: pi reads it and answers.
    if message.is_empty() && images.is_empty() {
        return None;
    }
    let images = (!images.is_empty()).then_some(images);
    if state.streaming {
        Some(("steer", Command::Steer { message, images }))
    } else {
        Some(("prompt", Command::Prompt { message, images, streaming_behavior: None }))
    }
}

/// Stops the child when the window closes.
///
/// A request still on screen is answered first: pi's orderly shutdown waits for its pending work,
/// and an extension blocked on a `ctx.ui` answer *is* pending work — closing stdin without
/// answering leaves a `pi` process waiting forever (`docs/pitfalls.md` #47).
pub fn shutdown(state: &mut State, tx: &mut Tx) {
    if state.dialog.is_some() {
        crate::dialog::answer(state, crate::dialog::Answer::Cancelled, tx);
    }
    state.pending_cancels.clear();
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.shutdown();
    }
}

/// Aborts the run in progress.
pub fn stop(state: &mut State) {
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send("abort", &Command::Abort);
    }
}

/// Opens another session file in this pi process.
///
/// pi swaps the whole runtime behind `switch_session`, so everything this window cached describes a
/// session that no longer exists: clear it and re-read, exactly as a restart does.
pub fn switch_session(state: &mut State, path: &std::path::Path) {
    let Some(supervisor) = state.supervisor.as_mut() else {
        return;
    };
    supervisor.send("switch", &Command::SwitchSession { session_path: path.to_string_lossy().into_owned() });
}

/// Closes the project: stops the child and returns the window to the welcome page.
///
/// Home is a state, not a missing project: nothing is forgotten (the list keeps every project and
/// its sessions), the child simply has nothing to work on until one is chosen.
pub fn go_home(state: &mut State) {
    go_home_in(state, &crate::projects::config_dir());
}

/// [`go_home`] against an explicit config directory, for tests (never touches `$HOME`).
pub fn go_home_in(state: &mut State, config: &std::path::Path) {
    if state.streaming {
        state.note_said("Not left the project", "Esc the running turn first");
        return;
    }
    if state.dialog.is_some() {
        state.defer_cancel_quietly();
        state.dialog = None;
    }
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.shutdown();
    }
    state.supervisor = None;
    reset_for_project(state);
    state.cwd = None;
    state.sessions.clear();
    state.projects.active = None;
    if let Err(error) = crate::projects::save(config, &state.projects) {
        state.note_fault(format!("could not save projects: {error}"), None);
    }
    state.touch_chrome();
}

/// Restarts the pi child in the project it is already in.
///
/// The header offers this when the child is dead (a crash, a failed spawn, an explicit stop):
/// waiting out a backoff is not the only answer, and a dead agent with no way back is a lost
/// window.
pub fn restart(state: &mut State) {
    if state.streaming {
        state.note_said("Not restarted", "Esc the running turn first");
        return;
    }
    let Some(cwd) = state.cwd.clone() else {
        state.note_said("No project to restart", "add a project first");
        return;
    };
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.shutdown();
    }
    state.supervisor = None;
    reset_for_project(state);
    // The same waker the first start got: without it the new child's reader thread has nobody to
    // wake and the window stops hearing pi.
    let Some(waker) = state.pi_waker.clone() else {
        state.note_fault("cannot restart: no frame waker", None);
        return;
    };
    start(state, waker, Some(std::path::PathBuf::from(cwd)));
    state.note_said("Restarted", "pi is starting again");
}

/// Drags a row to a new place, and remembers it.
pub fn reorder_session(state: &mut State, from: usize, to: usize) {
    let order = crate::sessions::move_session(&state.sessions, from, to);
    if from == to {
        return;
    }
    let dir = crate::projects::config_dir();
    if let Err(error) = crate::sessions::save_order(&dir, &order) {
        state.note_fault(format!("could not save the order: {error}"), None);
        return;
    }
    // The drag *is* an order: say so, so a later rescan keeps it instead of re-sorting.
    state.session_sort.key = crate::sessions::SortKey::Custom;
    let _ = crate::sessions::save_sort(&dir, state.session_sort);
    crate::sessions::apply_order(&mut state.sessions, &order);
    state.touch_chrome();
}

/// Clears the hidden-session list: every hidden session comes back.
pub fn restore_hidden(state: &mut State) {
    let dir = crate::projects::config_dir();
    if let Err(error) = crate::sessions::save_hidden(&dir, &[]) {
        state.note_fault(format!("could not restore sessions: {error}"), None);
        return;
    }
    refresh_sessions(state);
    state.note_said("Hidden sessions restored", "they are back in the list");
}

/// Hides a session from the list, client-side: the file stays, and an Undo puts it back.
pub fn hide_session(state: &mut State, path: &std::path::Path) {
    let dir = crate::projects::config_dir();
    let hidden = crate::sessions::hide(&dir, path);
    if let Err(error) = crate::sessions::save_hidden(&dir, &hidden) {
        state.note_fault(format!("could not hide session: {error}"), None);
        return;
    }
    refresh_sessions(state);
    let title = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let _ = title;
    state.note_hidden(path);
}

/// Puts a hidden session back in the list.
pub fn unhide_session(state: &mut State, path: &std::path::Path) {
    let dir = crate::projects::config_dir();
    let hidden = crate::sessions::unhide(&dir, path);
    if let Err(error) = crate::sessions::save_hidden(&dir, &hidden) {
        state.note_fault(format!("could not restore session: {error}"), None);
        return;
    }
    refresh_sessions(state);
    state.note_said("Session restored", "it is back in the list");
}

/// Removes several sessions from the list (files stay on disk). Used after the confirm card.
pub fn hide_sessions(state: &mut State, paths: &[std::path::PathBuf]) {
    hide_sessions_in(state, paths, &crate::projects::config_dir());
}

/// [`hide_sessions`] against an explicit config directory, for tests.
pub fn hide_sessions_in(state: &mut State, paths: &[std::path::PathBuf], config: &std::path::Path) {
    let mut hidden = crate::sessions::load_hidden(config);
    for path in paths {
        if !hidden.iter().any(|item| item == path) {
            hidden.push(path.clone());
        }
    }
    if let Err(error) = crate::sessions::save_hidden(config, &hidden) {
        state.note_fault(format!("could not hide sessions: {error}"), None);
        return;
    }
    refresh_sessions(state);
    state.session_selecting = false;
    state.session_selection.clear();
    let count = paths.len();
    if count == 1 {
        state.note_hidden(&paths[0]);
    } else if count > 0 {
        state.note_said(
            "Sessions removed from the list".to_owned(),
            format!("{count} {} · the files stay on disk", crate::i18n::t("sessions")),
        );
    }
    state.touch_chrome();
}

/// Permanently deletes several session files, skipping the session pi has open.
pub fn delete_sessions(state: &mut State, paths: &[std::path::PathBuf]) {
    delete_sessions_in(state, paths, &crate::projects::config_dir());
}

/// [`delete_sessions`] against an explicit config directory, for tests.
pub fn delete_sessions_in(state: &mut State, paths: &[std::path::PathBuf], config: &std::path::Path) {
    let open = state.identity.session_file.clone();
    let mut hidden = crate::sessions::load_hidden(config);
    let mut deleted = 0usize;
    let mut skipped_open = 0usize;
    let mut errors = 0usize;
    let hidden_changed = !hidden.is_empty();
    for path in paths {
        if open.as_deref() == Some(path.to_string_lossy().as_ref()) {
            skipped_open += 1;
            continue;
        }
        match crate::sessions::delete_file(path) {
            Ok(()) => {
                deleted += 1;
                hidden.retain(|item| item != path);
            }
            Err(error) => {
                errors += 1;
                state.note_fault(format!("could not delete session: {error}"), None);
            }
        }
    }
    if hidden_changed && let Err(error) = crate::sessions::save_hidden(config, &hidden) {
        state.note_fault(format!("could not update hidden sessions: {error}"), None);
    }
    refresh_sessions(state);
    state.session_selecting = false;
    state.session_selection.clear();
    if deleted > 0 {
        state.note_said(
            "Sessions deleted".to_owned(),
            format!("{deleted} {} · files removed", crate::i18n::t("sessions")),
        );
    }
    if skipped_open > 0 {
        state.note_said(
            "Open session skipped".to_owned(),
            "it is still open — switch away before deleting",
        );
    }
    if deleted == 0 && skipped_open == 0 && errors == 0 && !paths.is_empty() {
        state.note_said("No sessions deleted", "select at least one session");
    }
    state.touch_chrome();
}

/// Deletes a session's file for good. The card that asked for it said so; this does not ask again.
pub fn delete_session(state: &mut State, path: &std::path::Path) {
    // pi holds the open session's file open and appends to it: deleting that one would either fail
    // or leave pi writing to a deleted inode.
    if state.identity.session_file.as_deref() == Some(path.to_string_lossy().as_ref()) {
        state.note_said("Not deleted", "it is the open session — switch to another one first");
        return;
    }
    match crate::sessions::delete_file(path) {
        Ok(()) => {
            let dir = crate::projects::config_dir();
            let hidden = crate::sessions::unhide(&dir, path);
            let _ = crate::sessions::save_hidden(&dir, &hidden);
            refresh_sessions(state);
            state.note_said("Session deleted", "the file is gone");
        }
        Err(error) => state.note_fault(format!("could not delete session: {error}"), None),
    }
}

/// Picks a sort key or direction and remembers it.
pub fn set_sort(state: &mut State, key: Option<crate::sessions::SortKey>, ascending: Option<bool>) {
    if let Some(key) = key {
        state.session_sort.key = key;
        // Choosing a real key leaves the drag order behind: it was a list, not a mode.
        if key != crate::sessions::SortKey::Custom {
            let dir = crate::projects::config_dir();
            let _ = crate::sessions::save_order(&dir, &[]);
        }
    }
    if let Some(ascending) = ascending {
        state.session_sort.ascending = ascending;
    }
    let dir = crate::projects::config_dir();
    if let Err(error) = crate::sessions::save_sort(&dir, state.session_sort) {
        state.note_fault(format!("could not save the sort: {error}"), None);
    }
    state.sessions_dirty = true;
    state.touch_chrome();
}

/// Re-reads the project's sessions, minus the ones the client hides.
pub fn refresh_sessions(state: &mut State) {
    let Some(cwd) = state.cwd.clone() else {
        return;
    };
    refresh_sessions_in(state, &crate::sessions::sessions_root(), &crate::projects::config_dir(), std::path::Path::new(&cwd));
}

/// [`refresh_sessions`] against an explicit sessions root, for tests.
pub fn refresh_sessions_in(
    state: &mut State,
    root: &std::path::Path,
    config: &std::path::Path,
    cwd: &std::path::Path,
) {
    let hidden = crate::sessions::load_hidden(config);
    let mut sessions: Vec<crate::sessions::Session> =
        crate::sessions::scan_in(root, cwd)
            .into_iter()
            .filter(|session| !hidden.iter().any(|path| path == &session.path))
            .collect();
    // The chosen sort decides the order. Only the manual mode reads `session-order.json`: a drag
    // that left an order behind does not outrank the sort the user picked afterwards.
    if state.session_sort.key == crate::sessions::SortKey::Custom {
        crate::sessions::apply_order(&mut sessions, &crate::sessions::load_order(config));
    } else {
        crate::sessions::apply_sort(&mut sessions, state.session_sort);
    }
    state.sessions = sessions;
    let existing: std::collections::BTreeSet<std::path::PathBuf> =
        state.sessions.iter().map(|session| session.path.clone()).collect();
    state
        .session_selection
        .retain(|path| existing.contains(path));
    state.touch_chrome();
}

/// Starts a fresh session in the current project: pi writes a new session file, and the client
/// forgets the old transcript only once pi has answered (its `get_state`/`get_messages` below).
///
/// Sending nothing and merely clearing the transcript — which is what "New session" did at first —
/// leaves pi appending the next turn to the old session file.
pub fn new_session(state: &mut State) {
    let Some(supervisor) = state.supervisor.as_mut() else {
        state.note_said("New session", "open a project first");
        return;
    };
    supervisor.send("new", &Command::NewSession { parent_session: None });
    // Nothing else happens here: the transcript is cleared and the identity/history re-read when
    // pi's `new_session` response lands (`apply_response`, tag `new`). Clearing before the answer
    // would wipe a running turn for a switch that an extension may still cancel, and asking for
    // state right beside the command reads the *old* session back (see `docs/pitfalls.md` #88).
}

/// Forgets everything about the session that was open, before reading the new one.
pub fn reset_session(state: &mut State) {
    state.transcript = opencode_kit::model::Transcript::default();
    state.open_reply = None;
    state.streaming = false;
    state.identity = Default::default();
    state.identity_loaded = false;
    state.dialog = None;
    state.pending_cancels.clear();
    state.evicted = 0;
    state.history_pending = true;
    state.touch_rows();
    state.touch_chrome();
}

/// Asks pi to drop the queued prompts. The answer carries their text back, which
/// [`crate::apply`] restores into the composer before stopping the run: Esc must never lose words
/// the user typed.
pub fn clear_queue(state: &mut State) {
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send("clear", &Command::ClearQueue);
    }
}

/// Escape, in pi's own escalation order: queued prompts first, then the running turn. Returns
/// whether there was anything to stop, so an idle Escape stays free for the next binding.
pub fn escape(state: &mut State) -> bool {
    if !state.queue.is_empty() {
        clear_queue(state);
        return true;
    }
    if state.streaming {
        stop(state);
        return true;
    }
    false
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_moving_background_dirts_the_view_and_asks_for_the_next_frame() {
        // Rune rebuilds only when `poll` reports a change; the background reads the frame clock,
        // which is a plain field, so the poll is the only thing that can dirty it. Without both
        // halves the ground froze until a pointer event arrived.
        let mut state = State::default();
        state.prefs.background = crate::settings::Background::Aurora;
        let mut tx = Tx::default();
        assert!(poll(&mut state, 1.0, &mut tx), "a moving preset reports a change");

        // A still ground asks for nothing: no frames, no battery.
        state.prefs.background = crate::settings::Background::Solid;
        let mut tx = Tx::default();
        assert!(
            !poll(&mut state, 1.0, &mut tx),
            "a still background reports nothing changed"
        );
    }

    fn with_text(text: &str) -> State {
        let mut state = State::default();
        state.composer = rune::TextEdit::new(text);
        state
    }

    #[test]
    fn a_bang_runs_a_shell_command_instead_of_prompting() {
        let state = with_text("!cargo test -q");
        let (tag, command) = command_for(&state).expect("a command");
        assert_eq!(tag, "bash");
        match command {
            Command::Bash { command, .. } => assert_eq!(command, "cargo test -q"),
            other => panic!("expected bash, got {other:?}"),
        }
    }

    #[test]
    fn a_bare_bang_is_not_a_command() {
        assert!(command_for(&with_text("!  ")).is_none());
    }

    #[test]
    fn a_running_turn_turns_the_prompt_into_a_steer() {
        let mut state = with_text("change direction");
        state.streaming = true;
        let (tag, command) = command_for(&state).expect("a command");
        assert_eq!(tag, "steer");
        assert!(matches!(command, Command::Steer { .. }));
    }

    #[test]
    fn a_mention_pill_expands_to_its_path_on_the_wire() {
        let mut state = with_text("");
        state.cwd = Some("/work".into());
        state.files = vec!["src/main.rs".into()];
        state.composer = rune::TextEdit::new("@sr");
        crate::menu::accept_text(&mut state, 0);
        let (_, command) = command_for(&state).expect("a command");
        match command {
            Command::Prompt { message, .. } => {
                // Exactly once: the pill expands to the reference, and the attachment it created
                // is not named again.
                assert_eq!(message, "@src/main.rs");
            }
            other => panic!("expected a prompt, got {other:?}"),
        }
    }

    #[test]
    fn attached_paths_ride_the_prompt_text() {
        let mut state = with_text("look at these");
        state.cwd = Some("/work".into());
        crate::attach::push_path(&mut state, std::path::Path::new("/work/src/main.rs"));
        let (tag, command) = command_for(&state).expect("a command");
        assert_eq!(tag, "prompt");
        match command {
            Command::Prompt { message, .. } => {
                assert_eq!(message, "look at these\n@src/main.rs");
            }
            other => panic!("expected a prompt, got {other:?}"),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod session_refresh_tests {
    use super::*;

    #[test]
    fn a_new_session_file_lands_in_the_sidebar_after_a_rescan() {
        // A prompt makes pi write the session file; the scan is the sidebar's only source, so a
        // dirty rescan is what turns "new session" into a visible row.
        let scratch = std::env::temp_dir().join(format!("pi-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let root = scratch.join("sessions");
        let config = scratch.join("config");
        let workspace = scratch.join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let dir = crate::sessions::dir_in(&root, &workspace);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("2026-01-01T00-00-00-000Z_new.jsonl"),
            "{\"type\":\"session\",\"version\":3,\"id\":\"new\",\"timestamp\":\"2026-01-01T00:00:00Z\"}\n\
             {\"type\":\"message\",\"id\":\"m1\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"first prompt\"}}\n",
        )
        .unwrap();

        let mut state = State::default();
        state.cwd = Some(workspace.to_string_lossy().into_owned());
        state.sessions_dirty = true;
        assert!(state.sessions.is_empty());

        refresh_sessions_in(&mut state, &root, &config, &workspace);
        assert_eq!(state.sessions.len(), 1, "the new session is listed");
        assert_eq!(state.sessions[0].title, "first prompt", "named by its first prompt");
        assert_eq!(state.sessions[0].id, "new");
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
