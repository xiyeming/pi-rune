//! A local PTY for the terminal panel.
//!
//! pi has no PTY service: its RPC exposes one-shot `bash`, not an interactive shell. So the
//! terminal's byte stream comes from a PTY this client spawns itself (`portable-pty`, the
//! wezterm crate — cross-platform, maintained, no unsafe in our code). The VT side (parsing those
//! bytes into a screen) is `opencode-rune/crates/terminal`'s `spawn_stream`, which needs nothing
//! but the bytes — its `spawn_persistent_pty` path is OpenCode-server-only and is not used here.
//!
//! This module owns the process and the pipes: spawn, read, write, resize, and the kill on drop.
//! The screen and the drawing live elsewhere so they can be tested without a shell.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// One running shell under a pseudo-terminal.
pub struct Pty {
    writer: Mutex<Box<dyn Write + Send>>,
    master: Mutex<Box<dyn portable_pty::MasterPty + Send>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    /// Everything the shell has written, as it arrives. Bounded by [`Self::BUFFER_CAP`]: a runaway
    /// `yes` must not grow the window's memory without limit.
    buffer: Arc<Mutex<Vec<u8>>>,
    alive: Arc<AtomicBool>,
    /// Per-subscriber output queues (task log parser, attached task terminal tabs).
    subscribers: Subscribers,
}

type Subscribers = Arc<Mutex<std::collections::BTreeMap<u64, Arc<Mutex<Vec<u8>>>>>>;

/// Upper bound on a single unread subscriber queue so a stalled tab cannot grow memory unbounded.
const SUB_QUEUE_CAP: usize = 2 * 1024 * 1024;

static NEXT_SUB_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// An independent stream of bytes written to a PTY after subscribing (optionally replaying the
/// current screen buffer). Dropping it unsubscribes cleanly.
pub struct PtySubscription {
    id: u64,
    queue: Arc<Mutex<Vec<u8>>>,
    registry: Subscribers,
}

impl PtySubscription {
    pub fn take_output(&self) -> Vec<u8> {
        std::mem::take(&mut *self.queue.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn has_pending(&self) -> bool {
        !self.queue.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }
}

impl Drop for PtySubscription {
    fn drop(&mut self) {
        self.registry.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
    }
}

impl Pty {
    /// How much unread output is kept between frames.
    pub const BUFFER_CAP: usize = 256 * 1024;

    /// Spawns `shell` (or `$SHELL`) in `cwd` with `cols × rows` cells. `cell` is the pixel size of
    /// one cell, which `TIOCSWINSZ` carries so full-screen programs size themselves correctly.
    pub fn spawn(
        shell: Option<&str>,
        cwd: Option<&std::path::Path>,
        cols: u16,
        rows: u16,
        cell: (u32, u32),
        waker: rune::Waker,
    ) -> Result<Self, String> {
        let program = shell
            .map(str::to_owned)
            .or_else(|| std::env::var("SHELL").ok())
            .unwrap_or_else(|| "/bin/sh".to_owned());
        Self::spawn_command(&program, &["-l".to_owned()], cwd, cols, rows, cell, waker)
    }

    /// Spawns an explicit program with `args` under a PTY (used by tmux attach / ssh remote shell).
    pub fn spawn_command(
        program: &str,
        args: &[String],
        cwd: Option<&std::path::Path>,
        cols: u16,
        rows: u16,
        cell: (u32, u32),
        waker: rune::Waker,
    ) -> Result<Self, String> {
        Self::spawn_command_with_env(program, args, cwd, &std::collections::BTreeMap::new(), cols, rows, cell, waker)
    }

    /// Like [`Self::spawn_command`], also injecting explicit environment variables (for tasks).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_command_with_env(
        program: &str,
        args: &[String],
        cwd: Option<&std::path::Path>,
        envs: &std::collections::BTreeMap<String, String>,
        cols: u16,
        rows: u16,
        cell: (u32, u32),
        waker: rune::Waker,
    ) -> Result<Self, String> {
        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize {
                rows: rows.max(2),
                cols: cols.max(8),
                pixel_width: (cell.0 * cols as u32).min(u16::MAX as u32) as u16,
                pixel_height: (cell.1 * rows as u32).min(u16::MAX as u32) as u16,
            })
            .map_err(|error| format!("openpty: {error}"))?;

        let mut command = portable_pty::CommandBuilder::new(program);
        command.args(args);
        // Never nest inside a parent tmux session when attaching another tmux session.
        command.env_remove("TMUX");
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        for (k, v) in envs {
            command.env(k.as_str(), v.as_str());
        }
        if let Some(cwd) = cwd {
            command.cwd(cwd);
        }
        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|error| format!("spawn {program}: {error}"))?;
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().map_err(|error| error.to_string())?;
        let writer = pair.master.take_writer().map_err(|error| error.to_string())?;
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let subscribers: Subscribers = Arc::new(Mutex::new(std::collections::BTreeMap::new()));
        {
            let buffer = buffer.clone();
            let subscribers = subscribers.clone();
            let alive = alive.clone();
            let waker = waker.clone();
            std::thread::Builder::new()
                .name("pi-pty-reader".into())
                .stack_size(128 * 1024)
                .spawn(move || {
                    let mut chunk = [0u8; 8192];
                    loop {
                        match reader.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                {
                                    // Lock order buffer -> subscribers is shared with subscribe(): atomic snapshot + register.
                                    let mut guard = buffer.lock().unwrap_or_else(|e| e.into_inner());
                                    let subs = subscribers.lock().unwrap_or_else(|e| e.into_inner());
                                    guard.extend_from_slice(&chunk[..n]);
                                    if guard.len() > Pty::BUFFER_CAP {
                                        let drop_to = guard.len() - Pty::BUFFER_CAP;
                                        guard.drain(..drop_to);
                                    }
                                    for q in subs.values() {
                                        let mut qg = q.lock().unwrap_or_else(|e| e.into_inner());
                                        qg.extend_from_slice(&chunk[..n]);
                                        if qg.len() > SUB_QUEUE_CAP {
                                            let drop_to = qg.len() - SUB_QUEUE_CAP;
                                            qg.drain(..drop_to);
                                        }
                                    }
                                }
                                waker();
                            }
                        }
                    }
                    alive.store(false, Ordering::Relaxed);
                })
                .map_err(|error| error.to_string())?;
        }

        Ok(Pty {
            writer: Mutex::new(writer),
            master: Mutex::new(pair.master),
            child: Mutex::new(child),
            buffer,
            alive,
            subscribers,
        })
    }

    /// Subscribes to raw PTY output independently of `take_output`. When `replay_buffer` is true
    /// the new queue is pre-filled with the recent output buffer so an attaching terminal renders
    /// the current screen immediately, then receives every byte that follows without gaps or dups.
    pub fn subscribe(&self, replay_buffer: bool) -> PtySubscription {
        let id = NEXT_SUB_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let b = self.buffer.lock().unwrap_or_else(|e| e.into_inner());
        let mut subs = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        let init = if replay_buffer { b.clone() } else { Vec::new() };
        let q = Arc::new(Mutex::new(init));
        subs.insert(id, q.clone());
        drop(subs);
        drop(b);
        PtySubscription { id, queue: q, registry: self.subscribers.clone() }
    }

    /// Non-blocking exit code of the direct child process, if it has terminated.
    pub fn try_exit_code(&self) -> Option<u32> {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        child.try_wait().ok().flatten().map(|s| s.exit_code())
    }

    pub fn process_id(&self) -> Option<u32> {
        self.child.lock().unwrap_or_else(|e| e.into_inner()).process_id()
    }

    /// Kills and reaps the direct child process. Intended for background threads.
    pub fn kill_child(&self) {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Whether output has arrived since the last [`Self::take_output`] (used for unread dots on
    /// background terminal tabs without draining the buffer).
    pub fn has_pending(&self) -> bool {
        !self.buffer.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Takes the bytes that arrived since the last call — what the VT engine is fed.
    pub fn take_output(&self) -> Vec<u8> {
        let mut guard = self.buffer.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    }

    /// Sends keyboard input / pasted text to the shell.
    pub fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        guard.write_all(bytes)?;
        guard.flush()
    }

    /// Tells the programs inside the new window size.
    pub fn resize(&self, cols: u16, rows: u16, cell: (u32, u32)) -> Result<(), String> {
        let master = self.master.lock().unwrap_or_else(|e| e.into_inner());
        master.resize(portable_pty::PtySize {
            rows: rows.max(2),
            cols: cols.max(8),
            pixel_width: (cell.0 * cols as u32).min(u16::MAX as u32) as u16,
            pixel_height: (cell.1 * rows as u32).min(u16::MAX as u32) as u16,
        })
        .map_err(|error| error.to_string())
    }

    /// Terminates the whole process tree running inside this PTY (shell children and
    /// grandchildren), not just the direct shell process.
    ///
    /// Must be called **before** the `Pty` is dropped: once the shell is reaped, its orphaned
    /// children get reparented to PID 1 and can no longer be found by walking `ppid` links.
    /// Snapshots descendants synchronously (one fast `ps` call, milliseconds), sends `SIGTERM`
    /// right away, and escalates to `SIGKILL` 150 ms later on a background thread so the UI never
    /// sleeps. Dropping `Pty` afterwards kills and reaps the direct shell idempotently.
    pub fn terminate_tree(&self) {
        #[cfg(windows)]
        if let Some(pid) = self.process_id() {
            std::thread::spawn(move || {
                let _ = std::process::Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            });
        }
        #[cfg(not(windows))]
        if let Some(pid) = self.process_id() {
            let descendants = crate::tasks_ui::descendants_of(pid);
            signal_pids(&descendants, "-TERM");
            if !descendants.is_empty() {
                std::thread::Builder::new()
                    .name("pty-tree-sigkill".into())
                    .spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(150));
                        signal_pids(&descendants, "-KILL");
                    })
                    .ok();
            }
        }
    }

    /// Whether the shell is still running.
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        // A shell that outlives the window is a leaked process. Kill first, then reap so it does
        // not linger as a zombie.
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(not(windows))]
fn signal_pids(pids: &[u32], sig: &str) {
    if pids.is_empty() { return }
    let mut cmd = std::process::Command::new("kill");
    cmd.arg(sig);
    for p in pids { cmd.arg(p.to_string()); }
    let _ = cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shell_runs_under_the_pty_and_its_output_is_readable() {
        let pty = Pty::spawn(Some("/bin/sh"), None, 40, 10, (8, 18), std::sync::Arc::new(|| {})).expect("a pty");
        let _ = pty.write(b"echo pty-marker-42\n");
        // The reader thread fills the buffer asynchronously.
        let mut seen = Vec::new();
        for _ in 0..200 {
            let chunk = pty.take_output();
            seen.extend_from_slice(&chunk);
            if String::from_utf8_lossy(&seen).contains("pty-marker-42") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let text = String::from_utf8_lossy(&seen).into_owned();
        assert!(text.contains("pty-marker-42"), "shell output was {text:?}");
    }

    #[test]
    fn resizing_is_accepted_and_the_shell_keeps_running() {
        let pty = Pty::spawn(Some("/bin/sh"), None, 40, 10, (8, 18), std::sync::Arc::new(|| {})).expect("a pty");
        pty.resize(80, 24, (8, 18)).expect("a resize");
        let _ = pty.write(b"echo still-here-7\n");
        let mut seen = String::new();
        for _ in 0..200 {
            seen.push_str(&String::from_utf8_lossy(&pty.take_output()));
            if seen.contains("still-here-7") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(seen.contains("still-here-7"), "{seen:?}");
    }

    #[test]
    fn tmux_client_drop_keeps_session_for_reattach() {
        if !crate::tmux::available() {
            return;
        }
        let name = crate::tmux::new_unique_name();
        let args = vec!["attach-session".to_owned(), "-t".to_owned(), name.clone()];
        {
            crate::tmux::ensure_session(&name, None).unwrap();
            let pty1 = Pty::spawn_command("tmux", &args, None, 80, 24, (8, 18), std::sync::Arc::new(|| {})).expect("attach 1");
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = pty1.write(b"echo first-attach-marker\n");
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = pty1.take_output();
            // pty1 dropped here -> local tmux client exits
        }
        assert!(crate::tmux::session_exists(&name), "tmux session survives client PTY drop");
        let pty2 = Pty::spawn_command("tmux", &args, None, 80, 24, (8, 18), std::sync::Arc::new(|| {})).expect("attach 2");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let _ = pty2.write(b"echo second-attach-marker\n");
        let mut seen = String::new();
        for _ in 0..100 {
            seen.push_str(&String::from_utf8_lossy(&pty2.take_output()));
            if seen.contains("second-attach-marker") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(seen.contains("second-attach-marker"), "reattached terminal runs commands: {seen}");
        drop(pty2);
        crate::tmux::kill_session(&name);
    }
}
