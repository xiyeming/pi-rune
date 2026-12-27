//! Regression tests for visible threshold percentage label and blocking sends during compaction.

use std::time::{Duration, Instant};

use pi_protocol::record::Record;
use serde_json::json;

use crate::pi;
use crate::state::State;

fn rec(value: serde_json::Value) -> Record {
    if value.get("type").and_then(|v| v.as_str()) == Some("response") {
        return Record::Response(serde_json::from_value(value).unwrap());
    }
    let ty = value["type"].as_str().unwrap_or_default().to_owned();
    Record::Event(pi_protocol::event::Event::new(ty, value))
}

fn state_with_active_project() -> State {
    let mut s = State::default();
    s.projects.active = Some(std::path::PathBuf::from("/tmp"));
    s
}

#[test]
fn compacting_blocks_submit_preserves_draft_and_unblocks_afterwards() {
    // Three sources of truth for "compacting": pre-start RPC latch, running compaction card, get_state flag.
    for mode in 0..3 {
        let mut s = state_with_active_project();
        s.composer.text = "my half-written draft".to_owned();
        match mode {
            0 => {
                s.compact_requested = true;
                s.compact_since = Some(Instant::now());
            }
            1 => s.compaction = Some("c-msg".into()),
            _ => s.pi_is_compacting = true,
        }
        assert!(pi::is_compacting(&s));
        pi::submit(&mut s);
        assert_eq!(s.composer.text, "my half-written draft", "draft must be preserved, not sent or cleared (mode {mode})");
        assert!(s.supervisor.is_none(), "compacting guard must return before spawning/starting pi");

        // Once compaction ends the guard releases and draft is ready to send.
        s.compaction = None;
        s.pi_is_compacting = false;
        pi::mark_compact_requested(&mut s, false);
        assert!(!pi::is_compacting(&s));
    }
}

#[test]
fn compacting_blocks_follow_up_and_programmatic_prompt() {
    let mut s = state_with_active_project();
    s.composer.text = "follow me".to_owned();
    s.pi_is_compacting = true;
    pi::submit_follow_up(&mut s);
    assert_eq!(s.composer.text, "follow me");
    assert!(s.supervisor.is_none());

    assert!(!pi::send_prompt_text(&mut s, "auto analysis".into()));
    assert!(s.supervisor.is_none());
}

#[test]
fn compaction_end_always_clears_flags_even_when_card_is_missing() {
    // Case A: compaction id points at a message not in transcript (evicted / history reload / race).
    let mut s = state_with_active_project();
    s.compaction = Some("missing-card".into());
    s.compact_requested = true;
    s.compact_since = Some(Instant::now());
    s.pi_is_compacting = true;
    crate::apply::apply(&mut s, rec(json!({"type":"compaction_end","reason":"threshold","aborted":false,"result":{}})));
    assert!(s.compaction.is_none());
    assert!(!s.compact_requested);
    assert!(!s.pi_is_compacting);
    assert!(!pi::is_compacting(&s), "missing transcript card must never wedge compacting state");

    // Case B: end event arrives for a compaction whose start we never saw (e.g. after reconnect).
    s.pi_is_compacting = true;
    crate::apply::apply(&mut s, rec(json!({"type":"compaction_end","reason":"manual","aborted":true})));
    assert!(!pi::is_compacting(&s));
}

#[test]
fn compaction_lifecycle_and_compact_command_responses_release_send_lock() {
    let mut s = state_with_active_project();
    pi::mark_compact_requested(&mut s, true);
    assert!(pi::is_compacting(&s));

    crate::apply::apply(&mut s, rec(json!({"type":"compaction_start","reason":"manual"})));
    assert!(s.compaction.is_some(), "running card tracks the compaction");
    assert!(!s.compact_requested, "pre-start latch hands off to running compaction id");
    assert!(pi::is_compacting(&s));

    crate::apply::apply(&mut s, rec(json!({"type":"compaction_end","reason":"manual","aborted":false,"result":{"summary":"done"}})));
    assert!(!pi::is_compacting(&s));

    // `get_state` fallback tracks pi's own isCompacting flag while no card is open.
    crate::apply::apply(&mut s, rec(json!({
        "type":"response","id":"state-1","command":"get_state","success":true,
        "data":{"isCompacting":true,"isStreaming":false}
    })));
    assert!(pi::is_compacting(&s), "get_state isCompacting true enables guard for compactions started elsewhere");
    // A late get_state reporting false while a card is open must not clear the card-tracked run.
    s.compaction = Some("open".into());
    crate::apply::apply(&mut s, rec(json!({
        "type":"response","id":"state-2","command":"get_state","success":true,
        "data":{"isCompacting":false,"isStreaming":false}
    })));
    assert!(pi::is_compacting(&s), "stale get_state must not prematurely clear an open compaction card");
    s.compaction = None;
    pi::mark_compact_requested(&mut s, false);

    // Failed compact RPC clears the latch immediately.
    pi::mark_compact_requested(&mut s, true);
    crate::apply::apply(&mut s, rec(json!({
        "type":"response","id":"compact-9","command":"compact","success":false,"error":"nothing to compact"
    })));
    assert!(!s.compact_requested && !pi::is_compacting(&s));

    // reset_session never carries a compaction lock into a fresh/new session.
    s.compaction = Some("old".into());
    s.pi_is_compacting = true;
    pi::mark_compact_requested(&mut s, true);
    pi::reset_session(&mut s);
    assert!(!pi::is_compacting(&s));
}

#[test]
fn dropped_compact_start_releases_send_after_watchdog_timeout() {
    let mut s = state_with_active_project();
    s.compact_requested = true;
    s.compact_since = Some(Instant::now() - Duration::from_secs(130));
    assert!(!pi::is_compacting(&s), "dropped compaction_start can never block sending forever");
}
