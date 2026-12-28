//! Regression tests for toast wall-clock backstop reaping (stuck Paused timers must not linger).

use std::time::{Duration, Instant};

use crate::pi;
use crate::state::State;

#[test]
fn stuck_paused_toast_is_reaped_after_backstop() {
    let mut s = State::default();
    s.prefs.notices = true;
    s.prefs.notice_seconds = 3.0;
    s.clock = 100.0;
    s.note_said("Remote connection disabled", "LAN / public access and tunnels stopped");
    assert_eq!(s.toasts.stack.entries().len(), 1);

    // Force timer into Paused (simulates Expanded stack / Hidden page whose exit event was lost).
    for e in s.toasts.stack.entries_mut() {
        e.timer = rune_kit::ToastTimer::Paused { left: 3.0 };
    }

    // First observation only records age; nothing reaped yet.
    assert!(!pi::reap_overdue_toasts(&mut s));
    assert_eq!(s.toasts.stack.entries().len(), 1);

    // Age it past the wall-clock backstop and verify it is dismissed.
    for v in s.toast_seen_at.values_mut() {
        *v = Instant::now() - Duration::from_secs(25);
    }
    assert!(pi::reap_overdue_toasts(&mut s));
    assert!(s.toasts.stack.entries().is_empty(), "stuck Paused toast reaped by backstop");
    assert!(s.toast_seen_at.is_empty(), "seen map cleaned once empty");
}

#[test]
fn forever_persistent_toast_is_never_reaped_by_backstop() {
    let mut s = State::default();
    s.prefs.notices = true;
    s.clock = 100.0;
    let entry = opencode_ui::toast::Entry::new("Persistent error".to_owned(), None, false);
    opencode_ui::toast::show(&mut s, entry, None); // None -> ToastTimer::Forever
    assert!(!pi::reap_overdue_toasts(&mut s));
    for v in s.toast_seen_at.values_mut() {
        *v = Instant::now() - Duration::from_secs(3600);
    }
    assert!(!pi::reap_overdue_toasts(&mut s), "Forever error toasts stay until user dismisses");
    assert_eq!(s.toasts.stack.entries().len(), 1);
}

#[test]
fn normal_running_timer_expires_on_its_own_before_backstop() {
    use rune::Tx;
    let mut s = State::default();
    s.prefs.notices = true;
    s.prefs.notice_seconds = 3.0;
    s.clock = 10.0;
    s.note_said("Remote connection disabled", "LAN / public access and tunnels stopped");
    assert!(!pi::reap_overdue_toasts(&mut s)); // records first seen
    // 4 seconds later upstream toast poll expires it normally (no backstop needed).
    assert!(opencode_ui::toast::poll(&mut s, 14.0, &mut Tx::default()));
    assert!(s.toasts.stack.entries().is_empty());
    assert!(!pi::reap_overdue_toasts(&mut s));
}
