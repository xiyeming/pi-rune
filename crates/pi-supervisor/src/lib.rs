//! Supervises the `pi --mode rpc` child process.
//!
//! Three threads, and no locks on the UI path:
//!
//! * **reader** — owns pi's stdout, feeds the LF-only decoder, pushes records into a bounded
//!   [`EventQueue`], and calls the wake callback once per batch.
//! * **writer** — owns pi's stdin, so a slow pipe stalls a command writer and never the UI.
//! * **reaper** — polls `try_wait` and records the exit code; [`Supervisor::poll`] (UI thread)
//!   turns that into a status change and a restart decision.
//!
//! The UI thread only calls [`Supervisor::drain`], [`Supervisor::send`], [`Supervisor::poll`],
//! [`Supervisor::reply_ui`]. Nothing here knows about Rune, so the same supervisor drives a TUI,
//! a headless test, or the app.

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod backoff;
mod queue;

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use pi_protocol::command::{Command as PiCommand, frame};
use pi_protocol::record::{ProtocolError, Record, decode};
use pi_protocol::ui::UiResponse;

pub use backoff::{Backoff, ExitVerdict, LADDER, STABLE_AFTER};
pub use queue::{CAPACITY, EventQueue};

/// How many stderr lines to keep for diagnostics. stderr is never parsed as protocol data.
const STDERR_TAIL: usize = 200;
/// Records drained per [`Supervisor::drain`] call, so one huge burst cannot starve a frame.
pub const DRAIN_LIMIT: usize = 256;
/// How often the reaper checks for exit. Well below a frame's worth of perceived latency.
const REAP_INTERVAL: Duration = Duration::from_millis(50);
/// How many commands may wait for pi's stdin.
///
/// An unbounded channel turns a stalled peer into unbounded growth: every keystroke-sized command
/// would sit in memory until pi reads again. Bounded, a full channel is reported instead.
pub const COMMAND_QUEUE: usize = 256;

/// Worker threads do no deep recursion (a read loop, a write loop, a `try_wait` poll), so they do
/// not need the 2 MiB default stack.
// 8 MiB: the stdout reader recursively deserializes (and drops) nested JSON records;
// 256 KiB overflowed the stack on deep records in debug builds.
const THREAD_STACK: usize = 8 * 1024 * 1024;

/// How many lifecycle notes may wait for the UI thread.
///
/// A peer that writes garbage faster than the UI drains it would otherwise grow this without
/// bound — each rejected frame is one note. Keeping the newest is what matters: the oldest notes
/// describe a moment the UI has already moved past.
pub const MAX_NOTES: usize = 64;

/// How to launch pi.
#[derive(Clone, Debug)]
pub struct Config {
    /// The executable. Defaults to `pi` on `PATH`.
    pub program: PathBuf,
    /// Defaults to `["--mode", "rpc"]`.
    pub args: Vec<String>,
    /// Working directory: the workspace pi operates on.
    pub cwd: Option<PathBuf>,
    /// Extra environment applied on top of the inherited one.
    pub env: Vec<(String, String)>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            program: PathBuf::from("pi"),
            args: vec!["--mode".into(), "rpc".into()],
            cwd: None,
            env: Vec::new(),
        }
    }
}

impl Config {
    /// A session in `cwd`.
    pub fn in_dir(cwd: impl Into<PathBuf>) -> Self {
        Self { cwd: Some(cwd.into()), ..Self::default() }
    }

    /// Appends pi flags (`--model`, `--name`, `--no-session`, …).
    pub fn with_args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }
}

/// Where the child is in its lifecycle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Spawned; no output yet.
    Starting,
    /// An ordered restart is pending at `restart_at`.
    Retrying { restart_at: Instant, attempt: u32 },
    Running,
    /// Exited on its own (or was killed). `code` is `None` when it was signalled.
    Exited { code: Option<i32> },
    /// Shutdown requested by us: never restarted.
    Stopped,
}

impl Status {
    pub fn is_live(&self) -> bool {
        matches!(self, Status::Starting | Status::Running)
    }

    /// Live, or about to be — the state where a command is worth queuing.
    pub fn will_be_live(&self) -> bool {
        self.is_live() || matches!(self, Status::Retrying { .. })
    }
}

/// Something only the supervisor knows: process lifecycle and I/O faults.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    SpawnFailed { error: String },
    WriteFailed { error: String },
    Exited { code: Option<i32> },
    FrameRejected { error: String },
    RecordRejected { error: String },
}

enum WriterMsg {
    Line(String),
}

/// One running pi.
pub struct Supervisor {
    config: Config,
    wake: Arc<dyn Fn() + Send + Sync>,
    queue: Arc<EventQueue>,
    notes: Arc<Mutex<Vec<Note>>>,
    stderr: Arc<Mutex<Vec<String>>>,
    child: Option<Arc<Mutex<Child>>>,
    writer: Option<SyncSender<WriterMsg>>,
    /// Exit code recorded by the reaper, consumed by [`Supervisor::poll`].
    exit: Arc<Mutex<Option<Option<i32>>>>,
    status: Status,
    backoff: Backoff,
    started_at: Option<Instant>,
    restart_at: Option<Instant>,
    next_id: AtomicU64,
    stopping: bool,
}

impl Supervisor {
    /// Spawns and starts pumping. `wake` is called from the reader thread whenever records land;
    /// it must only schedule a frame (a Rune waker, an `AtomicBool`, a channel send).
    pub fn spawn(config: Config, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let mut supervisor = Self {
            config,
            wake: Arc::new(wake),
            queue: EventQueue::new(),
            notes: Arc::new(Mutex::new(Vec::new())),
            stderr: Arc::new(Mutex::new(Vec::new())),
            child: None,
            writer: None,
            exit: Arc::new(Mutex::new(None)),
            status: Status::Stopped,
            backoff: Backoff::default(),
            started_at: None,
            restart_at: None,
            next_id: AtomicU64::new(1),
            stopping: false,
        };
        supervisor.launch(Instant::now());
        supervisor
    }

    pub fn queue(&self) -> Arc<EventQueue> {
        Arc::clone(&self.queue)
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn backoff(&self) -> Backoff {
        self.backoff
    }

    /// Takes up to [`DRAIN_LIMIT`] records, oldest first.
    pub fn drain(&self) -> Vec<Record> {
        self.queue.drain(DRAIN_LIMIT)
    }

    pub fn drain_notes(&self) -> Vec<Note> {
        std::mem::take(&mut lock(&self.notes))
    }

    /// The tail of pi's stderr, for the diagnostics panel.
    pub fn stderr_tail(&self) -> Vec<String> {
        lock(&self.stderr).clone()
    }

    /// Sends a command, returning the id pi will echo.
    ///
    /// `tag` becomes the id's prefix (`prompt-3`), so a response is classified without a side
    /// table — responses interleave with events arbitrarily.
    pub fn send(&mut self, tag: &str, command: &PiCommand) -> Option<String> {
        let id = format!("{tag}-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let writer = self.writer.as_ref()?;
        match writer.try_send(WriterMsg::Line(frame(command, Some(&id)))) {
            Ok(()) => Some(id),
            // A full queue means pi stopped reading. Blocking the UI thread here would freeze the
            // window, and growing the queue would leak: report it and let the caller retry.
            Err(TrySendError::Full(_)) => {
                push_note(&self.notes, Note::WriteFailed { error: "pi is not reading its stdin".into() });
                None
            }
            Err(TrySendError::Disconnected(_)) => None,
        }
    }

    /// Answers an extension dialog. Safe to call after the child died: the reply is dropped.
    pub fn reply_ui(&mut self, id: &str, response: UiResponse<'_>) {
        if let Some(writer) = &self.writer {
            let _ = writer.try_send(WriterMsg::Line(response.frame(id)));
        }
    }

    pub fn can_write(&self) -> bool {
        self.writer.is_some() && self.status.is_live()
    }

    /// Advances the restart policy. Returns true when a new child was launched, which means every
    /// cached bit of pi state (`get_state`, `get_messages`, model list) must be re-read.
    pub fn poll(&mut self, now: Instant) -> bool {
        if self.stopping {
            return false;
        }

        // 1. Fold a reported exit into the status.
        if let Some(code) = lock(&self.exit).take()
            && self.status.is_live()
        {
            {
                let uptime = self.started_at.map(|at| now.saturating_duration_since(at));
                self.writer = None;
                self.child = None;
                self.status = Status::Exited { code };
                match self.backoff.observe_exit(uptime, false) {
                    ExitVerdict::Restart { delay, .. } => self.restart_at = Some(now + delay),
                    ExitVerdict::Stop { .. } => self.restart_at = None,
                }
            }
        }

        // 2. Restart when the ladder says so.
        if matches!(self.status, Status::Exited { .. }) {
            let due = self.restart_at.unwrap_or(now);
            if now < due {
                return false;
            }
            self.launch(now);
            return true;
        }
        false
    }

    /// The pending restart, for a countdown in the reconnect row.
    pub fn restart_at(&self) -> Option<Instant> {
        self.restart_at
    }

    /// Requests an orderly shutdown: close stdin and let pi dispose its runtime.
    pub fn shutdown(&mut self) {
        self.stopping = true;
        self.status = Status::Stopped;
        self.restart_at = None;
        // Dropping the sender ends the writer thread, which drops pi's stdin: that is pi's
        // documented orderly-shutdown request.
        self.writer = None;
    }

    /// Ends the child now. Use only when an orderly shutdown did not finish in time.
    pub fn kill(&mut self) {
        self.stopping = true;
        self.status = Status::Stopped;
        self.restart_at = None;
        self.writer = None;
        if let Some(child) = &self.child {
            let _ = lock(child).kill();
        }
    }

    // ---- internals -------------------------------------------------------------------------

    fn launch(&mut self, now: Instant) {
        self.status = Status::Starting;
        self.restart_at = None;
        *lock(&self.exit) = None;

        let mut command = Command::new(&self.config.program);
        command
            .args(&self.config.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cwd) = &self.config.cwd {
            command.current_dir(cwd);
        }
        for (key, value) in &self.config.env {
            command.env(key, value);
        }

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                self.on_spawn_failed(format!("{error}"), now);
                return;
            }
        };

        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            self.on_spawn_failed("pi's stdio was not piped".into(), now);
            return;
        };
        let stderr = child.stderr.take();

        self.started_at = Some(now);
        let child = Arc::new(Mutex::new(child));
        self.child = Some(Arc::clone(&child));
        self.status = Status::Running;

        self.start_writer(stdin);
        self.start_reader(stdout);
        if let Some(stderr) = stderr {
            self.start_stderr(stderr);
        }
        self.start_reaper(child);
    }

    fn on_spawn_failed(&mut self, error: String, now: Instant) {
        push_note(&self.notes, Note::SpawnFailed { error });
        self.status = Status::Exited { code: None };
        match self.backoff.observe_exit(None, true) {
            ExitVerdict::Restart { delay, .. } => {
                self.restart_at = Some(now + delay);
                self.status = Status::Retrying {
                    restart_at: now + delay,
                    attempt: self.backoff.failures(),
                };
            }
            ExitVerdict::Stop { .. } => self.restart_at = None,
        }
    }

    fn start_writer(&mut self, stdin: ChildStdin) {
        let (tx, rx) = sync_channel::<WriterMsg>(COMMAND_QUEUE);
        let notes = Arc::clone(&self.notes);
        let wake = Arc::clone(&self.wake);
        drop(
            std::thread::Builder::new()
                .name("pi-stdin".into())
                .stack_size(THREAD_STACK)
                .spawn(move || {
                    let mut stdin = stdin;
                    for message in rx {
                        match message {
                            WriterMsg::Line(line) => {
                                let write = stdin
                                    .write_all(line.as_bytes())
                                    .and_then(|()| stdin.flush());
                                if let Err(error) = write {
                                    push_note(&notes, Note::WriteFailed { error: error.to_string() });
                                    wake();
                                    return;
                                }
                            }
                        }
                    }
                }),
        );
        self.writer = Some(tx);
    }

    fn start_reader(&mut self, stdout: std::process::ChildStdout) {
        let queue = Arc::clone(&self.queue);
        let notes = Arc::clone(&self.notes);
        let wake = Arc::clone(&self.wake);
        drop(
            std::thread::Builder::new()
                .name("pi-stdout".into())
                .stack_size(THREAD_STACK)
                .spawn(move || {
                    let mut reader = BufReader::with_capacity(64 << 10, stdout);
                    let mut decoder = pi_protocol::frame::Decoder::new();
                    let mut chunk = vec![0u8; 32 << 10];
                    loop {
                        let read = match reader.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(n) => n,
                            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        };
                        let mut landed = false;
                        let mut rejected: Vec<Note> = Vec::new();
                        decoder.feed(&chunk[..read], &mut |frame| match frame {
                            Ok(line) => match decode(line) {
                                Ok(record) => {
                                    queue.push(record);
                                    landed = true;
                                }
                                Err(ProtocolError::Json(error)) => {
                                    rejected.push(Note::RecordRejected { error })
                                }
                                Err(error) => {
                                    rejected.push(Note::RecordRejected { error: error.to_string() })
                                }
                            },
                            Err(error) => {
                                rejected.push(Note::FrameRejected { error: error.to_string() })
                            }
                        });
                        for note in rejected {
                            push_note(&notes, note);
                            landed = true;
                        }
                        if landed {
                            wake();
                        }
                    }
                    // EOF: the reaper reports the exit code; wake so the UI notices the silence.
                    wake();
                }),
        );
    }

    fn start_stderr(&mut self, stderr: std::process::ChildStderr) {
        let tail = Arc::clone(&self.stderr);
        drop(
            std::thread::Builder::new()
                .name("pi-stderr".into())
                .stack_size(THREAD_STACK)
                .spawn(move || {
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        let mut tail = lock(&tail);
                        tail.push(line);
                        if tail.len() > STDERR_TAIL {
                            tail.remove(0);
                        }
                    }
                }),
        );
    }

    fn start_reaper(&mut self, child: Arc<Mutex<Child>>) {
        let exit = Arc::clone(&self.exit);
        let notes = Arc::clone(&self.notes);
        let wake = Arc::clone(&self.wake);
        drop(
            std::thread::Builder::new()
                .name("pi-reaper".into())
                .stack_size(THREAD_STACK)
                .spawn(move || {
                    loop {
                        let code = {
                            let mut child = lock(&child);
                            match child.try_wait() {
                                Ok(Some(status)) => Some(status.code()),
                                Ok(None) => None,
                                Err(_) => Some(None),
                            }
                        };
                        if let Some(code) = code {
                            lock(&exit).replace(code);
                            push_note(&notes, Note::Exited { code });
                            wake();
                            return;
                        }
                        std::thread::sleep(REAP_INTERVAL);
                    }
                }),
        );
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Appends a note, dropping the oldest beyond [`MAX_NOTES`]. Called from the reader, writer and
/// reaper threads, so it must stay allocation-free apart from the note itself.
fn push_note(notes: &Mutex<Vec<Note>>, note: Note) {
    let mut notes = lock(notes);
    notes.push(note);
    if notes.len() > MAX_NOTES {
        let extra = notes.len() - MAX_NOTES;
        notes.drain(..extra);
    }
}

/// A dropped supervisor must not leave a `pi` process behind: the window closing, or a panic
/// unwinding out of the app, both end here.
///
/// This checks the child rather than trusting `stopping`: a `pi` that ignored its stdin EOF would
/// otherwise outlive the window for as long as it liked.
impl Drop for Supervisor {
    fn drop(&mut self) {
        self.writer = None;
        let Some(child) = &self.child else {
            return;
        };
        let mut child = lock(child);
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
            // Reap here: the reaper thread may be waiting on the same lock, and an un-reaped
            // child stays a zombie for the life of the process.
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_keep_the_newest_and_stop_growing() {
        let notes = Mutex::new(Vec::new());
        for i in 0..(MAX_NOTES + 20) {
            push_note(&notes, Note::RecordRejected { error: i.to_string() });
        }
        let held = lock(&notes);
        assert_eq!(held.len(), MAX_NOTES);
        match held.first() {
            Some(Note::RecordRejected { error }) => assert_eq!(error, "20"),
            other => panic!("expected the oldest kept note to be #20, got {other:?}"),
        }
        match held.last() {
            Some(Note::RecordRejected { error }) => {
                assert_eq!(error.as_str(), (MAX_NOTES + 19).to_string())
            }
            other => panic!("expected the newest note last, got {other:?}"),
        }
    }
}
