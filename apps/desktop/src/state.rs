//! The client's state, built on OpenCode's transcript model.
//!
//! The transcript is [`opencode_kit::model::Transcript`] rather than a bespoke type, because that
//! is what the reused timeline renders. Its constructors and mutators are public, so pi's events
//! fold into it directly:
//!
//! * `Transcript::messages` is public, so rows append in place and `bump_structural_rev` tells the
//!   timeline the row structure moved.
//! * `Parts::update`/`set` bump a part's generation, so a streamed word repaints one block.
//! * `ProseText::push_str` appends without reallocating the accumulated reply, and `settle()` marks
//!   it finished.
//!
//! Two invariants still hold from the earlier model, and for the same reasons:
//! **`message_end` is authoritative** (it replaces whatever deltas built), and **ids are the
//! session entry's or a minted stable one** — `prepare_page` and the row memo both depend on them.



use opencode_kit::model::{
    Assistant, Attachment, Message, ModelRef, OptTimestamp, Part, Parts, ProseText, Transcript,
};
use rune::TextEdit;
use opencode_pickers::Pickers;

/// How many transcript rows the window keeps.
///
/// A session can run for days, and every row holds its text and its parts. pi's `get_messages`
/// returns the whole session at once and this client has no "load older page" path, so a small
/// cap silently dropped old user prompts from the timeline with no way to scroll them back. Keep
/// a generous bound so long real sessions stay complete while pathological ones are still bounded.
pub const MAX_MESSAGES: usize = 20_000;

/// Rows are dropped in batches rather than one per push: draining a `Vec` from the front is O(n),
/// and doing it on every message would be quadratic over a long session.
const EVICT_SLACK: usize = 256;

/// How many refused dialogs may wait to be answered.
pub const MAX_PENDING_CANCELS: usize = 32;

/// A notice's own button: what pressing it should do (`ToastAction::Custom`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// Open the file the client just wrote, in whatever the desktop opens `.html` with.
    Open(std::path::PathBuf),
    /// Show it in the file manager.
    Reveal(std::path::PathBuf),
    /// Put a hidden session back in the list.
    Unhide(std::path::PathBuf),
    /// Open a release page in the desktop's browser.
    OpenUrl(String),
    /// Open a background session from a toast action.
    OpenSession(std::path::PathBuf),
    /// Copy the pairing link (URL + token fragment) to the clipboard.
    CopyLink(String),
    /// Copy the bare access token to the clipboard.
    CopyToken(String),
}

/// A text widget an extension set, and where it asked for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Widget {
    pub lines: Vec<String>,
    pub placement: pi_protocol::ui::WidgetPlacement,
}

/// A session row in flight: `from` is fixed for the gesture, `to` follows the pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionDrag {
    pub from: usize,
    pub to: usize,
}

/// A confirmation card: the client's own decision, not pi's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirm {
    pub title: String,
    /// What the card is about, on its own line (a project name, a session title).
    pub subject: String,
    /// A path or a count, shown quiet under the subject.
    pub detail: String,
    /// What happens, in one sentence — including what does **not**.
    pub note: String,
    /// The button's label ("Remove", "Delete").
    pub ok: String,
    /// The button is destructive: red, and the card says so.
    pub danger: bool,
    pub action: ConfirmAction,
}

/// What a confirmed card does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmAction {
    /// Forget a project: the directory and its sessions stay.
    ForgetProject(std::path::PathBuf),
    DeleteProjectSessions(std::path::PathBuf),
    /// Remove project from sidebar AND delete its session history files (source dir kept).
    DeleteProject(std::path::PathBuf),
    /// Hide a session from the list: the file stays.
    HideSession(std::path::PathBuf),
    /// Hide several sessions from the list: the files stay.
    HideSessions(Vec<std::path::PathBuf>),
    /// Delete several session files for good (the open session is skipped).
    DeleteSessions(Vec<std::path::PathBuf>),
    /// Delete a session's file for good.
    DeleteSession(std::path::PathBuf),
    /// Move a workspace file or folder to the OS trash.
    TrashFile(std::path::PathBuf),
    /// Remove a task from its definition file (custom `.pi-rune/tasks.json`, `.zed/tasks.json`,
    /// `.vscode/tasks.json`).
    DeleteTask { label: String, source: crate::tasks::TaskSource },
    /// Remove several custom tasks (the current filtered Run-panel results).
    DeleteTasks(Vec<String>),
    /// Remove an environment-variable row (task editor or project env editor).
    DeleteEnvVar { in_task: bool, index: usize },
    /// Replace all matches in one project-search result file.
    ProjectReplaceFile(String),
    /// Replace all matches in the project-search results.
    ProjectReplaceAll,
    /// Replace all matches in the active file viewer buffer.
    FileReplaceAll(String),
    /// Remove an MCP server from the global or project config.
    McpRemove { project: bool, name: String },
    /// Remove a skill/extension path from pi's settings.json lists.
    ResourceRemove { kind: String, target: String },
    /// Disable every configured MCP server, extension and skill.
    DisableAllExtensions,
    /// Install (or replace) a plugin from a local folder.
    PluginInstall { source: std::path::PathBuf },
    /// Remove an installed plugin folder.
    PluginUninstall { id: String, dir: std::path::PathBuf },
    ScriptPluginUninstall { id: String, dir: std::path::PathBuf },
    /// Remove a configured pi-rune-server profile from remote-servers.json.
    RemoteServerDelete(String),
    /// Close the specified terminal tabs (by stable tab id) and end their processes.
    CloseTerminals(Vec<u64>),
    /// Terminate the running task's child process.
    StopTask(u64),
    /// Terminate every running task and its children.
    StopAllTasks,
    /// Stop and re-run every running task.
    RestartAllTasks,
    GitDeleteBranch(String),
    GitForceDeleteBranch(String),
    GitDeleteTag(String),
    GitDiscardAll,
    GitDiscardFile(String),
    /// Stop pi and return to the home page. The project stays in the list.
    CloseProject,
}

/// An export that has to wait for its session to be loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingExport {
    /// The session file pi must be showing first.
    pub session: String,
    /// The file the user picked in the save dialog.
    pub output: String,
}

/// A connection problem worth showing: process death, a refused command, a bad frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub message: String,
    /// Seconds until the supervisor tries again, when it will.
    pub retry_in: Option<f64>,
}

/// Who the user is talking as, for the header.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Identity {
    pub session_id: Option<String>,
    /// The session's file, which is how the sidebar marks the open one.
    pub session_file: Option<String>,
    pub session_name: Option<String>,
    pub model: Option<String>,
    pub thinking: Option<String>,
    pub context_percent: Option<f64>,
    /// The session's running cost in US dollars (`get_session_stats`).
    pub cost: Option<f64>,
    /// `steeringMode` / `followUpMode` from `get_state` (`all` or `one-at-a-time`).
    pub steering_mode: String,
    pub follow_up_mode: String,
}

/// An extension dialog waiting on the user. pi blocks that extension until it is answered.
#[derive(Clone, Debug, PartialEq)]
pub struct Dialog {
    pub request: pi_protocol::ui::UiRequest,
    /// Free-text answer for `input` / `editor`, and for a `select` the user is answering by
    /// typing ("Other…").
    pub answer: TextEdit,
    /// A `select` whose list offered "Other…" and the user took it: the dock shows a field
    /// instead of the rows, and the typed text becomes the answer.
    pub typing: bool,
    /// An `editor` carrying the rich-question convention (`pi:ui:v1`): single, multi, or text,
    /// each optionally with a free-text answer beside it.
    pub rich: Option<crate::dialog::RichAsk>,
}

/// Snapshot of the composer fields saved before clearing them on prompt send.
#[derive(Clone)]
pub struct PromptDraftBackup {
    pub composer: TextEdit,
    pub attachments: Vec<Attachment>,
    pub path_attachments: Vec<opencode_kit::prompt::PathAttachment>,
}

pub type ServerOverviewFetchRx = std::sync::mpsc::Receiver<Result<(String, crate::remote_backend::RemoteOverview, u64), String>>;
pub type RemoteFilesFetchRx = std::sync::mpsc::Receiver<(String, Result<Vec<String>, String>)>;
pub type RemoteFileContentRx = std::sync::mpsc::Receiver<(String, Option<u32>, Result<crate::file_viewer::RemoteFileData, String>)>;

pub struct State {
    pub supervisor: Option<crate::pi::AgentSupervisor>,
    /// Backend actually serving the active session (Local / SSH / remote Server).
    pub session_origin: crate::servers::SessionOrigin,
    /// Desired backend for the active draft/session (carried across parking via SessionState).
    pub session_target: crate::servers::SessionTarget,
    /// Server-side cwd of the active remote session (for `@` file search scoping and tooltip).
    pub remote_cwd: Option<String>,
    /// One-shot session id to attach to directly on next `ensure_started` (live server session row).
    pub pending_remote_attach_id: Option<String>,
    /// Configured `pi-rune-server` profiles (persisted in `<config>/remote-servers.json` mode 0600).
    pub server_profiles: Vec<crate::servers::ServerProfile>,
    pub server_profiles_loaded: bool,
    pub server_overviews: std::collections::BTreeMap<String, crate::remote_backend::RemoteOverview>,
    pub server_policies: std::collections::BTreeMap<String, String>,
    pub server_health: std::collections::BTreeMap<String, Result<u64, String>>,
    pub server_overview_loading: std::collections::BTreeSet<String>,
    pub server_last_fetch: std::collections::BTreeMap<String, std::time::Instant>,
    pub server_overview_rx: std::collections::BTreeMap<String, ServerOverviewFetchRx>,
    pub project_target_defaults: std::collections::BTreeMap<String, String>,
    pub project_targets_loaded: bool,
    pub project_remote_roots: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    pub remote_roots_loaded: bool,
    pub remote_hidden: std::collections::BTreeSet<String>,
    pub remote_hidden_loaded: bool,
    pub server_modal: Option<crate::server_ui::ServerProfileModal>,
    /// Server-side relative paths from `/api/files` for `@` completion of a remote session.
    pub remote_files_cache: Vec<String>,
    pub remote_files_query_key: String,
    pub remote_files_rx: Option<RemoteFilesFetchRx>,
    pub remote_files_last_at: Option<std::time::Instant>,
    /// Pending `/api/file-content` fetch for opening a remote file link in a read-only viewer.
    /// Frames-left countdown for scrolling the viewer's outer container to the target line (local & remote).
    pub viewer_scroll_retry: Option<(u32, u8)>,
    /// Modal card for picking among multiple matching files or symbol definitions.
    pub code_choice_modal: Option<crate::code_ref_links::ChoiceModal>,
    pub plugin_host_perms: crate::script_plugin_perms::HostPermStore,
    pub plugin_host_perms_loaded: bool,
    pub plugin_dialog_input: rune::TextEdit,
    pub remote_file_rx: Option<RemoteFileContentRx>,
    /// Plugin ids granted permission for PsychoScript `OnEvent` hooks (default deny).
    pub script_plugin_hooks_allowed: std::collections::BTreeSet<String>,
    pub script_plugin_hooks_loaded: bool,
    pub plugin_trust: crate::plugins::signature::TrustStore,
    pub plugin_trust_loaded: bool,
    pub pending_plugin_install: Option<crate::script_plugins::PendingPluginInstall>,
    /// Inline git blame for the active file viewer's cursor line (cached + background git).
    pub blame_cache: crate::git_blame::BlameCache,
    pub blame_ui: crate::file_viewer::BlameUiState,
    /// Guided merge/rebase conflict card visibility above the file editor.
    pub conflict_card_open: bool,
    pub conflict_active_hunk: usize,
    pub identity: Identity,
    /// The one session this window shows. The reused timeline asks for it by name.
    pub session_id: String,
    pub transcript: Transcript,
    /// Current session's todo list, mirrored from `pi-rune-todos` custom entries.
    pub todos: crate::todos::TodoState,
    /// Live pi-subagents async status and activity-popover state for this session.
    pub subagents: crate::subagents::SubagentsState,
    /// Todo ops queued while the action's session has no live pi child (lazy draft).
    pub pending_todo_ops: Vec<serde_json::Value>,
    /// Index into `transcript.messages` of the assistant turn still streaming.
    pub open_reply: Option<usize>,
    pub streaming: bool,
    pub queue: pi_protocol::event::QueueUpdate,
    pub image_rows_epoch: u64,
    pub pick_project_for_prompt: bool,
    pub pending_prompt_drafts: std::collections::HashMap<String, PromptDraftBackup>,
    pub pending_handoff_kickoff: Option<String>,
    pub plugin_inputs: std::collections::HashMap<String, rune::TextEdit>,
    pub diff_notes: Vec<crate::diff_notes::DiffNote>,
    pub diff_note_draft: Option<crate::diff_notes::DiffNoteDraft>,
    pub diff_note_selected: Option<opencode_code_view::LineRange>,
    pub diff_notes_version: u64,
    pub docs: crate::docs::DocsState,
    pub ssh_editor: Option<crate::ssh::SshEditor>,
    pub ssh_sessions: crate::ssh::SshSessionsUi,
    pub remote_cf_domain_edit: rune::TextEdit,
    pub remote_cf_token_edit: rune::TextEdit,
    pub remote_docs_open: bool,
    pub remote_cf_synced: bool,
    pub dialog: Option<Dialog>,
    /// Whether a structured permission card's raw JSON disclosure is open.
    pub permission_raw_open: bool,
    /// Dialog requests that arrived while another was open. They are shown one at a time after
    /// the current one is answered, instead of being auto-cancelled (parallel tool calls can ask
    /// for permission at the same time).
    pub pending_dialogs: std::collections::VecDeque<Dialog>,
    /// Requests the reducer could not show at all. They still need an answer, or pi's extension
    /// stays blocked until its own timeout.
    pub pending_cancels: Vec<String>,
    pub faults: Vec<Fault>,
    pub composer: TextEdit,
    /// Files attached to the next prompt, in the order they were attached. OpenCode's own type:
    /// `session_view`'s composer draws its chips from the host's slice.
    pub attachments: Vec<Attachment>,
    /// Files and folders attached by path: pi carries no path channel, so these ride the prompt as
    /// plain path lines (`attach::path_mentions`, Pi 1.11 convention).
    pub path_attachments: Vec<opencode_kit::prompt::PathAttachment>,
    /// The composer's model and agent pickers — OpenCode's, holding a catalog we fill from pi.
    pub pickers: Pickers,
    /// The model pi reports running, as a picker would name it.
    pub current_model: Option<ModelRef>,
    /// Model switch chosen on an unstarted draft or in flight (`provider`, `id`); sent before prompt.
    pub pending_model_pick: Option<(String, String)>,
    pub pending_thinking_pick: Option<String>,
    /// Automatic model-catalog recovery when pi starts before models are configured on disk.
    pub models_auto_sync: crate::pi::ModelsAutoSync,
    /// Cross-session model catalog cache per backend scope (`local`, `server:<id>`, `ssh:<host>`).
    /// Deliberately NOT in `SessionState` so parking one session never wipes another's catalog.
    pub model_catalog_cache: std::collections::BTreeMap<String, (Vec<opencode_kit::model::Model>, Vec<String>)>,
    pub last_model_by_scope: std::collections::BTreeMap<String, ModelRef>,
    /// Bumped on every transcript change; the timeline's version, and what makes it re-project.
    pub rows_version: u64,
    /// Bumped when chrome-only state changes, so the header repaints.
    pub chrome_version: u64,
    /// Set once the first frame's data has landed, so launch does not animate.
    pub settled: bool,
    /// `get_messages` is in flight, so its answer may replace the transcript.
    pub history_pending: bool,
    /// The first `get_state` landed.
    pub identity_loaded: bool,
    /// Rows dropped off the top by [`State::enforce_budget`].
    pub evicted: u64,
    /// Records the supervisor's bounded queue had to drop, as last reported.
    pub dropped_seen: u64,
    /// Per-window timeline state the reused view owns (disclosures, media, scroll ends, …).
    pub view: session_view::ViewState,
    /// Timeline knobs (the reused view reads these directly).
    pub knobs: rune_knobs::Knobs,
    /// Seconds since start, for the timeline's clocks.
    pub clock: f64,
    /// The client's own preferences (`settings.json`): the theme, and whether to reopen the last
    /// project on launch.
    pub prompts: crate::prompts::Drafts,
    pub prefs: crate::settings::Prefs,
    /// The settings screen, when it is open, and which page it shows.
    pub settings_page: Option<crate::settings::Page>,
    /// The terminal panel: a local shell in the reference's VT engine.
    pub terminals: crate::term::TerminalTabs,
    /// The terminal panel is shown.
    pub terminal_open: bool,
    /// Where the width drag on the terminal's splitter started.
    pub terminal_sel_anchor: Option<(u16, u16)>,
    pub terminal_scroll_px: f32,
    pub terminal_drag_start: Option<f32>,
    /// Display-rate bindings for zero-rebuild terminal splitter drags.
    pub terminal_tab_scroll_x: f32,
    pub file_tab_scroll_x: f32,
    /// Active file tab last revealed in the strip, so switching tabs scrolls it into view.
    pub file_tab_active_seen: Option<usize>,
    pub sidebar_w_live: rune::Live<f32>,
    pub sidebar_drag_start: Option<f32>,
    pub side_panel_w_live: rune::Live<f32>,
    pub side_panel_drag_start: Option<f32>,
    pub terminal_w_live: rune::Live<f32>,
    pub terminal_h_live: rune::Live<f32>,
    pub terminal_drag_start_h: Option<f32>,
    /// The terminal has the keyboard (a press inside the panel takes it; a key reaching the
    /// composer hands it back).
    pub terminal_focused: bool,
    /// The ground's image or video, when one is chosen (`Prefs.background_media`).
    pub background_media: Option<crate::background::Media>,
    /// How the sidebar orders sessions (persisted in `session-sort.json`).
    pub session_sort: crate::sessions::Sort,
    /// The sidebar's list needs a rescan: a session started, or a prompt gave it its title.
    pub sessions_dirty: bool,
    /// Generation of the last applied background session scan (per-State so tests never collide).
    pub session_scan_applied_gen: u64,
    /// The workspace pi runs in, for file links and the session list.
    pub cwd: Option<String>,
    /// Modal project-trust prompt shown when a project's trust decision is unresolved.
    pub trust_prompt: Option<crate::trust::TrustPrompt>,
    /// In-memory per-project `--approve`/`--no-approve` override for this app run (never persisted).
    pub trust_overrides: std::collections::BTreeMap<String, bool>,
    pub mcp_live: crate::mcp_live::LiveState,
    pub script_plugins: crate::script_plugins::ScriptPlugins,
    /// Pending inline user-bubble fork request: `(user message ordinal, expected text)`.
    pub inline_fork: Option<(usize, String)>,
    /// OS Reduce Motion mirror written from `Cx::is_reduced_motion()` during `view`.
    pub reduced_motion: std::cell::Cell<bool>,
    /// Canonical project keys already prompted this app run (dismissed or answered).
    pub trust_prompt_seen: std::collections::BTreeSet<String>,
    /// The workspace's sessions, newest first (`sessions::scan`).
    pub sessions: Vec<crate::sessions::Session>,
    /// The id of the compaction pi is running, so its end lands on the same message.
    pub compaction: Option<String>,
    pub compact_requested: bool,
    pub compact_latched_session: Option<String>,
    /// `get_state.is_compacting` fallback for compactions this client did not start (e.g. remote SSE attach mid-compact).
    pub pi_is_compacting: bool,
    /// When `compact_requested` was latched, so `is_compacting` can self-heal if a reply is ever dropped.
    pub compact_since: Option<std::time::Instant>,
    /// Throttles the "cannot send while compacting" toast when Enter is pressed repeatedly.
    pub last_compact_send_warn: Option<std::time::Instant>,
    /// Last whole epoch second drawn, so the sidebar relative stamps refresh once a second.
    pub last_clock_secs: u64,
    /// GitHub release check for the update prompt.
    pub update_status: crate::updates::UpdateStatus,
    pub update_rx: Option<std::sync::mpsc::Receiver<crate::updates::UpdateStatus>>,
    pub update_checked_at: Option<f64>,
    pub update_notified: bool,
    /// Action id whose shortcut is being recorded in Settings, if any.
    pub shortcut_recording: Option<String>,
    /// Extensions settings page UI state (search, filter, editor, collapse/expand).
    pub ext: crate::ext_ui::ExtUi,
    /// Client plugin registry, processes and rendered panels.
    pub plugins: crate::plugins::PluginsState,
    /// The thinking levels pi offers for the current model
    /// (`get_available_thinking_levels`), published to the picker as the model's variants.
    pub thinking_levels: Vec<String>,
    /// pi's commands (`get_commands`), for the composer's `/` menu.
    pub commands: Vec<pi_protocol::response::CommandInfo>,
    /// The workspace's paths (`files::index`), for the composer's `@` menu.
    pub files: Vec<String>,
    /// In-flight background mention-index refresh (project directory, receiver).
    pub files_refresh: Option<(std::path::PathBuf, std::sync::mpsc::Receiver<Vec<String>>)>,
    /// When the mention index was last (re)built, for throttled periodic refreshes.
    pub files_refreshed_at: Option<std::time::Instant>,
    /// When open file views last checked disk metadata for live reload (modal or tabs).
    pub file_refresh_at: Option<std::time::Instant>,
    /// Whether the `@` menu was open on the last poll, for edge-triggered refreshes.
    pub mention_was_open: bool,
    /// Set after asking pi to reload resources; a short timer re-fetches commands/models once
    /// the reload flow has had time to finish.
    pub reload_refresh_at: Option<std::time::Instant>,
    /// Whether the main window currently has keyboard focus (updated by `App::on_focus`).
    pub window_focused: bool,
    /// Whether the main window is visible (updated by `App::on_visibility`; hidden to tray false).
    pub window_visible: bool,
    /// True while `poll_background` swaps a background session into the shared fields: active
    /// window notifications must not fire for swapped-in sessions; they get their own notices.
    pub in_background_poll: bool,
    /// The highlighted row in whichever composer menu is open.
    pub menu_index: usize,
    /// ⌘K's box (client actions and pi's commands), when it is open.
    pub disabled_skills: std::collections::HashSet<String>,
    pub disabled_extensions: std::collections::HashSet<String>,
    /// pi's codemode tool settings (`defaultTools` / `codemode.mode` / `codemode.inlineBudget`).
    pub codemode: crate::toggle::CodemodeSettings,
    pub file_view: Option<crate::file_viewer::FileView>,
    pub file_prompt: Option<crate::file_ops::NamePrompt>,
    pub open_files: Vec<crate::file_viewer::FileView>,
    /// Strong `Image` handles for Markdown preview images (Rune's image cache only holds weak
    /// references, so without this a decoding image would be dropped before it lands).
    pub markdown_images: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, rune::Image>>>,
    pub active_file: Option<usize>,
    pub viewer_size: Option<[f32; 2]>,
    pub viewer_drag_start: Option<[f32; 2]>,
    pub session_stats: Option<pi_protocol::response::SessionStats>,
    pub usage: crate::usage::UsageState,
    pub diagnostics: crate::diagnostics::DiagnosticsState,
    pub session_tree: crate::session_tree::SessionTreeState,
    pub history: crate::git_history::HistoryState,
    pub git_ops: crate::git_ops::GitOpsState,
    pub tasks: crate::tasks_ui::TasksState,
    pub git_panel: crate::git_panel::GitPanel,
    pub font_picker: Option<crate::font_picker::FontPicker>,
    pub palette: Option<crate::palette::Palette>,
    /// The reference's popup menus (in-window `menu-v2` surfaces): a session row's context menu
    /// is one. It brings row metrics, keyboard traversal and outside-press dismissal with it.
    pub popup: opencode_ui::popup::Popup<State>,
    /// The rename card a session menu row opens.
    pub rename: Option<crate::session_menu::Rename>,
    /// The folders this client opens, and which one the pi child is running in.
    pub projects: crate::projects::Projects,
    /// Project-content search / replace panel state (parked per workspace).
    pub project_search: crate::project_search::SearchState,
    /// The "don't ask again this session" checkbox on confirmation cards (only replace confirmations).
    pub confirm_remember: bool,
    /// Replace All confirmations are skipped for the rest of this app session.
    pub skip_replace_all_confirm: bool,
    /// The active session key (a file, or a not-yet-saved draft).
    pub active_session: Option<crate::runtime::SessionKey>,
    /// Background/dormant sessions by key. The active session lives in the top-level fields.
    pub runtimes: std::collections::BTreeMap<crate::runtime::SessionKey, crate::runtime::SessionRuntime>,
    /// Every project's session list (sorted/filtered as the sidebar shows it).
    pub project_sessions: std::collections::BTreeMap<std::path::PathBuf, Vec<crate::sessions::Session>>,
    /// Parked project workspaces (files/git/tasks/terminals).
    pub workspaces: std::collections::BTreeMap<std::path::PathBuf, crate::runtime::WorkspaceState>,
    /// Last active session per project, so reopening a project restores it.
    pub last_sessions: std::collections::BTreeMap<std::path::PathBuf, crate::runtime::SessionKey>,
    /// Monotonic id for lazily started new sessions.
    pub next_draft_id: u64,
    /// The frame waker `pi::start` needs, kept so switching projects can start a new child.
    pub pi_waker: Option<rune::Waker>,
    /// The session row being dragged: where it started and where it would land.
    pub session_drag: Option<SessionDrag>,
    /// Multi-select mode in the session list (batch hide/delete).
    pub session_selecting: bool,
    /// Paths ticked in multi-select mode.
    pub session_selection: std::collections::BTreeSet<std::path::PathBuf>,
    /// A client-side decision the window is waiting on ("Remove from list?", "Delete for good?").
    pub confirm: Option<Confirm>,
    /// The Minimize / Close dialog for the window's close button.
    pub close_prompt: Option<crate::tray::ClosePrompt>,
    /// The native window, kept so the tray and close dialog can hide, restore and focus it.
    pub window_handle: Option<rune::WindowHandle>,
    /// System tray icon/event state (absent in headless tooling scenes).
    pub tray: Option<crate::tray::TrayState>,
    /// Whether a StatusNotifierItem / notification-area host currently shows the tray icon.
    pub tray_host: Option<bool>,
    /// Language the tray menu was last built in, so a language change rebuilds it.
    pub tray_menu_language: Option<crate::i18n::Language>,
    /// Tooltip last pushed to the tray icon.
    pub tray_tooltip: Option<String>,
    /// One-shot notice when Minimize had to fall back to a taskbar minimize.
    pub tray_warned: bool,
    /// Extension status entries (`ctx.ui.setStatus`), by key: shown as quiet chips in the header.
    pub statuses: std::collections::BTreeMap<String, String>,
    /// Extension widgets (`ctx.ui.setWidget`), by key: text blocks above or below the composer.
    pub widgets: std::collections::BTreeMap<String, Widget>,
    /// The title an extension asked for (`ctx.ui.setTitle`), which names the window.
    pub window_title: Option<String>,
    /// The sidebar's filter: with fourteen sessions named "用 ask_user 让我单选…" the list needs a
    /// way to be read, not just scrolled.
    pub session_filter: TextEdit,
    /// The aside is collapsed to nothing in a wide window; the header's `Sessions ▸` brings the
    /// list back as a drawer, exactly as a narrow window does.
    pub sidebar_collapsed: bool,
    /// The session list shown as a drawer over the session column (a narrow window only; wide
    /// windows have the list in flow and never read this).
    pub sidebar_open: bool,
    /// The reference's own notice stack (bottom-right Sonner cards), so a line the client has to
    /// say looks like one of Desktop's rather than a strip of its own.
    pub toasts: opencode_ui::toast::StatusToast<Notice>,
    /// Wall-clock time each visible toast id was first observed by pi::poll, used to reap toasts
    /// stuck in a paused timer (Expanded stack / Hidden page whose exit event never arrived).
    pub toast_seen_at: std::collections::HashMap<u64, std::time::Instant>,
    /// A session the user asked to export while it was closed: pi exports the loaded one, so the
    /// export runs once the switch lands on this path, and writes to the chosen file.
    pub pending_export: Option<PendingExport>,
    /// The `+` menu is open (an in-app menu, since the native one is macOS/Windows only).
    pub add_menu_open: bool,
    /// The thinking-level menu is open (its chip sits beside the model chip).
    pub level_menu_open: bool,
    /// What each composer pill means on the wire, by pill id (`command:<name>` → `/name`,
    /// `path:<path>` → `@<path>`).
    pub pill_values: std::collections::HashMap<String, String>,
    /// A `/` or `@` menu was dismissed with Escape. Those menus are derived from the text, so the
    /// flag has to outlive the frame Escape ran in — but only until the draft changes, or typing
    /// back to the same text would never reopen it (`docs/pitfalls.md` #36).
    pub menu_dismissed: bool,
    /// The composer text as of the last check: when it differs, a dismissal is over.
    pub menu_text_seen: String,
    next_key: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            supervisor: None,
            session_origin: crate::servers::SessionOrigin::default(),
            session_target: crate::servers::SessionTarget::default(),
            remote_cwd: None,
            pending_remote_attach_id: None,
            server_profiles: Vec::new(),
            server_profiles_loaded: false,
            server_overviews: std::collections::BTreeMap::new(),
            server_policies: std::collections::BTreeMap::new(),
            server_health: std::collections::BTreeMap::new(),
            server_overview_loading: std::collections::BTreeSet::new(),
            server_last_fetch: std::collections::BTreeMap::new(),
            server_overview_rx: std::collections::BTreeMap::new(),
            project_target_defaults: std::collections::BTreeMap::new(),
            project_targets_loaded: false,
            project_remote_roots: std::collections::BTreeMap::new(),
            remote_roots_loaded: false,
            remote_hidden: std::collections::BTreeSet::new(),
            remote_hidden_loaded: false,
            server_modal: None,
            remote_files_cache: Vec::new(),
            remote_files_query_key: String::new(),
            remote_files_rx: None,
            remote_files_last_at: None,
            remote_file_rx: None,

            viewer_scroll_retry: None,
            code_choice_modal: None,
            plugin_host_perms: crate::script_plugin_perms::HostPermStore::default(),
            plugin_host_perms_loaded: false,
            plugin_dialog_input: rune::TextEdit::default(),
            script_plugin_hooks_allowed: std::collections::BTreeSet::new(),
            script_plugin_hooks_loaded: false,
            plugin_trust: crate::plugins::signature::TrustStore::default(),
            plugin_trust_loaded: false,
            pending_plugin_install: None,
            blame_cache: crate::git_blame::BlameCache::default(),
            blame_ui: crate::file_viewer::BlameUiState::default(),
            conflict_card_open: true,
            conflict_active_hunk: 0,
            identity: Identity::default(),
            session_id: "pi-session".into(),
            transcript: Transcript::default(),
            todos: crate::todos::TodoState::default(),
            subagents: crate::subagents::SubagentsState::default(),
            pending_todo_ops: Vec::new(),
            open_reply: None,
            streaming: false,
            queue: pi_protocol::event::QueueUpdate::default(),
            image_rows_epoch: 1,
            pick_project_for_prompt: false,
            pending_prompt_drafts: std::collections::HashMap::new(),
            pending_handoff_kickoff: None,
            plugin_inputs: std::collections::HashMap::new(),
            diff_notes: Vec::new(),
            diff_note_draft: None,
            diff_note_selected: None,
            diff_notes_version: 1,
            docs: crate::docs::DocsState::default(),
            ssh_editor: None,
            ssh_sessions: crate::ssh::SshSessionsUi::default(),
            remote_cf_domain_edit: rune::TextEdit::new(""),
            remote_cf_token_edit: rune::TextEdit::new(""),
            remote_docs_open: false,
            remote_cf_synced: false,
            dialog: None,
            permission_raw_open: false,
            pending_dialogs: std::collections::VecDeque::new(),
            pending_cancels: Vec::new(),
            faults: Vec::with_capacity(2),
            composer: TextEdit::default(),
            attachments: Vec::new(),
            path_attachments: Vec::new(),
            pickers: Pickers::default(),
            current_model: None,
            pending_model_pick: None,
            pending_thinking_pick: None,
            models_auto_sync: crate::pi::ModelsAutoSync::default(),
            model_catalog_cache: std::collections::BTreeMap::new(),
            last_model_by_scope: std::collections::BTreeMap::new(),
            rows_version: 1,
            chrome_version: 1,
            settled: false,
            history_pending: false,
            identity_loaded: false,
            evicted: 0,
            dropped_seen: 0,
            view: session_view::ViewState::default(),
            knobs: rune_knobs::Knobs::default(),
            clock: 0.0,
            cwd: None,
            trust_prompt: None,
            trust_overrides: std::collections::BTreeMap::new(),
            mcp_live: crate::mcp_live::LiveState::default(),
            script_plugins: crate::script_plugins::ScriptPlugins::default(),
            inline_fork: None,
            reduced_motion: std::cell::Cell::new(false),
            trust_prompt_seen: std::collections::BTreeSet::new(),
            prompts: crate::prompts::Drafts::default(),
            prefs: crate::settings::Prefs::default(),
            background_media: None,
            terminals: crate::term::TerminalTabs::default(),
            terminal_open: false,
            terminal_focused: false,
            terminal_sel_anchor: None,
            terminal_scroll_px: 0.0,
            terminal_drag_start: None,
            terminal_tab_scroll_x: 0.0,
            file_tab_scroll_x: 0.0,
            file_tab_active_seen: None,
            sidebar_w_live: rune::Live::new(240.0),
            sidebar_drag_start: None,
            side_panel_w_live: rune::Live::new(300.0),
            side_panel_drag_start: None,
            terminal_w_live: rune::Live::new(420.0),
            terminal_h_live: rune::Live::new(264.5),
            terminal_drag_start_h: None,
            settings_page: None,
            session_sort: crate::sessions::Sort::default(),
            sessions_dirty: false,
            session_scan_applied_gen: 0,
            sessions: Vec::new(),
            compaction: None,
            compact_requested: false,
            compact_latched_session: None,
            pi_is_compacting: false,
            compact_since: None,
            last_compact_send_warn: None,
            last_clock_secs: 0,
            update_status: crate::updates::UpdateStatus::Idle,
            update_rx: None,
            update_checked_at: None,
            update_notified: false,
            shortcut_recording: None,
            ext: crate::ext_ui::ExtUi::default(),
            plugins: crate::plugins::PluginsState::default(),
            thinking_levels: Vec::new(),
            commands: Vec::new(),
            files: Vec::new(),
            files_refresh: None,
            files_refreshed_at: None,
            file_refresh_at: None,
            mention_was_open: false,
            reload_refresh_at: None,
            window_focused: true,
            window_visible: true,
            in_background_poll: false,
            menu_index: 0,
            add_menu_open: false,
            disabled_skills: std::collections::HashSet::new(),
            disabled_extensions: std::collections::HashSet::new(),
            codemode: crate::toggle::CodemodeSettings::default(),
            file_view: None,
            file_prompt: None,
            open_files: Vec::new(),
            markdown_images: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            active_file: None,
            viewer_size: None,
            viewer_drag_start: None,
            session_stats: None,
            usage: crate::usage::UsageState::default(),
            diagnostics: crate::diagnostics::DiagnosticsState::default(),
            session_tree: crate::session_tree::SessionTreeState::default(),
            history: crate::git_history::HistoryState::default(),
            git_ops: crate::git_ops::GitOpsState::default(),
            tasks: crate::tasks_ui::TasksState::default(),
            git_panel: crate::git_panel::GitPanel::default(),
            font_picker: None,
            palette: None,
            popup: opencode_ui::popup::Popup::new(),
            project_search: crate::project_search::SearchState::default(),
            confirm_remember: false,
            skip_replace_all_confirm: false,
            active_session: None,
            runtimes: std::collections::BTreeMap::new(),
            project_sessions: std::collections::BTreeMap::new(),
            workspaces: std::collections::BTreeMap::new(),
            last_sessions: std::collections::BTreeMap::new(),
            next_draft_id: 1,
            projects: crate::projects::Projects::default(),
            pi_waker: None,
            session_drag: None,
            session_selecting: false,
            session_selection: std::collections::BTreeSet::new(),
            confirm: None,
            close_prompt: None,
            window_handle: None,
            tray: None,
            tray_host: None,
            tray_menu_language: None,
            tray_tooltip: None,
            tray_warned: false,
            statuses: std::collections::BTreeMap::new(),
            widgets: std::collections::BTreeMap::new(),
            window_title: None,
            session_filter: TextEdit::default(),
            sidebar_collapsed: false,
            sidebar_open: false,
            toasts: opencode_ui::toast::StatusToast::new(),

            toast_seen_at: std::collections::HashMap::new(),
            rename: None,
            pending_export: None,
            level_menu_open: false,
            pill_values: std::collections::HashMap::new(),
            menu_dismissed: false,
            menu_text_seen: String::new(),
            next_key: 1,
        }
    }
}

impl State {
    /// A stable message id. pi carries none on the wire, and the timeline keys rows by id, so it
    /// must come from something durable — the session entry when there is one, this when not.
    pub fn next_id(&mut self) -> String {
        self.next_key += 1;
        format!("pi-{}", self.next_key)
    }

    /// A row was added, replaced, or dropped: the projection must re-run.
    pub fn touch_rows(&mut self) {
        self.rows_version = self.rows_version.wrapping_add(1);
        self.transcript.bump_structural_rev();
    }

    /// Only text inside an existing row changed.
    ///
    /// Deliberately **not** `touch_rows`: the projection is keyed on `structural_rev`, and bumping
    /// it on every streamed word would re-project the transcript many times a second. A part's own
    /// generation carries a text change to the row that owns it.
    pub fn touch_text(&mut self) {
        self.rows_version = self.rows_version.wrapping_add(1);
    }

    /// Drops the attachment whose identity `id` names (`session_view::images::identity`).
    pub fn remove_attachment(&mut self, id: &str) {
        let at = self
            .attachments
            .iter()
            .position(|att| session_view::images::identity(att) == id);
        if let Some(at) = at {
            self.attachments.remove(at);
            self.touch_chrome();
        }
    }

    pub fn clear_attachments(&mut self) {
        if !self.attachments.is_empty() || !self.path_attachments.is_empty() {
            self.attachments.clear();
            self.path_attachments.clear();
            self.touch_chrome();
        }
    }

    /// Keeps a snapshot of the composer and attachments for a prompt/steer/follow_up request id so
    /// a Pi rejection (`success: false`) can hand the words back instead of losing them.
    pub fn remember_prompt_draft(&mut self, id: &str) {
        if self.pending_prompt_drafts.len() >= 64
            && let Some(k) = self.pending_prompt_drafts.keys().next().cloned()
        {
            self.pending_prompt_drafts.remove(&k);
        }
        self.pending_prompt_drafts.insert(
            id.to_owned(),
            PromptDraftBackup {
                composer: self.composer.clone(),
                attachments: self.attachments.clone(),
                path_attachments: self.path_attachments.clone(),
            },
        );
    }

    pub fn touch_chrome(&mut self) {
        self.chrome_version = self.chrome_version.wrapping_add(1);
    }

    /// Queues a `cancelled` answer, bounded so a spamming extension cannot grow it without limit.
    pub fn defer_cancel(&mut self, id: String) {
        self.pending_cancels.push(id);
        if self.pending_cancels.len() > MAX_PENDING_CANCELS {
            let extra = self.pending_cancels.len() - MAX_PENDING_CANCELS;
            self.pending_cancels.drain(..extra);
        }
    }

    /// The open assistant message, creating one if a delta arrived without a `message_start`.
    pub fn open_assistant(&mut self) -> usize {
        if let Some(index) = self.open_reply
            && index < self.transcript.messages.len()
        {
            return index;
        }
        let id = self.next_id();
        let created = self.now_ms();
        self.transcript.messages.push(Message::Assistant(Assistant {
            id,
            created,
            ..Assistant::default()
        }));
        let index = self.transcript.messages.len() - 1;
        self.open_reply = Some(index);
        self.touch_rows();
        index
    }

    /// Starts a new assistant message even if one is open (a second step after tools).
    pub fn begin_assistant(&mut self) -> usize {
        self.open_reply = None;
        self.open_assistant()
    }

    pub fn now_ms(&self) -> i64 {
        // The timeline wants wall-clock milliseconds for stamps and relative times.
        #[allow(clippy::disallowed_methods)]
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        ms
    }

    /// The parts of message `index`, if it is an assistant turn.
    pub fn parts_mut(&mut self, index: usize) -> Option<&mut Parts> {
        match self.transcript.messages.get_mut(index) {
            Some(Message::Assistant(assistant)) => Some(&mut assistant.parts),
            _ => None,
        }
    }

    /// Makes `parts` addressable at `index`, padding with empty text so pi's `contentIndex` — which
    /// counts every block, including ones this client skips — maps onto the part list.
    pub fn pad_parts(parts: &mut Parts, index: usize) {
        while parts.len() <= index {
            parts.push(Part::Text { text: ProseText::default() });
        }
    }

    /// Appends streamed text to `(message, contentIndex)`.
    pub fn append_delta(&mut self, message: usize, index: usize, thinking: bool, delta: &str) {
        let Some(parts) = self.parts_mut(message) else {
            return;
        };
        Self::pad_parts(parts, index);
        parts.update(index, |part| match part {
            Part::Text { text } if !thinking => text.push_str(delta),
            Part::Reasoning { text, .. } if thinking => text.push_str(delta),
            // The wire changed the block kind under this index (a provider repack): trust the
            // later event rather than concatenating unlike blocks.
            slot => {
                *slot = if thinking {
                    Part::Reasoning {
                        text: {
                            let mut text = opencode_kit::model::ReasoningText::settled("");
                            text.push_str(delta);
                            text
                        },
                        started: 0,
                        completed: OptTimestamp::NONE,
                    }
                } else {
                    let mut text = ProseText::default();
                    text.push_str(delta);
                    Part::Text { text }
                };
            }
        });
        self.touch_text();
    }

    /// Replaces a block with authoritative content (`*_end`).
    pub fn replace_block(&mut self, message: usize, index: usize, thinking: bool, content: &str) {
        let Some(parts) = self.parts_mut(message) else {
            return;
        };
        Self::pad_parts(parts, index);
        parts.set(
            index,
            if thinking {
                Part::Reasoning {
                    text: opencode_kit::model::ReasoningText::settled(content),
                    started: 0,
                    completed: OptTimestamp::NONE,
                }
            } else {
                Part::Text { text: ProseText::settled(content) }
            },
        );
        self.touch_text();
    }

    /// Puts a tool call at `(message, contentIndex)`.
    pub fn set_tool(&mut self, message: usize, index: usize, part: Part) {
        let Some(parts) = self.parts_mut(message) else {
            return;
        };
        Self::pad_parts(parts, index);
        parts.set(index, part);
        self.touch_text();
    }

    /// Finds a tool part by call id, newest first, and edits it.
    pub fn with_tool_mut<R>(&mut self, id: &str, f: impl FnOnce(&mut Part) -> R) -> Option<R> {
        // `update_each` needs `FnMut`; taking the `FnOnce` out of an `Option` runs it once.
        let mut once = Some(f);
        for message in self.transcript.messages.iter_mut().rev() {
            let Message::Assistant(assistant) = message else {
                continue;
            };
            let mut out = None;
            assistant.parts.update_each(|_, part| {
                if out.is_some() {
                    return false;
                }
                if let Part::Tool(tool) = part
                    && &*tool.id == id
                {
                    if let Some(f) = once.take() {
                        out = Some(f(part));
                    }
                    return true;
                }
                false
            });
            if out.is_some() {
                return out;
            }
        }
        None
    }

    /// Drops the oldest rows once the transcript passes its budget, returning how many went.
    ///
    /// Keeps [`State::open_reply`] pointing at the same message: a stray index into a shifted `Vec`
    /// would stream text into the wrong row.
    pub fn enforce_budget(&mut self) -> usize {
        let len = self.transcript.messages.len();
        if len <= MAX_MESSAGES + EVICT_SLACK {
            return 0;
        }
        let drop = len - MAX_MESSAGES;
        self.transcript.messages.drain(..drop);
        if let Some(open) = self.open_reply {
            self.open_reply = open.checked_sub(drop);
        }
        self.evicted = self.evicted.saturating_add(drop as u64);
        self.touch_rows();
        self.touch_chrome();
        drop
    }

    pub fn set_queue(&mut self, queue: pi_protocol::event::QueueUpdate) -> bool {
        if self.queue == queue {
            return false;
        }
        self.queue = queue;
        true
    }

    /// Whether an active-window notification should be escalated to the OS/sound: only when
    /// the window has no keyboard focus or is hidden/minimised.
    fn should_alert_externally(&self) -> bool {
        !self.window_focused || !self.window_visible
    }

    fn external_alert(&self, title: &str, body: &str) {
        if self.prefs.desktop_notifications {
            crate::notify::desktop_notify(title, body);
        }
        crate::notify::play_sound(&self.prefs);
    }

    /// The active session's display title for notifications.
    pub fn session_title(&self) -> String {
        self.window_title
            .clone()
            .or_else(|| self.identity.session_name.clone())
            .unwrap_or_else(|| crate::i18n::t("Session").into_owned())
    }

    pub fn note_fault(&mut self, message: impl Into<String>, retry_in: Option<f64>) {
        let message = message.into();
        if self.faults.iter().any(|f| f.message == message) {
            return;
        }
        // The vector is the bounded record (`pi.rs` reads it to know a reconnect landed); the
        // toast is what the user sees. A failure stays until dismissed when it will retry, and
        // leaves on its own otherwise — a wall of persistent warnings is not a notice.
        self.faults.push(Fault { message: message.clone(), retry_in });
        if self.faults.len() > 3 {
            self.faults.remove(0);
        }
        if !self.prefs.notify_errors || self.in_background_poll {
            // Background faults are surfaced by `poll_background` with the session's name; the
            // record above is what that pass diffs against.
            self.touch_chrome();
            return;
        }
        if self.prefs.notices {
            match retry_in {
                Some(seconds) => opencode_ui::toast::fail(
                    self,
                    message.clone(),
                    format!("retrying in {seconds:.0}s"),
                ),
                None => {
                    let mut entry = opencode_ui::toast::Entry::new(message.clone(), None, false);
                    entry.action = None;
                    opencode_ui::toast::show(self, entry, Some(self.prefs.notice_seconds));
                }
            }
        }
        if self.should_alert_externally() {
            let body = match retry_in {
                Some(seconds) => format!("{message} (retrying in {seconds:.0}s)"),
                None => message,
            };
            self.external_alert(&crate::i18n::t("Error"), &body);
        }
        self.touch_chrome();
    }

    /// A warning from pi / an extension: a normal fading notice, escalated when the window is
    /// unfocused or hidden (classified with errors rather than success notices).
    pub fn note_warning(&mut self, message: impl Into<String>) {
        let message = message.into();
        if !self.prefs.notify_errors {
            self.touch_chrome();
            return;
        }
        if self.prefs.notices {
            let entry = opencode_ui::toast::Entry::new(
                crate::i18n::t("Warning"),
                Some(message.clone()),
                false,
            );
            opencode_ui::toast::show(self, entry, Some(self.prefs.notice_seconds));
        }
        if self.should_alert_externally() {
            self.external_alert(&crate::i18n::t("Warning"), &message);
        }
        self.touch_chrome();
    }

    /// Queues a `cancelled` answer for the open request without touching the rest of the dialog
    /// state, for the paths that tear a session down (a project switch).
    pub fn defer_cancel_quietly(&mut self) {
        if let Some(dialog) = self.dialog.take() {
            self.defer_cancel(dialog.request.id);
        }
        while let Some(dialog) = self.pending_dialogs.pop_front() {
            self.defer_cancel(dialog.request.id);
        }
    }

    /// A success notice, with the file it wrote one press away.
    pub fn custom_tasks_mut(&mut self) -> &mut crate::tasks::CustomTasks {
        &mut self.tasks.custom
    }

    pub fn note_written(&mut self, title: impl Into<String>, path: &std::path::Path) {
        let shown = path.to_string_lossy().into_owned();
        let mut entry = opencode_ui::toast::Entry::new(crate::i18n::t(&title.into()), Some(shown), false);
        entry.buttons = vec![
            opencode_ui::toast::ToastButton::primary(crate::i18n::t("Open"), Notice::Open(path.to_path_buf())),
            opencode_ui::toast::ToastButton::secondary(
                crate::i18n::t("Show in folder"),
                Notice::Reveal(path.to_path_buf()),
            ),
        ];
        if self.prefs.notices {
            opencode_ui::toast::show(self, entry, Some(self.prefs.notice_seconds));
        }
        self.touch_chrome();
    }

    /// "Removed from the list" with an Undo, because hiding is reversible and the button is the
    /// difference between a safe action and a scary one.
    pub fn note_hidden(&mut self, path: &std::path::Path) {
        let mut entry = opencode_ui::toast::Entry::new(
            crate::i18n::t("Removed from the list"),
            Some(crate::i18n::t("the file is still there").into_owned()),
            false,
        );
        entry.buttons = vec![opencode_ui::toast::ToastButton::primary(
            crate::i18n::t("Undo"),
            Notice::Unhide(path.to_path_buf()),
        )];
        if self.prefs.notices {
            opencode_ui::toast::show(self, entry, Some(self.prefs.notice_seconds));
        }
        self.touch_chrome();
    }

    /// Background session finished: toast + optional desktop notification + sound.
    pub fn note_background_finished(&mut self, key: &crate::runtime::SessionKey, title: &str) {
        if !self.prefs.notify_session_finished {
            return;
        }
        let mut entry = opencode_ui::toast::Entry::new(
            crate::i18n::t("Session finished"),
            Some(title.to_owned()),
            false,
        );
        if let Some(path) = key.path() {
            entry.buttons = vec![opencode_ui::toast::ToastButton::primary(
                crate::i18n::t("Open"),
                Notice::OpenSession(path.to_path_buf()),
            )];
        }
        if self.prefs.notices {
            opencode_ui::toast::show(self, entry, Some(self.prefs.notice_seconds));
        }
        self.external_alert(&crate::i18n::t("Session finished"), title);
        self.touch_chrome();
    }

    /// Background session is blocked on an extension dialog / permission prompt.
    pub fn note_background_input(&mut self, key: &crate::runtime::SessionKey, title: &str) {
        self.note_background_input_detail(key, title, false, "");
    }

    /// Background session waits on a permission prompt or dialog; `permission` changes the
    /// title, `detail` carries the dialog heading/permission summary.
    pub fn note_background_input_detail(
        &mut self,
        key: &crate::runtime::SessionKey,
        title: &str,
        permission: bool,
        detail: &str,
    ) {
        if !self.prefs.notify_needs_input {
            return;
        }
        let heading = crate::i18n::t(if permission { "Permission needed" } else { "Session needs input" });
        let detail = detail.trim();
        let mut body = title.to_owned();
        if !detail.is_empty() {
            body.push_str(" — ");
            body.push_str(detail);
        }
        let mut entry = opencode_ui::toast::Entry::new(heading.clone(), Some(body.clone()), false);
        if let Some(path) = key.path() {
            entry.buttons = vec![opencode_ui::toast::ToastButton::primary(
                crate::i18n::t("Open"),
                Notice::OpenSession(path.to_path_buf()),
            )];
        }
        if self.prefs.notices {
            opencode_ui::toast::show(self, entry, Some(self.prefs.notice_seconds));
        }
        self.external_alert(&heading, &body);
        self.touch_chrome();
    }

    /// A fault while polling a background session: worth a toast/OS alert even when the window
    /// is focused, because the active session is a different one.
    pub fn note_background_fault(
        &mut self,
        key: &crate::runtime::SessionKey,
        title: &str,
        message: &str,
        retry_in: Option<f64>,
    ) {
        if !self.prefs.notify_errors {
            return;
        }
        let heading = crate::i18n::t("Session error");
        let body = format!("{title} — {message}");
        let retrying = retry_in.is_some();
        if self.prefs.notices {
            let mut entry = opencode_ui::toast::Entry::new(
                heading.clone(),
                Some(body.clone()),
                retrying,
            );
            if let Some(path) = key.path() {
                entry.buttons = vec![opencode_ui::toast::ToastButton::primary(
                    crate::i18n::t("Open"),
                    Notice::OpenSession(path.to_path_buf()),
                )];
            }
            if let Some(seconds) = retry_in {
                entry.next = Some(format!("retrying in {seconds:.0}s"));
            }
            let secs = if retrying { None } else { Some(self.prefs.notice_seconds) };
            opencode_ui::toast::show(self, entry, secs);
        }
        let external_body = match retry_in {
            Some(seconds) => format!("{body} (retrying in {seconds:.0}s)"),
            None => body,
        };
        self.external_alert(&heading, &external_body);
        self.touch_chrome();
    }

    /// The active session finished while the window was unfocused or hidden: in-app toast (when
    /// notices are on), OS notification and sound.
    pub fn note_active_finished(&mut self, title: &str) {
        if self.in_background_poll || !self.prefs.notify_session_finished || !self.should_alert_externally() {
            return;
        }
        let heading = crate::i18n::t("Session finished");
        if self.prefs.notices {
            let entry = opencode_ui::toast::Entry::new(heading.clone(), Some(title.to_owned()), false);
            opencode_ui::toast::show(self, entry, Some(self.prefs.notice_seconds));
        }
        self.external_alert(&heading, title);
        self.touch_chrome();
    }

    /// The active session is waiting on a permission prompt or extension dialog while the window
    /// is unfocused or hidden.
    pub fn note_active_input(&mut self, permission: bool, detail: &str) {
        if self.in_background_poll || !self.prefs.notify_needs_input || !self.should_alert_externally() {
            return;
        }
        let heading = crate::i18n::t(if permission { "Permission needed" } else { "Session needs input" });
        let title = self.session_title();
        let detail = detail.trim();
        let mut body = title;
        if !detail.is_empty() {
            body.push_str(" — ");
            body.push_str(detail);
        }
        if self.prefs.notices {
            let entry = opencode_ui::toast::Entry::new(heading.clone(), Some(body.clone()), false);
            opencode_ui::toast::show(self, entry, Some(self.prefs.notice_seconds));
        }
        self.external_alert(&heading, &body);
        self.touch_chrome();
    }

    /// A Run-panel task finished or failed. Success only notifies when the window is unfocused or
    /// hidden; failures also show an in-app error toast (unless stopped by the user).
    pub fn note_task_finished(&mut self, label: &str, ok: bool) {
        if ok {
            if !self.prefs.notify_session_finished || !self.should_alert_externally() {
                return;
            }
            let heading = crate::i18n::t("Task finished");
            if self.prefs.notices {
                let entry = opencode_ui::toast::Entry::new(heading.clone(), Some(label.to_owned()), false);
                opencode_ui::toast::show(self, entry, Some(self.prefs.notice_seconds));
            }
            self.external_alert(&heading, label);
        } else {
            if !self.prefs.notify_errors {
                return;
            }
            let heading = crate::i18n::t("Task failed");
            if self.prefs.notices {
                let entry = opencode_ui::toast::Entry::new(heading.clone(), Some(label.to_owned()), false);
                opencode_ui::toast::show(self, entry, Some(self.prefs.notice_seconds));
            }
            if self.should_alert_externally() {
                self.external_alert(&heading, label);
            }
        }
        self.touch_chrome();
    }

    /// A newer GitHub release was found: a notice with the release page one press away.
    pub fn note_update(&mut self, latest: &str, url: &str) {
        let mut entry = opencode_ui::toast::Entry::new(
            crate::i18n::t("Update available"),
            Some(format!(
                "pi-rune v{latest} — {} v{}",
                crate::i18n::t("current"),
                env!("CARGO_PKG_VERSION")
            )),
            false,
        );
        entry.buttons = vec![opencode_ui::toast::ToastButton::primary(
            crate::i18n::t("Open release"),
            Notice::OpenUrl(url.to_owned()),
        )];
        if self.prefs.notices {
            opencode_ui::toast::show(self, entry, Some(self.prefs.notice_seconds));
        }
        self.touch_chrome();
    }

    /// A plain line, no button: something the client did that nobody needs to act on.
    pub fn note_said(&mut self, title: impl Into<String>, description: impl Into<String>) {
        if !self.prefs.notices {
            return;
        }
        let mut entry = opencode_ui::toast::Entry::new(crate::i18n::t(&title.into()).into_owned(), Some(crate::i18n::t(&description.into()).into_owned()), false);
        entry.action = None;
        opencode_ui::toast::show(self, entry, Some(self.prefs.notice_seconds));
        self.touch_chrome();
    }

    pub fn clear_faults(&mut self) {
        if !self.faults.is_empty() {
            let messages: std::collections::HashSet<String> =
                self.faults.iter().map(|fault| fault.message.clone()).collect();
            // The notices that said so go with the state they described — and only those, never
            // whatever unrelated toast happens to be newest in front.
            let ids: Vec<u64> = self
                .toasts
                .stack
                .entries()
                .iter()
                .filter_map(|entry| match &entry.options {
                    opencode_ui::toast::Shown::Status(notice) if messages.contains(&notice.title) => {
                        Some(entry.id)
                    }
                    _ => None,
                })
                .collect();
            for id in ids {
                opencode_ui::toast::dismiss_id(self, id);
            }
            self.faults.clear();
            self.touch_chrome();
        }
    }

}

/// `1240` → `1,240`; grouping only, because a token count is read at a glance next to a cost.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// The timeline's seam: everything `session-view` asks of its host.
///
/// Only three methods have no default (`knobs`, `clock`, `active_session_id`); the rest are the
/// window's own per-view state, which `delegate_view_state!` forwards to [`State::view`].
impl session_view::TimelineHost for State {
    fn knobs(&self) -> &rune_knobs::Knobs {
        &self.knobs
    }

    fn clock(&self) -> f64 {
        self.clock
    }

    fn active_session_id(&self) -> Option<&str> {
        Some(&self.session_id)
    }

    fn transcript_version(&self, session: &str) -> Option<u64> {
        (session == self.session_id).then_some(self.rows_version)
    }

    fn transcript(&self, session: &str) -> Option<&Transcript> {
        (session == self.session_id).then_some(&self.transcript)
    }

    fn session_title(&self, _session: &str) -> Option<String> {
        self.identity.session_name.clone()
    }

    fn session_directory(&self, _session: &str) -> Option<&str> {
        self.cwd.as_deref()
    }

    fn now_ms(&self) -> i64 {
        State::now_ms(self)
    }

    /// The numbers a finished turn's footer shows: its tokens and what it cost.
    ///
    /// `session_view` only draws a host footer when [`TimelineHost::message_footer_version`] is
    /// non-zero — its default is "no plugin registered one", which is why an empty footer looks
    /// like a missing feature rather than a hook nobody implemented.
    fn message_footer(
        &self,
        p: &opencode_ui::palette::Pal,
        info: &session_view::timeline::MessageFooterInfo<'_>,
    ) -> Vec<rune::El> {
        let tokens = info.input_tokens + info.output_tokens;
        let mut parts = Vec::new();
        if tokens > 0 {
            parts.push(format!("{} tokens", thousands(tokens)));
        }
        if info.cost > 0.0 {
            parts.push(format!("${:.4}", info.cost));
        }
        if parts.is_empty() {
            return Vec::new();
        }
        vec![
            rune::text(parts.join(" · "))
                .key("footer-usage")
                .font(opencode_ui::style::UI_SMALL)
                .color(p.faint),
        ]
    }

    /// Keyed on the transcript's structure: a step's usage lands with its `message_end`, so the
    /// footer rebuilds when the turn ends, not on every streamed word.
    fn message_footer_version(&self) -> u64 {
        self.transcript.structural_rev()
    }


    fn is_session_executing(&self, _session: &str) -> bool {
        self.streaming
    }

    fn is_session_live(&self, _session: &str) -> bool {
        self.streaming || self.subagents.is_busy()
    }

    fn has_running_subagent(&self, _session: &str) -> bool {
        self.subagents.active_count(&self.transcript) > 0
    }

    fn subagent_run(
        &self,
        _parent: &str,
        call: &str,
        _child: Option<&str>,
        status: &opencode_kit::model::ToolStatus,
    ) -> session_view::subagent_card::Run {
        crate::subagents::run_for_call(&self.transcript, &self.subagents, call, status, State::now_ms(self))
    }

    /// Links inside replies/tool rows: default is a no-op, so route them to web or our viewer.
    fn open_link(&mut self, url: &str, tx: &mut rune::Tx) {
        crate::file_links::open_link(self, url, tx);
    }

    /// Maps inline code in a finished reply (file paths, filenames, function/type names) to
    /// clickable links resolved against the workspace / remote server's file & symbol indexes.
    fn code_links(
        &self,
        _session: &str,
        body: &str,
        live: bool,
    ) -> Option<std::rc::Rc<std::collections::HashMap<String, Option<String>>>> {
        crate::code_ref_links::code_links(self, body, live)
    }

    fn code_links_version(&self, _session: &str) -> u64 {
        crate::code_ref_links::version(self)
    }

    /// File/image open presses: prefer the internal file viewer over launching an external app.
    fn open_file(&mut self, path: std::path::PathBuf) {
        let cwd = self.cwd.as_deref().map(std::path::PathBuf::from);
        if let Some(cwd) = cwd.as_deref()
            && let Ok(rel) = path.strip_prefix(cwd)
        {
            let rel = rel.to_string_lossy().replace('\\', "/");
            if let Err(error) = crate::file_links::open_rel_in_viewer(self, &rel, None, &mut rune::Tx::default()) {
                self.note_fault(format!("could not open {}: {error}", path.display()), None);
            }
            return;
        }
        session_view::images::menu::open_with_system(&path);
    }

    fn is_timeline_visible(&self) -> bool {
        self.settings_page.is_none()
            && !self.active_file.is_some_and(|i| i < self.open_files.len())
    }

    fn reduced_motion(&self) -> bool {
        self.reduced_motion.get()
    }

    fn session_waiting(&self, _session: &str) -> Option<session_view::working::Waiting> {
        self.dialog.as_ref().map(|dialog| {
            if crate::dialog::PermissionAsk::parse(&dialog.request).is_some() {
                session_view::working::Waiting::Approval
            } else {
                session_view::working::Waiting::Answer
            }
        })
    }

    /// Hover action on tool rows: open the `read`/`edit`/`write` target file (and line) in our viewer.
    fn tool_row_action(
        &self,
        p: &opencode_ui::palette::Pal,
        _session: &str,
        call: &session_view::tools::Call<'_>,
    ) -> Option<rune::El> {
        let input = call.payload.input();
        let (path, line) = crate::file_links::tool_file_target(call.name, &input)?;
        let kit = opencode_ui::palette::kit(p);
        Some(
            opencode_ui::widgets::button("↗", rune_kit::ButtonVariant::Ghost)
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    crate::file_links::open_tool_file(s, &path, line, tx)
                })
                .build(&kit)
                .help(crate::i18n::t("Open file in pi-rune"))
                .key(format!("tool-open-file-{}", call.id)),
        )
    }

    /// Inline action on user bubbles: fork from this message (resolved to its session entryId).
    fn user_actions(
        &self,
        p: &opencode_ui::palette::Pal,
        _session: &str,
        id: &str,
    ) -> Option<rune::El> {
        let kit = opencode_ui::palette::kit(p);
        let msg_id = id.to_owned();
        Some(
            opencode_ui::widgets::button(crate::i18n::t("Fork"), rune_kit::ButtonVariant::Ghost)
                .on_press(move |s: &mut State, _tx: &mut rune::Tx| {
                    crate::session_tree::fork_from_user_message(s, &msg_id);
                })
                .build(&kit)
                .key(format!("user-fork-{id}")),
        )
    }

    fn code_block_lang(&self, language: &str) -> bool {
        language == "ui" || crate::script_plugins::may_match_cb_language_in(self, language)
    }

    #[allow(clippy::too_many_arguments)]
    fn code_block(
        &self,
        p: &opencode_ui::palette::Pal,
        language: &str,
        key: &str,
        code: &str,
        streaming: bool,
        _version: u64,
        native: rune::El,
    ) -> Option<rune::El> {
        if language != "ui"
            && crate::script_plugins::may_match_cb_language_in(self, language)
            && let Some(custom) = crate::script_plugins::render_cb_markdown_for_state(
                self, p.dark, language, key, code, streaming,
            )
        {
            return Some(custom);
        }
        Some(native)
    }

    fn user_status_version(&self, _id: &str) -> u64 {
        self.image_rows_epoch
    }

    fn code_blocks_version(&self) -> u64 {
        crate::script_plugins::code_blocks_version_of(self)
    }

    fn enter_code_blocks<R>(&self, session: Option<&str>, f: impl FnOnce() -> R) -> R {
        crate::script_plugins::with_code_blocks_scope(self, session, f)
    }

    fn active_code_blocks_version() -> u64 {
        crate::script_plugins::active_cb_version()
    }

    fn has_markdown_code_blocks() -> bool {
        crate::script_plugins::has_cb_renderers()
    }

    fn may_match_markdown_code_block(language: &str) -> bool {
        crate::script_plugins::may_match_cb_language(language)
    }

    fn has_diff_code_blocks() -> bool {
        crate::script_plugins::may_match_cb_language("diff")
            || crate::script_plugins::may_match_cb_language("patch")
    }

    fn markdown_code_block(
        p: &opencode_ui::palette::Pal,
        language: &str,
        key: &str,
        code: &str,
        streaming: bool,
    ) -> Option<rune::El> {
        crate::script_plugins::render_cb_markdown(p.dark, language, key, code, streaming)
    }

    session_view::delegate_view_state!(view);
}

impl State {
    /// Connects the reused view's background wakers (media decode, display math).
    pub fn setup_view(&mut self, waker: rune::Waker) {
        self.view.setup(waker, false);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn fill(state: &mut State, count: usize) {
        for index in 0..count {
            let id = format!("m{index}");
            state.transcript.messages.push(Message::User {
                id,
                text: ProseText::settled(&format!("m{index}")),
            });
        }
    }

    #[test]
    fn a_long_transcript_is_trimmed_to_its_budget() {
        let mut state = State::default();
        fill(&mut state, MAX_MESSAGES + EVICT_SLACK);
        assert_eq!(state.enforce_budget(), 0, "inside the slack: nothing to do");

        fill(&mut state, EVICT_SLACK);
        let newest = state.transcript.messages.last().cloned();
        let dropped = state.enforce_budget();
        assert!(dropped > 0);
        assert_eq!(state.transcript.messages.len(), MAX_MESSAGES);
        assert_eq!(state.evicted, dropped as u64);
        assert_eq!(
            state.transcript.messages.last().cloned().map(|m| format!("{m:?}")),
            newest.map(|m| format!("{m:?}")),
            "trimming must keep the newest row, not the oldest"
        );
    }

    #[test]
    fn trimming_keeps_the_open_turn_pointing_at_the_same_message() {
        let mut state = State::default();
        fill(&mut state, MAX_MESSAGES + EVICT_SLACK);
        let open = state.begin_assistant();
        state.transcript.messages[open] = Message::Assistant(Assistant {
            id: "open".into(),
            ..Assistant::default()
        });

        fill(&mut state, EVICT_SLACK);
        let dropped = state.enforce_budget();
        assert!(dropped > 0);

        let still_open = state.open_reply.expect("the open turn is near the end");
        let Message::Assistant(assistant) = &state.transcript.messages[still_open] else {
            panic!("the index must still point at the assistant turn")
        };
        assert_eq!(assistant.id, "open");
    }

    #[test]
    fn notices_can_be_turned_off_and_their_duration_follows_the_preference() {
        // "Show notices" off: the client stops talking, but a fault is still recorded — the
        // record is the client's memory, the card is its voice.
        let mut state = State::default();
        state.prefs.notices = false;
        state.note_said("hello", "there is nothing to see");
        assert!(state.toasts.current().is_none(), "no card when notices are off");
        state.note_fault("pi exited", None);
        assert!(state.faults.iter().any(|fault| fault.message == "pi exited"));
        assert!(state.toasts.current().is_none());

        state.prefs.notices = true;
        state.prefs.notice_seconds = 9.0;
        state.note_said("hello", "now it shows");
        assert!(state.toasts.current().is_some());
    }

    #[test]
    fn every_timed_notice_uses_the_configured_duration() {
        let mut state = State::default();
        state.prefs.notices = true;
        state.prefs.notice_seconds = 7.0;
        state.prefs.notification_sound_preset = "none".to_owned();
        let due_of = |state: &State, title: &str| -> Option<f64> {
            state.toasts.stack.entries().iter().find_map(|entry| {
                match &entry.options {
                    opencode_ui::toast::Shown::Status(notice) if notice.title == title => match entry.timer {
                        rune_kit::ToastTimer::Running { due } => Some(due),
                        _ => None,
                    },
                    _ => None,
                }
            })
        };
        state.note_said("said", "desc");
        assert_eq!(due_of(&state, "said"), Some(7.0), "plain notice");
        state.note_written("written", std::path::Path::new("/tmp/pi-notice-test.html"));
        assert_eq!(due_of(&state, "written"), Some(7.0), "file notice");
        state.note_hidden(std::path::Path::new("/tmp/pi-notice-test.jsonl"));
        assert_eq!(due_of(&state, "Removed from the list"), Some(7.0), "undo notice");
        state.note_update("9.9.9", "https://example.com/release");
        assert_eq!(due_of(&state, "Update available"), Some(7.0), "update notice");
        let key = crate::runtime::SessionKey::file(std::path::PathBuf::from("/tmp/pi-notice-session.jsonl"));
        state.note_background_finished(&key, "Finished task");
        assert_eq!(due_of(&state, "Session finished"), Some(7.0), "background completion");
        state.note_background_input(&key, "Waiting task");
        assert_eq!(due_of(&state, "Session needs input"), Some(7.0), "background input");
        state.note_fault("temporary fault", None);
        assert_eq!(due_of(&state, "temporary fault"), Some(7.0), "non-retrying fault");

        // A fault that will retry stays until dismissed (× / Esc) or cleared when pi recovers.
        state.note_fault("retrying fault", Some(2.0));
        let persistent = state
            .toasts
            .stack
            .entries()
            .iter()
            .find(|entry| match &entry.options {
                opencode_ui::toast::Shown::Status(notice) => notice.title == "retrying fault",
                _ => false,
            })
            .expect("retrying fault toast");
        assert!(matches!(persistent.timer, rune_kit::ToastTimer::Forever), "retrying faults persist");
    }

    #[test]
    fn notification_scenarios_follow_focus_categories_and_permission_kind() {
        let key = crate::runtime::SessionKey::file(std::path::PathBuf::from("/tmp/s.jsonl"));
        let toast_titles = |state: &State| -> Vec<String> {
            state
                .toasts
                .stack
                .entries()
                .iter()
                .filter_map(|entry| match &entry.options {
                    opencode_ui::toast::Shown::Status(notice) => Some(notice.title.clone()),
                    _ => None,
                })
                .collect()
        };

        // Focused active session completion: no extra alert.
        let mut state = State::default();
        state.prefs.notices = true;
        state.prefs.desktop_notifications = false;
        state.prefs.notification_sound = false;
        state.window_focused = true;
        state.window_visible = true;
        state.note_active_finished("Active");
        assert!(state.toasts.current().is_none(), "focused completion does not toast");
        // Unfocused/hidden: toast + OS/sound path (OS/sound disabled here to avoid spawning).
        state.window_focused = false;
        state.note_active_finished("Active");
        let toast = state.toasts.current().expect("unfocused completion toast");
        assert_eq!(toast.title, "Session finished");
        assert_eq!(toast.description.as_deref(), Some("Active"));

        // Category switches suppress the whole scene.
        let mut state = State::default();
        state.prefs.notices = true;
        state.prefs.desktop_notifications = false;
        state.prefs.notification_sound = false;
        state.prefs.notify_session_finished = false;
        state.window_focused = false;
        state.note_active_finished("Active");
        state.note_background_finished(&key, "Bg");
        assert!(state.toasts.current().is_none());
        state.prefs.notify_needs_input = false;
        state.note_active_input(true, "allow?");
        state.note_background_input_detail(&key, "Bg", true, "allow?");
        assert!(state.toasts.current().is_none());
        state.prefs.notify_errors = false;
        state.note_fault("boom", None);
        assert!(state.faults.iter().any(|fault| fault.message == "boom"));
        assert!(state.toasts.current().is_none());

        // Permission prompts carry the permission title and detail for active + background.
        let mut state = State::default();
        state.prefs.notices = true;
        state.prefs.desktop_notifications = false;
        state.prefs.notification_sound = false;
        state.window_focused = false;
        state.window_title = Some("Active session".into());
        state.note_active_input(true, "Allow running cargo test?");
        let toast = state.toasts.current().expect("permission toast");
        assert_eq!(toast.title, "Permission needed");
        let desc = toast.description.clone().unwrap_or_default();
        assert!(desc.contains("Active session") && desc.contains("Allow running cargo test?"), "{desc}");

        let mut state = State::default();
        state.prefs.notices = true;
        state.prefs.desktop_notifications = false;
        state.prefs.notification_sound = false;
        state.note_background_input_detail(&key, "Bg session", true, "Allow writing file?");
        let toast = state.toasts.current().expect("background permission toast");
        assert_eq!(toast.title, "Permission needed");
        assert!(toast.buttons.iter().any(|button| matches!(
            &button.action,
            Notice::OpenSession(path) if path.as_os_str() == "/tmp/s.jsonl"
        )));

        // Background fault: titled with session context, persistent when it will retry.
        let mut state = State::default();
        state.prefs.notices = true;
        state.prefs.desktop_notifications = false;
        state.prefs.notification_sound = false;
        state.note_background_fault(&key, "Bg session", "MCP closed", Some(2.0));
        assert_eq!(toast_titles(&state), vec!["Session error"]);
        let entry = state.toasts.stack.entries().last().expect("fault toast");
        assert!(matches!(entry.timer, rune_kit::ToastTimer::Forever));
        let current = state.toasts.current().expect("fault entry");
        assert!(current.persistent);
        assert_eq!(current.next.as_deref(), Some("retrying in 2s"));
    }

    #[test]
    fn clearing_faults_only_dismisses_fault_toasts() {
        let mut state = State::default();
        state.prefs.notices = true;
        state.note_fault("pi exited", Some(1.0));
        state.note_said("Reloaded", "Resources refreshed.");
        state.clear_faults();
        assert!(state.faults.is_empty());
        let titles: Vec<String> = state
            .toasts
            .stack
            .entries()
            .iter()
            .filter_map(|entry| match &entry.options {
                opencode_ui::toast::Shown::Status(notice) => Some(notice.title.clone()),
                _ => None,
            })
            .collect();
        assert!(!titles.iter().any(|title| title == "pi exited"), "fault toast dismissed: {titles:?}");
        assert!(titles.iter().any(|title| title == "Reloaded"), "unrelated toast kept: {titles:?}");
    }

    #[test]
    fn an_open_turn_that_is_evicted_is_closed_rather_than_left_dangling() {
        let mut state = State::default();
        fill(&mut state, MAX_MESSAGES + EVICT_SLACK);
        state.open_reply = Some(0);
        fill(&mut state, EVICT_SLACK);
        state.enforce_budget();
        assert_eq!(state.open_reply, None);
    }

    #[test]
    fn text_changes_do_not_restructure_the_projection() {
        let mut state = State::default();
        state.begin_assistant();
        let structural = state.transcript.structural_rev();
        for word in ["a", "b", "c"] {
            state.append_delta(0, 0, false, word);
        }
        assert_eq!(
            state.transcript.structural_rev(),
            structural,
            "a streamed word must not re-project the transcript"
        );
        assert!(state.rows_version > 1, "but it must still invalidate the view");
    }
}
