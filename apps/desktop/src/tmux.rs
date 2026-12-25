//! Persistent terminal sessions backed by `tmux` (when installed).
//!
//! Client terminal tabs attach a local PTY to `tmux attach-session -t <name>` instead of running
//! the shell directly. Closing the tab (or quitting pi-client) drops only the local tmux client;
//! the shell and any dev server inside the tmux session keep running on the tmux server. Our
//! bundled `pi-rune-term` pi extension addresses the exact same `pirune-*` tmux sessions so a
//! human and the agent see and drive one shared terminal.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

pub const SESSION_PREFIX: &str = "pirune-";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TmuxSession {
    pub name: String,
    pub attached: usize,
    pub windows: usize,
}

pub fn available() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        Command::new("tmux")
            .arg("-V")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    })
}

/// Only `pirune-*` sessions created for this integration are managed or exposed to tools.
pub fn is_valid_session_name(name: &str) -> bool {
    if !name.starts_with(SESSION_PREFIX) || name.len() > 64 || name.len() <= SESSION_PREFIX.len() {
        return false;
    }
    name[SESSION_PREFIX.len()..]
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn session_exists(name: &str) -> bool {
    if !is_valid_session_name(name) {
        return false;
    }
    Command::new("tmux")
        .args(["has-session", "-t", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Creates the detached tmux session if missing (120×32 before a client sizes it), and turns
/// off its status bar so the client tab isn't doubled with tmux's own green bar.
pub fn ensure_session(name: &str, cwd: Option<&Path>) -> Result<(), String> {
    if !is_valid_session_name(name) {
        return Err(format!("invalid tmux session name `{name}`"));
    }
    if !session_exists(name) {
        let mut args: Vec<String> = vec!["new-session".into(), "-d".into(), "-s".into(), name.into(), "-x".into(), "120".into(), "-y".into(), "32".into()];
        if let Some(dir) = cwd.filter(|d| d.is_dir()) {
            args.push("-c".into());
            args.push(dir.to_string_lossy().into_owned());
        }
        let status = Command::new("tmux")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("tmux new-session: {e}"))?;
        if !status.success() && !session_exists(name) {
            return Err(format!("tmux could not create session `{name}`"));
        }
    }
    let target = format!("{name}:0");
    let _ = Command::new("tmux")
        .args(["set-option", "-t", &target, "status", "off"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new("tmux")
        .args(["set-option", "-t", &target, "history-limit", "5000"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    Ok(())
}

pub fn new_unique_name() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    for _ in 0..100 {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let name = format!("{SESSION_PREFIX}{:x}{:x}", std::process::id() & 0xffff, n);
        if !session_exists(&name) {
            return name;
        }
    }
    format!("{SESSION_PREFIX}t{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0))
}

pub fn list_sessions() -> Vec<TmuxSession> {
    if !available() {
        return Vec::new();
    }
    let Ok(out) = Command::new("tmux")
        .args(["list-sessions", "-F", "#{session_name}\t#{session_attached}\t#{session_windows}"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let name = parts.next()?.trim().to_owned();
            if !is_valid_session_name(&name) {
                return None;
            }
            let attached = parts.next().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            let windows = parts.next().and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
            Some(TmuxSession { name, attached, windows })
        })
        .collect()
}

pub fn kill_session(name: &str) {
    if !is_valid_session_name(name) {
        return;
    }
    let _ = Command::new("tmux")
        .args(["kill-session", "-t", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_name_whitelist_only_accepts_pirune_sessions() {
        assert!(is_valid_session_name("pirune-a1_b-2"));
        assert!(!is_valid_session_name("pirune-"));
        assert!(!is_valid_session_name("other-shell"));
        assert!(!is_valid_session_name("pirune-bad;rm"));
        assert!(!is_valid_session_name("pirune-bad:name"));
    }

    #[test]
    fn tmux_sessions_list_and_kill_when_available() {
        if !available() {
            return;
        }
        let name = new_unique_name();
        ensure_session(&name, None).expect("create tmux session");
        assert!(session_exists(&name));
        let listed = list_sessions();
        assert!(listed.iter().any(|s| s.name == name), "listed sessions contain {name}: {listed:?}");
        kill_session(&name);
        assert!(!session_exists(&name));
    }
}
