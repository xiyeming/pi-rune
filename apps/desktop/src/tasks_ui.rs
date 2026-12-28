//! The Run tab: lists Zed / VS Code / Makefile / custom tasks, runs them with merged project +
//! task environment variables, shows live output, and edits custom tasks.

use std::io::BufRead;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use opencode_ui::dialog::DialogSize;
use opencode_ui::palette::Pal;
use opencode_ui::style::{UI, UI_MED};
use opencode_ui::widgets::{BODY, Fit, LABEL, button, sized_modal};
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};

use crate::state::State;
use crate::tasks::{self, Task};

#[derive(Default)]
pub struct TasksState {
    pub filter: TextEdit,
    pub all: Vec<Task>,
    pub custom: tasks::CustomTasks,
    pub loaded_cwd: Option<String>,
    pub runs: Vec<RunningTask>,
    pub next_run_id: u64,
    pub history: std::collections::HashMap<String, TaskHistory>,
    pub expanded_log: Option<String>,
    pub log_modal: Option<String>,
    pub editor: Option<TaskEditor>,
    pub env_editor: bool,
    pub env_rows: Vec<EnvRow>,
    pub show_log: bool,
    /// Whether the active-runs strip shows its rows (header can fold it to one line).
    pub runs_collapsed: bool,
    pub source_filter: Option<tasks::TaskSource>,
    /// Selected tag filters (case-insensitive, AND semantics: a task must carry every selected tag).
    pub tag_filters: Vec<String>,
    pub sort_by_source: bool,
    /// Tag-manager modal (preset tag library) and its new-tag input.
    pub tag_editor: bool,
    pub tag_new: TextEdit,
    /// Start instant of the refresh-button spin/toast feedback while a reload is animating.
    pub reload_spin_start: Option<std::time::Instant>,
    /// Run ids whose finished transition already produced a notification (once per run, never
    /// again on later polls even if another run with the same label is still listed).
    pub notified_runs: std::collections::HashSet<u64>,
}

#[derive(Clone)]
pub struct TaskHistory {
    pub status: RunStatus,
    pub last_line: String,
    pub output: Arc<Mutex<Vec<String>>>,
    pub command_line: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunStatus {
    Running,
    Succeeded,
    Failed,
}

pub struct TaskEditor {
    pub editing_label: Option<String>,
    pub source: tasks::TaskSource,
    pub label: TextEdit,
    pub command: TextEdit,
    pub args: TextEdit,
    pub cwd: TextEdit,
    pub tags: TextEdit,
    pub env_rows: Vec<EnvRow>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct EnvRow {
    pub key: TextEdit,
    pub value: TextEdit,
}

fn env_rows_from(map: &std::collections::BTreeMap<String, String>) -> Vec<EnvRow> {
    let mut rows: Vec<EnvRow> = map
        .iter()
        .map(|(k, v)| EnvRow { key: TextEdit::new(k), value: TextEdit::new(v) })
        .collect();
    if rows.is_empty() {
        rows.push(EnvRow::default());
    }
    rows
}

fn rows_to_env(rows: &[EnvRow]) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut out = std::collections::BTreeMap::new();
    for (idx, row) in rows.iter().enumerate() {
        let k = row.key.text.trim();
        let v = row.value.text.trim();
        if k.is_empty() && v.is_empty() {
            continue;
        }
        if k.is_empty() {
            return Err(format!("Row {}: key is required", idx + 1));
        }
        out.insert(k.to_owned(), v.to_owned());
    }
    Ok(out)
}

fn boxed_field(edit: &TextEdit, key: &str, hint: &str, p: &Pal, on_edit: impl Fn(&mut State) -> Option<&mut TextEdit> + 'static) -> El {
    col()
        .key(key)
        .w_full()
        .shrink()
        .min_w(0.0)
        .radius(6.0)
        .fill(p.layer1)
        .border(1.0, p.border)
        .px(8.0)
        .py(4.0)
        .child(
            opencode_ui::style::field(edit, BODY)
                .key(format!("{key}-input"))
                .w_full()
                .color(p.text)
                .caret(p.text, p.selection)
                .placeholder(hint.to_owned(), p.faint)
                .wrap()
                .wrap_anywhere()
                .on_edit_opt(on_edit),
        )
}

pub struct RunningTask {
    pub run_id: u64,
    pub id: String,
    pub label: String,
    pub command_line: String,
    pub output: Arc<Mutex<Vec<String>>>,
    pub child: Arc<Mutex<Option<std::process::Child>>>,
    /// Present when the task runs in its own pseudo-terminal (enables attaching a real terminal tab).
    pub pty: Option<Arc<crate::pty::Pty>>,
    pub pty_pid: Option<u32>,
    pub pty_taken: Arc<AtomicBool>,
    pub done: Arc<AtomicBool>,
    pub ok: Arc<AtomicBool>,
    /// Set when the user explicitly stopped this run (not a task failure).
    pub stopped: Arc<AtomicBool>,
}

impl TasksState {
    pub fn ensure(&mut self, cwd: Option<&str>) {
        if self.loaded_cwd.as_deref() == cwd {
            return;
        }
        if let Some(root) = cwd.map(std::path::PathBuf::from) {
            let (all, custom) = tasks::load_all(&root);
            self.all = all;
            self.custom = custom;
        } else {
            self.all.clear();
            self.custom = tasks::CustomTasks::default();
        }
        self.loaded_cwd = cwd.map(str::to_owned);
    }
}

/// How long the refresh icon spins after a click.
const RELOAD_SPIN: std::time::Duration = std::time::Duration::from_millis(650);

/// Eased rotation angle for the refresh icon (0 when idle, 2π after one turn).
pub fn reload_spin_angle(state: &State) -> f32 {
    let Some(start) = state.tasks.reload_spin_start else { return 0.0 };
    let p = (start.elapsed().as_secs_f32() / RELOAD_SPIN.as_secs_f32()).clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - p).powi(3);
    std::f32::consts::TAU * eased
}

/// Advances/expires the refresh-button animation; keeps a short frame loop alive while spinning.
pub fn poll(state: &mut State, tx: &mut Tx) -> bool {
    let Some(start) = state.tasks.reload_spin_start else { return false };
    if start.elapsed() < RELOAD_SPIN {
        tx.wake_after(std::time::Duration::from_millis(16));
        true
    } else {
        state.tasks.reload_spin_start = None;
        state.touch_chrome();
        true
    }
}

pub fn reload(state: &mut State) {
    if let Some(root) = state.cwd.as_deref().map(std::path::PathBuf::from) {
        let (all, custom) = tasks::load_all(&root);
        state.tasks.all = all;
        state.tasks.custom = custom;
    }
    let all_tags: Vec<String> = state.tasks.all.iter().flat_map(|t| t.tags.clone()).collect();
    state
        .tasks
        .tag_filters
        .retain(|selected| all_tags.iter().any(|tag| tag.eq_ignore_ascii_case(selected)));
}

/// Whether `tag` is one of the active tag filters.
pub fn tag_filter_selected(state: &State, tag: &str) -> bool {
    state
        .tasks
        .tag_filters
        .iter()
        .any(|selected| selected.eq_ignore_ascii_case(tag))
}

/// Adds/removes a tag from the active multi-select filter (AND semantics).
pub fn toggle_tag_filter(state: &mut State, tag: &str) {
    if let Some(at) = state
        .tasks
        .tag_filters
        .iter()
        .position(|selected| selected.eq_ignore_ascii_case(tag))
    {
        state.tasks.tag_filters.remove(at);
    } else {
        state.tasks.tag_filters.push(tag.to_owned());
    }
    state.touch_chrome();
}

pub fn clear_tag_filters(state: &mut State) {
    state.tasks.tag_filters.clear();
    state.touch_chrome();
}

/// All known tags for the project: preset library plus tags carried by any task, sorted
/// case-insensitively and deduplicated.
pub fn known_tags(state: &State) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in &state.tasks.custom.tags {
        if !tags.iter().any(|existing| existing.eq_ignore_ascii_case(tag)) {
            tags.push(tag.clone());
        }
    }
    for task in &state.tasks.all {
        for tag in &task.tags {
            if !tags.iter().any(|existing| existing.eq_ignore_ascii_case(tag)) {
                tags.push(tag.clone());
            }
        }
    }
    tags.sort_by_key(|tag| tag.to_lowercase());
    tags
}

/// The Run-panel task list after applying the text query, source filter, tag filter and sort.
pub fn filtered_tasks(state: &State) -> Vec<Task> {
    let ts = &state.tasks;
    let query = ts.filter.text.trim().to_lowercase();
    let mut visible: Vec<Task> = ts
        .all
        .iter()
        .filter(|t| ts.source_filter.is_none_or(|src| t.source == src))
        .filter(|t| {
            // Multi-select tags are AND: the task must contain every selected tag.
            ts.tag_filters
                .iter()
                .all(|tag| t.tags.iter().any(|candidate| candidate.eq_ignore_ascii_case(tag)))
        })
        .filter(|t| {
            query.is_empty()
                || t.label.to_lowercase().contains(&query)
                || t.command.to_lowercase().contains(&query)
                || t.tags.iter().any(|tag| tag.to_lowercase().contains(&query))
        })
        .cloned()
        .collect();
    if ts.sort_by_source {
        visible.sort_by_key(|t| (t.source as u8, t.label.to_lowercase()));
    } else {
        visible.sort_by_key(|t| t.label.to_lowercase());
    }
    visible
}

/// Starts every task in the current filtered result, skipping tasks already running.
pub fn run_all_filtered(state: &mut State) {
    let tasks = filtered_tasks(state);
    let running: std::collections::HashSet<String> = state
        .tasks
        .runs
        .iter()
        .filter(|r| !r.done.load(Ordering::Relaxed))
        .map(|r| r.label.to_lowercase())
        .collect();
    let mut started = 0usize;
    for task in tasks {
        if running.contains(&task.label.to_lowercase()) {
            continue;
        }
        spawn_task(state, &task, false);
        started += 1;
    }
    if started > 0 {
        state.note_said("Started tasks", started.to_string());
    } else {
        state.note_said("No tasks started", "every matching task is already running");
    }
    state.touch_chrome();
}

/// Asks before deleting the current filtered result. Custom tasks are removed from
/// `.pi-rune/tasks.json`, Zed/VS Code tasks from their own `tasks.json`; Makefile targets are
/// derived from the Makefile and stay untouched.
pub fn request_delete_filtered(state: &mut State) {
    let labels: Vec<String> = filtered_tasks(state)
        .into_iter()
        .filter(|t| matches!(t.source, tasks::TaskSource::Custom | tasks::TaskSource::Zed | tasks::TaskSource::VsCode))
        .map(|t| t.label)
        .collect();
    if labels.is_empty() {
        state.note_said("No deletable tasks in the filtered result", "Makefile targets are edited in the Makefile directly");
        return;
    }
    state.confirm = Some(crate::state::Confirm {
        title: "Delete filtered tasks?".to_owned(),
        subject: format!("{} {}", labels.len(), crate::i18n::t("tasks")),
        detail: String::new(),
        note: "Custom tasks are removed from .pi-rune/tasks.json; Zed / VS Code tasks are removed from their tasks.json. Makefile targets stay untouched.".to_owned(),
        ok: "Delete all".to_owned(),
        danger: true,
        action: crate::state::ConfirmAction::DeleteTasks(labels),
    });
    state.touch_chrome();
}

pub fn delete_many(state: &mut State, labels: &[String]) {
    if labels.is_empty() {
        return;
    }
    let mut removed = 0usize;
    let root = state.cwd.as_deref().map(std::path::PathBuf::from);
    if let Some(root) = root.as_deref() {
        for source in [tasks::TaskSource::Zed, tasks::TaskSource::VsCode] {
            match tasks::delete_external_tasks(root, source, labels) {
                Ok(count) => removed += count,
                Err(err) => state.note_fault(format!("could not update tasks.json: {err}"), None),
            }
        }
    }
    let before = state.tasks.custom.tasks.len();
    state.custom_tasks_mut().tasks.retain(|t| !labels.iter().any(|label| label == &t.label));
    removed += before.saturating_sub(state.tasks.custom.tasks.len());
    if save_custom_tasks(state) || removed > 0 {
        reload(state);
    }
    if removed > 0 {
        state.note_said("Tasks deleted", removed.to_string());
    }
    state.touch_chrome();
}

/// Saves `.pi-rune/tasks.json` and reloads all task sources without showing a toast.
fn save_custom_tasks(state: &mut State) -> bool {
    let Some(root) = state.cwd.as_deref().map(std::path::PathBuf::from) else {
        state.touch_chrome();
        return false;
    };
    match tasks::save_custom(&root, &state.tasks.custom) {
        Ok(()) => {
            reload(state);
            state.touch_chrome();
            true
        }
        Err(err) => {
            state.note_fault(err, None);
            state.touch_chrome();
            false
        }
    }
}

fn add_preset_tags(state: &mut State, new_tags: Vec<String>) {
    let merged = tasks::normalize_tags(state.tasks.custom.tags.clone().into_iter().chain(new_tags));
    if merged == state.tasks.custom.tags {
        return;
    }
    state.tasks.custom.tags = merged;
    save_custom_tasks(state);
}

fn remove_tag_everywhere(state: &mut State, tag: &str) {
    state.tasks.custom.tags.retain(|existing| !existing.eq_ignore_ascii_case(tag));
    for task in &mut state.tasks.custom.tasks {
        task.tags.retain(|existing| !existing.eq_ignore_ascii_case(tag));
    }
    state
        .tasks
        .tag_filters
        .retain(|current| !current.eq_ignore_ascii_case(tag));
    save_custom_tasks(state);
}

fn editor_tag_list(editor: &TaskEditor) -> Vec<String> {
    tasks::parse_tag_input(&editor.tags.text)
}

fn set_editor_tags(state: &mut State, tags: Vec<String>) {
    if let Some(editor) = state.tasks.editor.as_mut() {
        editor.tags = TextEdit::new(tasks::normalize_tags(tags).join(", "));
        state.touch_chrome();
    }
}

fn toggle_editor_tag(state: &mut State, tag: &str) {
    let Some(editor) = state.tasks.editor.as_ref() else { return };
    let mut tags = editor_tag_list(editor);
    if let Some(at) = tags.iter().position(|existing| existing.eq_ignore_ascii_case(tag)) {
        tags.remove(at);
    } else {
        tags.push(tag.to_owned());
    }
    set_editor_tags(state, tags);
}

fn remove_editor_tag(state: &mut State, tag: &str) {
    let Some(editor) = state.tasks.editor.as_ref() else { return };
    let mut tags = editor_tag_list(editor);
    tags.retain(|existing| !existing.eq_ignore_ascii_case(tag));
    set_editor_tags(state, tags);
}

fn quote(arg: &str) -> String {
    if cfg!(windows) {
        if arg.contains(' ') { format!("\"{arg}\"") } else { arg.to_owned() }
    } else if arg.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '=' | ':' | ',')) {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

pub fn run(state: &mut State, task: &Task) {
    spawn_task(state, task, true);
}

pub fn spawn_task(state: &mut State, task: &Task, announce: bool) {
    let Some(root) = state.cwd.as_deref().map(std::path::PathBuf::from) else { return };
    // Resolve the task environment first (including .env + project/task references) so
    // command, args and cwd can also reference those resolved variables.
    let envs = tasks::resolve_env(&root, &state.tasks.custom.env, &task.env);
    let cwd_expanded = task.cwd.as_deref().map(|cwd| tasks::expand_vars_with(cwd, &root, &envs));
    let workdir = tasks::resolve_cwd(&root, cwd_expanded.as_deref());
    if !workdir.is_dir() {
        state.note_fault(format!("Working directory does not exist: {}", workdir.display()), None);
        return;
    }
    let command = tasks::expand_vars_with(&task.command, &root, &envs);
    let args: Vec<String> = task.args.iter().map(|a| tasks::expand_vars_with(a, &root, &envs)).collect();
    let cmd_line = format!("{} {}", command, args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" "));

    // Preferred: run inside a real PTY so the task has a live terminal we can attach to, with
    // colour/progress/TUI behaviour matching an interactive shell. Fall back to pipes if PTY fails.
    let (prog, prog_args) = if cfg!(windows) {
        ("cmd".to_owned(), vec!["/C".to_owned(), cmd_line.clone()])
    } else {
        ("sh".to_owned(), vec!["-c".to_owned(), cmd_line.clone()])
    };
    let waker = state.pi_waker.clone().unwrap_or_else(|| Arc::new(|| {}));
    match crate::pty::Pty::spawn_command_with_env(&prog, &prog_args, Some(&workdir), &envs, 120, 32, (8, 18), waker) {
        Ok(pty) => {
            let pty = Arc::new(pty);
            let pty_pid = pty.process_id();
            let output = Arc::new(Mutex::new(vec![format!("$ {} {}", task.command, task.args.join(" "))]));
            let done = Arc::new(AtomicBool::new(false));
            let ok = Arc::new(AtomicBool::new(false));
            let stopped = Arc::new(AtomicBool::new(false));

            // One dedicated background thread consumes this run's log subscription and watches
            // the child exit status. Independent of UI ticks and of any attached terminal tab.
            let log_pty = pty.clone();
            let sub = pty.subscribe(false);
            let (t_out, t_done, t_ok, t_stopped) = (output.clone(), done.clone(), ok.clone(), stopped.clone());
            std::thread::Builder::new().name("task-pty-monitor".into()).spawn(move || {
                let mut parser = TaskLogParser::default();
                let mut eof_since: Option<std::time::Instant> = None;
                loop {
                    let bytes = sub.take_output();
                    if !bytes.is_empty() {
                        parser.feed(&bytes, &t_out);
                        continue;
                    }
                    let exit_code = log_pty.try_exit_code();
                    let timed_out_eof = if !log_pty.alive() {
                        let since = eof_since.get_or_insert_with(std::time::Instant::now);
                        since.elapsed() >= std::time::Duration::from_secs(3)
                    } else {
                        eof_since = None;
                        false
                    };
                    if let Some(code) = exit_code.or_else(|| timed_out_eof.then_some(1)) {
                        // Drain trailing bytes still on the way from the PTY reader thread.
                        for _ in 0..20 {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                            let tail = sub.take_output();
                            if tail.is_empty() {
                                break;
                            }
                            parser.feed(&tail, &t_out);
                        }
                        parser.finish(&t_out);
                        if !t_stopped.load(Ordering::Relaxed) {
                            t_ok.store(code == 0, Ordering::Relaxed);
                        }
                        t_done.store(true, Ordering::Relaxed);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(12));
                }
            }).ok();

            state.tasks.history.insert(task.label.clone(), TaskHistory {
                status: RunStatus::Running,
                last_line: "Starting…".into(),
                output: output.clone(),
                command_line: cmd_line.clone(),
            });
            let run_id = state.tasks.next_run_id;
            state.tasks.next_run_id += 1;
            state.tasks.runs.push(RunningTask {
                run_id,
                id: task.id.clone(),
                label: task.label.clone(),
                command_line: cmd_line,
                output,
                child: Arc::new(Mutex::new(None)),
                pty: Some(pty),
                pty_pid,
                pty_taken: Arc::new(AtomicBool::new(false)),
                done,
                ok,
                stopped,
            });
            if announce {
                state.note_said("Task started", task.label.clone());
            }
            state.touch_chrome();
            return;
        }
        Err(err) => {
            eprintln!("[tasks] PTY spawn failed ({err}); falling back to piped stdio for {}", task.label);
        }
    }

    spawn_task_piped(state, task, &workdir, &envs, &command, &args, cmd_line, announce);
}

#[allow(clippy::too_many_arguments)]
fn spawn_task_piped(
    state: &mut State,
    task: &Task,
    workdir: &std::path::Path,
    envs: &std::collections::BTreeMap<String, String>,
    command: &str,
    args: &[String],
    cmd_line: String,
    announce: bool,
) {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(format!("{} {}", command, args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")));
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(format!("{} {}", command, args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")));
        c
    };
    cmd.current_dir(workdir).envs(envs).stdout(Stdio::piped()).stderr(Stdio::piped());

    match cmd.spawn() {
        Ok(mut child) => {
            let output = Arc::new(Mutex::new(vec![format!("$ {} {}", task.command, task.args.join(" "))]));
            let done = Arc::new(AtomicBool::new(false));
            let ok = Arc::new(AtomicBool::new(false));
            if let Some(stdout) = child.stdout.take() {
                let out = output.clone();
                std::thread::spawn(move || {
                    for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
                        let mut guard = out.lock().unwrap_or_else(|e| e.into_inner());
                        if guard.len() > 500 { guard.drain(..100); }
                        guard.push(line);
                    }
                });
            }
            if let Some(stderr) = child.stderr.take() {
                let out = output.clone();
                std::thread::spawn(move || {
                    for line in std::io::BufReader::new(stderr).lines().map_while(Result::ok) {
                        let mut guard = out.lock().unwrap_or_else(|e| e.into_inner());
                        if guard.len() > 500 { guard.drain(..100); }
                        guard.push(line);
                    }
                });
            }
            let handle = Arc::new(Mutex::new(Some(child)));
            let wait_handle = handle.clone();
            let (wait_done, wait_ok) = (done.clone(), ok.clone());
            // Poll try_wait under a short lock. Taking the Child and holding the mutex across
            // wait() deadlocks stop(): the UI thread blocks on the same mutex while the waiter
            // waits for a long-running Gradle/Java child that only stop() can kill.
            std::thread::spawn(move || loop {
                {
                    let mut guard = wait_handle.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(c) = guard.as_mut() else {
                        // stop() took ownership and owns the done/ok flags.
                        return;
                    };
                    match c.try_wait() {
                        Ok(Some(status)) => {
                            wait_ok.store(status.success(), Ordering::Relaxed);
                            wait_done.store(true, Ordering::Relaxed);
                            *guard = None;
                            return;
                        }
                        Ok(None) => {}
                        Err(_) => {
                            wait_ok.store(false, Ordering::Relaxed);
                            wait_done.store(true, Ordering::Relaxed);
                            *guard = None;
                            return;
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            });
            state.tasks.history.insert(task.label.clone(), TaskHistory {
                status: RunStatus::Running,
                last_line: "Starting…".into(),
                output: output.clone(),
                command_line: cmd_line.clone(),
            });
            let run_id = state.tasks.next_run_id;
            state.tasks.next_run_id += 1;
            state.tasks.runs.push(RunningTask {
                run_id,
                id: task.id.clone(),
                command_line: cmd_line,
                label: task.label.clone(),
                output,
                child: handle,
                pty: None,
                pty_pid: None,
                pty_taken: Arc::new(AtomicBool::new(false)),
                done,
                ok,
                stopped: Arc::new(AtomicBool::new(false)),
            });
            if announce {
                state.note_said("Task started", task.label.clone());
            }
        }
        Err(err) => state.note_fault(format!("spawn: {err}"), None),
    }
    state.touch_chrome();
}

/// Incremental ANSI-stripping line assembler for PTY task output: strips CSI/OSC/escape sequences,
/// treats `\r\n` as a single line break, and lets standalone `\r` overwrite the live last line so
/// progress bars update in place instead of flooding history.
#[derive(Default)]
pub(crate) struct TaskLogParser {
    cur: Vec<u8>,
    esc: u8, // 0 normal, 1 after ESC, 2 CSI, 3 OSC, 4 intermediate escape, 5 OSC after ESC
    cr_pending: bool,
    live_written: bool,
}

impl TaskLogParser {
    fn push_line_text(output: &Arc<Mutex<Vec<String>>>, live_written: bool, text: String) {
        let mut guard = output.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() > 500 {
            guard.drain(..100);
        }
        if live_written
            && let Some(last) = guard.last_mut()
        {
            *last = text;
            return;
        }
        guard.push(text);
    }

    pub(crate) fn feed(&mut self, bytes: &[u8], output: &Arc<Mutex<Vec<String>>>) {
        for &b in bytes {
            if self.esc != 0 {
                self.esc = match self.esc {
                    1 => match b {
                        b'[' => 2,
                        b']' => 3,
                        b'(' | b')' | b'#' | b'%' | b'*' | b'+' => 4,
                        _ => 0,
                    },
                    2 => if (0x40..=0x7e).contains(&b) { 0 } else { 2 },
                    3 => if b == 0x07 { 0 } else if b == 0x1b { 5 } else { 3 },
                    4 => 0,
                    5 => if b == b'\\' || b == 0x07 { 0 } else { 3 },
                    _ => 0,
                };
                continue;
            }
            match b {
                0x1b => {
                    self.esc = 1;
                    self.cr_pending = false;
                }
                b'\r' => {
                    self.cr_pending = true;
                }
                b'\n' => {
                    self.cr_pending = false;
                    let text = String::from_utf8_lossy(&self.cur).trim_end_matches('\r').to_owned();
                    Self::push_line_text(output, self.live_written, text);
                    self.cur.clear();
                    self.live_written = false;
                }
                _ => {
                    if self.cr_pending {
                        // Standalone CR: overwrite the SAME live last line in `output` with the new text.
                        self.cur.clear();
                        self.cr_pending = false;
                    }
                    self.cur.push(b);
                    let text = String::from_utf8_lossy(&self.cur).to_string();
                    Self::push_line_text(output, self.live_written, text);
                    self.live_written = true;
                }
            }
        }
    }

    pub(crate) fn finish(&mut self, output: &Arc<Mutex<Vec<String>>>) {
        if !self.cur.is_empty() {
            let text = String::from_utf8_lossy(&self.cur).trim_end_matches('\r').to_owned();
            Self::push_line_text(output, self.live_written, text);
        }
        self.cur.clear();
        self.live_written = false;
    }
}

pub fn request_stop(state: &mut State, run_id: u64) {
    if let Some(running) = state.tasks.runs.iter().find(|r| r.run_id == run_id && !r.done.load(Ordering::Relaxed)) {
        state.confirm = Some(crate::state::Confirm {
            title: "Stop the running task?".to_owned(),
            subject: running.label.clone(),
            detail: String::new(),
            note: "The task's child process will be terminated.".to_owned(),
            ok: "Stop task".to_owned(),
            danger: true,
            action: crate::state::ConfirmAction::StopTask(run_id),
        });
        state.touch_chrome();
    }
}

/// Terminates `pid`'s process tree (build wrappers often leave Java/Node grandchildren behind).
#[cfg(windows)]
fn kill_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(windows))]
fn kill_tree(pid: u32) {
    let descendants = descendants_of(pid);
    for child in descendants.iter().rev() {
        let _ = Command::new("kill").arg("-TERM").arg(child.to_string()).status();
    }
    // The direct child is killed by the caller; give descendants a moment to exit, then force
    // any survivors so a stopped bootRun cannot keep its port or pipes.
    std::thread::sleep(std::time::Duration::from_millis(150));
    for child in descendants.iter().rev() {
        let _ = Command::new("kill").arg("-KILL").arg(child.to_string()).status();
    }
}

#[cfg(not(windows))]
pub(crate) fn descendants_of(pid: u32) -> Vec<u32> {
    let Ok(output) = Command::new("ps").args(["-eo", "pid=,ppid="]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut pairs = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(child), Some(parent)) = (parts.next(), parts.next()) else { continue };
        let (Ok(child), Ok(parent)) = (child.parse::<u32>(), parent.parse::<u32>()) else { continue };
        pairs.push((child, parent));
    }
    let mut out = Vec::new();
    let mut frontier = vec![pid];
    while let Some(parent) = frontier.pop() {
        for &(child, ppid) in &pairs {
            if ppid == parent && !out.contains(&child) {
                out.push(child);
                frontier.push(child);
            }
        }
    }
    out
}

/// Takes ownership of terminating a run's process tree (works for both pipe and PTY tasks).
/// Returns a job closure to execute off the UI thread, or `None` if nothing remains to kill.
fn take_kill_job(run: &RunningTask) -> Option<Box<dyn FnOnce() + Send>> {
    if let Some(pty) = &run.pty {
        if run.pty_taken.swap(true, Ordering::Relaxed) {
            return None;
        }
        let pty = pty.clone();
        let pid = run.pty_pid;
        return Some(Box::new(move || {
            if let Some(pid) = pid {
                kill_tree(pid);
            }
            pty.kill_child();
        }));
    }
    let child = run.child.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    let pid = child.id();
    Some(Box::new(move || {
        kill_tree(pid);
        let mut child = child;
        let _ = child.kill();
        let _ = child.wait();
    }))
}

pub fn stop(state: &mut State, run_id: u64) {
    let handle = state
        .tasks
        .runs
        .iter()
        .find(|r| r.run_id == run_id)
        .map(|r| (r, r.ok.clone(), r.done.clone(), r.stopped.clone(), r.label.clone()))
        .map(|(r, ok, done, stopped, label)| (take_kill_job(r), ok, done, stopped, label));
    if let Some((job, ok, done, stopped, label)) = handle {
        stopped.store(true, Ordering::Relaxed);
        if let Some(job) = job {
            std::thread::spawn(move || {
                job();
                ok.store(false, Ordering::Relaxed);
                done.store(true, Ordering::Relaxed);
            });
        } else {
            ok.store(false, Ordering::Relaxed);
            done.store(true, Ordering::Relaxed);
        }
        state.note_said("Task stopped", label);
    }
    state.touch_chrome();
}

pub fn restart(state: &mut State, run_id: u64) {
    let Some((task_id, label)) = state
        .tasks
        .runs
        .iter()
        .find(|r| r.run_id == run_id && !r.done.load(Ordering::Relaxed))
        .map(|r| (r.id.clone(), r.label.clone()))
    else {
        return;
    };
    let Some(task) = state
        .tasks
        .all
        .iter()
        .find(|t| t.id == task_id || t.label == label)
        .cloned()
    else {
        state.note_fault(format!("No definition found for: {label}"), None);
        return;
    };
    if let Some(run) = state.tasks.runs.iter().find(|r| r.run_id == run_id)
        && let Some(job) = take_kill_job(run)
    {
        std::thread::spawn(job);
    }
    state.tasks.runs.retain(|r| r.run_id != run_id);
    spawn_task(state, &task, false);
    state.note_said("Task restarted", label);
    state.touch_chrome();
}

/// Terminates every running task tree when the window closes. Runs synchronously (in parallel
/// threads joined here) so the process exit cannot orphan Gradle/Java/Node children.
pub fn shutdown(state: &mut State) {
    let mut workers = Vec::new();
    for run in state.tasks.runs.iter() {
        if run.done.load(Ordering::Relaxed) {
            continue;
        }
        if let Some(job) = take_kill_job(run) {
            workers.push(std::thread::spawn(job));
        }
        run.stopped.store(true, Ordering::Relaxed);
        run.ok.store(false, Ordering::Relaxed);
        run.done.store(true, Ordering::Relaxed);
    }
    for worker in workers {
        let _ = worker.join();
    }
}

pub fn request_stop_all(state: &mut State) {
    let active = state.tasks.runs.iter().filter(|r| !r.done.load(Ordering::Relaxed)).count();
    if active == 0 {
        return;
    }
    state.confirm = Some(crate::state::Confirm {
        title: "Stop all running tasks?".to_owned(),
        subject: format!("{active} {}", crate::i18n::t("running tasks")),
        detail: String::new(),
        note: "All running tasks and their child processes will be terminated.".to_owned(),
        ok: "Stop all".to_owned(),
        danger: true,
        action: crate::state::ConfirmAction::StopAllTasks,
    });
    state.touch_chrome();
}

pub fn stop_all(state: &mut State) {
    let mut stopped = 0usize;
    for run in state.tasks.runs.iter() {
        if run.done.load(Ordering::Relaxed) {
            continue;
        }
        run.stopped.store(true, Ordering::Relaxed);
        if let Some(job) = take_kill_job(run) {
            let (ok, done) = (run.ok.clone(), run.done.clone());
            std::thread::spawn(move || {
                job();
                ok.store(false, Ordering::Relaxed);
                done.store(true, Ordering::Relaxed);
            });
        } else {
            run.ok.store(false, Ordering::Relaxed);
            run.done.store(true, Ordering::Relaxed);
        }
        stopped += 1;
    }
    if stopped > 0 {
        state.note_said("Stopped all tasks", format!("{stopped}"));
    }
    state.touch_chrome();
}

pub fn request_restart_all(state: &mut State) {
    let active = state.tasks.runs.iter().filter(|r| !r.done.load(Ordering::Relaxed)).count();
    if active == 0 {
        return;
    }
    state.confirm = Some(crate::state::Confirm {
        title: "Restart all running tasks?".to_owned(),
        subject: format!("{active} {}", crate::i18n::t("running tasks")),
        detail: String::new(),
        note: "All running tasks will be stopped and started again.".to_owned(),
        ok: "Restart all".to_owned(),
        danger: true,
        action: crate::state::ConfirmAction::RestartAllTasks,
    });
    state.touch_chrome();
}

pub fn restart_all(state: &mut State) {
    let active: Vec<(String, String)> = state
        .tasks
        .runs
        .iter()
        .filter(|r| !r.done.load(Ordering::Relaxed))
        .map(|r| (r.id.clone(), r.label.clone()))
        .collect();
    if active.is_empty() {
        return;
    }
    let mut defs: Vec<Task> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut missing = Vec::new();
    for (id, label) in &active {
        match state.tasks.all.iter().find(|t| &t.id == id || &t.label == label) {
            Some(task) if seen.insert(task.id.clone()) => defs.push(task.clone()),
            Some(_) => {}
            None => missing.push(label.clone()),
        }
    }
    for run in state.tasks.runs.iter() {
        if run.done.load(Ordering::Relaxed) {
            continue;
        }
        if let Some(job) = take_kill_job(run) {
            std::thread::spawn(job);
        }
    }
    let active_ids: std::collections::HashSet<u64> = state
        .tasks
        .runs
        .iter()
        .filter(|r| !r.done.load(Ordering::Relaxed))
        .map(|r| r.run_id)
        .collect();
    state.tasks.runs.retain(|r| !active_ids.contains(&r.run_id));
    let restarted = defs.len();
    for task in &defs {
        spawn_task(state, task, false);
    }
    if restarted > 0 {
        state.note_said("Restarted all tasks", format!("{restarted}"));
    }
    if !missing.is_empty() {
        state.note_fault(format!("No definition found for: {}", missing.join(", ")), None);
    }
    state.touch_chrome();
}

fn open_editor(state: &mut State, task: Option<&Task>) {
    state.tasks.editor = Some(match task {
        Some(t) => TaskEditor {
            editing_label: Some(t.label.clone()),
            source: t.source,
            label: TextEdit::new(&t.label),
            command: TextEdit::new(&t.command),
            args: TextEdit::new(t.args.join(" ")),
            cwd: TextEdit::new(t.cwd.as_deref().unwrap_or("")),
            tags: TextEdit::new(t.tags.join(", ")),
            env_rows: env_rows_from(&t.env),
            error: None,
        },
        None => TaskEditor {
            editing_label: None,
            source: tasks::TaskSource::Custom,
            label: TextEdit::default(),
            command: TextEdit::default(),
            args: TextEdit::default(),
            cwd: TextEdit::default(),
            tags: TextEdit::default(),
            env_rows: vec![EnvRow::default()],
            error: None,
        },
    });
    state.touch_chrome();
}

fn save_editor(state: &mut State) {
    let Some(editor) = state.tasks.editor.take() else { return };
    let label = editor.label.text.trim().to_owned();
    let command = editor.command.text.trim().to_owned();
    if label.is_empty() || command.is_empty() {
        state.tasks.editor = Some(TaskEditor { error: Some("Label and command are required.".into()), ..editor });
        state.touch_chrome();
        return;
    }
    let env = match rows_to_env(&editor.env_rows) {
        Ok(env) => env,
        Err(err) => {
            state.tasks.editor = Some(TaskEditor { error: Some(err), ..editor });
            state.touch_chrome();
            return;
        }
    };
    let task = Task {
        id: format!("custom:{label}"),
        label: label.clone(),
        command,
        args: editor.args.text.split_whitespace().map(str::to_owned).collect(),
        cwd: (!editor.cwd.text.trim().is_empty()).then(|| editor.cwd.text.trim().to_owned()),
        env,
        tags: tasks::parse_tag_input(&editor.tags.text),
        source: tasks::TaskSource::Custom,
    };
    if matches!(editor.source, tasks::TaskSource::Zed | tasks::TaskSource::VsCode)
        && let (Some(root), Some(original)) = (state.cwd.as_deref().map(std::path::PathBuf::from), editor.editing_label.as_deref())
    {
        if let Err(err) = tasks::update_external_task(&root, editor.source, original, &task) {
            state.note_fault(err, None);
            return;
        }
        reload(state);
        state.note_said("Task saved", label);
        state.touch_chrome();
        return;
    }
    // Custom and Makefile tasks live in .pi-rune/tasks.json (Makefile edits become an override).
    // Any newly typed tag becomes part of the preset tag library so it is selectable next time.
    let preset = tasks::normalize_tags(
        state
            .tasks
            .custom
            .tags
            .clone()
            .into_iter()
            .chain(task.tags.clone()),
    );
    state.custom_tasks_mut().tags = preset;
    state.custom_tasks_mut().tasks.retain(|t| t.label != label && editor.editing_label.as_deref() != Some(t.label.as_str()));
    let saved_label = task.label.clone();
    state.custom_tasks_mut().tasks.push(task);
    if save_custom_tasks(state) {
        state.note_said("Task saved", saved_label);
    }
}

/// Deletes one task from the file that defines it. External JSON tasks are removed from
/// `.zed/tasks.json` / `.vscode/tasks.json`; custom tasks from `.pi-rune/tasks.json`.
pub fn delete(state: &mut State, label: &str, source: tasks::TaskSource) {
    let mut removed = false;
    match source {
        tasks::TaskSource::Custom => {
            let before = state.tasks.custom.tasks.len();
            state.custom_tasks_mut().tasks.retain(|t| t.label != label);
            removed = state.tasks.custom.tasks.len() < before;
            if removed || !label.is_empty() {
                save_custom_tasks(state);
            }
        }
        tasks::TaskSource::Zed | tasks::TaskSource::VsCode => {
            if let Some(root) = state.cwd.as_deref().map(std::path::PathBuf::from) {
                match tasks::delete_external_tasks(&root, source, &[label.to_owned()]) {
                    Ok(count) => {
                        removed = count > 0;
                        reload(state);
                        state.touch_chrome();
                    }
                    Err(err) => state.note_fault(err, None),
                }
            }
        }
        tasks::TaskSource::Makefile => {
            state.note_said("No deletable tasks in the filtered result", "Makefile targets are edited in the Makefile directly");
            return;
        }
    }
    if removed {
        state.note_said("Task deleted", label.to_owned());
    }
    state.touch_chrome();
}

pub fn keys(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if (state.tasks.editor.is_some() || state.tasks.env_editor || state.tasks.tag_editor) && ev.key == Key::Escape {
        state.tasks.editor = None;
        state.tasks.env_editor = false;
        state.tasks.tag_editor = false;
        state.touch_chrome();
        return true;
    }
    false
}


pub fn sync_history(state: &mut State) {
    // Group by label and let the newest run drive the displayed status. Iterating every run and
    // overwriting history in place made two runs with the same label (old done + new running, or
    // duplicate Zed/custom task definitions) flap between Running/Failed/Succeeded every frame,
    // firing a notification each time and eventually hanging the UI.
    let mut latest: std::collections::BTreeMap<String, (RunStatus, String)> =
        std::collections::BTreeMap::new();
    let mut newly_finished: Vec<(u64, String, Option<bool>)> = Vec::new();
    for running in &state.tasks.runs {
        let done = running.done.load(Ordering::Relaxed);
        let ok = running.ok.load(Ordering::Relaxed);
        let stopped = running.stopped.load(Ordering::Relaxed);
        let status = if !done { RunStatus::Running } else if ok { RunStatus::Succeeded } else { RunStatus::Failed };
        let lines = running.output.lock().unwrap_or_else(|e| e.into_inner());
        let last = lines.iter().rev().find(|l| !l.trim().is_empty()).cloned().unwrap_or_default();
        // Runs are appended in start order, so later entries are the newest attempt and win.
        latest.insert(running.label.clone(), (status, last));
        if done && !state.tasks.notified_runs.contains(&running.run_id) {
            // A stopped run still consumes its id so it is never reported as a failure later.
            newly_finished.push((running.run_id, running.label.clone(), (!stopped).then_some(ok)));
        }
    }
    for (run_id, label, outcome) in &newly_finished {
        state.tasks.notified_runs.insert(*run_id);
        if let Some(ok) = outcome {
            state.note_task_finished(label, *ok);
        }
    }
    for (label, (status, last)) in latest {
        if let Some(history) = state.tasks.history.get_mut(&label) {
            history.status = status;
            if !last.is_empty() {
                history.last_line = last;
            }
        }
    }
}

pub(crate) fn open_in_terminal(state: &mut State, label: &str) {
    // Attach to the task's own PTY when this run has one: same process, same screen, interactive.
    // Never re-run a live task's command. Closing the viewer tab detaches without killing it.
    let pty_run = state
        .tasks
        .runs
        .iter()
        .rev()
        .find(|r| r.label == label && !r.done.load(Ordering::Relaxed) && r.pty.is_some())
        .or_else(|| state.tasks.runs.iter().rev().find(|r| r.label == label && r.pty.is_some()));
    if let Some(run) = pty_run
        && let Some(pty) = run.pty.clone()
    {
        let run_id = run.run_id;
        if !state.terminal_open {
            state.terminal_open = true;
        }
        let waker = state.pi_waker.clone().unwrap_or_else(|| Arc::new(|| {}));
        match state.terminals.attach_task_pty(run_id, pty, label, waker) {
            Ok(_) => {
                state.terminal_focused = true;
                state.note_said("Opened in terminal", label.to_owned());
                state.touch_chrome();
                return;
            }
            Err(err) => state.note_fault(format!("terminal attach: {err}"), None),
        }
    }

    // Fallback for pipe-fallback runs / history entries without a PTY: legacy command replay.
    let task = state.tasks.all.iter().find(|t| t.label == label).cloned();
    let root = state.cwd.as_deref().map(std::path::PathBuf::from);
    let resolved_env = root
        .as_ref()
        .zip(task.as_ref())
        .map(|(root, task)| tasks::resolve_env(root, &state.tasks.custom.env, &task.env));
    let cmd = if let (Some(root), Some(task), Some(envs)) = (&root, &task, &resolved_env) {
        let command = tasks::expand_vars_with(&task.command, root, envs);
        let args = task
            .args
            .iter()
            .map(|a| quote(&tasks::expand_vars_with(a, root, envs)))
            .collect::<Vec<_>>()
            .join(" ");
        format!("{command} {args}")
    } else if let Some(h) = state.tasks.history.get(label) {
        h.command_line.clone()
    } else {
        return;
    };
    if !state.terminal_open {
        crate::term::toggle(state);
    }
    if let (Some(root), Some(task), Some(envs)) = (&root, &task, &resolved_env) {
        let cwd_expanded = task.cwd.as_deref().map(|cwd| tasks::expand_vars_with(cwd, root, envs));
        let dir = tasks::resolve_cwd(root, cwd_expanded.as_deref());
        let quoted_dir = if cfg!(windows) { dir.display().to_string() } else { quote(&dir.display().to_string()) };
        let envs = envs.clone();
        let cd = if cfg!(windows) { format!("cd /d {quoted_dir}") } else { format!("cd {quoted_dir}") };
        let full = if cfg!(windows) {
            let sets = envs.iter().map(|(k, v)| format!("set {k}={v}")).collect::<Vec<_>>().join(" && ");
            if sets.is_empty() { format!("{cd} && {cmd}\n") } else { format!("{cd} && {sets} && {cmd}\n") }
        } else {
            let pairs = envs.iter().map(|(k, v)| format!("{k}={}", quote(v))).collect::<Vec<_>>().join(" ");
            if pairs.is_empty() { format!("{cd} && {cmd}\n") } else { format!("{cd} && env {pairs} {cmd}\n") }
        };
        if let Some(term) = state.terminals.active() {
            let _ = term.write(&full);
            state.terminal_focused = true;
            state.note_said("Opened in terminal", label.to_owned());
        }
    } else if let Some(term) = state.terminals.active() {
        let _ = term.write(&format!("{cmd}\n"));
        state.terminal_focused = true;
        state.note_said("Opened in terminal", label.to_owned());
    }
    state.touch_chrome();
}


/// Parallel runs strip: one row per active/recent run with status, latest line and stop/dismiss.
fn active_runs_strip(state: &State, p: &Pal) -> El {
    let active_count = state.tasks.runs.iter().filter(|r| !r.done.load(Ordering::Relaxed)).count();
    let collapsed = state.tasks.runs_collapsed;
    // Show whole rows only: up to six rows fit without clipping the last one; more scroll.
    let shown_rows = if collapsed { 0 } else { state.tasks.runs.len().min(6) };
    let list_h = if shown_rows == 0 {
        0.0
    } else {
        shown_rows as f32 * 36.0 + shown_rows.saturating_sub(1) as f32 * 2.0 + 8.0
    };
    let mut col_el = col()
        .key("tasks-active-runs")
        .w_full()
        .shrink()
        .min_h(0.0)
        .max_h(30.0 + list_h)
        .radius(8.0)
        .clip_rounded(8.0)
        .fill(p.layer1.alpha(0.35))
        .border(0.5, p.border.alpha(0.35));
    let toggle_key = if collapsed { "Expand running tasks" } else { "Collapse running tasks" };
    let mut head = row()
        .key("tasks-active-head")
        .w_full()
        .h(30.0)
        .px(6.0)
        .gap(2.0)
        .center_y()
        .child(
            row()
                .key("tasks-active-toggle")
                .role("button")
                .label(crate::i18n::t(toggle_key))
                .help(crate::i18n::t(toggle_key))
                .h(24.0)
                .px(6.0)
                .gap(4.0)
                .center_y()
                .radius(6.0)
                .shrink()
                .min_w(0.0)
                .hover(p.hover.alpha(0.45))
                .hit()
                .on_press(|s: &mut State| {
                    s.tasks.runs_collapsed = !s.tasks.runs_collapsed;
                    s.touch_chrome();
                })
                .child(
                    rune::icon(
                        if collapsed {
                            &rune_theme_opencode::icons::CHEVRON_RIGHT
                        } else {
                            &rune_theme_opencode::icons::CHEVRON_DOWN
                        },
                        14.0,
                    )
                    .color(p.icon_muted),
                )
                .child(
                    text(crate::i18n::t("Running tasks"))
                        .font(LABEL)
                        .color(p.text)
                        .shrink()
                        .min_w(0.0)
                        .truncate_fade(),
                )
                .child(
                    row()
                        .key("tasks-active-count")
                        .h(18.0)
                        .px(6.0)
                        .center_y()
                        .radius(6.0)
                        .shrink()
                        .fill(p.layer2.alpha(0.55))
                        .child(text(active_count.to_string()).font(LABEL).color(p.muted)),
                ),
        )
        .child(el().grow(1.0));
    let action = |key: &'static str, label: &'static str, glyph: &'static str, color: rune::Color, hover: rune::Color, press: fn(&mut State)| {
        row()
            .key(key)
            .role("button")
            .label(crate::i18n::t(label))
            .help(crate::i18n::t(label))
            .w(22.0)
            .h(22.0)
            .justify_center()
            .center_y()
            .shrink()
            .radius(6.0)
            .hover(hover)
            .hit()
            .on_press(move |s: &mut State| press(s))
            .child(text(glyph).font(LABEL).color(color))
    };
    if active_count > 0 {
        head = head
            .child(action("tasks-stop-all", "Stop all", "■", p.danger, p.danger.alpha(0.14), request_stop_all))
            .child(action("tasks-restart-all", "Restart all", "↻", p.accent, p.accent.alpha(0.14), request_restart_all));
    }
    head = head.child(action(
        "tasks-clear-finished",
        "Clear finished",
        "×",
        p.muted,
        p.hover.alpha(0.45),
        |s: &mut State| {
            s.tasks.runs.retain(|r| !r.done.load(Ordering::Relaxed));
            s.touch_chrome();
        },
    ));
    col_el = col_el.child(head);
    if collapsed {
        return col_el;
    }
    // The list carries its own bounded height so rows scroll inside the strip instead of
    // painting over the task list below when several tasks run at once.
    let mut list = col()
        .key("tasks-active-list")
        .w_full()
        .shrink()
        .min_h(0.0)
        .max_h(list_h)
        .gap(2.0)
        .padding(4.0)
        .scroll(rune::ScrollSpec { stick_bottom: false });
    for run in state.tasks.runs.iter().rev() {
        let done = run.done.load(Ordering::Relaxed);
        let ok = run.ok.load(Ordering::Relaxed);
        let (badge, color) = if !done {
            (crate::i18n::t("Running"), p.accent)
        } else if ok {
            (crate::i18n::t("Succeeded"), rune::Color::srgb_u8(92, 196, 128))
        } else {
            (crate::i18n::t("Failed"), p.danger)
        };
        let last = run
            .output
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .rev()
            .find(|l| !l.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| run.command_line.clone());
        let run_id = run.run_id;
        let label = run.label.clone();
        let tip = format!("{label}\n{last}");
        let mut actions = row()
            .key(format!("active-run-actions-{run_id}"))
            .gap(2.0)
            .center_y()
            .shrink();
        if !done {
            actions = actions.child(
                row()
                    .key(format!("active-run-restart-{run_id}"))
                    .role("button")
                    .label(crate::i18n::t("Restart task"))
                    .help(crate::i18n::t("Restart task"))
                    .w(22.0)
                    .h(22.0)
                    .justify_center()
                    .center_y()
                    .shrink()
                    .radius(6.0)
                    .hover(p.accent.alpha(0.14))
                    .hit()
                    .on_press(move |s: &mut State| restart(s, run_id))
                    .child(text("↻").font(LABEL).color(p.accent)),
            );
        }
        let action = if !done {
            row()
                .key(format!("active-run-stop-{run_id}"))
                .role("button")
                .label(crate::i18n::t("Stop task"))
                .help(crate::i18n::t("Stop task"))
                .w(22.0)
                .h(22.0)
                .justify_center()
                .center_y()
                .shrink()
                .radius(6.0)
                .hover(p.danger.alpha(0.14))
                .hit()
                .on_press(move |s: &mut State| request_stop(s, run_id))
                .child(text("■").font(LABEL).color(p.danger))
        } else {
            row()
                .key(format!("active-run-dismiss-{run_id}"))
                .role("button")
                .label(crate::i18n::t("Dismiss"))
                .help(crate::i18n::t("Dismiss"))
                .w(22.0)
                .h(22.0)
                .justify_center()
                .center_y()
                .shrink()
                .radius(6.0)
                .hover(p.hover)
                .hit()
                .on_press(move |s: &mut State| {
                    s.tasks.runs.retain(|r| r.run_id != run_id);
                    s.touch_chrome();
                })
                .child(text("×").font(UI).color(p.faint))
        };
        actions = actions.child(action);
        list = list.child(
            row()
                .key(format!("active-run-{run_id}"))
                .w_full()
                .min_h(36.0)
                .px(6.0)
                .py(2.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .hover(p.hover.alpha(0.3))
                .help(tip)
                .child(
                    row()
                        .h(18.0)
                        .px(6.0)
                        .center_y()
                        .radius(6.0)
                        .shrink()
                        .fill(color.alpha(0.14))
                        .child(text(badge).font(LABEL).color(color)),
                )
                .child(
                    col()
                        .key(format!("active-run-text-{run_id}"))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(0.0)
                        .child(
                            text(label.clone())
                                .key(format!("active-run-label-{run_id}"))
                                .font(UI_MED)
                                .color(p.text)
                                .w_full()
                                .truncate_fade(),
                        )
                        .child(
                            text(last)
                                .key(format!("active-run-last-{run_id}"))
                                .font(opencode_ui::style::UI_SMALL)
                                .color(p.muted)
                                .w_full()
                                .truncate_fade(),
                        ),
                )
                .child(actions),
        );
    }
    col_el.child(list)
}

/// How much of a failed task's output is sent to the model for analysis. Keeps the prompt
/// bounded even for chatty builds while preserving the newest (most relevant) lines.
const ANALYSIS_LOG_LINES: usize = 160;
const ANALYSIS_LOG_CHARS: usize = 24_000;

/// Builds the conversation prompt for a failed task: masked command, the newest log tail, and a
/// note when earlier lines were omitted.
pub fn failed_task_analysis_prompt(state: &State, label: &str) -> Option<String> {
    let history = state.tasks.history.get(label)?;
    if history.status != RunStatus::Failed {
        return None;
    }
    let lines = history.output.lock().unwrap_or_else(|e| e.into_inner());
    let mut tail: Vec<&str> = Vec::new();
    let mut chars = 0usize;
    let mut truncated = false;
    for line in lines.iter().rev() {
        let line_chars = line.chars().count();
        if tail.len() >= ANALYSIS_LOG_LINES || chars + line_chars + 1 > ANALYSIS_LOG_CHARS {
            truncated = true;
            break;
        }
        chars += line_chars + 1;
        tail.push(line.as_str());
    }
    if tail.is_empty() && !history.last_line.trim().is_empty() {
        tail.push(history.last_line.trim());
    }
    tail.reverse();
    let log = tail.join("\n");
    let command = crate::mcp::mask_secrets(&history.command_line);
    let zh = state.prefs.language == crate::i18n::Language::SimplifiedChinese;
    let omitted = if truncated {
        if zh {
            format!("（日志较长，仅包含最后 {} 行 / 约 {} 字符）\n", tail.len(), ANALYSIS_LOG_CHARS)
        } else {
            format!("(Log was long; only the last {} lines / ~{} chars are included.)\n", tail.len(), ANALYSIS_LOG_CHARS)
        }
    } else {
        String::new()
    };
    Some(if zh {
        format!(
            "任务「{label}」运行失败，请分析下面的日志，找出失败原因并给出修复建议。\n\n命令：{command}\n\n{omitted}日志：\n~~~\n{log}\n~~~"
        )
    } else {
        format!(
            "Task \"{label}\" failed. Please analyze the log below, identify the failure cause, and suggest a fix.\n\nCommand: {command}\n\n{omitted}Log:\n~~~\n{log}\n~~~"
        )
    })
}

/// One-click failed-task action: send its recent log to the active session for AI analysis.
pub fn ask_ai_about_failed_task(state: &mut State, label: &str) {
    let Some(prompt) = failed_task_analysis_prompt(state, label) else {
        state.note_fault(format!("No failed task log found for: {label}"), None);
        return;
    };
    if crate::pi::send_prompt_text(state, prompt) {
        state.note_said("Sent task logs to AI", label.to_owned());
    } else {
        state.note_fault("could not send task logs to AI", None);
    }
    state.touch_chrome();
}

fn copy_log(state: &mut State, label: &str, tx: &mut Tx) {
    let text = state.tasks.history.get(label).map(|h| h.output.lock().unwrap_or_else(|e| e.into_inner()).join("\n")).unwrap_or_default();
    let count = text.lines().count();
    tx.copy(text);
    state.note_said("Log copied", format!("{count} lines"));
}

/// The Run tab body inside the right-hand panel.
pub fn panel(state: &State, p: &Pal) -> El {
    let ts = &state.tasks;
    let mut list = col().key("tasks-list").w_full().gap(1.0).padding(8.0);

    // Source filter as a compact dropdown select instead of a row of chips.
    let current_label = match ts.source_filter {
        None => crate::i18n::t("All"),
        Some(src) => crate::i18n::t(src.label()),
    };
    let mut chips = row().key("tasks-source-filter").w_full().px(12.0).pb(6.0).gap(4.0).center_y();
    chips = chips.child(
        row()
            .key("tasks-source-select")
            .h(26.0)
            .px(8.0)
            .gap(4.0)
            .center_y()
            .radius(6.0)
            .fill(p.layer2.alpha(0.55))
            .hover(p.hover.alpha(0.6))
            .hit()
            .on_press(|s: &mut State, tx: &mut Tx| {
                let mut menu = opencode_ui::popup::Menu::new(crate::i18n::t("Filter by source"));
                for (label, src) in [
                    (crate::i18n::t("All"), None),
                    (std::borrow::Cow::Borrowed("Zed"), Some(tasks::TaskSource::Zed)),
                    (std::borrow::Cow::Borrowed("VS Code"), Some(tasks::TaskSource::VsCode)),
                    (std::borrow::Cow::Borrowed("Make"), Some(tasks::TaskSource::Makefile)),
                    (crate::i18n::t("Custom"), Some(tasks::TaskSource::Custom)),
                ] {
                    let id = src.map_or("all", |v| v.label());
                    menu = menu.item(opencode_ui::popup::Item::new(id, crate::i18n::t(&label)).checked(s.tasks.source_filter == src));
                }
                opencode_ui::popup::open_drawn(
                    s,
                    menu,
                    opencode_ui::popup::PopupAnchor::Key("tasks-source-select".into()),
                    tx,
                    |s, picked, _tx| {
                        s.tasks.source_filter = match picked {
                            Some("Zed") => Some(tasks::TaskSource::Zed),
                            Some("VS Code") => Some(tasks::TaskSource::VsCode),
                            Some("Make") => Some(tasks::TaskSource::Makefile),
                            Some("Custom") => Some(tasks::TaskSource::Custom),
                            _ => None,
                        };
                        s.touch_chrome();
                    },
                );
            })
            .child(text(current_label).font(UI).color(p.text))
            .child(text("▾").font(LABEL).color(p.faint)),
    );
    // Tag filters: multi-select, AND semantics. The dropdown shows a compact summary; the row
    // below exposes every tag as a toggle pill for one-click multi-selection.
    {
        let tag_label = match ts.tag_filters.as_slice() {
            [] => crate::i18n::t("All tags"),
            [one] => format!("#{one}").into(),
            [first, rest @ ..] => format!("#{first} +{}", rest.len()).into(),
        };
        chips = chips.child(
            row()
                .key("tasks-tag-select")
                .h(26.0)
                .px(8.0)
                .gap(4.0)
                .center_y()
                .radius(6.0)
                .fill(p.layer2.alpha(0.55))
                .hover(p.hover.alpha(0.6))
                .hit()
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    let mut menu = opencode_ui::popup::Menu::new(crate::i18n::t("Filter by tags"));
                    let clear = crate::i18n::t("Clear tag filters");
                    menu = menu.item(
                        opencode_ui::popup::Item::new("__all__", clear)
                            .checked(s.tasks.tag_filters.is_empty()),
                    );
                    for tag in known_tags(s) {
                        let checked = tag_filter_selected(s, &tag);
                        menu = menu.item(
                            opencode_ui::popup::Item::new(tag.clone(), format!("#{tag}")).checked(checked),
                        );
                    }
                    menu = menu.item(opencode_ui::popup::Item::new(
                        "__manage__",
                        crate::i18n::t("Manage tags…"),
                    ));
                    opencode_ui::popup::open_drawn(
                        s,
                        menu,
                        opencode_ui::popup::PopupAnchor::Key("tasks-tag-select".into()),
                        tx,
                        |s, picked, tx| match picked {
                            Some("__manage__") => {
                                s.tasks.tag_editor = true;
                                s.tasks.tag_new = TextEdit::default();
                                s.touch_chrome();
                            }
                            Some("__all__") | None => {
                                tx.instant();
                                clear_tag_filters(s);
                            }
                            Some(tag) => {
                                tx.instant();
                                toggle_tag_filter(s, tag);
                            }
                        },
                    );
                })
                .child(text(tag_label).font(UI).color(p.text))
                .child(text("▾").font(LABEL).color(p.faint)),
        );
    }
    chips = chips.child(el().grow(1.0));
    chips = chips.child(
        row()
            .key("tasks-sort")
            .h(26.0)
            .px(8.0)
            .center_y()
            .radius(6.0)
            .hover(p.hover)
            .hit()
            .on_press(|s: &mut State| { s.tasks.sort_by_source = !s.tasks.sort_by_source; s.touch_chrome(); })
            .child(text(crate::i18n::t(if ts.sort_by_source { "By source" } else { "By name" })).font(LABEL).color(p.muted)),
    );
    chips = chips.child(
        row()
            .key("tasks-reload")
            .w(26.0)
            .h(26.0)
            .justify_center()
            .center_y()
            .radius(6.0)
            .hover(p.hover)
            .hit()
            .on_press(|s: &mut State, tx: &mut Tx| {
                // Snap the task list layout immediately; only the icon rotates.
                tx.instant();
                reload(s);
                s.tasks.reload_spin_start = Some(std::time::Instant::now());
                let count = s.tasks.all.len();
                s.note_said("Tasks refreshed", format!("{count} {}", crate::i18n::t("tasks")));
                s.touch_chrome();
            })
            .child(
                text("↻")
                    .key("tasks-reload-icon")
                    .font(UI)
                    .color(if ts.reload_spin_start.is_some() { p.accent } else { p.muted })
                    .motion(rune::Spring::NONE)
                    .rotate(reload_spin_angle(state)),
            ),
    );

    let mut filter_bar = row().key("tasks-filter").w_full().px(12.0).pb(6.0).gap(4.0).center_y().child(
        row()
            .h(28.0)
            .px(8.0)
            .radius(6.0)
            .fill(p.layer2.alpha(0.45))
            .center_y()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .child(
                opencode_ui::style::field(&ts.filter, BODY)
                    .key("tasks-filter-input")
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .color(p.text)
                    .placeholder(crate::i18n::t("Filter tasks…"), p.faint)
                    .on_edit(|s: &mut State| &mut s.tasks.filter),
            ),
    );
    filter_bar = filter_bar.child(
        row()
            .key("tasks-env-top")
            .h(28.0)
            .px(8.0)
            .center_y()
            .radius(6.0)
            .hover(p.hover)
            .hit()
            .on_press(|s: &mut State| {
                s.tasks.env_rows = env_rows_from(&s.tasks.custom.env);
                s.tasks.env_editor = true;
                s.touch_chrome();
            })
            .child(text(crate::i18n::t("Env vars")).font(UI).color(p.muted)),
    );
    filter_bar = filter_bar.child(
        row()
            .key("tasks-new")
            .w(28.0)
            .h(28.0)
            .justify_center()
            .center_y()
            .radius(6.0)
            .hover(p.hover)
            .hit()
            .on_press(|s: &mut State| open_editor(s, None))
            .child(text("+").font(UI).color(p.muted)),
    );

    if ts.all.is_empty() {
        list = list.child(text(crate::i18n::t("No tasks found. Add one with +, or define Makefile / .vscode / .zed tasks.")).font(UI).color(p.muted).wrap().padding(8.0));
    }
    // Toggle pills for every known tag: multiple can be active at once (AND).
    let tag_filter_bar = (!known_tags(state).is_empty()).then(|| {
        let known = known_tags(state);
        let mut row_el = row().key("tasks-tag-filters").w_full().px(12.0).pb(6.0).gap(4.0).flex_wrap();
        for (ti, tag) in known.iter().enumerate() {
            let selected = tag_filter_selected(state, tag);
            let tag_for_click = tag.clone();
            row_el = row_el.child(
                row()
                    .key(format!("tasks-filter-tag-{ti}"))
                    .role("button")
                    .label(format!("#{tag}"))
                    .help(crate::i18n::t("Toggle tag filter"))
                    .h(20.0)
                    .px(8.0)
                    .center_y()
                    .radius(10.0)
                    .fill(if selected { p.accent.alpha(0.16) } else { p.layer2.alpha(0.45) })
                    .border(0.5, if selected { p.accent.alpha(0.45) } else { p.border })
                    .hover(p.hover.alpha(0.5))
                    .hit()
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        tx.instant();
                        toggle_tag_filter(s, &tag_for_click);
                    })
                    .child(text(format!("#{tag}")).font(LABEL).color(if selected { p.accent } else { p.muted })),
            );
        }
        if !state.tasks.tag_filters.is_empty() {
            row_el = row_el.child(
                row()
                    .key("tasks-filter-tags-clear")
                    .role("button")
                    .label(crate::i18n::t("Clear tags"))
                    .help(crate::i18n::t("Clear tag filters"))
                    .h(20.0)
                    .px(8.0)
                    .center_y()
                    .radius(10.0)
                    .fill(p.layer2.alpha(0.45))
                    .border(0.5, p.border)
                    .hover(p.hover.alpha(0.5))
                    .hit()
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        tx.instant();
                        clear_tag_filters(s);
                    })
                    .child(text(format!("× {}", crate::i18n::t("Clear tags"))).font(LABEL).color(p.muted)),
            );
        }
        row_el
    });

    let visible = filtered_tasks(state);
    for (idx, task) in visible.iter().enumerate() {
        let badge_color = match task.source {
            tasks::TaskSource::Zed => p.accent,
            tasks::TaskSource::VsCode => p.info,
            tasks::TaskSource::Makefile => p.warning,
            tasks::TaskSource::Custom => p.success,
        };
        let history = ts.history.get(&task.label);
        let status = history.map(|h| h.status);
        let latest = history.map(|h| h.last_line.clone()).unwrap_or_default();
        let active_run = ts.runs.iter().find(|r| !r.done.load(Ordering::Relaxed) && r.label == task.label).map(|r| r.run_id);
        let running = active_run.is_some();
        let task_for_run = (*task).clone();
        let task_for_edit = (*task).clone();
        let label = task.label.clone();
        let (status_text, status_color) = match status {
            Some(RunStatus::Running) => (crate::i18n::t("Running"), p.accent),
            Some(RunStatus::Succeeded) => (crate::i18n::t("Succeeded"), p.success),
            Some(RunStatus::Failed) => (crate::i18n::t("Failed"), p.danger),
            None => (std::borrow::Cow::Borrowed(""), p.faint),
        };
        let expanded = ts.expanded_log.as_deref() == Some(task.label.as_str());
        let mut card = col()
            .key(format!("task-{idx}"))
            .w_full()
            .px(8.0)
            .py(6.0)
            .radius(8.0)
            .fill(rune::Color::TRANSPARENT)
            .hover(p.hover.alpha(0.3))
            .gap(3.0);
        let mut title_row = row()
            .w_full()
            .h(24.0)
            .gap(4.0)
            .center_y()
            .child(
                text(task.label.clone())
                    .font(UI_MED)
                    .color(p.text)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate_fade(),
            );
        if !status_text.is_empty() {
            title_row = title_row.child(
                row()
                    .key(format!("task-status-{idx}"))
                    .h(18.0)
                    .px(6.0)
                    .center_y()
                    .radius(6.0)
                    .fill(status_color.alpha(0.16))
                    .child(text(status_text).font(LABEL).color(status_color)),
            );
        }
        title_row = title_row.child(
            row()
                .key(format!("task-badge-{idx}"))
                .h(18.0)
                .px(6.0)
                .gap(4.0)
                .center_y()
                .radius(6.0)
                .fill(p.layer2.alpha(0.55))
                .child(el().size(5.0, 5.0).radius(2.5).fill(badge_color))
                .child(text(crate::i18n::t(task.source.label())).font(LABEL).color(p.muted)),
        );
        if let Some(id) = active_run {
            title_row = title_row.child(
                row()
                    .key(format!("task-restart-{idx}"))
                    .role("button")
                    .label(crate::i18n::t("Restart task"))
                    .help(crate::i18n::t("Restart task"))
                    .w(22.0)
                    .h(22.0)
                    .justify_center()
                    .center_y()
                    .radius(6.0)
                    .hover(p.accent.alpha(0.14))
                    .hit()
                    .on_press(move |s: &mut State| restart(s, id))
                    .child(text("↻").font(LABEL).color(p.accent)),
            );
        }
        title_row = title_row.child(
            row()
                .key(format!("task-run-{idx}"))
                .w(22.0)
                .h(22.0)
                .justify_center()
                .center_y()
                .radius(6.0)
                .hover(if running { p.danger.alpha(0.14) } else { p.accent.alpha(0.14) })
                .hit()
                .on_press(move |s: &mut State| {
                    if let Some(id) = active_run { request_stop(s, id); } else { run(s, &task_for_run); }
                })
                .child(text(if running { "■" } else { "▶" }).font(LABEL).color(if running { p.danger } else { p.accent })),
        );
        card = card.child(title_row);

        // Meta row: tags on the left, task actions on the right. Every task card uses the same
        // two/three-row compact layout whether it is idle or running.
        let mut meta_row = row().w_full().gap(6.0).center_y();
        if !task.tags.is_empty() {
            let mut tags_row = row()
                .key(format!("task-tags-{idx}"))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(4.0)
                .flex_wrap();
            for (tag_idx, tag) in task.tags.iter().take(8).enumerate() {
                let selected = tag_filter_selected(state, tag);
                let tag_for_click = tag.clone();
                let tag_color = if selected { p.accent } else { p.muted };
                tags_row = tags_row.child(
                    row()
                        .key(format!("task-tag-{idx}-{tag_idx}"))
                        .role("button")
                        .label(format!("#{tag}"))
                        .help(crate::i18n::t("Filter by tag"))
                        .h(18.0)
                        .px(6.0)
                        .center_y()
                        .radius(6.0)
                        .fill(if selected { p.accent.alpha(0.16) } else { p.layer2.alpha(0.55) })
                        .border(0.5, if selected { p.accent.alpha(0.45) } else { p.border.alpha(0.7) })
                        .hover(p.hover.alpha(0.55))
                        .hit()
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            tx.instant();
                            toggle_tag_filter(s, &tag_for_click);
                        })
                        .child(text(format!("#{tag}")).font(LABEL).color(tag_color)),
                );
            }
            if task.tags.len() > 8 {
                tags_row = tags_row.child(
                    text(format!("+{}", task.tags.len() - 8))
                        .font(LABEL)
                        .color(p.faint)
                        .h(18.0),
                );
            }
            meta_row = meta_row.child(tags_row);
        } else {
            meta_row = meta_row.child(el().grow(1.0));
        }
        let l_term = label.clone();
        let mut actions = row().gap(2.0).center_y().shrink();
        if status == Some(RunStatus::Failed) {
            let l = label.clone();
            actions = actions.child(
                row()
                    .key(format!("task-ask-ai-{idx}"))
                    .role("button")
                    .label(crate::i18n::t("Ask AI"))
                    .help(crate::i18n::t("Send task logs to AI for analysis"))
                    .h(20.0)
                    .px(6.0)
                    .center_y()
                    .radius(5.0)
                    .fill(p.accent.alpha(0.14))
                    .hover(p.accent.alpha(0.24))
                    .hit()
                    .on_press(move |s: &mut State| ask_ai_about_failed_task(s, &l))
                    .child(text(crate::i18n::t("Ask AI")).font(LABEL).color(p.accent)),
            );
        }
        actions = actions
            .child(
                row().key(format!("task-term-{idx}")).h(20.0).px(5.0).center_y().radius(5.0).hover(p.hover).hit()
                    .on_press(move |s: &mut State| open_in_terminal(s, &l_term))
                    .child(text(crate::i18n::t("Terminal")).font(LABEL).color(p.muted)),
            )
            .child({
                let t = task_for_edit.clone();
                row().key(format!("task-edit-{idx}")).h(20.0).px(5.0).center_y().radius(5.0).hover(p.hover).hit()
                    .on_press(move |s: &mut State| open_editor(s, Some(&t)))
                    .child(text(crate::i18n::t("Edit")).font(LABEL).color(p.muted))
            })
            .children(matches!(task.source, tasks::TaskSource::Custom | tasks::TaskSource::Zed | tasks::TaskSource::VsCode).then(|| {
                let l = label.clone();
                let source = task.source;
                row()
                    .key(format!("task-del-{idx}"))
                    .role("button")
                    .label(crate::i18n::t("Delete task"))
                    .help(crate::i18n::t("Delete task"))
                    .h(20.0)
                    .px(5.0)
                    .center_y()
                    .radius(5.0)
                    .hover(p.danger.alpha(0.16))
                    .hit()
                    .on_press(move |s: &mut State| {
                        let note = match source {
                            tasks::TaskSource::Custom => "The custom task is removed from .pi-rune/tasks.json.",
                            tasks::TaskSource::Zed => "The task entry is removed from .zed/tasks.json. Project files are untouched.",
                            _ => "The task entry is removed from .vscode/tasks.json. Project files are untouched.",
                        };
                        s.confirm = Some(crate::state::Confirm {
                            title: "Delete this task?".to_owned(),
                            subject: l.clone(),
                            detail: String::new(),
                            note: note.to_owned(),
                            ok: "Delete".to_owned(),
                            danger: true,
                            action: crate::state::ConfirmAction::DeleteTask { label: l.clone(), source },
                        });
                        s.touch_chrome();
                    })
                    .child(text(crate::i18n::t("Delete")).font(LABEL).color(p.muted))
            }));
        meta_row = meta_row.child(actions);
        card = card.child(meta_row);

        // Subtitle: latest log line only (never the raw command).
        if !latest.is_empty() {
            let l = label.clone();
            card = card.child(
                row()
                    .key(format!("task-latest-{idx}"))
                    .w_full()
                    .h(20.0)
                    .gap(6.0)
                    .center_y()
                    .hit()
                    .on_press(move |s: &mut State| {
                        s.tasks.expanded_log = if s.tasks.expanded_log.as_deref() == Some(&l) { None } else { Some(l.clone()) };
                        s.touch_chrome();
                    })
                    .child(text(latest).font(LABEL).color(if expanded { p.text } else { p.muted }).grow(1.0).shrink().min_w(0.0).truncate_fade())
                    .child(
                        row()
                            .key(format!("task-log-toggle-{idx}"))
                            .h(18.0)
                            .px(5.0)
                            .gap(2.0)
                            .center_y()
                            .radius(5.0)
                            .hover(p.hover)
                            .child(text(if expanded { crate::i18n::t("Collapse") } else { crate::i18n::t("Logs") }).font(LABEL).color(p.muted))
                            .child(text(if expanded { "▴" } else { "▾" }).font(LABEL).color(p.faint)),
                    ),
            );
        }
        // Inline collapsible log under the task row: wrapped, selectable lines + actions.
        if expanded && let Some(h) = history {
            let lines = h.output.lock().unwrap_or_else(|e| e.into_inner());
            let tail: Vec<String> = lines.iter().rev().take(80).rev().cloned().collect();
            let mut log_col = col()
                .key(format!("task-inline-log-{idx}"))
                .w_full()
                .gap(1.0)
                .max_h(220.0)
                .selection_group(true)
                .scroll(rune::ScrollSpec { stick_bottom: true });
            for (li, line) in tail.iter().enumerate() {
                log_col = log_col.child(
                    text(line.clone())
                        .font(opencode_ui::style::CODE)
                        .color(p.muted)
                        .key(format!("inline-log-line-{li}"))
                        .selectable(true)
                        .wrap(),
                );
            }
            let l1 = label.clone();
            let l2 = label.clone();
            card = card.child(
                col()
                    .key(format!("task-log-box-{idx}"))
                    .w_full()
                    .radius(6.0)
                    .fill(p.bg_base.alpha(0.65))
                    .border(1.0, p.border)
                    .padding(6.0)
                    .gap(4.0)
                    .child(
                        row().w_full().gap(8.0).justify_end().center_y()
                            .child(
                                row().key(format!("log-copy-all-{idx}")).px(6.0).radius(4.0).hover(p.hover).hit()
                                    .on_press(move |s: &mut State, tx: &mut Tx| copy_log(s, &l1, tx))
                                    .child(text(crate::i18n::t("Copy all")).font(LABEL).color(p.text)),
                            )
                            .child(
                                row().key(format!("log-open-modal-{idx}")).px(6.0).radius(4.0).hover(p.hover).hit()
                                    .on_press(move |s: &mut State| { s.tasks.log_modal = Some(l2.clone()); s.touch_chrome(); })
                                    .child(text(crate::i18n::t("Expand")).font(LABEL).color(p.muted)),
                            ),
                    )
                    .child(log_col),
            );
        }
        list = list.child(card);
    }



    let bulk_bar = (!visible.is_empty()).then(|| {
        let count = visible.len();
        row()
            .key("tasks-bulk-actions")
            .w_full()
            .px(12.0)
            .pb(6.0)
            .gap(6.0)
            .center_y()
            .child(text(format!("{count} {}", crate::i18n::t("tasks"))).font(LABEL).color(p.muted))
            .child(el().grow(1.0))
            .child(
                row()
                    .key("tasks-run-all")
                    .role("button")
                    .label(crate::i18n::t("Start all"))
                    .help(crate::i18n::t("Start all filtered tasks"))
                    .h(26.0)
                    .px(8.0)
                    .gap(4.0)
                    .center_y()
                    .radius(6.0)
                    .fill(p.accent.alpha(0.14))
                    .hover(p.accent.alpha(0.24))
                    .hit()
                    .on_press(|s: &mut State| run_all_filtered(s))
                    .child(text(format!("▶ {}", crate::i18n::t("Start all"))).font(LABEL).color(p.accent)),
            )
            .child(
                row()
                    .key("tasks-delete-all")
                    .role("button")
                    .label(crate::i18n::t("Delete all"))
                    .help(crate::i18n::t("Delete filtered tasks"))
                    .h(26.0)
                    .px(8.0)
                    .gap(4.0)
                    .center_y()
                    .radius(6.0)
                    .fill(p.danger.alpha(0.14))
                    .hover(p.danger.alpha(0.24))
                    .hit()
                    .on_press(|s: &mut State| request_delete_filtered(s))
                    .child(text(format!("× {}", crate::i18n::t("Delete all"))).font(LABEL).color(p.danger)),
            )
    });

    col()
        .key("tasks-panel")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(filter_bar)
        .child(chips)
        .children(tag_filter_bar)
        .children(bulk_bar)
        .children((!ts.runs.is_empty()).then(|| {
            row()
                .key("tasks-active-wrap")
                .w_full()
                .px(8.0)
                .child(active_runs_strip(state, p))
        }))
        .child(
            col()
                .key("tasks-scroll")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(rune::ScrollSpec { stick_bottom: false })
                .child(list),
        )
}

fn env_rows_editor(rows: &[EnvRow], p: &Pal, in_task: bool) -> El {
    let mut col_el = col().key(if in_task { "task-env-rows" } else { "proj-env-rows" }).w_full().gap(6.0);
    col_el = col_el.child(text(crate::i18n::t("Environment variables")).font(LABEL).color(p.muted));
    for (idx, env_row) in rows.iter().enumerate() {
        let key_edit = if in_task {
            boxed_field(&env_row.key, &format!("env-k-{idx}"), "KEY", p, move |s: &mut State| {
                s.tasks.editor.as_mut().and_then(|e| e.env_rows.get_mut(idx)).map(|r| &mut r.key)
            })
        } else {
            boxed_field(&env_row.key, &format!("env-k-{idx}"), "KEY", p, move |s: &mut State| {
                s.tasks.env_rows.get_mut(idx).map(|r| &mut r.key)
            })
        };
        let val_edit = if in_task {
            boxed_field(&env_row.value, &format!("env-v-{idx}"), "VALUE", p, move |s: &mut State| {
                s.tasks.editor.as_mut().and_then(|e| e.env_rows.get_mut(idx)).map(|r| &mut r.value)
            })
        } else {
            boxed_field(&env_row.value, &format!("env-v-{idx}"), "VALUE", p, move |s: &mut State| {
                s.tasks.env_rows.get_mut(idx).map(|r| &mut r.value)
            })
        };
        let key_now = env_row.key.text.trim().to_owned();
        let value_now = env_row.value.text.trim().to_owned();
        col_el = col_el.child(
            row()
                .key(format!("env-row-{idx}"))
                .w_full()
                .gap(6.0)
                .center_y()
                .child(col().w(172.0).shrink().min_w(0.0).child(key_edit))
                .child(col().grow(1.0).shrink().min_w(0.0).child(val_edit))
                .child(
                    row()
                        .key(format!("env-del-{idx}"))
                        .w(32.0)
                        .h(24.0)
                        .justify_center()
                        .center_y()
                        .pb(4.0)
                        .radius(4.0)
                        .hover(p.hover)
                        .hit()
                        .on_press(move |s: &mut State| {
                            // A non-empty variable is real data: confirm before discarding it.
                            let has_data = !key_now.is_empty() || !value_now.is_empty();
                            if has_data {
                                let subject = if value_now.is_empty() {
                                    key_now.clone()
                                } else if key_now.is_empty() {
                                    value_now.clone()
                                } else {
                                    format!("{key_now}={value_now}")
                                };
                                s.confirm = Some(crate::state::Confirm {
                                    title: crate::i18n::t("Delete this environment variable?").into_owned(),
                                    subject,
                                    detail: String::new(),
                                    note: crate::i18n::t("The variable is removed from this environment.").into_owned(),
                                    ok: crate::i18n::t("Delete").into_owned(),
                                    danger: true,
                                    action: crate::state::ConfirmAction::DeleteEnvVar { in_task, index: idx },
                                });
                            } else if in_task {
                                if let Some(e) = s.tasks.editor.as_mut() {
                                    e.env_rows.remove(idx);
                                }
                            } else {
                                s.tasks.env_rows.remove(idx);
                            }
                            s.touch_chrome();
                        })
                        .child(text("×").font(UI).color(p.faint)),
                ),
        );
    }
    col_el.child(
        row()
            .key("env-add-row")
            .h(26.0)
            .px(10.0)
            .center_y()
            .radius(6.0)
            .fill(p.layer1)
            .border(1.0, p.border)
            .hover(p.hover)
            .hit()
            .on_press(move |s: &mut State| {
                if in_task {
                    if let Some(e) = s.tasks.editor.as_mut() {
                        e.env_rows.push(EnvRow::default());
                    }
                } else {
                    s.tasks.env_rows.push(EnvRow::default());
                }
                s.touch_chrome();
            })
            .child(text(format!("+ {}", crate::i18n::t("Add variable"))).font(UI).color(p.text)),
    )
}


fn log_modal_layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let label = state.tasks.log_modal.as_ref()?;
    let history = state.tasks.history.get(label)?;
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([1000.0, 760.0]);
    let w = (win[0] * 0.78).clamp(520.0, 1000.0);
    let h = (win[1] * 0.78).clamp(360.0, 720.0);
    let lines = history.output.lock().unwrap_or_else(|e| e.into_inner());
    // One selection group across all lines: without it each line is an independent selectable
    // text, so a mouse drag stops at the first line boundary.
    let mut body = col()
        .key("log-modal-lines")
        .w_full()
        .gap(2.0)
        .padding(10.0)
        .selection_group(true);
    for (i, line) in lines.iter().enumerate() {
        body = body.child(
            text(line.clone())
                .font(opencode_ui::style::CODE)
                .color(p.text)
                .key(format!("modal-log-line-{i}"))
                .selectable(true)
                .wrap(),
        );
    }
    let l1 = label.clone();
    let l2 = label.clone();
    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::List)
        .key("task-log-modal-card")
        .w(w)
        .h(h)
        .border(1.0, p.border)
        .border_layout()
        .clip_rounded(12.0)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| { s.tasks.log_modal = None; s.touch_chrome(); })
        .child(
            row().key("task-log-modal-head").w_full().h(38.0).pl(12.0).pr(8.0).gap(8.0).center_y()
                .child(text(label.clone()).font(UI_MED).color(p.text).grow(1.0).shrink().truncate_fade())
                .child(
                    button(crate::i18n::t("Copy all"), rune_kit::ButtonVariant::Ghost)
                        .on_press(move |s: &mut State, tx: &mut Tx| copy_log(s, &l1, tx))
                        .build(&opencode_ui::palette::kit(p)),
                )
                .child(
                    button(crate::i18n::t("Open in terminal"), rune_kit::ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| { open_in_terminal(s, &l2); s.tasks.log_modal = None; })
                        .build(&opencode_ui::palette::kit(p)),
                )
                .child(
                    row().key("task-log-modal-close").w(22.0).h(22.0).justify_center().center_y().pb(4.0).radius(5.0).hover(p.hover).hit()
                        .on_press(|s: &mut State| { s.tasks.log_modal = None; s.touch_chrome(); })
                        .child(text("×").font(UI).color(p.muted)),
                ),
        )
        .child(
            opencode_ui::scroller::scroller("task-log-modal-scroll")
                .bar(opencode_ui::scroller::Bar::ScrollView)
                .always_visible()
                .build::<State>(p, col().key("task-log-modal-vp").w_full().grow(1.0).shrink().min_h(0.0), body),
        );
    Some(
        col()
            .key("task-log-modal-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(p.bg_deep.alpha(0.45))
            .justify_center()
            .center_y()
            .child(card),
    )
}

pub fn editor_layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    if let Some(layer) = log_modal_layer(state, cx) {
        return Some(layer);
    }
    let win = cx.layout_size("window").unwrap_or([1000.0, 760.0]);
    if let Some(editor) = state.tasks.editor.as_ref() {
        let title = if editor.editing_label.is_some() { crate::i18n::t("Edit task") } else { crate::i18n::t("New task") };
        let input = |key: &'static str, label: &str, edit: &TextEdit, hint: &str, f: fn(&mut State) -> Option<&mut TextEdit>| {
            col().key(key).w_full().shrink().min_w(0.0).gap(3.0)
                .child(text(label.to_owned()).font(LABEL).color(p.muted))
                .child(boxed_field(edit, &format!("{key}-box"), hint, p, f))
        };
        // Keep the dialog inside the window: header and footer stay fixed, while the fields
        // scroll in a bounded region instead of painting past the card's border.
        let modal_h = (win[1] - 96.0).clamp(220.0, 600.0);
        let fields_max_h = (modal_h - 150.0).max(100.0);
        let fields = col()
            .key("task-editor-fields")
            .w_full()
            .shrink()
            .min_w(0.0)
            .gap(10.0)
            .child(input("task-label", &crate::i18n::t("Name"), &editor.label, "build", |s: &mut State| s.tasks.editor.as_mut().map(|e| &mut e.label)))
            .child(input("task-cmd", &crate::i18n::t("Command"), &editor.command, "cargo / npm / make", |s: &mut State| s.tasks.editor.as_mut().map(|e| &mut e.command)))
            .child(
                col().key("task-args").w_full().shrink().min_w(0.0).gap(3.0)
                    .child(text(crate::i18n::t("Arguments")).font(LABEL).color(p.muted))
                    .child(
                        col()
                            .key("task-args-box")
                            .w_full()
                            .shrink()
                            .min_w(0.0)
                            .radius(6.0)
                            .fill(p.layer1)
                            .border(1.0, p.border)
                            .px(8.0)
                            .py(6.0)
                            .child(
                                opencode_ui::style::field(&editor.args, BODY)
                                    .key("task-args-in")
                                    .w_full()
                                    .min_h(48.0)
                                    .return_inserts_newline(true)
                                    .wrap_anywhere()
                                    .color(p.text)
                                    .caret(p.text, p.selection)
                                    .placeholder("build --release", p.faint)
                                    .on_edit_opt(|s: &mut State| s.tasks.editor.as_mut().map(|e| &mut e.args)),
                            ),
                    ),
            )
            .child(input("task-cwd", &crate::i18n::t("Working directory (optional)"), &editor.cwd, "crates/core", |s: &mut State| s.tasks.editor.as_mut().map(|e| &mut e.cwd)))
            .child(input("task-tags", &crate::i18n::t("Tags (comma separated)"), &editor.tags, "backend, test", |s: &mut State| s.tasks.editor.as_mut().map(|e| &mut e.tags)))
            .child({
                let selected = editor_tag_list(editor);
                let known = known_tags(state);
                // Chips are pills that wrap onto new lines inside the modal.
                let mut preset_row = row().key("task-tags-presets").w_full().gap(6.0).flex_wrap();
                if known.is_empty() {
                    preset_row = preset_row.child(text(crate::i18n::t("No preset tags yet — type one above or manage tags.")).font(LABEL).color(p.faint));
                }
                for (ti, tag) in known.iter().enumerate() {
                    let chosen = selected.iter().any(|s| s.eq_ignore_ascii_case(tag));
                    let tag_for_click = tag.clone();
                    preset_row = preset_row.child(
                        row()
                            .key(format!("task-tags-preset-{ti}"))
                            .role("button")
                            .label(format!("#{tag}"))
                            .help(crate::i18n::t("Toggle tag"))
                            .h(22.0)
                            .px(8.0)
                            .center_y()
                            .radius(11.0)
                            .fill(if chosen { p.accent.alpha(0.16) } else { p.layer2.alpha(0.65) })
                            .border(1.0, if chosen { p.accent.alpha(0.45) } else { p.border })
                            .hover(p.hover.alpha(0.5))
                            .hit()
                            .on_press(move |s: &mut State| toggle_editor_tag(s, &tag_for_click))
                            .child(text(format!("#{tag}")).font(LABEL).color(if chosen { p.accent } else { p.muted })),
                    );
                }
                let mut selected_row = row().key("task-tags-selected").w_full().gap(6.0).flex_wrap();
                for (si, tag) in selected.iter().enumerate() {
                    let tag_for_click = tag.clone();
                    selected_row = selected_row.child(
                        row()
                            .key(format!("task-tags-remove-{si}"))
                            .role("button")
                            .label(format!("#{tag}"))
                            .help(crate::i18n::t("Remove tag"))
                            .h(22.0)
                            .px(8.0)
                            .gap(4.0)
                            .center_y()
                            .radius(11.0)
                            .fill(p.accent.alpha(0.14))
                            .border(1.0, p.accent.alpha(0.35))
                            .hover(p.danger.alpha(0.16))
                            .hit()
                            .on_press(move |s: &mut State| remove_editor_tag(s, &tag_for_click))
                            .child(text(format!("#{tag}")).font(LABEL).color(p.text))
                            .child(text("×").font(LABEL).color(p.muted)),
                    );
                }
                col().key("task-tags-picker").w_full().gap(6.0)
                    .child(text(crate::i18n::t("Preset tags")).font(LABEL).color(p.muted))
                    .child(preset_row)
                    .children((!selected.is_empty()).then(|| {
                        col().key("task-tags-selected-wrap").w_full().gap(6.0)
                            .child(text(crate::i18n::t("Task tags")).font(LABEL).color(p.muted))
                            .child(selected_row)
                    }))
            })
            .child(env_rows_editor(&editor.env_rows, p, true));
        let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::Form)
            .key("task-editor-card")
            .max_h(modal_h)
            .clip_rounded(12.0)
            .border(1.0, p.border)
            .modal_tx(true, |s: &mut State, _tx: &mut Tx| { s.tasks.editor = None; s.touch_chrome(); })
            .child(
                col().key("task-editor-body").w_full().padding(16.0).gap(10.0)
                    .child(text(title).font(opencode_ui::dialog::TITLE).color(p.text))
                    .child(
                        col()
                            .key("task-editor-scroll")
                            .w_full()
                            .shrink()
                            .min_h(0.0)
                            .max_h(fields_max_h)
                            .scroll(rune::ScrollSpec { stick_bottom: false })
                            .child(fields),
                    )
                    .children(editor.error.as_ref().map(|e| {
                        text(e.clone()).font(UI).color(p.danger).wrap()
                    }))
                    .child(
                        row().key("task-editor-foot").w_full().gap(8.0).justify_end()
                            .child(
                                button(crate::i18n::t("Cancel"), rune_kit::ButtonVariant::Ghost)
                                    .on_press(|s: &mut State| { s.tasks.editor = None; s.touch_chrome(); })
                                    .build(&opencode_ui::palette::kit(p))
                                    .key("task-editor-cancel"),
                            )
                            .child(
                                button(crate::i18n::t("Save"), rune_kit::ButtonVariant::Contrast)
                                    .on_press(|s: &mut State, tx: &mut Tx| {
                                        tx.instant();
                                        save_editor(s);
                                    })
                                    .build(&opencode_ui::palette::kit(p))
                                    .key("task-editor-save"),
                            ),
                    ),
            );
        let children = sized_modal("task-editor-modal", p, DialogSize::Large, Fit::Content, win, card);
        return Some(col().key("task-editor-overlay").absolute(0.0, 0.0).w_full().h_full().children(children));
    }
    if state.tasks.tag_editor {
        let presets = state.tasks.custom.tags.clone();
        let mut rows_col = col().key("tag-manager-list").w_full().gap(4.0);
        if presets.is_empty() {
            rows_col = rows_col.child(text(crate::i18n::t("No preset tags yet.")).font(UI).color(p.muted));
        }
        for (idx, tag) in presets.iter().enumerate() {
            let used = state
                .tasks
                .custom
                .tasks
                .iter()
                .filter(|t| t.tags.iter().any(|candidate| candidate.eq_ignore_ascii_case(tag)))
                .count();
            let tag_for_delete = tag.clone();
            rows_col = rows_col.child(
                row()
                    .key(format!("tag-manage-row-{idx}"))
                    .w_full()
                    .h(28.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(6.0)
                    .fill(p.layer1.alpha(0.6))
                    .child(text(format!("#{tag}")).font(UI).color(p.text).grow(1.0).shrink().min_w(0.0))
                    .children((used > 0).then(|| {
                        text(format!("{used} {}", crate::i18n::t("tasks")))
                            .font(LABEL)
                            .color(p.faint)
                    }))
                    .child(
                        row()
                            .key(format!("tag-manage-del-{idx}"))
                            .role("button")
                            .label(crate::i18n::t("Delete tag"))
                            .help(crate::i18n::t("Delete tag"))
                            .w(24.0)
                            .h(24.0)
                            .justify_center()
                            .center_y()
                            .radius(5.0)
                            .hover(p.danger.alpha(0.16))
                            .hit()
                            .on_press(move |s: &mut State, tx: &mut Tx| {
                                tx.instant();
                                remove_tag_everywhere(s, &tag_for_delete);
                                s.note_said("Tag deleted", tag_for_delete.clone());
                            })
                            .child(text("×").font(UI).color(p.danger)),
                    ),
            );
        }
        let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::Form)
            .key("task-tags-card")
            .max_h((win[1] - 32.0).max(220.0))
            .clip_rounded(12.0)
            .border(1.0, p.border)
            .modal_tx(true, |s: &mut State, _tx: &mut Tx| { s.tasks.tag_editor = false; s.touch_chrome(); })
            .child(
                col().key("task-tags-body").w_full().padding(16.0).gap(10.0)
                    .child(text(crate::i18n::t("Manage tags")).font(opencode_ui::dialog::TITLE).color(p.text))
                    .child(text(crate::i18n::t("Preset tags are suggested when editing a task. Deleting a tag also removes it from this project's custom tasks.")).font(UI).color(p.muted).wrap())
                    .child(col().key("tag-manager-scroll").max_h(220.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(rows_col))
                    .child(
                        row().key("tag-manager-add-row").w_full().gap(6.0).center_y()
                            .child(col().grow(1.0).shrink().min_w(0.0).child(
                                boxed_field(&state.tasks.tag_new, "tag-new-box", "backend, test", p, |s: &mut State| Some(&mut s.tasks.tag_new)),
                            ))
                            .child(
                                button(crate::i18n::t("Add tag"), rune_kit::ButtonVariant::Contrast)
                                    .on_press(|s: &mut State| {
                                        let tags = tasks::parse_tag_input(&s.tasks.tag_new.text);
                                        if !tags.is_empty() {
                                            add_preset_tags(s, tags);
                                            s.tasks.tag_new = TextEdit::default();
                                        }
                                        s.touch_chrome();
                                    })
                                    .build(&opencode_ui::palette::kit(p))
                                    .key("tag-manage-add"),
                            ),
                    )
                    .child(
                        row().key("task-tags-foot").w_full().gap(8.0).justify_end()
                            .child(button(crate::i18n::t("Close"), rune_kit::ButtonVariant::Ghost).on_press(|s: &mut State| { s.tasks.tag_editor = false; s.touch_chrome(); }).build(&opencode_ui::palette::kit(p))),
                    ),
            );
        let children = sized_modal("task-tags-modal", p, DialogSize::Normal, Fit::Content, win, card);
        return Some(col().key("task-tags-overlay").absolute(0.0, 0.0).w_full().h_full().children(children));
    }
    if state.tasks.env_editor {
        let env_fields_max_h = ((win[1] - 32.0).clamp(220.0, 680.0) - 160.0).max(100.0);
        let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::Form)
            .key("task-env-card")
            .max_h((win[1] - 32.0).max(220.0))
            .clip_rounded(12.0)
            .border(1.0, p.border)
            .modal_tx(true, |s: &mut State, _tx: &mut Tx| { s.tasks.env_editor = false; s.touch_chrome(); })
            .child(
                col().key("task-env-body").w_full().padding(16.0).gap(10.0)
                    .child(text(crate::i18n::t("Project environment variables")).font(opencode_ui::dialog::TITLE).color(p.text))
                    .child(text(crate::i18n::t("Applied to every task; per-task variables override these.")).font(UI).color(p.muted))
                    .child(
                        col()
                            .key("task-env-scroll")
                            .w_full()
                            .shrink()
                            .min_h(0.0)
                            .max_h(env_fields_max_h)
                            .scroll(rune::ScrollSpec { stick_bottom: false })
                            .child(env_rows_editor(&state.tasks.env_rows, p, false)),
                    )
                    .child(
                        row().key("task-env-foot").w_full().gap(8.0).justify_end()
                            .child(button(crate::i18n::t("Cancel"), rune_kit::ButtonVariant::Ghost).on_press(|s: &mut State| { s.tasks.env_editor = false; s.touch_chrome(); }).build(&opencode_ui::palette::kit(p)))
                            .child(button(crate::i18n::t("Save"), rune_kit::ButtonVariant::Contrast).on_press(|s: &mut State| {
                                match rows_to_env(&s.tasks.env_rows) {
                                    Ok(env) => {
                                        s.tasks.custom.env = env;
                                        s.tasks.env_editor = false;
                                        if save_custom_tasks(s) {
                                            s.note_said("Environment variables saved", "project environment updated");
                                        }
                                    }
                                    Err(err) => s.note_fault(err, None),
                                }
                                s.touch_chrome();
                            }).build(&opencode_ui::palette::kit(p))),
                    ),
            );
        let children = sized_modal("task-env-modal", p, DialogSize::Normal, Fit::Content, win, card);
        return Some(col().key("task-env-overlay").absolute(0.0, 0.0).w_full().h_full().children(children));
    }
    None
}

/// Debug scene helper: opens the editor with a long unbroken-ish argument string.
pub fn debug_open_long_task(state: &mut State) {
    state.tasks.editor = Some(TaskEditor {
        editing_label: Some("demo".into()),
        source: tasks::TaskSource::Custom,
        label: TextEdit::new("测试：环境变量与任务级覆盖"),
        command: TextEdit::new("sh"),
        args: TextEdit::new("-c echo APP_ENV=$APP_ENV; echo SHARED_TOKEN=$SHARED_TOKEN; echo TASK_ONLY=$TASK_ONLY;cho aaa=$aaa;"),
        cwd: TextEdit::new("crates/core"),
        tags: TextEdit::new("demo, ui"),
        env_rows: vec![EnvRow::default()],
        error: None,
    });
}
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn refresh_icon_spins_and_poll_expires_the_animation() {
        let mut state = State::default();
        assert_eq!(reload_spin_angle(&state), 0.0);
        state.tasks.reload_spin_start = Some(std::time::Instant::now() - std::time::Duration::from_millis(250));
        let angle = reload_spin_angle(&state);
        assert!(angle > 0.0 && angle <= std::f32::consts::TAU, "angle={angle}");
        let mut tx = Tx::default();
        assert!(poll(&mut state, &mut tx), "running animation keeps frames alive");
        assert!(state.tasks.reload_spin_start.is_some());
        state.tasks.reload_spin_start = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        assert!(poll(&mut state, &mut tx), "finishing frame redraws");
        assert!(state.tasks.reload_spin_start.is_none());
        assert_eq!(reload_spin_angle(&state), 0.0);
    }

    #[test]
    fn tag_library_add_delete_and_per_task_removal_persist() {
        let dir = std::env::temp_dir().join(format!("pi-rune-tag-lib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = State::default();
        state.cwd = Some(dir.display().to_string());

        // Create a task with a new tag directly: it joins the preset library too.
        open_editor(&mut state, None);
        {
            let editor = state.tasks.editor.as_mut().unwrap();
            editor.label = TextEdit::new("build");
            editor.command = TextEdit::new("cargo");
            editor.args = TextEdit::new("build");
            editor.tags = TextEdit::new("backend, api");
        }
        save_editor(&mut state);
        let saved = tasks::load_custom(&dir);
        assert_eq!(saved.tasks[0].tags, vec!["backend", "api"]);
        assert_eq!(saved.tags, vec!["backend", "api"]);

        // Preset creation from the manager's Add tag input.
        state.tasks.tag_new = TextEdit::new("ci, backend");
        let new_tags = tasks::parse_tag_input(&state.tasks.tag_new.text);
        add_preset_tags(&mut state, new_tags);
        assert_eq!(tasks::load_custom(&dir).tags, vec!["backend", "api", "ci"]);

        // Removing one tag from a task in the editor leaves the preset library intact.
        let task = state.tasks.all.iter().find(|t| t.label == "build").unwrap().clone();
        open_editor(&mut state, Some(&task));
        remove_editor_tag(&mut state, "backend");
        toggle_editor_tag(&mut state, "ci");
        save_editor(&mut state);
        let saved = tasks::load_custom(&dir);
        assert_eq!(saved.tasks[0].tags, vec!["api", "ci"]);
        assert!(saved.tags.contains(&"backend".to_owned()));

        // Deleting a tag from the manager removes it from presets and custom tasks.
        remove_tag_everywhere(&mut state, "ci");
        let saved = tasks::load_custom(&dir);
        assert!(!saved.tags.iter().any(|t| t == "ci"));
        assert_eq!(saved.tasks[0].tags, vec!["api"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn task_editor_persists_multiple_tags_to_custom_tasks() {
        let dir = std::env::temp_dir().join(format!("pi-rune-task-editor-tags-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = State::default();
        state.cwd = Some(dir.display().to_string());
        open_editor(&mut state, None);
        {
            let editor = state.tasks.editor.as_mut().unwrap();
            editor.label = TextEdit::new("backend test");
            editor.command = TextEdit::new("cargo");
            editor.args = TextEdit::new("test");
            editor.tags = TextEdit::new("backend, test api, #backend");
        }
        save_editor(&mut state);
        let saved = tasks::load_custom(&dir);
        assert_eq!(saved.tasks.len(), 1);
        assert_eq!(saved.tasks[0].label, "backend test");
        assert_eq!(saved.tasks[0].tags, vec!["backend", "test", "api"]);
        let task = state.tasks.all.iter().find(|t| t.label == "backend test").expect("task reloaded");
        assert_eq!(task.tags, vec!["backend", "test", "api"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopping_a_long_running_task_returns_immediately() {
        let dir = std::env::temp_dir().join(format!("pi-rune-task-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = State::default();
        state.cwd = Some(dir.display().to_string());
        let task = Task {
            id: "custom:sleep".into(),
            label: "sleep".into(),
            command: if cfg!(windows) { "ping" } else { "sleep" }.into(),
            args: if cfg!(windows) { vec!["-n".into(), "30".into()] } else { vec!["30".into()] },
            cwd: None,
            env: Default::default(),
            tags: Vec::new(),
            source: tasks::TaskSource::Custom,
        };
        run(&mut state, &task);
        let run_id = state.tasks.runs[0].run_id;
        let start = Instant::now();
        stop(&mut state, run_id);
        assert!(start.elapsed() < Duration::from_millis(500), "stop blocked the UI thread");
        let done = state.tasks.runs[0].done.clone();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(done.load(Ordering::Relaxed), "stopped task never reported done");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn task_completion_and_failure_notify_once_and_stopped_runs_stay_quiet() {
        use std::sync::atomic::AtomicBool;
        let make = |label: &str, ok: bool, stopped: bool| {
            let mut state = State::default();
            state.prefs.notices = true;
            state.prefs.desktop_notifications = false;
            state.prefs.notification_sound = false;
            state.window_focused = false;
            state.tasks.history.insert(
                label.to_owned(),
                TaskHistory {
                    status: RunStatus::Running,
                    last_line: "Starting…".into(),
                    output: Arc::new(Mutex::new(Vec::new())),
                    command_line: "cmd".into(),
                },
            );
            state.tasks.runs.push(RunningTask {
                run_id: 1,
                id: format!("custom:{label}"),
                label: label.to_owned(),
                command_line: "cmd".into(),
                output: Arc::new(Mutex::new(Vec::new())),
                child: Arc::new(Mutex::new(None)),
                pty: None,
                pty_pid: None,
                pty_taken: Arc::new(AtomicBool::new(false)),
                done: Arc::new(AtomicBool::new(true)),
                ok: Arc::new(AtomicBool::new(ok)),
                stopped: Arc::new(AtomicBool::new(stopped)),
            });
            state
        };
        let mut state = make("build", true, false);
        sync_history(&mut state);
        assert_eq!(state.toasts.current().map(|entry| entry.title.as_str()), Some("Task finished"));
        sync_history(&mut state);
        assert_eq!(state.toasts.stack.entries().len(), 1, "completion notifies once");

        let mut state = make("build", false, false);
        sync_history(&mut state);
        assert_eq!(state.toasts.current().map(|entry| entry.title.as_str()), Some("Task failed"));

        let mut state = make("build", false, true);
        sync_history(&mut state);
        assert!(state.toasts.current().is_none(), "user-stopped task is not a failure");
    }

    #[test]
    fn duplicate_or_previous_runs_with_the_same_label_do_not_loop_notifications() {
        use std::sync::atomic::AtomicBool;
        let mut state = State::default();
        state.prefs.notices = true;
        state.prefs.desktop_notifications = false;
        state.prefs.notification_sound = false;
        state.window_focused = false;
        state.tasks.history.insert(
            "shared".to_owned(),
            TaskHistory {
                status: RunStatus::Running,
                last_line: "Starting…".into(),
                output: Arc::new(Mutex::new(Vec::new())),
                command_line: "cmd".into(),
            },
        );
        // An old finished failed/stopped run remains in the run list while a new run is active.
        state.tasks.runs.push(RunningTask {
            run_id: 1,
            id: "custom:shared".into(),
            label: "shared".into(),
            command_line: "cmd".into(),
            output: Arc::new(Mutex::new(Vec::new())),
            child: Arc::new(Mutex::new(None)),
            pty: None,
            pty_pid: None,
            pty_taken: Arc::new(AtomicBool::new(false)),
            done: Arc::new(AtomicBool::new(true)),
            ok: Arc::new(AtomicBool::new(false)),
            stopped: Arc::new(AtomicBool::new(false)),
        });
        state.tasks.runs.push(RunningTask {
            run_id: 2,
            id: "zed:shared".into(),
            label: "shared".into(),
            command_line: "cmd".into(),
            output: Arc::new(Mutex::new(Vec::new())),
            child: Arc::new(Mutex::new(None)),
            pty: None,
            pty_pid: None,
            pty_taken: Arc::new(AtomicBool::new(false)),
            done: Arc::new(AtomicBool::new(false)),
            ok: Arc::new(AtomicBool::new(false)),
            stopped: Arc::new(AtomicBool::new(false)),
        });
        for _ in 0..10 {
            sync_history(&mut state);
        }
        assert_eq!(state.toasts.stack.entries().len(), 1, "old failed run notifies at most once");
        assert_eq!(state.tasks.history.get("shared").map(|h| h.status), Some(RunStatus::Running));
        state.tasks.runs[1].done.store(true, Ordering::Relaxed);
        state.tasks.runs[1].ok.store(true, Ordering::Relaxed);
        for _ in 0..10 {
            sync_history(&mut state);
        }
        assert_eq!(state.toasts.stack.entries().len(), 2, "new run adds one success, no loop");
        assert_eq!(state.tasks.history.get("shared").map(|h| h.status), Some(RunStatus::Succeeded));
    }

    #[test]
    fn closing_the_client_terminates_running_tasks() {
        let dir = std::env::temp_dir().join(format!("pi-rune-task-close-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = State::default();
        state.cwd = Some(dir.display().to_string());
        let task = Task {
            id: "custom:sleep".into(),
            label: "sleep".into(),
            command: if cfg!(windows) { "ping" } else { "sleep" }.into(),
            args: if cfg!(windows) { vec!["-n".into(), "30".into()] } else { vec!["30".into()] },
            cwd: None,
            env: Default::default(),
            tags: Vec::new(),
            source: tasks::TaskSource::Custom,
        };
        run(&mut state, &task);
        let done = state.tasks.runs[0].done.clone();
        shutdown(&mut state);
        assert!(done.load(Ordering::Relaxed), "shutdown must end running tasks");
        assert!(state.tasks.runs[0].child.lock().unwrap().is_none(), "child handle was not taken");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_task_prompt_masks_secrets_and_keeps_the_newest_log_tail() {
        use std::sync::Mutex;
        let mut state = State::default();
        state.prefs.language = crate::i18n::Language::SimplifiedChinese;
        let lines: Vec<String> = (0..220)
            .map(|i| if i == 219 { "ERROR: port 8080 already in use".to_owned() } else { format!("line {i}") })
            .collect();
        state.tasks.history.insert(
            "build".into(),
            TaskHistory {
                status: RunStatus::Failed,
                last_line: "ERROR: port 8080 already in use".into(),
                output: Arc::new(Mutex::new(lines)),
                command_line: "npm run build --token supersecret".into(),
            },
        );
        let prompt = failed_task_analysis_prompt(&state, "build").expect("failed task prompt");
        assert!(prompt.contains("任务「build」运行失败"), "{prompt}");
        assert!(prompt.contains("--token ••••"), "secret masked: {prompt}");
        assert!(!prompt.contains("supersecret"), "{prompt}");
        assert!(prompt.contains("ERROR: port 8080 already in use"), "{prompt}");
        assert!(prompt.contains("仅包含最后 160 行"), "bounded tail note: {prompt}");
        assert!(!prompt.contains("line 0\n"), "oldest line omitted: {prompt}");
        assert!(prompt.contains("line 219") || prompt.contains("ERROR: port 8080"));

        // Succeeded tasks do not offer the failed-log prompt.
        state.tasks.history.get_mut("build").expect("history").status = RunStatus::Succeeded;
        assert!(failed_task_analysis_prompt(&state, "build").is_none());
    }

    #[test]
    fn stop_all_and_restart_all_manage_the_running_set() {
        let dir = std::env::temp_dir().join(format!("pi-rune-task-bulk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = State::default();
        state.cwd = Some(dir.display().to_string());
        let task = Task {
            id: "custom:sleep".into(),
            label: "sleep".into(),
            command: if cfg!(windows) { "ping" } else { "sleep" }.into(),
            args: if cfg!(windows) { vec!["-n".into(), "30".into()] } else { vec!["30".into()] },
            cwd: None,
            env: Default::default(),
            tags: Vec::new(),
            source: tasks::TaskSource::Custom,
        };
        state.tasks.all.push(task.clone());
        run(&mut state, &task);
        let first_id = state.tasks.runs[0].run_id;
        restart(&mut state, first_id);
        assert_eq!(state.tasks.runs.len(), 1, "single restart replaces its run");
        assert_ne!(state.tasks.runs[0].run_id, first_id);
        let single_restarted = state.tasks.runs[0].run_id;
        restart_all(&mut state);
        assert_eq!(state.tasks.runs.len(), 1, "restart replaces the running task");
        assert_ne!(state.tasks.runs[0].run_id, first_id);
        assert_ne!(state.tasks.runs[0].run_id, single_restarted);
        let done = state.tasks.runs[0].done.clone();
        stop_all(&mut state);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(done.load(Ordering::Relaxed), "stop_all did not finish the task");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
