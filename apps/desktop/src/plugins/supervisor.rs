//! Per-plugin child process: JSONL stdio threads, bounded line length, stderr tail, exit tracking.

use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use super::manifest::Manifest;

pub const MAX_LINE: usize = 1024 * 1024;
const STDERR_LINES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Stopped,
    Running,
    Failed(String),
}

pub struct PluginProcess {
    pub id: String,
    pub dir: PathBuf,
    pub status: Status,
    pub rx: mpsc::Receiver<String>,
    pub tx: Option<mpsc::SyncSender<String>>,
    pub child: Option<std::process::Child>,
    pub stderr: Arc<Mutex<std::collections::VecDeque<String>>>,
    pub logs: std::collections::VecDeque<String>,
    pub restarts: u32,
    pub retry_at: Option<std::time::Instant>,
}

impl PluginProcess {
    pub fn spawn(manifest: &Manifest, dir: &Path, waker: Option<rune::Waker>) -> Result<Self, String> {
        let program = manifest
            .entry
            .command
            .first()
            .ok_or_else(|| "main.command is empty".to_owned())?;
        let args = &manifest.entry.command[1..];
        let mut child = std::process::Command::new(program)
            .args(args)
            .current_dir(dir)
            .env("PIRUNE_PLUGIN_ID", &manifest.id)
            .env("PIRUNE_PLUGIN_DIR", dir)
            .env("PIRUNE_PLUGIN_API", &manifest.api)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn {program}: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr = child.stderr.take().ok_or("no stderr")?;

        // stdin writer: the UI only queues lines; a blocked pipe never stalls a frame.
        let debug = std::env::var_os("PIRUNE_PLUGIN_DEBUG").is_some();
        let debug_id = manifest.id.clone();
        let (tx, line_rx) = mpsc::sync_channel::<String>(256);
        std::thread::Builder::new()
            .name(format!("plugin-in-{}", manifest.id))
            .stack_size(256 * 1024)
            .spawn(move || {
                while let Ok(line) = line_rx.recv() {
                    if debug {
                        eprintln!("plugin {debug_id} >> {line}");
                    }
                    if stdin.write_all(line.as_bytes()).is_err()
                        || stdin.write_all(b"\n").is_err()
                        || stdin.flush().is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        // stdout reader: line-framed with a hard cap; wakes the UI after each line.
        let (line_tx, rx) = mpsc::channel::<String>();
        let waker_out = waker.clone();
        let debug_out = debug;
        let debug_out_id = manifest.id.clone();
        std::thread::Builder::new()
            .name(format!("plugin-out-{}", manifest.id))
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut reader = std::io::BufReader::new(stdout);
                let mut buf: Vec<u8> = Vec::new();
                let mut oversized = false;
                let mut chunk = [0u8; 4096];
                loop {
                    let n = match reader.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    for &byte in &chunk[..n] {
                        if byte == b'\n' {
                            if !oversized {
                                let line = String::from_utf8_lossy(&buf)
                                    .trim_end_matches('\r')
                                    .to_owned();
                                if !line.trim().is_empty() {
                                    if debug_out {
                                        eprintln!("plugin {debug_out_id} << {line}");
                                    }
                                    if line_tx.send(line).is_err() {
                                        return;
                                    }
                                }
                                if let Some(wake) = &waker_out {
                                    wake();
                                }
                            } else {
                                let _ = line_tx.send(
                                    "{\"type\":\"error\",\"message\":\"protocol line exceeds 1 MiB\"}"
                                        .to_owned(),
                                );
                                if let Some(wake) = &waker_out {
                                    wake();
                                }
                            }
                            buf.clear();
                            oversized = false;
                        } else if buf.len() < MAX_LINE {
                            buf.push(byte);
                        } else {
                            oversized = true;
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        // stderr tail kept for the Extensions page and diagnostics.
        let stderr_tail = Arc::new(Mutex::new(std::collections::VecDeque::new()));
        let tail = stderr_tail.clone();
        let waker_err = waker;
        std::thread::Builder::new()
            .name(format!("plugin-err-{}", manifest.id))
            .stack_size(128 * 1024)
            .spawn(move || {
                let reader = std::io::BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    let mut guard = tail.lock().unwrap_or_else(|e| e.into_inner());
                    guard.push_back(line);
                    while guard.len() > STDERR_LINES {
                        guard.pop_front();
                    }
                    drop(guard);
                    if let Some(wake) = &waker_err {
                        wake();
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        Ok(PluginProcess {
            id: manifest.id.clone(),
            dir: dir.to_path_buf(),
            status: Status::Running,
            rx,
            tx: Some(tx),
            child: Some(child),
            stderr: stderr_tail,
            logs: std::collections::VecDeque::new(),
            restarts: 0,
            retry_at: None,
        })
    }

    pub fn send(&self, value: &serde_json::Value) -> Result<(), String> {
        let line = serde_json::to_string(value).map_err(|e| e.to_string())?;
        if line.len() > MAX_LINE {
            return Err("message exceeds 1 MiB".to_owned());
        }
        let Some(tx) = &self.tx else {
            return Err("plugin process is not running".to_owned());
        };
        tx.try_send(line).map_err(|_| "plugin input queue is full".to_owned())
    }

    /// Drains queued stdout lines; returns them in arrival order.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(line) = self.rx.try_recv() {
            out.push(line);
        }
        out
    }

    pub fn stderr_tail(&self) -> String {
        let guard = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().cloned().collect::<Vec<_>>().join("\n")
    }

    pub fn push_log(&mut self, line: String) {
        self.logs.push_back(line);
        while self.logs.len() > 80 {
            self.logs.pop_front();
        }
    }

    /// Checks whether the child exited on its own; returns the reason when it did.
    pub fn exited(&mut self) -> Option<String> {
        let child = self.child.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => {
                self.tx = None;
                let tail = self
                    .stderr_tail()
                    .lines()
                    .last()
                    .map(str::to_owned)
                    .unwrap_or_default();
                let reason = if tail.is_empty() {
                    format!("plugin exited ({status})")
                } else {
                    format!("plugin exited ({status}): {tail}")
                };
                Some(reason)
            }
            _ => None,
        }
    }

    pub fn stop(&mut self) {
        self.tx = None;
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.child = None;
        if self.status == Status::Running {
            self.status = Status::Stopped;
        }
    }
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
