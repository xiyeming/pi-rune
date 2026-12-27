//! Tests for running Run-panel tasks in a real PTY and attaching the terminal to the live process.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::state::State;
use crate::tasks::{Task, TaskSource};
use crate::tasks_ui::{self, TaskLogParser};

fn wait_until(mut cond: impl FnMut() -> bool, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    cond()
}

#[test]
fn log_parser_strips_ansi_handles_cr_progress_and_split_escapes() {
    let output = Arc::new(Mutex::new(Vec::new()));
    let mut p = TaskLogParser::default();
    // Deliberately split escape sequences across chunk boundaries.
    for chunk in [
        &b"hello\r"[..],
        &b"\n\x1b[3"[..],
        &b"2mgreen-ok\x1b[0m\r\n"[..],
        &b"10%\r60%\r100%\n"[..],
        &b"\x1b]0;window title\x07title-done\nunterminated-tail"[..],
    ] {
        p.feed(chunk, &output);
    }
    p.finish(&output);
    let lines = output.lock().unwrap();
    assert_eq!(lines.as_slice(), ["hello", "green-ok", "100%", "title-done", "unterminated-tail"]);
    assert!(lines.iter().all(|l| !l.contains('\x1b')), "no raw ANSI escapes leak into task log");
}

#[test]
#[cfg(not(windows))]
fn pty_subscription_broadcasts_independently_without_stealing_bytes() {
    let pty = crate::pty::Pty::spawn_command_with_env(
        "sh",
        &["-c".to_owned(), "sleep 0.25; printf 'one\\n'; sleep 0.2; printf 'two\\n'".to_owned()],
        None,
        &std::collections::BTreeMap::new(),
        80, 24, (8, 18),
        Arc::new(|| {}),
    ).unwrap();
    std::thread::sleep(Duration::from_millis(30));
    let sub_a = pty.subscribe(false);
    let sub_b = pty.subscribe(false);
    drop(sub_a);
    std::thread::sleep(Duration::from_millis(600));
    let b_text = String::from_utf8_lossy(&sub_b.take_output()).into_owned();
    assert!(b_text.contains("one") && b_text.contains("two"), "remaining subscriber receives both lines without competing: {b_text:?}");
    let main_text = String::from_utf8_lossy(&pty.take_output()).into_owned();
    assert!(main_text.contains("one") && main_text.contains("two"), "primary VT buffer also receives both lines independently");
    drop(sub_b);
    drop(pty);
}

#[test]
#[cfg(not(windows))]
fn open_in_terminal_attaches_running_task_process_interactively_and_detaches_safely() {
    let dir = std::env::temp_dir().join(format!("pi-task-pty-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = State::default();
    s.cwd = Some(dir.to_string_lossy().into_owned());
    s.prefs.notices = false; // avoid global toast churn in tests

    // Interactive task: echoes each stdin line prefixed with GOT:, keeps looping on `read` forever.
    let script = "printf READY_MARK\\n; while IFS= read -r line; do printf \"GOT:%s\\n\" \"$line\"; done";
    let task = Task {
        id: "custom:pty-interactive".into(),
        label: "pty-interactive-test".into(),
        command: "sh".into(),
        args: vec!["-c".into(), script.to_owned()],
        cwd: Some(dir.to_string_lossy().into_owned()),
        env: std::collections::BTreeMap::new(),
        tags: Vec::new(),
        source: TaskSource::Custom,
    };

    tasks_ui::spawn_task(&mut s, &task, false);
    assert_eq!(s.tasks.runs.len(), 1);
    assert!(s.tasks.runs[0].pty.is_some(), "task runs under its own PTY");
    let run_id = s.tasks.runs[0].run_id;
    let pid_before = s.tasks.runs[0].pty_pid;
    let output = s.tasks.runs[0].output.clone();
    let done = s.tasks.runs[0].done.clone();

    assert!(wait_until(|| output.lock().unwrap().iter().any(|l| l.contains("READY_MARK")), 3000), "task started: {:?}", output.lock().unwrap());

    // Open in terminal -> must attach to THIS process (same PID, no new process spawned).
    tasks_ui::open_in_terminal(&mut s, "pty-interactive-test");
    assert!(s.terminal_open, "terminal panel opened");
    assert_eq!(s.terminals.tabs.len(), 1, "no extra default shell tab spawned");
    assert_eq!(s.terminals.tabs[0].term.task_run_id, Some(run_id));
    assert_eq!(s.tasks.runs.len(), 1, "open in terminal must not spawn a second run");
    assert_eq!(s.tasks.runs[0].pty_pid, pid_before, "still the exact same process PID");

    // Calling it again switches to the existing tab rather than opening duplicates.
    tasks_ui::open_in_terminal(&mut s, "pty-interactive-test");
    assert_eq!(s.terminals.tabs.len(), 1);

    // Type into the attached terminal -> bytes go straight into the running task's stdin.
    let term = s.terminals.active().unwrap();
    term.write("hello-from-attached-terminal\n").unwrap();

    assert!(
        wait_until(|| output.lock().unwrap().iter().any(|l| l.contains("GOT:hello-from-attached-terminal")), 3000),
        "interactive input typed into the attached terminal reached the live running task: {:?}",
        output.lock().unwrap()
    );

    // Close the terminal tab -> the background task must keep running (detach only, not kill).
    s.terminals.close_tab(0);
    assert!(s.terminals.tabs.is_empty());
    assert!(!done.load(std::sync::atomic::Ordering::Relaxed), "closing the viewer tab must NOT kill the task");

    // Re-open in terminal -> new viewer attaches again, replays screen buffer, and can still interact.
    tasks_ui::open_in_terminal(&mut s, "pty-interactive-test");
    assert_eq!(s.terminals.tabs.len(), 1);
    assert_eq!(s.terminals.tabs[0].term.task_run_id, Some(run_id));

    let term2 = s.terminals.active().unwrap();
    // Replay of recent PTY output renders the earlier exchange on the re-attached screen.
    assert!(
        wait_until(|| {
            term2.tick();
            let snap = term2.snapshot();
            snap.screen_rows.iter().map(|r| r.trimmed_text()).collect::<Vec<_>>().join("\n").contains("GOT:hello-from-attached-terminal")
        }, 3000),
        "re-attached terminal renders replayed task screen"
    );

    // And the re-attached terminal can still drive the SAME running process.
    term2.write("second-attach\n").unwrap();
    assert!(
        wait_until(|| output.lock().unwrap().iter().any(|l| l.contains("GOT:second-attach")), 3000),
        "re-attached terminal still interacts with the same live process: {:?}",
        output.lock().unwrap()
    );

    // Stop via task manager -> process tree terminates cleanly.
    tasks_ui::stop(&mut s, run_id);
    assert!(wait_until(|| done.load(std::sync::atomic::Ordering::Relaxed), 3000), "stop terminates PTY task");
    let _ = std::fs::remove_dir_all(&dir);
}
