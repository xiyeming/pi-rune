//! Wiring between the Rune app and the `pi` child process.
//!
//! `setup` starts the child once and hands it the frame waker; `poll` drains whatever arrived and
//! applies it. Nothing blocks: the reader thread only pushes records and calls the waker.

use std::path::{Path, PathBuf};
use std::time::Instant;

use pi_protocol::Command;
use pi_supervisor::{Config, Note, Status, Supervisor};
use rune::{Tx, Waker};

use crate::apply;
use crate::state::State;


/// Starts pi in `dir` (defaulting to the process working directory) and asks for its state.
pub fn start(state: &mut State, waker: Waker, dir: Option<PathBuf>) {
    // Kept for the rest of the run: spawns and background sessions use the same frame waker.
    state.pi_waker = Some(waker.clone());
    let cwd = dir.or_else(|| std::env::current_dir().ok());
    let Some(cwd) = cwd else {
        state.note_fault("cannot start pi: no working directory", None);
        return;
    };
    let canonical = crate::projects::check_dir(&cwd).unwrap_or_else(|_| cwd.clone());
    state.cwd = Some(canonical.to_string_lossy().into_owned());
    state.prompts.ensure(state.cwd.as_deref());
    state.files = crate::files::index(&canonical);
    crate::files::invalidate(state);
    adopt_project(state, &canonical);
    refresh_all_sessions(state);
    let id = state.next_draft_id;
    state.next_draft_id += 1;
    let key = crate::runtime::SessionKey::Draft { project: canonical.clone(), id };
    state.active_session = Some(key.clone());
    state.last_sessions.insert(canonical.clone(), key);
    state.sessions = state
        .project_sessions
        .get(&canonical)
        .cloned()
        .unwrap_or_default();
    spawn_child(state, &canonical, waker, None);
}

/// Splits `PI_CLIENT_PI_ARGS` like a shell's command line without invoking a shell: single and
/// double quotes group spaces, backslash escapes the next character (with POSIX `"`/`\` rules
/// inside double quotes), and token separation uses ASCII whitespace only so a U+3000 ideographic
/// space in a filename is never treated as a separator (Pi 1.11 keeps Unicode spaces verbatim).
pub(crate) fn split_launch_args(input: &str) -> Vec<String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Quote {
        Single,
        Double,
    }
    let mut out = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<Quote> = None;
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some(Quote::Single) => {
                if c == '\'' {
                    quote = None;
                } else {
                    current.push(c);
                }
            }
            Some(Quote::Double) => {
                if c == '"' {
                    quote = None;
                } else if c == '\\' {
                    match chars.next() {
                        Some(next @ ('"' | '\\' | '$' | '`')) => current.push(next),
                        Some(next) => {
                            current.push('\\');
                            current.push(next);
                        }
                        None => current.push('\\'),
                    }
                } else {
                    current.push(c);
                }
            }
            None => {
                if c.is_ascii_whitespace() {
                    if started {
                        out.push(std::mem::take(&mut current));
                        started = false;
                    }
                } else {
                    started = true;
                    match c {
                        '\'' => quote = Some(Quote::Single),
                        '"' => quote = Some(Quote::Double),
                        '\\' => {
                            if let Some(next) = chars.next() {
                                current.push(next);
                            }
                        }
                        other => current.push(other),
                    }
                }
            }
        }
    }
    if started {
        out.push(current);
    }
    out
}

/// Spawns a pi child in `project`, optionally resuming `resume` before asking for its state.
pub(crate) fn spawn_child(state: &mut State, project: &std::path::Path, waker: Waker, resume: Option<&std::path::Path>) {
    let wake = {
        let waker = waker.clone();
        move || waker()
    };
    state.pi_waker = Some(waker);
    let extra: Vec<String> = std::env::var("PI_CLIENT_PI_ARGS")
        .ok()
        .map(|raw| split_launch_args(&raw))
        .unwrap_or_default();
    let mut args = vec!["--mode".to_owned(), "rpc".to_owned()];
    args.extend(extra.clone());
    if crate::ssh::should_spawn_remote(resume)
        && let Some(remote) = crate::ssh::lookup(project)
    {
        // Remote pi runs on the SSH host: never pass local -e/--skill paths, local guard env or
        // local sandbox wrappers. A `resume` path that does not exist locally is a remote .jsonl.
        if let Some(remote_file) = resume {
            args.push("--session".to_owned());
            args.push(remote_file.to_string_lossy().into_owned());
        }
        let cfg = crate::ssh::supervisor_config(&remote, args);
        let mut supervisor = Supervisor::spawn(cfg, wake);
        supervisor.send("state", &Command::GetState);
        supervisor.send("messages", &Command::GetMessages);
        supervisor.send("models", &Command::GetAvailableModels);
        supervisor.send("commands", &Command::GetCommands);
        supervisor.send("levels", &Command::GetAvailableThinkingLevels);
        state.history_pending = true;
        state.supervisor = Some(supervisor);
        state.note_said("SSH 远端 pi", format!("{} · {}", remote.host, remote.remote_cwd));
        state.touch_chrome();
        return;
    }
    crate::trust::apply_launch_override(
        &mut args,
        state.trust_overrides.get(&crate::trust::path_key(project)).copied(),
    );
    if let Some(file) = resume {
        // Resume directly at process start: one fewer RPC round-trip than spawning a fresh
        // session and sending switch_session, and history is loaded before the first state query.
        args.push("--session".to_owned());
        args.push(file.to_string_lossy().into_owned());
    }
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
        Some(project),
    );
    if let Some(warning) = launch.warning {
        state.note_fault(warning, None);
    }
    let mut supervisor = Supervisor::spawn(
        Config {
            program: launch.program,
            args: launch.args,
            cwd: Some(project.to_path_buf()),
            env: launch.env,
        },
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
    let name = crate::projects::display_name(&canonical, &state.projects.list);
    state.projects.touch(&canonical, name);
    state.projects.active = Some(canonical);
    let dir = crate::projects::config_dir();
    if let Err(error) = crate::projects::save(&dir, &state.projects) {
        state.note_fault(format!("could not save projects: {error}"), None);
    }
}

/// Saves the active session's fields into the runtime registry, dropping an untouched draft.
fn park_active_session(state: &mut State) {
    let Some(key) = state.active_session.clone() else { return };
    let empty_draft = matches!(key, crate::runtime::SessionKey::Draft { .. })
        && state.identity.session_file.is_none()
        && state.transcript.messages.is_empty()
        && state.supervisor.is_none();
    let project = crate::runtime::active_project(state).unwrap_or_default();
    let captured = crate::runtime::SessionState::capture(state);
    if empty_draft {
        return;
    }
    let runtime = crate::runtime::SessionRuntime::new(key.clone(), project, captured);
    state.runtimes.insert(key, runtime);
}

/// Makes `project` the active workspace, parking the previous project's workspace UI state.
fn ensure_workspace(state: &mut State, project: &std::path::Path) {
    let current = state
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .or_else(|| state.projects.active.clone());
    if current.as_deref() == Some(project) {
        return;
    }
    if let Some(old) = current {
        let workspace = crate::runtime::WorkspaceState::capture(state);
        state.workspaces.insert(old, workspace);
    }
    if let Some(workspace) = state.workspaces.remove(project) {
        workspace.restore(state);
    } else {
        crate::runtime::WorkspaceState::default().restore(state);
    }
    state.cwd = Some(project.to_string_lossy().into_owned());
    state.prompts.ensure(state.cwd.as_deref());
    state.files = crate::files::index(project);
    crate::files::invalidate(state);
    state.sessions = state.project_sessions.get(project).cloned().unwrap_or_default();
    state.projects.active = Some(project.to_path_buf());
}

/// Activates the session at `path` (spawning a child in its project if needed).
pub fn open_session_path(state: &mut State, path: &std::path::Path) {
    open_session_key(state, crate::runtime::SessionKey::File(path.to_path_buf()));
}

/// Activates an existing session or draft. Other sessions keep running in the background.
pub fn open_session_key(state: &mut State, key: crate::runtime::SessionKey) {
    if state.active_session.as_ref() == Some(&key) {
        return;
    }
    let project = crate::runtime::project_of(state, &key);
    park_active_session(state);
    ensure_workspace(state, &project);
    let existing = state.runtimes.remove(&key);
    let restore = existing.map(|runtime| runtime.state).unwrap_or_default();
    restore.restore(state);
    state.active_session = Some(key.clone());
    state.last_sessions.insert(project.clone(), key.clone());
    state.session_selecting = false;
    state.session_selection.clear();
    state.touch_rows();
    state.touch_chrome();
    if let Some(file) = key.path().map(std::path::Path::to_path_buf)
        && state.supervisor.is_none()
        && let Some(waker) = state.pi_waker.clone()
    {
        spawn_child(state, &project, waker, Some(&file));
    }
}

/// Switches to `dir`: opens its last active/newest session, or creates a lazy draft.
pub fn switch_project(state: &mut State, dir: &std::path::Path) {
    let Ok(canonical) = crate::projects::check_dir(dir) else {
        state.note_said("Project not found", dir.to_string_lossy().into_owned());
        return;
    };
    let name = crate::projects::display_name(&canonical, &state.projects.list);
    state.projects.touch(&canonical, name.clone());
    refresh_all_sessions(state);
    let key = state
        .last_sessions
        .get(&canonical)
        .cloned()
        .or_else(|| {
            state
                .project_sessions
                .get(&canonical)
                .and_then(|sessions| sessions.first())
                .map(|session| crate::runtime::SessionKey::File(session.path.clone()))
        })
        .unwrap_or_else(|| {
            let id = state.next_draft_id;
            state.next_draft_id += 1;
            crate::runtime::SessionKey::Draft { project: canonical.clone(), id }
        });
    open_session_key(state, key);
    if state.projects.active.as_deref() != Some(canonical.as_path()) {
        state.projects.active = Some(canonical.clone());
    }
    let dir = crate::projects::config_dir();
    if let Err(error) = crate::projects::save(&dir, &state.projects) {
        state.note_fault(format!("could not save projects: {error}"), None);
    }
    state.note_said("Switched project", name);
}

fn char_truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    s.chars().take(max).collect::<String>() + "…"
}

/// Builds a deterministic, self-contained handoff prompt from the current transcript so a
/// fresh linked session can continue immediately without paying for a summary model turn.
pub fn build_handoff_prompt(state: &State, focus: Option<&str>) -> String {
    use opencode_kit::model::{Message, Part};
    let mut user_msgs: Vec<String> = Vec::new();
    let mut flow: Vec<String> = Vec::new();
    let mut tools: Vec<String> = Vec::new();
    for m in &state.transcript.messages {
        match m {
            Message::User { text, .. } => {
                let t = text.to_string().trim().to_owned();
                if !t.is_empty() {
                    user_msgs.push(char_truncate(&t, 1600));
                    flow.push(format!("User: {}", char_truncate(&t, 1400)));
                }
            }
            Message::Assistant(a) => {
                let mut texts = Vec::new();
                for p in a.parts.iter() {
                    match p {
                        Part::Text { text } => {
                            let t = text.to_string().trim().to_owned();
                            if !t.is_empty() {
                                texts.push(t);
                            }
                        }
                        Part::Tool(tp) => {
                            let name = tp.name.to_string();
                            if !tools.contains(&name) {
                                tools.push(name);
                            }
                        }
                        _ => {}
                    }
                }
                if !texts.is_empty() {
                    let joined = texts.join("\n");
                    flow.push(format!("Assistant: {}", char_truncate(&joined, 1600)));
                }
            }
            _ => {}
        }
    }
    let mut out = String::from("# Handoff from previous session\n\n");
    if let Some(f) = focus.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("## Handoff focus (from user)\n{f}\n\n"));
    }
    if let Some(cwd) = &state.cwd {
        out.push_str(&format!("Working directory: `{cwd}`\n\n"));
    }
    if let Some(summary) = state.transcript.messages.iter().rev().find_map(|m| match m {
        Message::Compaction(c) if !c.summary.trim().is_empty() => Some(c.summary.trim()),
        _ => None,
    }) {
        out.push_str(&format!("## Latest compaction summary\n{}\n\n", char_truncate(summary, 6000)));
    }
    if !user_msgs.is_empty() {
        let recent: Vec<String> = user_msgs.iter().rev().take(8).rev().cloned().collect();
        out.push_str(&format!(
            "## Recent user requests (verbatim, chronological)\n{}\n\n",
            recent.iter().map(|u| format!("- {u}")).collect::<Vec<_>>().join("\n")
        ));
    }
    let recent_flow: Vec<&String> = flow.iter().rev().take(14).rev().collect();
    if !recent_flow.is_empty() {
        out.push_str(&format!("## Recent conversation tail\n{}\n\n", recent_flow.into_iter().cloned().collect::<Vec<_>>().join("\n\n")));
    }
    if !tools.is_empty() {
        out.push_str(&format!("Tools used earlier in this project: {}\n\n", tools.join(", ")));
    }
    out.push_str(
        "## How to continue\n- This session was handed off from an earlier linked session. Read current files on disk before editing; verify state rather than assuming.\n- Use `history_search` / `history_read` with `session=\"current\"` to recall exact wording from this session, or `session=\"parent\"` to inspect the immediate parent session (the one handed off from).\n- Briefly acknowledge what you are continuing and proceed with the work.\n",
    );
    out
}

/// Starts a linked replacement session via RPC `new_session` (`parentSession` linkage); once pi
/// answers, `apply.rs` seeds it with the handoff prompt stored here.
pub fn handoff_session(state: &mut State, focus: Option<String>) -> bool {
    if state.streaming {
        state.note_said("Handoff", "Wait for the current run to finish first");
        state.touch_chrome();
        return false;
    }
    if state.transcript.messages.is_empty() {
        state.note_said("Handoff", "Nothing in the current conversation to hand off yet");
        state.touch_chrome();
        return false;
    }
    if !ensure_started(state) {
        return false;
    }
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let tag = format!("handoff-{}", SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let kickoff = build_handoff_prompt(state, focus.as_deref());
    let parent = state.identity.session_file.clone();
    let sent = state
        .supervisor
        .as_mut()
        .and_then(|sup| sup.send(&tag, &Command::NewSession { parent_session: parent }))
        .is_some();
    if sent {
        state.pending_handoff_kickoff = Some(kickoff);
    } else {
        state.note_fault("handoff: pi is not running", None);
    }
    state.touch_chrome();
    sent
}

/// Creates a new lazy session in the active project: no pi child starts until the first prompt.
pub fn new_session(state: &mut State) {
    let Some(project) = crate::runtime::active_project(state)
        .or_else(|| state.projects.list.first().map(|p| p.path.clone()))
    else {
        state.note_said("New session", "open a project first");
        return;
    };
    let old_model = state.current_model.clone();
    let old_commands = state.commands.clone();
    let old_levels = state.thinking_levels.clone();
    park_active_session(state);
    ensure_workspace(state, &project);
    let id = state.next_draft_id;
    state.next_draft_id += 1;
    let key = crate::runtime::SessionKey::Draft { project: project.clone(), id };
    let fresh = crate::runtime::SessionState {
        session_id: "new".into(),
        current_model: old_model,
        commands: old_commands,
        thinking_levels: old_levels,
        ..crate::runtime::SessionState::default()
    };
    fresh.restore(state);
    state.active_session = Some(key.clone());
    state.last_sessions.insert(project.clone(), key);
    state.projects.active = Some(project);
    state.touch_rows();
    state.touch_chrome();
}

/// Creates a fresh lazy draft in `project` (right-click or project row `+`), regardless of
/// which project was previously active. `switch_project` updates `cwd`/`projects.active` and
/// `active_project` prefers `cwd`, so switching first makes the draft land in the right folder.
pub fn new_session_in_project(state: &mut State, project: &Path) {
    // Path comes from an already-listed project row; set active/cwd directly instead of
    // switch_project (which would first reopen the last session and does a disk check that
    // rejects synthetic paths in headless fixtures).
    let path = project.to_path_buf();
    let name = crate::projects::display_name(&path, &state.projects.list);
    state.projects.touch(&path, name);
    state.projects.active = Some(path.clone());
    state.cwd = Some(path.to_string_lossy().into_owned());
    new_session(state);
}

/// Lists all `.jsonl` session files in a session storage directory, sorted by path.
pub fn session_files_in_dir(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut paths: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .ok()
        .into_iter()
        .flat_map(|it| it.filter_map(Result::ok).map(|e| e.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
        .collect();
    paths.sort_unstable();
    paths
}

/// Deletes all session record `.jsonl` files for `project` (menu "Delete project…", option A),
/// keeping the project source directory and list entry untouched. Reuses `delete_sessions` so
/// any session still busy streaming is skipped safely; if this was the active project we first
/// move it onto a fresh fileless draft so its previous open session can be closed and deleted.
pub fn delete_project_sessions(state: &mut State, project: &Path) {
    let dir = crate::sessions::dir_for(project);
    let paths = session_files_in_dir(&dir);
    if paths.is_empty() {
        refresh_all_sessions(state);
        state.touch_chrome();
        return;
    }
    if crate::runtime::active_project(state).as_deref() == Some(project) {
        new_session_in_project(state, project);
    }
    delete_sessions(state, &paths);
    refresh_all_sessions(state);
    state.touch_chrome();
}

/// Migrates the active draft key once pi reports the session file it created.
pub fn sync_active_session_key(state: &mut State) {
    let Some(file) = state.identity.session_file.clone() else { return };
    let new_key = crate::runtime::SessionKey::File(PathBuf::from(&file));
    let Some(old) = state.active_session.clone() else { return };
    if old == new_key {
        return;
    }
    if matches!(old, crate::runtime::SessionKey::Draft { .. }) {
        if let crate::runtime::SessionKey::Draft { project, .. } = old {
            state.last_sessions.insert(project, new_key.clone());
        }
        state.active_session = Some(new_key);
        state.sessions_dirty = true;
    }
}

/// Saves the active session under its current key (used by background polling and project close).
pub fn park_active_for_background(state: &mut State) {
    park_active_session(state);
}

/// Restores a captured session state into the active State (used by background polling).
pub fn restore_session_state(state: &mut State, session: crate::runtime::SessionState) {
    session.restore(state);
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
    state.subagents.clear();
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
    // Notices run on the same clock; hovering or a hidden window pauses them. The poll's return
    // value must reach Rune's frame driver or a toast that timed out stays painted until some
    // unrelated state change rebuilds the view.
    let toast_changed = opencode_ui::toast::poll(state, seconds, tx);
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
    let clock_driven = state.streaming
        || state.subagents.is_busy()
        || crate::settings::animates(state.prefs.background);
    let remote_prep = crate::remote_web::remote_preparing(state);
    let remote_link_commit = crate::remote_web::poll_remote_link_commit(state);
    if remote_prep || remote_link_commit {
        // 33ms (~30fps) for buttery spinner rotation during preparation AND one follow-up frame
        // right on state transition so Rune definitely commits & presents the settled icon.
        tx.wake_after(std::time::Duration::from_millis(33));
    }
    if clock_driven {
        tx.wake_after(std::time::Duration::ZERO);
    }
    // Search input is debounced: wake once for the debounce deadline, then worker messages wake
    // the view themselves; no continuous frame loop while a large scan runs.
    if state.project_search.needs_timer() {
        tx.wake_after(std::time::Duration::from_millis(50));
    }
    // Open file views poll disk metadata; keep a light timer alive only while one is open so an
    // external edit (the agent's save) appears without waiting for another input event.
    if state.file_view.is_some() || !state.open_files.is_empty() {
        tx.wake_after(std::time::Duration::from_millis(250));
    }
    let mut changed = toast_changed | remote_prep | remote_link_commit;
    changed |= crate::trust::maybe_prompt_on_startup(state);
    changed |= crate::tray::poll(state, tx);
    changed |= crate::files::poll(state);
    changed |= crate::file_viewer::poll(state);
    changed |= crate::mcp_live::poll(state, tx);
    changed |= crate::script_plugins::poll(state, tx);
    if state.pick_project_for_prompt {
        state.pick_project_for_prompt = false;
        let options = rune::FileDialogOptions { title: "Open project".to_owned(), ..Default::default() };
        tx.open_folder(options, |s: &mut State, answer, _tx| {
            if let Ok(Some(path)) = answer {
                let composer = s.composer.clone();
                let attachments = s.attachments.clone();
                let path_attachments = s.path_attachments.clone();
                crate::pi::add_project(s, &path);
                if s.projects.active.is_some() {
                    s.composer = composer;
                    s.attachments = attachments;
                    s.path_attachments = path_attachments;
                    crate::pi::submit(s);
                }
            }
        });
        changed = true;
    }
    changed |= crate::background::poll_still(state);
    crate::remote_web::auto_boot_once(state);
    // While a phone is subscribed to the desktop-live SSE stream, keep stepping the poll pump
    // even if the desktop window itself is unfocused/occluded and receiving no paint events.
    if crate::remote_web::live_bridge_needs_tick() {
        tx.wake_after(std::time::Duration::from_millis(50));
        changed = true;
    }
    changed |= crate::remote_web::pump_live_bridge(state);
    crate::remote_web::sync_desktop_hint(state);
    changed |= crate::cf_tunnel::poll_ui(state);
    changed |= crate::plugin_ui_nodes::sync_input_edits(state);
    changed |= crate::ssh::poll_remote_sessions(state);
    changed |= crate::timeline_images::poll(state);
    if state.terminal_open && crate::tmux::available() {
        let cwd = state.cwd.clone().map(std::path::PathBuf::from);
        let waker = state.pi_waker.clone().unwrap_or_else(|| std::sync::Arc::new(|| {}) as rune::Waker);
        if state.terminals.discover_persistent(cwd.as_deref(), waker, false) {
            changed = true;
        }
    }
    changed |= session_view::poll(state, seconds, tx);
    changed |= crate::project_search::poll(state, seconds);
    if crate::file_find::take_refocus(state) {
        tx.focus("file-find-input", true);
        changed = true;
    }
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
        state.git_panel.hidden_files.clear();
        state.git_panel.hidden_files_for = None;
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
    // Background sessions are polled below, after the active one.
    if state.diagnostics.open {
        crate::diagnostics::refresh(state);
    }
    // Sidebar relative stamps (`刚刚`, `45秒`, `3分`) use the wall clock, so request a frame once a
    // second while sessions are listed and mark the view changed when the second ticks.
    if !state.sessions.is_empty() || state.subagents.is_busy() {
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
    // After `/reload`, wait briefly for pi's resource reload to finish, then re-fetch the lists
    // that can change (commands, models, state).
    if let Some(at) = state.reload_refresh_at {
        if at.elapsed() >= std::time::Duration::from_millis(600) {
            state.reload_refresh_at = None;
            if let Some(supervisor) = state.supervisor.as_mut() {
                supervisor.send("commands", &Command::GetCommands);
                supervisor.send("models", &Command::GetAvailableModels);
                supervisor.send("state", &Command::GetState);
            }
            changed = true;
        } else {
            tx.wake_after(std::time::Duration::from_millis(100));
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
    if crate::tasks_ui::poll(state, tx) {
        changed = true;
    }
    // Keep the Run tab's task list in sync with the active project.
    if state.git_panel.open && state.git_panel.tab == crate::git_panel::Tab::Run {
        state.tasks.ensure(state.cwd.as_deref());
    }

    // Auto-refresh the Git panel on turn end and every 2 s while open (no manual button needed).
    // A cheap `.git/HEAD` fingerprint catches branch switches immediately — including external
    // `git switch` and while a turn streams — and refreshes the tree and open history too.
    let mut head_changed = false;
    if state.git_panel.open {
        tx.wake_after(std::time::Duration::from_millis(500));
        if crate::git_panel::head_changed(state) {
            head_changed = true;
            state.git_panel.needs_refresh = true;
        }
    }
    let git_poll_due = state
        .git_panel
        .last_poll
        .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(2));
    if state.git_panel.open
        && (state.git_panel.needs_refresh || (git_poll_due && !state.streaming))
    {
        if head_changed {
            crate::git_panel::after_branch_change(state);
        } else {
            crate::git_panel::refresh(state);
        }
        state.git_panel.last_poll = Some(std::time::Instant::now());
        changed = true;
    }

    let active_was_streaming = state.streaming;
    let active_faults_before = state.faults.len();
    if poll_agent(state) {
        changed = true;
        sync_active_session_key(state);
    }
    // Active session finished while the window was unfocused/hidden: notify. If this tick also
    // recorded a fault (process exit, retry failure), `note_fault` already handled the alert.
    if state.supervisor.is_some()
        && notify_active_settled(state, active_was_streaming, active_faults_before)
    {
        changed = true;
    }
    let background = poll_background(state);
    changed |= background.changed;
    for (key, title) in background.finished {
        state.note_background_finished(&key, &title);
        changed = true;
    }
    for wait in background.waiting {
        state.note_background_input_detail(&wait.key, &wait.title, wait.permission, &wait.detail);
        changed = true;
    }
    for fault in background.errors {
        state.note_background_fault(&fault.key, &fault.title, &fault.message, fault.retry_in);
        changed = true;
    }
    let background_animating = state.dialog.is_some()
        || state
            .runtimes
            .values()
            .any(|runtime| runtime.state.streaming || runtime.state.dialog.is_some());
    if background_animating {
        tx.wake_after(std::time::Duration::from_millis(33));
        changed = true;
    }
    enforce_live_cap(state);
    if changed && !state.settled {
        state.settled = true;
        tx.instant();
    }
    changed
}

/// Polls the active session's supervisor and applies whatever arrived.
fn poll_agent(state: &mut State) -> bool {
    let mut changed = false;
    let Some(supervisor) = state.supervisor.as_mut() else {
        return false;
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
        state.pending_dialogs.clear();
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
        crate::remote_web::broadcast_live_record(&record);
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

    changed
}

struct PendingWait {
    key: crate::runtime::SessionKey,
    title: String,
    permission: bool,
    detail: String,
}

struct BackgroundFault {
    key: crate::runtime::SessionKey,
    title: String,
    message: String,
    retry_in: Option<f64>,
}

struct BackgroundPoll {
    changed: bool,
    finished: Vec<(crate::runtime::SessionKey, String)>,
    waiting: Vec<PendingWait>,
    errors: Vec<BackgroundFault>,
}

enum TurnOutcome {
    Finished,
    Error(String),
    Stopped,
}

/// Handles the active session's idle transition: notify completion/error only when `poll_agent`
/// did not already record a fault on this tick.
fn notify_active_settled(state: &mut State, was_streaming: bool, faults_before: usize) -> bool {
    if !was_streaming || state.streaming || state.faults.len() != faults_before {
        return false;
    }
    match last_turn_outcome(state) {
        TurnOutcome::Finished => {
            let title = state.session_title();
            state.note_active_finished(&title);
            true
        }
        TurnOutcome::Error(message) => {
            state.note_fault(
                format!("{}: {message}", crate::i18n::t("Model request failed")),
                None,
            );
            true
        }
        TurnOutcome::Stopped => false,
    }
}

/// Classifies the latest assistant step so completion and error notifications do not double up.
fn last_turn_outcome(state: &State) -> TurnOutcome {
    for message in state.transcript.messages.iter().rev() {
        let opencode_kit::model::Message::Assistant(assistant) = message else {
            continue;
        };
        if let Some(error) = assistant.error() {
            return TurnOutcome::Error(error.to_owned());
        }
        if let Some(failure) = assistant.failure() {
            if failure.kind == "aborted" {
                return TurnOutcome::Stopped;
            }
            return TurnOutcome::Error(failure.message.clone());
        }
        return TurnOutcome::Finished;
    }
    TurnOutcome::Finished
}

fn session_title(state: &State, runtime: &crate::runtime::SessionRuntime) -> String {
    runtime
        .state
        .window_title
        .clone()
        .or_else(|| runtime.state.identity.session_name.clone())
        .or_else(|| {
            runtime.key.path().and_then(|path| {
                let sessions = state
                    .project_sessions
                    .get(&runtime.project)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                sessions
                    .iter()
                    .find(|session| session.path == path)
                    .map(|session| session.title.clone())
            })
        })
        .or_else(|| {
            runtime
                .key
                .path()
                .and_then(|path| path.file_stem().map(|stem| stem.to_string_lossy().into_owned()))
        })
        .unwrap_or_else(|| crate::i18n::t("Session"))
}

/// Polls every background session by swapping its session fields into the active `State` for one
/// synchronous pass. Runs currently streaming in the background keep applying records, detect
/// completion and queue notices while the user looks at another project/session.
fn poll_background(state: &mut State) -> BackgroundPoll {
    let mut out = BackgroundPoll {
        changed: false,
        finished: Vec::new(),
        waiting: Vec::new(),
        errors: Vec::new(),
    };
    if state.runtimes.values().all(|runtime| runtime.state.supervisor.is_none()) {
        return out;
    }
    let mut runtimes: Vec<crate::runtime::SessionRuntime> =
        std::mem::take(&mut state.runtimes).into_values().collect();
    let active = crate::runtime::SessionState::capture(state);
    state.in_background_poll = true;
    let mut migrated = Vec::new();
    for runtime in runtimes.iter_mut() {
        if runtime.state.supervisor.is_none() {
            continue;
        }
        let session = std::mem::take(&mut runtime.state);
        session.restore(state);
        let before_streaming = state.streaming || runtime.was_streaming;
        let before_dialog = state.dialog.is_some();
        let before_fault_messages: Vec<String> =
            state.faults.iter().map(|fault| fault.message.clone()).collect();
        let changed = poll_agent(state);
        let now_streaming = state.streaming;
        let now_dialog = state.dialog.is_some();
        let title = session_title(state, runtime);
        let new_faults: Vec<crate::state::Fault> = state
            .faults
            .iter()
            .filter(|fault| !before_fault_messages.contains(&fault.message))
            .cloned()
            .collect();
        if before_streaming
            && !now_streaming
            && state.supervisor.is_some()
            && new_faults.is_empty()
        {
            match last_turn_outcome(state) {
                TurnOutcome::Finished => {
                    runtime.unread = true;
                    out.finished.push((runtime.key.clone(), title.clone()));
                    out.changed = true;
                }
                TurnOutcome::Error(message) => {
                    runtime.unread = true;
                    out.errors.push(BackgroundFault {
                        key: runtime.key.clone(),
                        title: title.clone(),
                        message: format!("{}: {message}", crate::i18n::t("Model request failed")),
                        retry_in: None,
                    });
                    out.changed = true;
                }
                TurnOutcome::Stopped => {}
            }
        }
        if !before_dialog && now_dialog {
            let (permission, detail) = state
                .dialog
                .as_ref()
                .map(|dialog| crate::dialog::notice_detail(&dialog.request))
                .unwrap_or((false, String::new()));
            out.waiting.push(PendingWait {
                key: runtime.key.clone(),
                title: title.clone(),
                permission,
                detail,
            });
            out.changed = true;
        }
        if !new_faults.is_empty() {
            runtime.unread = true;
            out.changed = true;
            for fault in new_faults {
                out.errors.push(BackgroundFault {
                    key: runtime.key.clone(),
                    title: title.clone(),
                    message: fault.message,
                    retry_in: fault.retry_in,
                });
            }
        }
        runtime.state = crate::runtime::SessionState::capture(state);
        if matches!(runtime.key, crate::runtime::SessionKey::Draft { .. })
            && let Some(file) = runtime.state.identity.session_file.clone()
        {
            let new_key = crate::runtime::SessionKey::File(std::path::PathBuf::from(&file));
            if let crate::runtime::SessionKey::Draft { project, .. } = &runtime.key {
                state.last_sessions.insert(project.clone(), new_key.clone());
            }
            migrated.push((runtime.key.clone(), new_key.clone()));
            runtime.key = new_key;
            state.sessions_dirty = true;
        }
        runtime.was_streaming = now_streaming;
        runtime.had_dialog = now_dialog;
        runtime.last_active = Instant::now();
        if changed {
            out.changed = true;
        }
        if runtime.state.supervisor.is_some()
            && !runtime.state.streaming
            && runtime.state.dialog.is_none()
            && runtime.last_active.elapsed() >= crate::runtime::IDLE_SLEEP
        {
            if let Some(mut supervisor) = runtime.state.supervisor.take() {
                supervisor.shutdown();
            }
            out.changed = true;
        }
    }
    active.restore(state);
    state.in_background_poll = false;
    state.runtimes = runtimes
        .into_iter()
        .map(|runtime| (runtime.key.clone(), runtime))
        .collect();
    if !migrated.is_empty() {
        state.touch_chrome();
    }
    out
}

/// Keeps the live child count bounded by sleeping the oldest idle background session.
fn enforce_live_cap(state: &mut State) {
    while crate::runtime::live_count(state) > crate::runtime::MAX_LIVE_SESSIONS {
        let Some(key) = crate::runtime::oldest_idle_runtime(state) else {
            break;
        };
        if let Some(runtime) = state.runtimes.get_mut(&key)
            && let Some(mut supervisor) = runtime.state.supervisor.take()
        {
            supervisor.shutdown();
        }
    }
}

/// Sends the composer's text and attachments. Mid-run it steers instead of failing: pi rejects a
/// plain prompt while streaming and requires an explicit behaviour.
pub fn submit(state: &mut State) {
    if state.projects.active.is_none() && crate::runtime::active_project(state).is_none() {
        state.pick_project_for_prompt = true;
        state.touch_chrome();
        return;
    }
    let Some((tag, command)) = command_for(state) else {
        return;
    };
    if tag == "remote" {
        let sub = state.composer.text.trim().strip_prefix("/remote").map(str::trim).unwrap_or("").to_owned();
        state.composer = rune::TextEdit::default();
        state.clear_attachments();
        crate::remote_web::apply_chat_subcommand(state, &sub);
        return;
    }
    if tag == "handoff" {
        let raw = state.composer.text.trim();
        let focus = raw.strip_prefix("/handoff").map(str::trim).unwrap_or("").to_owned();
        state.composer = rune::TextEdit::default();
        state.clear_attachments();
        handoff_session(state, (!focus.is_empty()).then_some(focus));
        return;
    }
    if tag == "reload" {
        if state.streaming {
            state.note_fault("Wait for the current run to finish before reloading.", None);
            state.touch_chrome();
            return;
        }
        let running = state.supervisor.is_some();
        if running {
            crate::toggle::reload_pi(state);
            state.note_said("Reloaded", "Resources refreshed.");
        } else {
            state.note_said("Reloaded", "No session running.");
        }
        state.composer = rune::TextEdit::default();
        state.clear_attachments();
        state.touch_chrome();
        return;
    }
    if !ensure_started(state) {
        return;
    }
    flush_pending_todos(state);
    let bash_command = match &command {
        Command::Bash { command, .. } if tag == "bash" => Some(command.clone()),
        _ => None,
    };
    let sent = state.supervisor.as_mut().and_then(|supervisor| supervisor.send(tag, &command));
    if let Some(id) = sent.as_deref()
        && matches!(tag, "prompt" | "steer" | "follow_up")
    {
        state.remember_prompt_draft(id);
    }
    if tag == "compact" {
        state.compact_requested = sent.is_some();
    }
    if let Some(id) = sent.as_deref()
        && let Some(command) = bash_command.as_deref()
    {
        crate::apply::shell_started(state, id, command);
    }
    state.composer = rune::TextEdit::default();
    // The bytes are on their way to pi; holding them here would only grow the window.
    state.clear_attachments();
    state.touch_chrome();
}

/// Starts the active session's lazy pi child when needed. Returns false after recording the
/// reason when no project or frame waker is available.
pub(crate) fn ensure_started(state: &mut State) -> bool {
    if state.supervisor.is_some() {
        return true;
    }
    let Some(project) = crate::runtime::active_project(state) else {
        state.note_fault("cannot send: no project open", None);
        return false;
    };
    let Some(waker) = state.pi_waker.clone() else {
        state.note_fault("cannot start pi: no frame waker", None);
        return false;
    };
    let resume = state
        .active_session
        .as_ref()
        .and_then(|key| key.path().map(std::path::Path::to_path_buf));
    spawn_child(state, &project, waker, resume.as_deref());
    true
}

fn flush_pending_todos(state: &mut State) {
    let pending_todos = std::mem::take(&mut state.pending_todo_ops);
    for op in pending_todos {
        send_todo_op(state, op);
    }
}

/// Sends a client-generated prompt (for example a failed task's log for AI analysis) as if the
/// user sent it, without clearing the composer draft or its attachments. Starts pi lazily when
/// the draft has no child yet; while a turn streams it steers, matching the composer.
pub fn send_prompt_text(state: &mut State, message: String) -> bool {
    if !ensure_started(state) {
        return false;
    }
    flush_pending_todos(state);
    let behavior = if state.streaming {
        Some(pi_protocol::prelude::StreamingBehavior::Steer)
    } else {
        None
    };
    let sent = state
        .supervisor
        .as_mut()
        .and_then(|supervisor| {
            supervisor.send(
                "prompt_action",
                &Command::Prompt { message, images: None, streaming_behavior: behavior },
            )
        })
        .is_some();
    state.touch_chrome();
    sent
}

/// Sends a todo panel operation to the bundled `pi-rune-todos` extension through its hidden
/// `/pi-rune-todo` command. A lazy draft has no child yet, so it keeps a single full `replace`
/// snapshot that is flushed when the first prompt spawns pi.
pub fn send_todo_op(state: &mut State, op: serde_json::Value) {
    if let Some(supervisor) = state.supervisor.as_mut() {
        let message = format!("/pi-rune-todo {}", op);
        let behavior = if state.streaming {
            Some(pi_protocol::prelude::StreamingBehavior::FollowUp)
        } else {
            None
        };
        supervisor.send(
            "todo_cmd",
            &Command::Prompt { message, images: None, streaming_behavior: behavior },
        );
    } else {
        state.pending_todo_ops = vec![serde_json::json!({
            "op": "replace",
            "todos": state.todos.to_json().get("items").cloned().unwrap_or_else(|| serde_json::json!([])),
        })];
    }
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
    if let Some(rest) = raw.strip_prefix("/remote")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return Some(("remote", Command::GetState));
    }
    if let Some(rest) = raw.strip_prefix("/handoff")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return Some((
            "handoff",
            Command::Prompt {
                message: raw.to_owned(),
                images: None,
                streaming_behavior: None,
            },
        ));
    }
    // pi's built-in `/reload` is interactive-only and is not executable as a prompt in RPC
    // mode, so the client maps it to the bundled `/pi-rune-reload` extension command, which
    // runs the same `ctx.reload()` flow.
    if raw == "/reload" && !state.commands.iter().any(|command| command.name == "reload") {
        return Some((
            "reload",
            Command::Prompt {
                message: "/pi-rune-reload".to_owned(),
                images: None,
                streaming_behavior: None,
            },
        ));
    }
    // pi's built-in `/compact` is not in `get_commands` (RPC mode only documents it as a
    // command), so the client maps it to the RPC `compact` command itself. Optional trailing
    // words become `customInstructions`.
    if let Some(rest) = raw.strip_prefix("/compact")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        let custom = rest.trim();
        return Some((
            "compact",
            Command::Compact {
                custom_instructions: (!custom.is_empty()).then(|| custom.to_owned()),
            },
        ));
    }

    let (message, images) = prompt_body_and_images(state);
    if state.streaming {
        // Pi rejects slash/extension commands on `steer` ("use `prompt` instead"); `prompt`
        // with `streamingBehavior: "steer"` queues them legally while the run continues.
        if raw.starts_with('/') {
            return Some((
                "prompt",
                Command::Prompt {
                    message,
                    images,
                    streaming_behavior: Some(pi_protocol::prelude::StreamingBehavior::Steer),
                },
            ));
        }
        Some(("steer", Command::Steer { message, images }))
    } else {
        Some(("prompt", Command::Prompt { message, images, streaming_behavior: None }))
    }
}

/// Shared prompt body assembly for `prompt`/`steer` and explicit `follow_up`: expands pills and
/// appends path attachment references (deduplicated against pill-carried paths).
fn prompt_body_and_images(state: &State) -> (String, Option<Vec<pi_protocol::command::ImageContent>>) {
    let raw = state.composer.text.trim();
    let images = crate::attach::images(state);
    let mut message = expand_pills(state, raw);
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
    let images = (!images.is_empty()).then_some(images);
    (message, images)
}

/// Command for explicitly queueing a follow-up prompt (delivered once the agent stops).
pub(crate) fn follow_up_command(state: &State) -> Option<Command> {
    let (message, images) = prompt_body_and_images(state);
    if message.is_empty() && images.is_none() {
        return None;
    }
    if message.starts_with('/') {
        return Some(Command::Prompt {
            message,
            images,
            streaming_behavior: Some(pi_protocol::prelude::StreamingBehavior::FollowUp),
        });
    }
    Some(Command::FollowUp { message, images })
}

/// Queues the composer draft as a Pi `follow_up` while a turn runs; falls back to normal send
/// when idle. Only clears the draft once the child accepted the command into its stdin queue.
pub fn submit_follow_up(state: &mut State) {
    if !state.streaming {
        submit(state);
        return;
    }
    let Some(command) = follow_up_command(state) else { return };
    if !ensure_started(state) {
        return;
    }
    flush_pending_todos(state);
    let sent = state
        .supervisor
        .as_mut()
        .and_then(|supervisor| supervisor.send("follow_up", &command));
    if let Some(id) = sent {
        state.remember_prompt_draft(&id);
        state.composer = rune::TextEdit::default();
        state.clear_attachments();
        state.touch_chrome();
    } else {
        state.note_fault("could not queue follow-up: pi is busy", None);
    }
}

fn next_queue_mode(mode: &str) -> pi_protocol::command::QueueMode {
    if mode == "all" {
        pi_protocol::command::QueueMode::OneAtATime
    } else {
        pi_protocol::command::QueueMode::All
    }
}

pub fn cycle_steering_mode(state: &mut State) {
    let current = if state.identity.steering_mode.is_empty() { "one-at-a-time" } else { &state.identity.steering_mode };
    let next = next_queue_mode(current);
    state.identity.steering_mode = next.as_str().to_owned();
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send("steer_mode", &Command::SetSteeringMode { mode: next });
    }
    state.touch_chrome();
}

pub fn cycle_follow_up_mode(state: &mut State) {
    let current = if state.identity.follow_up_mode.is_empty() { "one-at-a-time" } else { &state.identity.follow_up_mode };
    let next = next_queue_mode(current);
    state.identity.follow_up_mode = next.as_str().to_owned();
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send("follow_mode", &Command::SetFollowUpMode { mode: next });
    }
    state.touch_chrome();
}

/// Stops the child when the window closes.
///
/// A request still on screen is answered first: pi's orderly shutdown waits for its pending work,
/// and an extension blocked on a `ctx.ui` answer *is* pending work — closing stdin without
/// answering leaves a `pi` process waiting forever (`docs/pitfalls.md` #47).
pub fn shutdown(state: &mut State, tx: &mut Tx) {
    // Closing the window must not leave task-runner children (Gradle/Java/Node) orphaned.
    crate::tasks_ui::shutdown(state);
    while state.dialog.is_some() {
        crate::dialog::answer(state, crate::dialog::Answer::Cancelled, tx);
    }
    state.pending_dialogs.clear();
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
    open_session_path(state, path);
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

/// Whether `path` is the session loaded in the active window.
pub(crate) fn is_active_path(state: &State, path: &Path) -> bool {
    state.identity.session_file.as_deref() == Some(path.to_string_lossy().as_ref())
        || state.active_session.as_ref().and_then(|key| key.path()) == Some(path)
}

/// The parked runtime key whose session file is `path`, if any.
fn runtime_key_for_path(state: &State, path: &Path) -> Option<crate::runtime::SessionKey> {
    let target = path.to_string_lossy();
    state
        .runtimes
        .iter()
        .find(|(key, runtime)| {
            key.path() == Some(path)
                || runtime.state.identity.session_file.as_deref() == Some(target.as_ref())
        })
        .map(|(key, _)| key.clone())
}

/// A parked session that is still producing output or waiting on the user.
fn runtime_is_busy(runtime: &crate::runtime::SessionRuntime) -> bool {
    runtime.state.streaming
        || runtime.state.dialog.is_some()
        || !runtime.state.pending_dialogs.is_empty()
}

/// Whether a session file has a background runtime in this window (even when not active).
pub(crate) fn parked_session_open(state: &State, path: &Path) -> bool {
    runtime_key_for_path(state, path).is_some()
}

/// Stops a parked runtime and forgets its cached session state. Its session file is untouched.
fn close_runtime(state: &mut State, key: &crate::runtime::SessionKey) {
    if let Some(mut runtime) = state.runtimes.remove(key)
        && let Some(mut supervisor) = runtime.state.supervisor.take()
    {
        supervisor.shutdown();
    }
}

/// Closes a session in this window: unloads an active one into a fresh draft, or stops and drops
/// a parked background runtime. The session file stays on disk for reopening.
pub fn close_session(state: &mut State, path: &Path) -> bool {
    if is_active_path(state, path) {
        if state.streaming {
            state.note_said("Not closed", "Esc the running turn first");
            return false;
        }
        if state.dialog.is_some() || !state.pending_dialogs.is_empty() {
            state.defer_cancel_quietly();
        }
        if let Some(mut supervisor) = state.supervisor.take() {
            supervisor.shutdown();
        }
        let project = crate::runtime::active_project(state);
        let old_model = state.current_model.clone();
        let old_commands = state.commands.clone();
        let old_levels = state.thinking_levels.clone();
        let fresh = crate::runtime::SessionState {
            session_id: "new".into(),
            current_model: old_model,
            commands: old_commands,
            thinking_levels: old_levels,
            ..crate::runtime::SessionState::default()
        };
        fresh.restore(state);
        if let Some(project) = project {
            let id = state.next_draft_id;
            state.next_draft_id += 1;
            let key = crate::runtime::SessionKey::Draft { project: project.clone(), id };
            state.active_session = Some(key.clone());
            state.last_sessions.insert(project.clone(), key);
            state.projects.active = Some(project);
        } else {
            state.active_session = None;
        }
        state.touch_rows();
        state.touch_chrome();
        state.note_said("Session closed", "it is unloaded from this window; the file stays");
        return true;
    }
    if let Some(key) = runtime_key_for_path(state, path) {
        close_runtime(state, &key);
        state.touch_rows();
        state.touch_chrome();
        state.note_said("Session closed", "it is unloaded from this window; the file stays");
        return true;
    }
    false
}

/// Forgets deleted session paths from the per-project resume memory.
fn forget_deleted_path(state: &mut State, path: &Path) {
    state.last_sessions.retain(|_, key| key.path() != Some(path));
}

/// Permanently deletes several session files. An active session is skipped; a parked idle
/// session is closed first, while a parked working one is skipped.
pub fn delete_sessions(state: &mut State, paths: &[std::path::PathBuf]) {
    delete_sessions_in(state, paths, &crate::projects::config_dir());
}

/// [`delete_sessions`] against an explicit config directory, for tests.
pub fn delete_sessions_in(state: &mut State, paths: &[std::path::PathBuf], config: &std::path::Path) {
    let mut hidden = crate::sessions::load_hidden(config);
    let mut deleted = 0usize;
    let mut skipped_open = 0usize;
    let mut skipped_busy = 0usize;
    let mut errors = 0usize;
    let hidden_changed = !hidden.is_empty();
    for path in paths {
        if is_active_path(state, path) {
            skipped_open += 1;
            continue;
        }
        if let Some(key) = runtime_key_for_path(state, path) {
            if state.runtimes.get(&key).is_some_and(runtime_is_busy) {
                skipped_busy += 1;
                continue;
            }
            close_runtime(state, &key);
        }
        match crate::sessions::delete_file(path) {
            Ok(()) => {
                deleted += 1;
                hidden.retain(|item| item != path);
                forget_deleted_path(state, path);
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
    if skipped_open + skipped_busy > 0 {
        let detail = match (skipped_open > 0, skipped_busy > 0) {
            (true, true) => "an open or busy session is skipped — close it first",
            (false, true) => "a busy session is skipped — close it first",
            (true, false) => "it is open in a session — close it first",
            _ => "",
        };
        state.note_said("Open session skipped".to_owned(), detail);
    }
    if deleted == 0 && skipped_open == 0 && skipped_busy == 0 && errors == 0 && !paths.is_empty() {
        state.note_said("No sessions deleted", "select at least one session");
    }
    state.touch_chrome();
}

/// Deletes a session's file for good. The card that asked for it said so; this does not ask again.
pub fn delete_session(state: &mut State, path: &Path) {
    // pi holds the open session's file open and appends to it: deleting that one would either
    // fail or leave pi writing to a deleted inode. A parked idle session can be closed first; a
    // parked session still streaming or waiting for input must be closed explicitly.
    if is_active_path(state, path) {
        state.note_said("Not deleted", "it is open in a session — close it first");
        return;
    }
    if let Some(key) = runtime_key_for_path(state, path) {
        if state.runtimes.get(&key).is_some_and(runtime_is_busy) {
            state.note_said("Not deleted", "it is still working — close it first");
            return;
        }
        close_runtime(state, &key);
    }
    match crate::sessions::delete_file(path) {
        Ok(()) => {
            let dir = crate::projects::config_dir();
            let hidden = crate::sessions::unhide(&dir, path);
            let _ = crate::sessions::save_hidden(&dir, &hidden);
            forget_deleted_path(state, path);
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

/// Scans one project's sessions minus hidden ones, sorted as chosen.
fn scan_project_sessions(state: &State, cwd: &std::path::Path) -> Vec<crate::sessions::Session> {
    let config = crate::projects::config_dir();
    let hidden = crate::sessions::load_hidden(&config);
    let mut sessions: Vec<crate::sessions::Session> = crate::sessions::scan(cwd)
        .into_iter()
        .filter(|session| !hidden.iter().any(|path| path == &session.path))
        .collect();
    if state.session_sort.key == crate::sessions::SortKey::Custom {
        crate::sessions::apply_order(&mut sessions, &crate::sessions::load_order(&config));
    } else {
        crate::sessions::apply_sort(&mut sessions, state.session_sort);
    }
    sessions
}

/// Re-reads every project's sessions and refreshes the active project's mirror (`state.sessions`).
pub fn refresh_all_sessions(state: &mut State) {
    let mut projects: Vec<PathBuf> = state.projects.list.iter().map(|p| p.path.clone()).collect();
    if let Some(cwd) = &state.cwd {
        let path = PathBuf::from(cwd);
        if !projects.contains(&path) {
            projects.push(path);
        }
    }
    let mut map = std::collections::BTreeMap::new();
    for project in &projects {
        map.insert(project.clone(), scan_project_sessions(state, project));
    }
    state.project_sessions = map;
    if let Some(active) = state.cwd.as_deref().map(PathBuf::from) {
        state.sessions = state
            .project_sessions
            .get(&active)
            .cloned()
            .unwrap_or_default();
    } else {
        state.sessions.clear();
    }
    let existing: std::collections::BTreeSet<std::path::PathBuf> =
        state.sessions.iter().map(|session| session.path.clone()).collect();
    state
        .session_selection
        .retain(|path| existing.contains(path));
    state.touch_chrome();
}

/// Re-reads the project's sessions, minus the ones the client hides.
pub fn refresh_sessions(state: &mut State) {
    refresh_all_sessions(state);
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
    if state.session_sort.key == crate::sessions::SortKey::Custom {
        crate::sessions::apply_order(&mut sessions, &crate::sessions::load_order(config));
    } else {
        crate::sessions::apply_sort(&mut sessions, state.session_sort);
    }
    state.sessions = sessions.clone();
    state.project_sessions.insert(cwd.to_path_buf(), sessions);
    let existing: std::collections::BTreeSet<std::path::PathBuf> =
        state.sessions.iter().map(|session| session.path.clone()).collect();
    state
        .session_selection
        .retain(|path| existing.contains(path));
    state.touch_chrome();
}

/// Reloads the active session's todos from its session file (active branch only). Used on
/// resume and whenever pi reports a different session file; avoids the huge `get_entries` frame.
pub fn reload_todos(state: &mut State) -> bool {
    let loaded = state
        .identity
        .session_file
        .as_deref()
        .and_then(|path| crate::todos::from_session_file(std::path::Path::new(path)))
        .unwrap_or_default();
    let changed = state.todos != loaded;
    if changed {
        state.todos = loaded;
        state.touch_chrome();
    }
    changed
}

/// Forgets everything about the session that was open, before reading the new one.
pub fn reset_session(state: &mut State) {
    state.transcript = opencode_kit::model::Transcript::default();
    state.open_reply = None;
    state.streaming = false;
    state.identity = Default::default();
    state.identity_loaded = false;
    state.dialog = None;
    state.pending_dialogs.clear();
    state.pending_prompt_drafts.clear();
    state.pick_project_for_prompt = false;
    state.pending_cancels.clear();
    state.evicted = 0;
    state.todos = Default::default();
    state.subagents.clear();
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

/// Clear button on the queue strip: drop pending queue items without aborting the running turn
/// or pasting cleared text into the draft (distinct tag `"clear_ui"` from Esc's `"clear"`).
pub fn clear_queue_from_ui(state: &mut State) {
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send("clear_ui", &Command::ClearQueue);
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
    #[test]
    fn remote_slash_command_maps() {
        let mut state = State::default();
        state.composer = rune::TextEdit::new("/remote off");
        assert_eq!(command_for(&state).map(|(t, _)| t), Some("remote"));
        state.composer = rune::TextEdit::new("/remotex");
        assert_ne!(command_for(&state).map(|(t, _)| t), Some("remote"));
    }

    #[test]
    fn handoff_slash_command_maps_with_optional_focus() {
        let mut state = State::default();
        state.composer = rune::TextEdit::new("/handoff 接下来专注修 M3");
        let (tag, _) = command_for(&state).expect("handoff mapped");
        assert_eq!(tag, "handoff");
        state.composer = rune::TextEdit::new("/handoffx");
        let (tag, _) = command_for(&state).expect("non-exact word is a normal prompt");
        assert_ne!(tag, "handoff");
    }

    #[test]
    fn handoff_prompt_keeps_user_words_focus_and_summary() {
        let mut state = State::default();
        crate::apply::history(
            &mut state,
            &[
                serde_json::json!({"role":"user","content":"请保留原始开关 KEEP-77","timestamp":1}),
                serde_json::json!({"role":"assistant","content":[{"type":"text","text":"已把开关放在 settings.rs"}],"timestamp":2}),
            ],
        );
        let prompt = build_handoff_prompt(&state, Some("下一步先写测试"));
        assert!(prompt.contains("请保留原始开关 KEEP-77"), "{prompt}");
        assert!(prompt.contains("settings.rs"), "{prompt}");
        assert!(prompt.contains("下一步先写测试"), "{prompt}");
        assert!(prompt.contains("session=\"parent\""), "{prompt}");
    }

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
    fn a_compact_command_uses_the_rpc_command_and_optional_instructions() {
        let (tag, command) = command_for(&with_text("/compact")).expect("a compact command");
        assert_eq!(tag, "compact");
        assert!(matches!(command, Command::Compact { custom_instructions: None }));
        let (tag, command) =
            command_for(&with_text("/compact focus on code changes")).expect("instructions");
        assert_eq!(tag, "compact");
        match command {
            Command::Compact { custom_instructions } => {
                assert_eq!(custom_instructions.as_deref(), Some("focus on code changes"));
            }
            other => panic!("expected compact, got {other:?}"),
        }
        // A longer command name that merely starts the same way is still a prompt.
        let (tag, _) = command_for(&with_text("/compactor run")).expect("a prompt");
        assert_eq!(tag, "prompt");
    }

    #[test]
    fn a_reload_command_targets_the_bundled_reload_extension() {
        let (tag, command) = command_for(&with_text("/reload")).expect("a reload command");
        assert_eq!(tag, "reload");
        match command {
            Command::Prompt { message, .. } => assert_eq!(message, "/pi-rune-reload"),
            other => panic!("expected prompt, got {other:?}"),
        }
        // An extension-defined `/reload` keeps its own meaning.
        let mut state = with_text("/reload");
        state.commands.push(pi_protocol::response::CommandInfo {
            name: "reload".into(),
            description: Some("custom reload".into()),
            source: Some("extension".into()),
            source_info: None,
        });
        let (tag, _) = command_for(&state).expect("extension command");
        assert_eq!(tag, "prompt");
    }

    #[test]
    fn active_completion_notifies_only_for_finished_or_failed_turns() {
        let make = || {
            let mut state = State::default();
            state.prefs.notices = true;
            state.prefs.desktop_notifications = false;
            state.prefs.notification_sound = false;
            state.window_focused = false;
            state.window_title = Some("Active session".into());
            state.streaming = false;
            state
        };

        let mut state = make();
        state.transcript.messages.push(opencode_kit::model::Message::Assistant(
            opencode_kit::model::Assistant::default(),
        ));
        assert!(notify_active_settled(&mut state, true, 0));
        let toast = state.toasts.current().expect("finished toast");
        assert_eq!(toast.title, "Session finished");
        assert_eq!(toast.description.as_deref(), Some("Active session"));

        // Focused window: a finished turn does not interrupt.
        let mut state = make();
        state.window_focused = true;
        state.transcript.messages.push(opencode_kit::model::Message::Assistant(
            opencode_kit::model::Assistant::default(),
        ));
        assert!(notify_active_settled(&mut state, true, 0));
        assert!(state.toasts.current().is_none());

        // Failed step: error notification, not "Session finished".
        let mut state = make();
        let mut assistant = opencode_kit::model::Assistant::default();
        assistant.set_error(Some("provider overloaded".into()));
        state.transcript.messages.push(opencode_kit::model::Message::Assistant(assistant));
        assert!(notify_active_settled(&mut state, true, 0));
        assert!(state.faults.iter().any(|fault| fault.message.contains("provider overloaded")));

        // Aborted turn stays quiet.
        let mut state = make();
        let mut assistant = opencode_kit::model::Assistant::default();
        assistant.set_failure(Some(opencode_kit::model::StepError {
            kind: "aborted".into(),
            message: "stopped".into(),
            ..Default::default()
        }));
        state.transcript.messages.push(opencode_kit::model::Message::Assistant(assistant));
        assert!(!notify_active_settled(&mut state, true, 0));
        assert!(state.toasts.current().is_none());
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
                assert_eq!(message, "src/main.rs");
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
                assert_eq!(message, "look at these\nsrc/main.rs");
            }
            other => panic!("expected a prompt, got {other:?}"),
        }
    }

    #[test]
    fn pi_client_pi_args_split_quoted_paths_and_keep_unicode_spaces() {
        assert_eq!(
            split_launch_args(r#"--offline -e "/tmp/my ext/a.ts" --skill '/tmp/会議　メモ/skill'"#),
            vec!["--offline", "-e", "/tmp/my ext/a.ts", "--skill", "/tmp/会議　メモ/skill"]
        );
        // Unquoted U+3000 is NOT a separator, whereas unquoted ASCII space is.
        assert_eq!(
            split_launch_args("-e /tmp/会議　メモ.ts --model a\\ b"),
            vec!["-e", "/tmp/会議　メモ.ts", "--model", "a b"]
        );
        // Empty quoted argument and an unclosed quote still produce tokens rather than dropping args.
        assert_eq!(split_launch_args("--name \"\" 'unclosed path"), vec!["--name", "", "unclosed path"]);
        assert!(split_launch_args("  \t\n ").is_empty());
    }

    #[test]
    fn prompt_with_a_space_path_wraps_it_in_backticks_once() {
        let mut state = with_text("check");
        state.cwd = Some("/work".into());
        state.files = vec!["src/my file.rs".into()];
        state.composer = rune::TextEdit::new("@src");
        crate::menu::accept_text(&mut state, 0);
        let (_, command) = command_for(&state).expect("a command");
        match command {
            Command::Prompt { message, .. } => assert_eq!(message, "`src/my file.rs`"),
            other => panic!("expected a prompt, got {other:?}"),
        }
    }

    #[test]
    fn follow_up_command_wraps_prompt_and_images_and_cycles_modes() {
        let mut state = with_text("later task");
        let cmd = follow_up_command(&state).expect("non-empty command");
        assert!(matches!(cmd, Command::FollowUp { ref message, .. } if message == "later task"));
        assert_eq!(next_queue_mode("one-at-a-time"), pi_protocol::command::QueueMode::All);
        assert_eq!(next_queue_mode("all"), pi_protocol::command::QueueMode::OneAtATime);
        state.composer = rune::TextEdit::default();
        assert!(follow_up_command(&state).is_none());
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

    #[test]
    fn parked_idle_session_is_closed_before_deleting_and_busy_session_can_be_closed() {
        let scratch = std::env::temp_dir().join(format!("pi-delete-parked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let config = scratch.join("config");
        std::fs::create_dir_all(&config).unwrap();
        crate::projects::set_config_dir_override(Some(config.clone()));
        let scratch_cwd = scratch.join("project");
        std::fs::create_dir_all(&scratch_cwd).unwrap();

        let idle = scratch.join("idle.jsonl");
        std::fs::write(&idle, "{}\n").unwrap();
        let busy = scratch.join("busy.jsonl");
        std::fs::write(&busy, "{}\n").unwrap();
        let mut state = State::default();
        state.cwd = Some(scratch_cwd.to_string_lossy().into_owned());
        state.identity.session_file = Some(scratch.join("active.jsonl").to_string_lossy().into_owned());
        let idle_key = crate::runtime::SessionKey::File(idle.clone());
        state.runtimes.insert(
            idle_key.clone(),
            crate::runtime::SessionRuntime::new(idle_key.clone(), scratch_cwd.clone(), crate::runtime::SessionState::default()),
        );
        let busy_key = crate::runtime::SessionKey::File(busy.clone());
        let busy_state = crate::runtime::SessionState { streaming: true, ..crate::runtime::SessionState::default() };
        state.runtimes.insert(
            busy_key.clone(),
            crate::runtime::SessionRuntime::new(busy_key.clone(), scratch_cwd.clone(), busy_state),
        );

        delete_session(&mut state, &idle);
        assert!(!idle.exists(), "an idle parked session is closed and deleted");
        assert!(!state.runtimes.contains_key(&idle_key));

        delete_session(&mut state, &busy);
        assert!(busy.exists(), "a busy parked session is not deleted");
        assert!(state.runtimes.contains_key(&busy_key));
        assert!(close_session(&mut state, &busy), "it can be closed explicitly");
        assert!(!state.runtimes.contains_key(&busy_key));
        delete_session(&mut state, &busy);
        assert!(!busy.exists(), "after closing, deletion succeeds");
        crate::projects::set_config_dir_override(None);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn slash_commands_while_streaming_route_through_prompt_with_streaming_behavior() {
        let mut state = State::default();
        state.streaming = true;
        state.composer = rune::TextEdit::new("/review-pr 42");
        let (tag, cmd) = command_for(&state).expect("command for slash while streaming");
        assert_eq!(tag, "prompt");
        assert!(
            matches!(cmd, Command::Prompt { streaming_behavior: Some(pi_protocol::prelude::StreamingBehavior::Steer), .. }),
            "slash command uses prompt+steer behavior so Pi accepts it: {cmd:?}"
        );
        assert!(
            matches!(follow_up_command(&state), Some(Command::Prompt { streaming_behavior: Some(pi_protocol::prelude::StreamingBehavior::FollowUp), .. })),
            "slash command follow-up uses prompt+followUp behavior"
        );

        state.composer = rune::TextEdit::new("plain steer");
        assert!(matches!(command_for(&state).map(|(t, _)| t), Some("steer")), "plain text still uses steer");

        // Ordinary non-slash follow_up keeps Command::FollowUp.
        state.composer = rune::TextEdit::new("plain follow-up");
        assert!(matches!(follow_up_command(&state), Some(Command::FollowUp { .. })));
    }

    #[test]
    fn new_session_in_project_targets_requested_project_not_previous_active() {
        let mut state = State::default();
        let other = std::path::PathBuf::from("/virtual/project-b");
        state.projects.touch(std::path::Path::new("/virtual/project-a"), "a".into());
        state.projects.active = Some(std::path::PathBuf::from("/virtual/project-a"));
        state.cwd = Some("/virtual/project-a".into());
        new_session_in_project(&mut state, &other);
        assert!(
            matches!(state.active_session, Some(crate::runtime::SessionKey::Draft { ref project, .. }) if project == &other),
            "draft belongs to target project: {:?}", state.active_session
        );
        assert_eq!(state.projects.active.as_deref(), Some(other.as_path()));
    }

    #[test]
    fn session_files_in_dir_lists_only_jsonl_files() {
        let dir = std::env::temp_dir().join(format!("pi-sess-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.jsonl"), "{}").unwrap();
        std::fs::write(dir.join("a.jsonl"), "{}").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        let got = session_files_in_dir(&dir);
        assert_eq!(got.len(), 2);
        assert!(got[0].ends_with("a.jsonl") && got[1].ends_with("b.jsonl"));
        assert!(dir.join("notes.txt").exists(), "non-jsonl untouched");
        std::fs::remove_dir_all(dir).ok();
    }
}
