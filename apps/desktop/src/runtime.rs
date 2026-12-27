//! Per-session and per-workspace runtime state.
//!
//! The active session stays in `State`'s top-level fields so the rest of the client (timeline,
//! composer, panels, tests) keeps working unchanged. Background sessions live in `State::runtimes`
//! as [`SessionRuntime`] values. To poll a background session we swap its [`SessionState`] into the
//! active `State` for the duration of one synchronous poll/apply pass and swap it back, which
//! keeps `apply`, stats requests and extension UI replies identical to the active path.
//!
//! Project-level UI (files, git, tasks, terminals, opened files) lives in [`WorkspaceState`] and is
//! swapped when the active session's project changes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;


use crate::state::{Dialog, Fault, Identity, State, Widget};
use opencode_kit::model::{Attachment, ModelRef, Transcript};
use pi_protocol::event::QueueUpdate;
use pi_protocol::response::{CommandInfo, SessionStats};

/// The maximum number of live `pi` children (active + background) kept at once.
pub const MAX_LIVE_SESSIONS: usize = 6;
/// Attached HTTP/SSE server sessions do not own local child processes; separate generous cap.
pub const MAX_LIVE_REMOTE_SESSIONS: usize = 24;
/// Idle background children sleep after this long; their state/session file stays for instant resume.
pub const IDLE_SLEEP: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Identifies a session across projects. Existing sessions use their session file path; a new
/// session that has not reached pi yet is a draft tied to its project.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SessionKey {
    File(PathBuf),
    Draft { project: PathBuf, id: u64 },
    /// A session owned by a `pi-rune-server` (remote_path is on the server, never local disk).
    Remote { server_id: String, remote_path: String },
}

impl SessionKey {
    pub fn file(path: PathBuf) -> Self {
        Self::File(path)
    }

    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::File(path) => Some(path),
            Self::Draft { .. } | Self::Remote { .. } => None,
        }
    }
}

/// All conversation/agent fields for one session.
pub struct SessionState {
    pub origin: crate::servers::SessionOrigin,
    pub target: crate::servers::SessionTarget,
    pub remote_cwd: Option<String>,
    pub supervisor: Option<crate::pi::AgentSupervisor>,
    pub identity: Identity,
    pub session_id: String,
    pub transcript: Transcript,
    pub open_reply: Option<usize>,
    pub streaming: bool,
    pub queue: QueueUpdate,
    pub pending_prompt_drafts: std::collections::HashMap<String, crate::state::PromptDraftBackup>,
    pub dialog: Option<Dialog>,
    pub pending_dialogs: std::collections::VecDeque<Dialog>,
    pub pending_cancels: Vec<String>,
    pub faults: Vec<Fault>,
    pub composer: rune::TextEdit,
    pub attachments: Vec<Attachment>,
    pub path_attachments: Vec<opencode_kit::prompt::PathAttachment>,
    pub pickers: opencode_pickers::Pickers,
    pub current_model: Option<ModelRef>,
    pub pending_model_pick: Option<(String, String)>,
    pub pending_thinking_pick: Option<String>,
    pub rows_version: u64,
    pub history_pending: bool,
    pub identity_loaded: bool,
    pub evicted: u64,
    pub dropped_seen: u64,
    pub view: session_view::ViewState,
    pub compaction: Option<String>,
    pub compact_requested: bool,
    pub compact_latched_session: Option<String>,
    pub pi_is_compacting: bool,
    pub compact_since: Option<std::time::Instant>,
    pub thinking_levels: Vec<String>,
    pub commands: Vec<CommandInfo>,
    pub session_stats: Option<SessionStats>,
    pub session_tree: crate::session_tree::SessionTreeState,
    pub statuses: BTreeMap<String, String>,
    pub widgets: BTreeMap<String, Widget>,
    pub window_title: Option<String>,
    pub pending_export: Option<crate::state::PendingExport>,
    pub todos: crate::todos::TodoState,
    pub subagents: crate::subagents::SubagentsState,
    pub pending_todo_ops: Vec<serde_json::Value>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            origin: crate::servers::SessionOrigin::default(),
            target: crate::servers::SessionTarget::default(),
            remote_cwd: None,
            supervisor: None,
            identity: Identity::default(),
            session_id: "pi-session".into(),
            transcript: Transcript::default(),
            open_reply: None,
            streaming: false,
            queue: QueueUpdate::default(),
            pending_prompt_drafts: std::collections::HashMap::new(),
            dialog: None,
            pending_dialogs: std::collections::VecDeque::new(),
            pending_cancels: Vec::new(),
            faults: Vec::with_capacity(2),
            composer: rune::TextEdit::default(),
            attachments: Vec::new(),
            path_attachments: Vec::new(),
            pickers: opencode_pickers::Pickers::default(),
            current_model: None,
            pending_model_pick: None,
            pending_thinking_pick: None,
            rows_version: 1,
            history_pending: false,
            identity_loaded: false,
            evicted: 0,
            dropped_seen: 0,
            view: session_view::ViewState::default(),
            compaction: None,
            compact_requested: false,
            compact_latched_session: None,
            pi_is_compacting: false,
            compact_since: None,
            thinking_levels: Vec::new(),
            commands: Vec::new(),
            session_stats: None,
            session_tree: crate::session_tree::SessionTreeState::default(),
            statuses: BTreeMap::new(),
            widgets: BTreeMap::new(),
            window_title: None,
            pending_export: None,
            todos: crate::todos::TodoState::default(),
            subagents: crate::subagents::SubagentsState::default(),
            pending_todo_ops: Vec::new(),
        }
    }
}

impl SessionState {
    /// Moves the active session's fields out of `state`, leaving defaults in their place.
    pub fn capture(state: &mut State) -> Self {
        let fresh = Self::default();
        Self {
            origin: state.session_origin.clone(),
            target: state.session_target.clone(),
            remote_cwd: state.remote_cwd.clone(),
            supervisor: state.supervisor.take(),
            identity: std::mem::take(&mut state.identity),
            session_id: std::mem::take(&mut state.session_id),
            transcript: std::mem::take(&mut state.transcript),
            open_reply: state.open_reply.take(),
            streaming: std::mem::replace(&mut state.streaming, false),
            queue: std::mem::take(&mut state.queue),
            pending_prompt_drafts: std::mem::take(&mut state.pending_prompt_drafts),
            dialog: state.dialog.take(),
            pending_dialogs: std::mem::take(&mut state.pending_dialogs),
            pending_cancels: std::mem::take(&mut state.pending_cancels),
            faults: std::mem::take(&mut state.faults),
            composer: std::mem::take(&mut state.composer),
            attachments: std::mem::take(&mut state.attachments),
            path_attachments: std::mem::take(&mut state.path_attachments),
            pickers: std::mem::replace(&mut state.pickers, fresh.pickers),
            current_model: state.current_model.take(),
            pending_model_pick: state.pending_model_pick.take(),
            pending_thinking_pick: state.pending_thinking_pick.take(),
            rows_version: std::mem::replace(&mut state.rows_version, 1),
            history_pending: std::mem::replace(&mut state.history_pending, false),
            identity_loaded: std::mem::replace(&mut state.identity_loaded, false),
            evicted: std::mem::replace(&mut state.evicted, 0),
            dropped_seen: std::mem::replace(&mut state.dropped_seen, 0),
            view: std::mem::replace(&mut state.view, fresh.view),
            compaction: state.compaction.take(),
            compact_requested: std::mem::replace(&mut state.compact_requested, false),
            compact_latched_session: state.compact_latched_session.take(),
            pi_is_compacting: std::mem::replace(&mut state.pi_is_compacting, false),
            compact_since: state.compact_since.take(),
            thinking_levels: std::mem::take(&mut state.thinking_levels),
            commands: std::mem::take(&mut state.commands),
            session_stats: state.session_stats.take(),
            session_tree: std::mem::take(&mut state.session_tree),
            statuses: std::mem::take(&mut state.statuses),
            widgets: std::mem::take(&mut state.widgets),
            window_title: state.window_title.take(),
            pending_export: state.pending_export.take(),
            todos: std::mem::take(&mut state.todos),
            subagents: std::mem::take(&mut state.subagents),
            pending_todo_ops: std::mem::take(&mut state.pending_todo_ops),
        }
    }

    /// Puts captured fields back into `state` (used when activating a session or polling one).
    pub fn restore(self, state: &mut State) {
        state.session_origin = self.origin;
        state.session_target = self.target;
        state.remote_cwd = self.remote_cwd;
        state.supervisor = self.supervisor;
        state.identity = self.identity;
        state.session_id = self.session_id;
        state.transcript = self.transcript;
        state.open_reply = self.open_reply;
        state.streaming = self.streaming;
        state.queue = self.queue;
        state.pending_prompt_drafts = self.pending_prompt_drafts;
        state.dialog = self.dialog;
        state.pending_dialogs = self.pending_dialogs;
        state.pending_cancels = self.pending_cancels;
        state.faults = self.faults;
        state.composer = self.composer;
        state.attachments = self.attachments;
        state.path_attachments = self.path_attachments;
        state.pickers = self.pickers;
        state.current_model = self.current_model;
        state.pending_model_pick = self.pending_model_pick;
        state.pending_thinking_pick = self.pending_thinking_pick;
        state.rows_version = self.rows_version;
        state.history_pending = self.history_pending;
        state.identity_loaded = self.identity_loaded;
        state.evicted = self.evicted;
        state.dropped_seen = self.dropped_seen;
        state.view = self.view;
        state.compaction = self.compaction;
        state.compact_requested = self.compact_requested;
        state.compact_latched_session = self.compact_latched_session;
        state.pi_is_compacting = self.pi_is_compacting;
        state.compact_since = self.compact_since;
        state.thinking_levels = self.thinking_levels;
        state.commands = self.commands;
        state.session_stats = self.session_stats;
        state.session_tree = self.session_tree;
        state.statuses = self.statuses;
        state.widgets = self.widgets;
        state.window_title = self.window_title;
        state.pending_export = self.pending_export;
        state.todos = self.todos;
        state.subagents = self.subagents;
        state.pending_todo_ops = self.pending_todo_ops;
    }
}

/// Project-level UI/workspace fields, parked while another project is active.
pub struct WorkspaceState {
    pub cwd: Option<String>,
    pub prompts: crate::prompts::Drafts,
    pub sessions: Vec<crate::sessions::Session>,
    pub files: Vec<String>,
    pub terminals: crate::term::TerminalTabs,
    pub terminal_open: bool,
    pub terminal_focused: bool,
    pub terminal_sel_anchor: Option<(u16, u16)>,
    pub terminal_scroll_px: f32,
    pub terminal_drag_start: Option<f32>,
    pub terminal_tab_scroll_x: f32,
    pub file_tab_scroll_x: f32,
    pub file_tab_active_seen: Option<usize>,
    pub file_view: Option<crate::file_viewer::FileView>,
    pub file_prompt: Option<crate::file_ops::NamePrompt>,
    pub open_files: Vec<crate::file_viewer::FileView>,
    pub active_file: Option<usize>,
    pub viewer_size: Option<[f32; 2]>,
    pub viewer_drag_start: Option<[f32; 2]>,
    pub git_panel: crate::git_panel::GitPanel,
    pub history: crate::git_history::HistoryState,
    pub git_ops: crate::git_ops::GitOpsState,
    pub tasks: crate::tasks_ui::TasksState,
    pub project_search: crate::project_search::SearchState,
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self {
            cwd: None,
            prompts: crate::prompts::Drafts::default(),
            sessions: Vec::new(),
            files: Vec::new(),
            terminals: crate::term::TerminalTabs::default(),
            terminal_open: false,
            terminal_focused: false,
            terminal_sel_anchor: None,
            terminal_scroll_px: 0.0,
            terminal_drag_start: None,
            terminal_tab_scroll_x: 0.0,
            file_tab_scroll_x: 0.0,
            file_tab_active_seen: None,
            file_view: None,
            file_prompt: None,
            open_files: Vec::new(),
            active_file: None,
            viewer_size: None,
            viewer_drag_start: None,
            git_panel: crate::git_panel::GitPanel::default(),
            history: crate::git_history::HistoryState::default(),
            git_ops: crate::git_ops::GitOpsState::default(),
            tasks: crate::tasks_ui::TasksState::default(),
            project_search: crate::project_search::SearchState::default(),
        }
    }
}

impl WorkspaceState {
    pub fn capture(state: &mut State) -> Self {
        let fresh = Self::default();
        Self {
            cwd: state.cwd.take(),
            prompts: std::mem::take(&mut state.prompts),
            sessions: std::mem::take(&mut state.sessions),
            files: std::mem::take(&mut state.files),
            terminals: std::mem::take(&mut state.terminals),
            terminal_open: std::mem::replace(&mut state.terminal_open, false),
            terminal_focused: std::mem::replace(&mut state.terminal_focused, false),
            terminal_sel_anchor: state.terminal_sel_anchor.take(),
            terminal_scroll_px: std::mem::replace(&mut state.terminal_scroll_px, 0.0),
            terminal_drag_start: state.terminal_drag_start.take(),
            terminal_tab_scroll_x: std::mem::replace(&mut state.terminal_tab_scroll_x, 0.0),
            file_tab_scroll_x: std::mem::replace(&mut state.file_tab_scroll_x, 0.0),
            file_tab_active_seen: state.file_tab_active_seen.take(),
            file_view: state.file_view.take(),
            file_prompt: state.file_prompt.take(),
            open_files: std::mem::take(&mut state.open_files),
            active_file: state.active_file.take(),
            viewer_size: state.viewer_size.take(),
            viewer_drag_start: state.viewer_drag_start.take(),
            git_panel: std::mem::replace(&mut state.git_panel, fresh.git_panel),
            history: std::mem::take(&mut state.history),
            git_ops: std::mem::replace(&mut state.git_ops, fresh.git_ops),
            tasks: std::mem::take(&mut state.tasks),
            project_search: std::mem::take(&mut state.project_search),
        }
    }

    pub fn restore(self, state: &mut State) {
        state.cwd = self.cwd;
        state.prompts = self.prompts;
        state.sessions = self.sessions;
        state.files = self.files;
        state.terminals = self.terminals;
        state.terminal_open = self.terminal_open;
        state.terminal_focused = self.terminal_focused;
        state.terminal_sel_anchor = self.terminal_sel_anchor;
        state.terminal_scroll_px = self.terminal_scroll_px;
        state.terminal_drag_start = self.terminal_drag_start;
        state.terminal_tab_scroll_x = self.terminal_tab_scroll_x;
        state.file_tab_scroll_x = self.file_tab_scroll_x;
        state.file_tab_active_seen = self.file_tab_active_seen;
        state.file_view = self.file_view;
        state.file_prompt = self.file_prompt;
        state.open_files = self.open_files;
        state.active_file = self.active_file;
        state.viewer_size = self.viewer_size;
        state.viewer_drag_start = self.viewer_drag_start;
        state.git_panel = self.git_panel;
        state.history = self.history;
        state.git_ops = self.git_ops;
        state.tasks = self.tasks;
        state.project_search = self.project_search;
    }
}

/// One background (or parked) session. Its state includes any live `Supervisor`.
pub struct SessionRuntime {
    pub key: SessionKey,
    pub project: PathBuf,
    pub state: SessionState,
    pub unread: bool,
    pub last_active: Instant,
    pub was_streaming: bool,
    pub had_dialog: bool,
}

impl SessionRuntime {
    pub fn new(key: SessionKey, project: PathBuf, state: SessionState) -> Self {
        let was_streaming = state.streaming;
        let had_dialog = state.dialog.is_some();
        Self {
            key,
            project,
            state,
            unread: false,
            last_active: Instant::now(),
            was_streaming,
            had_dialog,
        }
    }

    pub fn status(&self) -> SessionStatus {
        if self.state.dialog.is_some() {
            SessionStatus::WaitingInput
        } else if self.state.streaming {
            SessionStatus::Working
        } else if self.unread {
            SessionStatus::Unread
        } else if !self.state.faults.is_empty() {
            SessionStatus::Error
        } else {
            SessionStatus::Idle
        }
    }
}

/// What the sidebar shows beside a session row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionStatus {
    Idle,
    Working,
    WaitingInput,
    Unread,
    Error,
}

impl SessionStatus {
    pub fn of_active(state: &State) -> Self {
        if state.dialog.is_some() {
            Self::WaitingInput
        } else if state.streaming {
            Self::Working
        } else if !state.faults.is_empty() {
            Self::Error
        } else {
            Self::Idle
        }
    }
}

/// The active project path, from cwd or the projects list.
pub fn active_project(state: &State) -> Option<PathBuf> {
    state
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .or_else(|| state.projects.active.clone())
}

/// Resolves the project path a session key belongs to.
pub fn project_of(state: &State, key: &SessionKey) -> PathBuf {
    match key {
        SessionKey::File(path) => {
            // Find the project whose session directory contains this file, preferring the active
            // project/cwd.
            let active = active_project(state);
            if let Some(active) = active.as_ref() {
                let dir = crate::sessions::dir_for(active);
                if path.starts_with(&dir) {
                    return active.clone();
                }
            }
            for project in &state.projects.list {
                let dir = crate::sessions::dir_for(&project.path);
                if path.starts_with(&dir) {
                    return project.path.clone();
                }
            }
            active.unwrap_or_default()
        }
        SessionKey::Draft { project, .. } => project.clone(),
        SessionKey::Remote { server_id, remote_path } => {
            if let Some(rt) = state.runtimes.get(key) {
                rt.project.clone()
            } else {
                crate::servers::remote_cwd_for_path(state, server_id, remote_path)
                    .and_then(|cwd| crate::servers::project_for_server_cwd(state, server_id, &cwd))
                    .or_else(|| active_project(state))
                    .unwrap_or_default()
            }
        }
    }
}

/// Oldest idle HTTP/SSE background runtime that can be disconnected under the remote attach cap.
pub fn oldest_idle_remote_runtime(state: &State) -> Option<SessionKey> {
    state
        .runtimes
        .iter()
        .filter(|(_, runtime)| {
            runtime.state.supervisor.is_some()
                && !runtime.state.origin.uses_local_process()
                && !runtime.state.streaming
                && runtime.state.dialog.is_none()
        })
        .min_by_key(|(_, runtime)| runtime.last_active)
        .map(|(key, _)| key.clone())
}

/// Runtime status lookup by full `SessionKey` (works for local files, drafts and remote sessions).
pub fn status_for_key(state: &State, key: &SessionKey) -> SessionStatus {
    if state.active_session.as_ref() == Some(key) {
        return SessionStatus::of_active(state);
    }
    if let SessionKey::File(path) = key
        && state.active_session.is_none()
        && state.identity.session_file.as_deref() == path.to_str()
    {
        return SessionStatus::of_active(state);
    }
    state.runtimes.get(key).map(SessionRuntime::status).unwrap_or(SessionStatus::Idle)
}

/// Session status for a local session file (active or background).
pub fn status_for_path(state: &State, path: &Path) -> SessionStatus {
    status_for_key(state, &SessionKey::File(path.to_path_buf()))
}

/// Parses the hidden session list state and the default status set helper used by project-level
/// background indicators.
pub fn project_status(state: &State, project: &Path) -> Option<SessionStatus> {
    let mut best: Option<SessionStatus> = None;
    let mut merge = |status: SessionStatus| {
        let rank = |s: SessionStatus| match s {
            SessionStatus::Working => 4,
            SessionStatus::WaitingInput => 3,
            SessionStatus::Unread => 2,
            SessionStatus::Error => 1,
            SessionStatus::Idle => 0,
        };
        if best.is_none_or(|current| rank(status) > rank(current)) {
            best = Some(status);
        }
    };
    if active_project(state).as_deref() == Some(project) {
        merge(SessionStatus::of_active(state));
    }
    for runtime in state.runtimes.values() {
        if runtime.project == project {
            merge(runtime.status());
        }
    }
    best.filter(|status| *status != SessionStatus::Idle)
}

/// Number of sessions working in a project (active included).
pub fn working_count(state: &State, project: &Path) -> usize {
    let mut count = 0;
    if active_project(state).as_deref() == Some(project) && SessionStatus::of_active(state) == SessionStatus::Working {
        count += 1;
    }
    count
        + state
            .runtimes
            .values()
            .filter(|runtime| runtime.project == project && runtime.state.streaming)
            .count()
}

/// Counts live children (active + background).
pub fn live_count(state: &State) -> usize {
    usize::from(state.supervisor.is_some() && state.session_origin.uses_local_process())
        + state
            .runtimes
            .values()
            .filter(|runtime| runtime.state.supervisor.is_some() && runtime.state.origin.uses_local_process())
            .count()
}

/// Number of attached HTTP/SSE remote sessions (separate from local child process cap).
pub fn live_remote_count(state: &State) -> usize {
    usize::from(state.supervisor.is_some() && !state.session_origin.uses_local_process())
        + state
            .runtimes
            .values()
            .filter(|runtime| runtime.state.supervisor.is_some() && !runtime.state.origin.uses_local_process())
            .count()
}

/// The background runtime with the oldest activity that can safely sleep (`!streaming`, no dialog).
pub fn oldest_idle_runtime(state: &State) -> Option<SessionKey> {
    state
        .runtimes
        .iter()
        .filter(|(_, runtime)| {
            runtime.state.supervisor.is_some()
                && runtime.state.origin.uses_local_process()
                && !runtime.state.streaming
                && runtime.state.dialog.is_none()
        })
        .min_by_key(|(_, runtime)| runtime.last_active)
        .map(|(key, _)| key.clone())
}

#[cfg(test)]
mod tests {
    #[test]
    fn session_capture_round_trip_preserves_transcript_and_draft() {
        let mut state = crate::state::State::default();
        state.session_id = "s1".into();
        state.composer = rune::TextEdit::new("draft text");
        state.streaming = true;
        let snap = super::SessionState::capture(&mut state);
        assert!(state.composer.text.is_empty());
        assert!(!state.streaming);
        snap.restore(&mut state);
        assert_eq!(state.session_id, "s1");
        assert_eq!(state.composer.text.as_str(), "draft text");
        assert!(state.streaming);
    }

    #[test]
    fn workspace_capture_round_trip_preserves_cwd_and_open_files() {
        let mut state = crate::state::State::default();
        state.cwd = Some("/tmp/proj-a".into());
        let snap = super::WorkspaceState::capture(&mut state);
        assert!(state.cwd.is_none());
        snap.restore(&mut state);
        assert_eq!(state.cwd.as_deref(), Some("/tmp/proj-a"));
    }

    #[test]
    fn session_state_capture_moves_pending_prompt_drafts_with_its_own_session() {
        let mut state = crate::state::State::default();
        state.composer = rune::TextEdit::new("session A prompt");
        state.remember_prompt_draft("follow_up-1");
        let snap = super::SessionState::capture(&mut state);
        assert!(state.pending_prompt_drafts.is_empty(), "capture removes drafts from active state");
        snap.restore(&mut state);
        assert!(state.pending_prompt_drafts.contains_key("follow_up-1"), "draft map restored with its session");
    }
}
