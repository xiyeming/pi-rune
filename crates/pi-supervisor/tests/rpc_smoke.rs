//! End-to-end checks for the supervisor: a scripted child, a crashing child, and the real `pi`
//! when it is installed.
//!
//! The real-pi test is a smoke test, not a behavior test: it proves the framing and the shape of
//! `get_state` still match this client. It is skipped when `pi` is not on `PATH`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use pi_protocol::command::Command;
use pi_protocol::record::Record;
use pi_supervisor::{Config, Note, Status, Supervisor};

/// A wake channel: the reader thread sends, the test waits.
fn wake_pair() -> (Sender<()>, Receiver<()>) {
    channel()
}

fn temp_dir(tag: &str) -> PathBuf {
    let mut dir = std::env::temp_dir();
    dir.push(format!("pi-client-test-{tag}-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn wait_for<F: FnMut(&mut Supervisor) -> bool>(sup: &mut Supervisor, rx: &Receiver<()>, mut done: F) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if done(sup) {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        let _ = rx.recv_timeout(Duration::from_millis(50));
    }
}

#[test]
fn scripted_child_answers_a_command() {
    // A child that answers every line with a fixed `response`, like pi would.
    let script = r#"
        while IFS= read -r line; do
            id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
            printf '{"id":"%s","type":"response","command":"get_state","success":true,"data":{"thinkingLevel":"high"}}\n' "$id"
        done
    "#;

    let (tx, rx) = wake_pair();
    let mut sup = Supervisor::spawn(
        Config {
            program: PathBuf::from("sh"),
            args: vec!["-c".into(), script.into()],
            cwd: None,
            env: Vec::new(),
        },
        move || {
            let _ = tx.send(());
        },
    );

    assert!(sup.status().is_live(), "status was {:?}", sup.status());
    let id = sup.send("state", &Command::GetState).expect("child is writable");
    assert!(id.starts_with("state-"), "id was {id}");

    let mut response = None;
    let found = wait_for(&mut sup, &rx, |sup| {
        for record in sup.drain() {
            if let Record::Response(r) = record {
                response = Some(r);
                return true;
            }
        }
        false
    });

    let response = response.expect("a response arrived");
    assert!(found);
    assert_eq!(response.id.as_deref(), Some(id.as_str()));
    assert!(response.success);
    assert_eq!(response.data.as_ref().map(|d| &d["thinkingLevel"]), Some(&serde_json::json!("high")));

    sup.shutdown();
}

#[test]
fn a_child_that_exits_is_reaped_and_restarted() {
    // Exits immediately; the supervisor must notice, back off, and try again.
    let (tx, rx) = wake_pair();
    let mut sup = Supervisor::spawn(
        Config {
            program: PathBuf::from("sh"),
            args: vec!["-c".into(), "exit 3".into()],
            cwd: None,
            env: Vec::new(),
        },
        move || {
            let _ = tx.send(());
        },
    );

    let saw_exit = wait_for(&mut sup, &rx, |sup| matches!(sup.status(), Status::Retrying { .. } | Status::Exited { .. }));
    let notes = sup.drain_notes();
    assert!(
        saw_exit || notes.iter().any(|n| matches!(n, Note::Exited { .. })),
        "status {:?} notes {notes:?}",
        sup.status()
    );

    // Let the ladder fire.
    let restarted = wait_for(&mut sup, &rx, |sup| {
        sup.poll(Instant::now());
        sup.status().is_live()
    });
    assert!(restarted, "never restarted; status {:?}", sup.status());
    assert!(sup.backoff().failures() >= 1);

    sup.kill();
}

#[test]
fn a_missing_binary_retries_rather_than_panicking() {
    let (tx, rx) = wake_pair();
    let mut sup = Supervisor::spawn(
        Config {
            program: PathBuf::from("/nonexistent/pi-for-tests"),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
        },
        move || {
            let _ = tx.send(());
        },
    );
    let _ = rx;
    assert!(matches!(sup.status(), Status::Retrying { .. }), "status {:?}", sup.status());
    assert!(sup.drain_notes().iter().any(|n| matches!(n, Note::SpawnFailed { .. })));
    assert!(!sup.can_write());
    sup.shutdown();
}

#[test]
fn a_peer_that_stops_reading_is_reported_not_accumulated() {
    // `sleep` never reads its stdin, so the pipe fills and the writer thread blocks. The command
    // channel must then refuse rather than grow: an unbounded channel here would hold every
    // command the user sent for as long as the peer stayed stuck.
    let (tx, rx) = wake_pair();
    let mut sup = Supervisor::spawn(
        Config {
            program: PathBuf::from("sh"),
            args: vec!["-c".into(), "sleep 300".into()],
            cwd: None,
            env: Vec::new(),
        },
        move || {
            let _ = tx.send(());
        },
    );
    let _ = rx;

    let padding = "x".repeat(4096);
    let mut refused = 0;
    for _ in 0..(pi_supervisor::COMMAND_QUEUE + 16) {
        let command = Command::Bash { command: padding.clone(), exclude_from_context: None };
        if sup.send("bash", &command).is_none() {
            refused += 1;
        }
    }

    assert!(refused > 0, "a stalled peer never caused backpressure");
    let notes = sup.drain_notes();
    assert!(
        notes.iter().any(|n| matches!(n, Note::WriteFailed { .. })),
        "backpressure was silent: {notes:?}"
    );
    sup.kill();
}

#[test]
fn real_pi_answers_get_state() {
    if std::process::Command::new("pi")
        .arg("--version")
        .output()
        .map(|o| !o.status.success())
        .unwrap_or(true)
    {
        eprintln!("skipping: pi is not installed");
        return;
    }

    let (tx, rx) = wake_pair();
    let mut sup = Supervisor::spawn(
        Config {
            program: PathBuf::from("pi"),
            args: vec!["--mode".into(), "rpc".into(), "--no-session".into()],
            cwd: Some(temp_dir("smoke")),
            env: Vec::new(),
        },
        move || {
            let _ = tx.send(());
        },
    );

    let id = sup.send("state", &Command::GetState).expect("writable");
    let mut state = None;
    let ok = wait_for(&mut sup, &rx, |sup| {
        for record in sup.drain() {
            match record {
                Record::Response(r) if r.id.as_deref() == Some(id.as_str()) => {
                    assert!(r.success, "pi refused get_state: {:?}", r.error);
                    state = r.parsed::<pi_protocol::response::State>();
                    return true;
                }
                Record::Response(r) if !r.success => {
                    panic!("unexpected failure: {:?} {}", r.command, r.error.unwrap_or_default())
                }
                _ => {}
            }
        }
        false
    });

    assert!(ok, "no response; stderr {:?}", sup.stderr_tail());
    let state = state.expect("get_state parsed into our State type");
    assert!(state.session_id.is_some(), "a session id should be present");
    assert!(!state.is_streaming);

    sup.shutdown();
}
