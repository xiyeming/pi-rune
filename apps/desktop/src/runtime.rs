//! Multi-process project runtimes: switching projects parks the current `pi` child and its view
//! state instead of killing it, so switching back is instant and background turns keep running.
//! Parked projects that sit idle (not streaming, no open dialog) are shut down after an idle
//! timeout and resume their last session file on return.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use pi_supervisor::Supervisor;

use crate::state::State;

pub const IDLE_SLEEP: Duration = Duration::from_secs(10 * 60);
pub const MAX_PARKED: usize = 4;

pub struct ProjectSnapshot {
    pub supervisor: Option<Supervisor>,
    pub identity: crate::state::Identity,
    pub session_id: String,
    pub transcript: opencode_kit::model::Transcript,
    pub open_reply: Option<usize>,
    pub streaming: bool,
    pub queue: pi_protocol::event::QueueUpdate,
    pub dialog: Option<crate::state::Dialog>,
    pub pending_cancels: Vec<String>,
    pub faults: Vec<crate::state::Fault>,
    pub composer: rune::TextEdit,
    pub attachments: Vec<opencode_kit::model::Attachment>,
    pub path_attachments: Vec<opencode_kit::prompt::PathAttachment>,
    pub pill_values: HashMap<String, String>,
    pub rows_version: u64,
    pub history_pending: bool,
    pub identity_loaded: bool,
    pub evicted: u64,
    pub dropped_seen: u64,
    pub view: session_view::ViewState,
    pub cwd: Option<String>,
    pub sessions: Vec<crate::sessions::Session>,
    pub compaction: Option<String>,
    pub thinking_levels: Vec<String>,
    pub commands: Vec<pi_protocol::response::CommandInfo>,
    pub files: Vec<String>,
    pub file_view: Option<crate::file_viewer::FileView>,
    pub open_files: Vec<crate::file_viewer::FileView>,
    pub active_file: Option<usize>,
    pub session_tree: crate::session_tree::SessionTreeState,
    pub history: crate::git_history::HistoryState,
    pub git_ops: crate::git_ops::GitOpsState,
    pub tasks: crate::tasks_ui::TasksState,
    pub git_panel: crate::git_panel::GitPanel,
    pub statuses: std::collections::BTreeMap<String, String>,
    pub widgets: std::collections::BTreeMap<String, crate::state::Widget>,
    pub window_title: Option<String>,
    pub terminals: crate::term::TerminalTabs,
    pub terminal_open: bool,
    pub terminal_focused: bool,
}

pub struct ParkedProject {
    pub snapshot: ProjectSnapshot,
    pub parked_at: Instant,
}

impl ProjectSnapshot {
    pub fn capture(state: &mut State) -> Self {
        let fresh = State::default();
        Self {
            supervisor: std::mem::replace(&mut state.supervisor, fresh.supervisor),
            identity: std::mem::take(&mut state.identity),
            session_id: std::mem::take(&mut state.session_id),
            transcript: std::mem::take(&mut state.transcript),
            open_reply: state.open_reply.take(),
            streaming: std::mem::replace(&mut state.streaming, false),
            queue: std::mem::take(&mut state.queue),
            dialog: state.dialog.take(),
            pending_cancels: std::mem::take(&mut state.pending_cancels),
            faults: std::mem::take(&mut state.faults),
            composer: std::mem::take(&mut state.composer),
            attachments: std::mem::take(&mut state.attachments),
            path_attachments: std::mem::take(&mut state.path_attachments),
            pill_values: std::mem::take(&mut state.pill_values),
            rows_version: state.rows_version,
            history_pending: std::mem::replace(&mut state.history_pending, true),
            identity_loaded: std::mem::replace(&mut state.identity_loaded, false),
            evicted: std::mem::replace(&mut state.evicted, 0),
            dropped_seen: std::mem::replace(&mut state.dropped_seen, 0),
            view: std::mem::replace(&mut state.view, fresh.view),
            cwd: state.cwd.take(),
            sessions: std::mem::take(&mut state.sessions),
            compaction: state.compaction.take(),
            thinking_levels: std::mem::take(&mut state.thinking_levels),
            commands: std::mem::take(&mut state.commands),
            files: std::mem::take(&mut state.files),
            file_view: state.file_view.take(),
            open_files: std::mem::take(&mut state.open_files),
            active_file: state.active_file.take(),
            session_tree: std::mem::take(&mut state.session_tree),
            history: std::mem::take(&mut state.history),
            git_ops: std::mem::replace(&mut state.git_ops, fresh.git_ops),
            tasks: std::mem::take(&mut state.tasks),
            git_panel: std::mem::replace(&mut state.git_panel, fresh.git_panel),
            statuses: std::mem::take(&mut state.statuses),
            widgets: std::mem::take(&mut state.widgets),
            window_title: state.window_title.take(),
            terminals: std::mem::take(&mut state.terminals),
            terminal_open: std::mem::replace(&mut state.terminal_open, false),
            terminal_focused: std::mem::replace(&mut state.terminal_focused, false),
        }
    }

    pub fn restore(self, state: &mut State) {
        state.supervisor = self.supervisor;
        state.identity = self.identity;
        state.session_id = self.session_id;
        state.transcript = self.transcript;
        state.open_reply = self.open_reply;
        state.streaming = self.streaming;
        state.queue = self.queue;
        state.dialog = self.dialog;
        state.pending_cancels = self.pending_cancels;
        state.faults = self.faults;
        state.composer = self.composer;
        state.attachments = self.attachments;
        state.path_attachments = self.path_attachments;
        state.pill_values = self.pill_values;
        state.rows_version = self.rows_version.wrapping_add(1);
        state.history_pending = self.history_pending;
        state.identity_loaded = self.identity_loaded;
        state.evicted = self.evicted;
        state.dropped_seen = self.dropped_seen;
        state.view = self.view;
        state.cwd = self.cwd;
        state.sessions = self.sessions;
        state.compaction = self.compaction;
        state.thinking_levels = self.thinking_levels;
        state.commands = self.commands;
        state.files = self.files;
        state.file_view = self.file_view;
        state.open_files = self.open_files;
        state.active_file = self.active_file;
        state.session_tree = self.session_tree;
        state.history = self.history;
        state.git_ops = self.git_ops;
        state.tasks = self.tasks;
        state.git_panel = self.git_panel;
        state.statuses = self.statuses;
        state.widgets = self.widgets;
        state.window_title = self.window_title;
        state.terminals = self.terminals;
        state.terminal_open = self.terminal_open;
        state.terminal_focused = self.terminal_focused;
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SwapOutcome {
    Live,
    Slept(Option<String>),
    Fresh,
}

/// Parks the active project (if any) and restores `target` from the parked map.
pub fn swap_to(state: &mut State, target: &PathBuf) -> SwapOutcome {
    if let Some(current) = state.cwd.as_ref().map(PathBuf::from)
        && &current != target
        && (state.supervisor.is_some() || !state.transcript.messages.is_empty())
    {
        let snapshot = ProjectSnapshot::capture(state);
        state.parked.insert(current, ParkedProject { snapshot, parked_at: Instant::now() });
        while state.parked.len() > MAX_PARKED {
            if let Some(oldest) = state
                .parked
                .iter()
                .filter(|(_, p)| !p.snapshot.streaming)
                .min_by_key(|(_, p)| p.parked_at)
                .map(|(k, _)| k.clone())
            {
                if let Some(mut evicted) = state.parked.remove(&oldest)
                    && let Some(sup) = evicted.snapshot.supervisor.as_mut()
                {
                    sup.shutdown();
                }
            } else {
                break;
            }
        }
    }
    if let Some(parked) = state.parked.remove(target) {
        let had_child = parked.snapshot.supervisor.is_some();
        let session_file = parked.snapshot.identity.session_file.clone();
        parked.snapshot.restore(state);
        return if had_child { SwapOutcome::Live } else { SwapOutcome::Slept(session_file) };
    }
    SwapOutcome::Fresh
}

/// Shuts down idle parked children (`IDLE_SLEEP`, not streaming, no dialog) to free memory.
/// Their session file stays in `identity.session_file` so `switch_to` resumes them on return.
pub fn sleep_idle(state: &mut State) -> bool {
    let mut slept = false;
    for parked in state.parked.values_mut() {
        if parked.snapshot.streaming || parked.snapshot.dialog.is_some() {
            continue;
        }
        if parked.parked_at.elapsed() >= IDLE_SLEEP
            && let Some(sup) = parked.snapshot.supervisor.as_mut()
        {
            sup.shutdown();
            parked.snapshot.supervisor = None;
            slept = true;
        }
    }
    slept
}

/// Whether a project has a live background process (and whether it is still streaming).
pub fn background_status(state: &State, path: &std::path::Path) -> Option<bool> {
    state.parked.get(path).and_then(|p| p.snapshot.supervisor.as_ref().map(|_| p.snapshot.streaming))
}

#[cfg(test)]
mod tests {
    #[test]
    fn snapshot_round_trip_preserves_draft_and_cwd() {
        let mut state = crate::state::State::default();
        state.cwd = Some("/tmp/proj-a".into());
        state.composer = rune::TextEdit::new("draft in A");
        let snap = super::ProjectSnapshot::capture(&mut state);
        assert!(state.cwd.is_none() && state.composer.text.is_empty());
        let mut other = crate::state::State::default();
        snap.restore(&mut other);
        assert_eq!(other.cwd.as_deref(), Some("/tmp/proj-a"));
        assert_eq!(other.composer.text, "draft in A");
    }
}
