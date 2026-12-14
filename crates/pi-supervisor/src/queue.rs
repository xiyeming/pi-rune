//! Frame queue between pi's reader threads and the UI thread.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use pi_protocol::record::Record;

/// How many records may wait before the oldest is dropped.
///
/// Deltas are coalesced on the way in, so reaching this means a burst of *structural* events. The
/// UI drains 256 a frame, i.e. ~15 000 a second at 60 Hz, so this is a fraction of a second of
/// backlog: enough to ride out a burst, small enough that a stalled UI cannot pin hundreds of
/// megabytes of message JSON.
pub const CAPACITY: usize = 8_192;

/// A bounded record queue plus the count of anything dropped, so the UI can say so rather than
/// silently losing history.
#[derive(Default)]
pub struct EventQueue {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    records: VecDeque<Record>,
    dropped: u64,
}

impl EventQueue {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Appends, coalescing a streaming delta into the queued one when they are the same block.
    pub fn push(&self, record: Record) {
        let mut inner = self.lock();
        if let (Some(Record::Event(last)), Record::Event(next)) =
            (inner.records.back_mut(), &record)
            && last.coalesce_from(next)
        {
            return;
        }
        inner.records.push_back(record);
        while inner.records.len() > CAPACITY {
            inner.records.pop_front();
            inner.dropped += 1;
        }
    }

    /// Takes up to `max` records, oldest first.
    pub fn drain(&self, max: usize) -> Vec<Record> {
        let mut inner = self.lock();
        let take = max.min(inner.records.len());
        inner.records.drain(..take).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().records.is_empty()
    }

    pub fn len(&self) -> usize {
        self.lock().records.len()
    }

    pub fn dropped(&self) -> u64 {
        self.lock().dropped
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_protocol::event::Event;
    use serde_json::{Value, json};

    fn delta(text: &str) -> Record {
        Record::Event(Event::new(
            "message_update".into(),
            json!({
                "type":"message_update",
                "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":text}
            }),
        ))
    }

    fn delta_at(index: u8, text: &str) -> Record {
        Record::Event(Event::new(
            "message_update".into(),
            json!({
                "type":"message_update",
                "assistantMessageEvent":{"type":"text_delta","contentIndex":index,"delta":text}
            }),
        ))
    }

    fn text_of(record: &Record) -> String {
        let Record::Event(e) = record else { panic!("not an event") };
        let v: &Value = e.raw();
        v["assistantMessageEvent"]["delta"].as_str().unwrap_or_default().to_owned()
    }

    #[test]
    fn consecutive_deltas_coalesce() {
        let q = EventQueue::new();
        q.push(delta("Hel"));
        q.push(delta("lo "));
        q.push(delta("world"));
        assert_eq!(q.len(), 1);
        let out = q.drain(10);
        assert_eq!(out.len(), 1);
        assert_eq!(text_of(&out[0]), "Hello world");
    }

    #[test]
    fn a_different_block_breaks_coalescing() {
        let q = EventQueue::new();
        q.push(delta_at(0, "a"));
        q.push(delta_at(1, "b"));
        assert_eq!(q.len(), 2);
    }

    #[test]
    fn a_structural_event_breaks_coalescing() {
        let q = EventQueue::new();
        q.push(delta("a"));
        q.push(Record::Event(Event::new("turn_end".into(), json!({"type":"turn_end"}))));
        q.push(delta("b"));
        assert_eq!(q.len(), 3);
    }

    #[test]
    fn drain_is_bounded_and_fifo() {
        let q = EventQueue::new();
        for i in 0..5 {
            q.push(Record::Event(Event::new("agent_start".into(), json!({"n":i}))));
        }
        let first = q.drain(2);
        assert_eq!(first.len(), 2);
        assert!(matches!(first[0], Record::Event(_)));
        assert_eq!(q.len(), 3);
    }

    #[test]
    fn capacity_drops_the_oldest_and_counts_it() {
        let q = EventQueue::new();
        for i in 0..(CAPACITY + 3) {
            q.push(Record::Unknown(json!({"n": i})));
        }
        assert_eq!(q.len(), CAPACITY);
        assert_eq!(q.dropped(), 3);
    }
}
