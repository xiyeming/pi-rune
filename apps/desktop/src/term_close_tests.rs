//! Closing a specific terminal prompts first and only terminates its processes on confirmation.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::state::{ConfirmAction, State};

fn wait_until(mut cond: impl FnMut() -> bool, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if cond() { return true; }
        std::thread::sleep(Duration::from_millis(25));
    }
    cond()
}

#[cfg(not(windows))]
fn process_gone(pid: u32) -> bool {
    let stat = format!("/proc/{pid}/stat");
    let Ok(s) = std::fs::read_to_string(&stat) else { return true };
    // Zombie processes have exited; init reaps them shortly.
    s.rsplit_once(") ").map(|(_, rest)| rest.starts_with('Z')).unwrap_or(false)
}

struct ConfigGuard(std::path::PathBuf);
impl Drop for ConfigGuard {
    fn drop(&mut self) {
        crate::projects::set_config_dir_override(None);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn isolate(name: &str) -> (ConfigGuard, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("pi-term-close-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    crate::projects::set_config_dir_override(Some(root.clone()));
    (ConfigGuard(root.clone()), root)
}

fn add_shell_tab(s: &mut State, cwd: &Path, title: &str) -> u64 {
    let n = s.terminals.tabs.len();
    s.terminals.new_tab(Some(cwd), std::sync::Arc::new(|| {})).unwrap();
    let id = s.terminals.tabs[n].id;
    s.terminals.tabs[n].title = title.to_owned();
    id
}

#[cfg(not(windows))]
#[test]
fn close_tab_prompts_then_kills_only_specified_terminal_and_its_child_processes() {
    let (guard, dir) = isolate("single");
    let mut s = State::default();
    let id1 = add_shell_tab(&mut s, &dir, "alpha");
    let id2 = add_shell_tab(&mut s, &dir, "beta");
    let shell1 = s.terminals.tabs[0].term.shell_pid().unwrap();

    // Spawn a background child (`sleep`) inside terminal 1 and record its PID to a file.
    let pid_file = dir.join("child.pid");
    let cmd = format!("sleep 345 & echo $! > {}\n", pid_file.display());
    assert!(s.terminals.tabs[0].term.write(&cmd).is_ok());
    assert!(wait_until(|| pid_file.exists(), 3000), "background sleep pid file written");
    let child_pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    assert!(!process_gone(child_pid), "sleep child is running before close");

    // 1) Clicking close only opens a confirmation: nothing closes, no process is killed yet.
    crate::term::request_close_tabs(&mut s, vec![id1]);
    assert!(s.confirm.is_some(), "confirmation card opened");
    assert!(matches!(s.confirm.as_ref().unwrap().action, ConfirmAction::CloseTerminals(ref ids) if ids == &vec![id1]));
    assert_eq!(s.terminals.tabs.len(), 2, "tab stays open until user confirms");
    assert!(s.terminals.tabs[0].term.alive(), "shell still alive before confirm");

    // 2) Cancelling keeps both the terminal tab and its child process untouched.
    s.confirm = None;
    assert!(s.confirm.is_none() && s.terminals.tabs.len() == 2);
    assert!(!process_gone(child_pid), "cancel leaves child process running");

    // 3) Confirming targets by stable id even if tab indices shifted while card was open.
    crate::term::request_close_tabs(&mut s, vec![id2]);
    // Close tab 1 externally (simulating an intervening action) so id2 moves from index 1 to 0.
    s.terminals.close_where(|i, _| i == 0);
    assert_eq!(s.terminals.tabs.len(), 1);
    assert_eq!(s.terminals.tabs[0].id, id2);
    let mut tx = rune::Tx::default();
    crate::project_ui::confirm_with_tx(&mut s, &mut tx);
    assert!(s.confirm.is_none(), "confirm card dismissed");
    assert!(s.terminals.tabs.is_empty(), "only targeted tab closed, not a neighbour");
    assert!(!s.terminal_open, "panel closed when no tabs remain");

    // 4) Both the shell and its detached/background `sleep` child process are terminated.
    assert!(wait_until(|| process_gone(child_pid), 4000), "child process inside terminal was killed (pid {child_pid})");
    // shell1 was reaped on drop; /proc/shell1 should be gone (not a lingering zombie).
    assert!(wait_until(|| process_gone(shell1), 2000), "shell process ended and reaped");
    drop(guard);
}

#[test]
fn detach_close_path_on_tmux_keeps_session_running_and_suppresses_auto_reattach() {
    if !crate::tmux::available() {
        return;
    }
    let (guard, dir) = isolate("tmuxdetach");
    let name = format!("pirune-testdetach-{}", std::process::id());
    crate::tmux::kill_session(&name);
    crate::tmux::ensure_session(&name, Some(&dir)).unwrap();

    let mut s = State::default();
    s.terminals.attach_tmux_session(&name, Some(&dir), std::sync::Arc::new(|| {}), true).unwrap();
    // Explicit Detach menu path (close_where without killing tmux session):
    s.terminals.close_where(|i, _| i == 0);
    assert!(s.confirm.is_none() && s.terminals.tabs.is_empty());
    let alive = std::process::Command::new("tmux").args(["has-session", "-t", &name]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
    assert!(alive, "explicit Detach keeps tmux session running in background");
    // discover_persistent must not immediately re-attach a manually detached session.
    s.terminals.discover_persistent(Some(&dir), std::sync::Arc::new(|| {}), true);
    assert!(s.terminals.tabs.iter().all(|t| t.term.tmux_session.as_deref() != Some(name.as_str())), "manual_detached suppresses auto-reattach of the target session");
    crate::tmux::kill_session(&name);
    drop(guard);
}

#[test]
fn tmux_persistent_terminal_confirmation_kills_session_and_ends_its_processes() {
    if !crate::tmux::available() {
        return;
    }
    let (guard, dir) = isolate("tmux");
    let name = format!("pirune-testclose-{}", std::process::id());
    crate::tmux::kill_session(&name);
    crate::tmux::ensure_session(&name, Some(&dir)).unwrap();

    let mut s = State::default();
    s.terminals.attach_tmux_session(&name, Some(&dir), std::sync::Arc::new(|| {}), true).unwrap();
    assert_eq!(s.terminals.tabs.len(), 1);

    let tid = s.terminals.tabs[0].id;
    crate::term::request_close_tabs(&mut s, vec![tid]);
    assert!(s.confirm.is_some());
    assert_eq!(s.terminals.tabs.len(), 1, "tmux session not touched before confirm");

    let mut tx = rune::Tx::default();
    crate::project_ui::confirm_with_tx(&mut s, &mut tx);
    assert!(s.terminals.tabs.is_empty(), "tmux tab closed after confirm");
    let session_gone = wait_until(|| {
        !std::process::Command::new("tmux").args(["has-session", "-t", &name]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
    }, 1500);
    assert!(session_gone, "tmux session terminated (not merely detached)");
    crate::tmux::kill_session(&name);
    drop(guard);
}

#[test]
fn term_close_focused_terminal_does_not_eat_enter_or_escape_of_card() {
    let (guard, dir) = isolate("keys");
    let mut s = State::default();
    let _id = add_shell_tab(&mut s, &dir, "kbd");
    let tab_id = s.terminals.tabs[0].id;
    s.terminal_open = true;
    s.terminal_focused = true;
    crate::term::request_close_tabs(&mut s, vec![tab_id]);

    let k = |key| rune::KeyEvent { key, mods: rune::Mods::default() };
    let mut tx = rune::Tx::default();
    // Escape in capture phase must cancel the card, NOT merely unfocus the terminal.
    assert!(crate::keys::on_capture(&mut s, &k(rune::Key::Escape), &mut tx), "Escape consumed by confirm card");
    assert!(s.confirm.is_none(), "confirmation cancelled");
    assert_eq!(s.terminals.tabs.len(), 1, "terminal still open after Escape");
    assert!(s.terminal_focused, "terminal keeps its focus when Escape dismisses card above it");

    // Re-open and press Enter in capture phase: must confirm close, never type newline into shell.
    crate::term::request_close_tabs(&mut s, vec![tab_id]);
    assert!(crate::keys::on_capture(&mut s, &k(rune::Key::Enter), &mut tx), "Enter consumed by confirm card");
    assert!(s.confirm.is_none() && s.terminals.tabs.is_empty(), "Enter confirmed closing the terminal");
    drop(guard);
}
