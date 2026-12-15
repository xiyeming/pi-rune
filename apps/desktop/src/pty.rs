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
        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize {
                rows: rows.max(2),
                cols: cols.max(8),
                pixel_width: (cell.0 * cols as u32).min(u16::MAX as u32) as u16,
                pixel_height: (cell.1 * rows as u32).min(u16::MAX as u32) as u16,
            })
            .map_err(|error| format!("openpty: {error}"))?;

        let mut command = portable_pty::CommandBuilder::new(&program);
        // A login shell, so zsh/bash read their rc files and the prompt looks like the user's own
        // (`zsh -l` sources .zprofile / .zshrc; `bash -l` reads .bash_profile).
        command.args(["-l"]);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        if let Some(cwd) = cwd {
            command.cwd(cwd);
        }
        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|error| format!("spawn {program}: {error}"))?;
        // The slave side belongs to the child now; keeping our copy open would mean the reader
        // never sees EOF after the shell exits.
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().map_err(|error| error.to_string())?;
        let writer = pair.master.take_writer().map_err(|error| error.to_string())?;
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let alive = Arc::new(AtomicBool::new(true));
        {
            let buffer = buffer.clone();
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
                                let mut guard = buffer.lock().unwrap_or_else(|e| e.into_inner());
                                guard.extend_from_slice(&chunk[..n]);
                                if guard.len() > Pty::BUFFER_CAP {
                                    let drop_to = guard.len() - Pty::BUFFER_CAP;
                                    guard.drain(..drop_to);
                                }
                                drop(guard);
                                // Without this the echo of a keystroke would sit in the buffer
                                // until some unrelated event drew a frame: the terminal felt laggy
                                // until the mouse moved.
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
        })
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
}
