//! Keep inline image attachments warm and re-validated in the timeline.
//!
//! `session-view`'s `UserImages` / `ToolImages` row memos key on `store.media.version()` (plus
//! `prompt_extras_generation()`), which inline base64 decode and GPU upload completion do not
//! bump. When a row builds before its thumbnail image is ready, it memoizes the placeholder tile
//! (`!is_ready()` -> `tile.child(ring)`) and never re-runs `thumb` even after decode finishes —
//! and with Rune's GPU-only retention at our pinned rev, even an uploaded `Image` can sit with
//! `is_resident() == false` until `Image::warm()` re-dispatches its GPU upload.
//!
//! In `poll` we:
//! 1. round-robin a small batch of image attachments, calling `image_sized` (matching the
//!    thumbnail slot lookup) and `img.warm()` when decoded but not GPU-resident (`warm` uploads
//!    off-thread and wakes the app on completion);
//! 2. on `(is_ready, is_resident)` transitions (rate-limited), bump `store.media.version()` via
//!    two `toggle_fold` calls on a private sentinel key. Two calls leave the `folded` set exactly
//!    as before while advancing `version`, which is part of both image row memo keys, so the next
//!    frame rebuilds those rows and `thumb` attaches `pixels_fit` once pixels are drawable.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant};

use opencode_kit::model::{Attachment, Message};

use crate::state::State;

const BATCH: usize = 24;
const MAX_TRACKED: usize = 400;
const BUMP_INTERVAL: Duration = Duration::from_millis(120);

thread_local! {
    static CANDIDATES: RefCell<(u64, Vec<(String, Attachment)>)> = const { RefCell::new((u64::MAX, Vec::new())) };
    static STATES: RefCell<HashMap<String, (bool, bool)>> = RefCell::new(HashMap::new());
    static CURSOR: Cell<usize> = const { Cell::new(0) };
    static LAST_BUMP: Cell<Option<Instant>> = const { Cell::new(None) };
    static PENDING_BUMP: Cell<bool> = const { Cell::new(false) };
}

/// Round-robin window of up to `n` indices into a list of length `len`, advancing `cursor`.
fn batch_indices(len: usize, cursor: &Cell<usize>, n: usize) -> Vec<usize> {
    if len == 0 || n == 0 {
        return Vec::new();
    }
    let start = cursor.get() % len;
    let out: Vec<usize> = (0..n).map(|k| (start + k) % len).collect();
    cursor.set((start + n) % len);
    out
}

fn rebuild_candidates(state: &State, store_stamp: u64) -> bool {
    let dirty = CANDIDATES.with(|c| c.borrow().0 != store_stamp);
    if !dirty {
        return false;
    }
    let mut list: Vec<(String, Attachment)> = Vec::new();
    'outer: for m in state.transcript.messages.iter().rev() {
        match m {
            Message::User { id, .. } => {
                let files = opencode_kit::model::user_files(id);
                for (i, f) in files.iter().enumerate() {
                    if f.is_image() {
                        list.push((format!("u-{id}-{i}"), f.clone()));
                        if list.len() >= MAX_TRACKED {
                            break 'outer;
                        }
                    }
                }
            }
            Message::Assistant(a) => {
                for part in a.parts.iter().rev() {
                    if let opencode_kit::model::Part::Tool(t) = part {
                        let files = t.files();
                        for (i, f) in files.iter().enumerate() {
                            if f.is_image() {
                                list.push((format!("t-{}-{i}", t.id), f.clone()));
                                if list.len() >= MAX_TRACKED {
                                    break 'outer;
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    list.reverse();
    CANDIDATES.with(|c| *c.borrow_mut() = (store_stamp, list));
    STATES.with(|s| s.borrow_mut().clear());
    true
}

pub fn poll(state: &mut State) -> bool {
    let sess_hash = state.transcript.session.bytes().fold(0u64, |h, b| h.wrapping_mul(131).wrapping_add(u64::from(b)));
    let stamp = state.rows_version.wrapping_mul(1_000_003) ^ (state.transcript.messages.len() as u64).wrapping_add(sess_hash);
    let rebuilt = rebuild_candidates(state, stamp);
    let candidates: Vec<(String, Attachment)> = CANDIDATES.with(|c| c.borrow().1.clone());
    if candidates.is_empty() {
        return false;
    }

    let store = session_view::TimelineHost::media_store(state);
    let indices = CURSOR.with(|cur| batch_indices(candidates.len(), cur, BATCH));
    let mut transitioned = rebuilt;
    for idx in indices {
        let (key, file) = &candidates[idx];
        let Some(img) = store.image_sized(file, 264.0) else { continue };
        if img.error().is_some() {
            continue;
        }
        if img.is_ready() && !img.is_resident() {
            img.warm();
        }
        let cur = (img.is_ready(), img.is_resident());
        let changed = STATES.with(|s| s.borrow_mut().insert(key.clone(), cur).is_some_and(|prev| prev != cur));
        if changed {
            transitioned = true;
        }
    }

    if transitioned {
        PENDING_BUMP.set(true);
    }
    if !PENDING_BUMP.get() {
        return false;
    }
    let now = Instant::now();
    let allowed = LAST_BUMP.with(|b| b.get().is_none_or(|t| now.duration_since(t) >= BUMP_INTERVAL));
    if !allowed {
        return false;
    }
    LAST_BUMP.set(Some(now));
    PENDING_BUMP.set(false);
    // user_status_version is a TimelineHost hook we implement and which sits directly in
    // UserImages' row memo key: advancing our counter rebuilds those rows on the next view pass.
    state.image_rows_epoch = state.image_rows_epoch.wrapping_add(1);
    state.touch_chrome();
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn batch_indices_wraps_and_handles_empty() {
        let cur = Cell::new(0);
        assert!(batch_indices(0, &cur, 16).is_empty());
        assert_eq!(batch_indices(5, &cur, 3), vec![0, 1, 2]);
        assert_eq!(batch_indices(5, &cur, 3), vec![3, 4, 0]);
        assert_eq!(batch_indices(5, &cur, 2), vec![1, 2]);

        let mut state = State::default();
        assert!(!poll(&mut state));
    }
}
