//! Session events: one typed view over the `type` strings in `json.md`.
//!
//! Deliberately thin. Events keep their [`serde_json::Value`] so nothing is lost, and typed
//! accessors are added only for the fields the UI acts on. Two consequences worth knowing:
//!
//! * A message has **no id on the wire** (ids live on session entries). Only one assistant message
//!   streams at a time per session, so the reducer correlates `message_update` with the open
//!   assistant message rather than by id.
//! * `message_update` is delta-only: `partial` snapshots are stripped, so a client must buffer
//!   deltas and then *replace* them with the authoritative `text_end` / `message_end` content.

use serde_json::{Map, Value};

/// The event kinds this client routes. Anything else is [`EventKind::Other`] and still readable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    AgentStart,
    AgentEnd,
    AgentSettled,
    TurnStart,
    TurnEnd,
    MessageStart,
    MessageUpdate,
    MessageEnd,
    ToolExecutionStart,
    ToolExecutionUpdate,
    ToolExecutionEnd,
    QueueUpdate,
    EntryAppended,
    SessionInfoChanged,
    ThinkingLevelChanged,
    CompactionStart,
    CompactionEnd,
    AutoRetryStart,
    AutoRetryEnd,
    SummarizationRetryScheduled,
    SummarizationRetryAttemptStart,
    SummarizationRetryFinished,
    BashExecutionUpdate,
    ExtensionError,
    Other,
}

impl EventKind {
    fn parse(ty: &str) -> Self {
        use EventKind as K;
        match ty {
            "agent_start" => K::AgentStart,
            "agent_end" => K::AgentEnd,
            "agent_settled" => K::AgentSettled,
            "turn_start" => K::TurnStart,
            "turn_end" => K::TurnEnd,
            "message_start" => K::MessageStart,
            "message_update" => K::MessageUpdate,
            "message_end" => K::MessageEnd,
            "tool_execution_start" => K::ToolExecutionStart,
            "tool_execution_update" => K::ToolExecutionUpdate,
            "tool_execution_end" => K::ToolExecutionEnd,
            "queue_update" => K::QueueUpdate,
            "entry_appended" => K::EntryAppended,
            "session_info_changed" => K::SessionInfoChanged,
            "thinking_level_changed" => K::ThinkingLevelChanged,
            "compaction_start" => K::CompactionStart,
            "compaction_end" => K::CompactionEnd,
            "auto_retry_start" => K::AutoRetryStart,
            "auto_retry_end" => K::AutoRetryEnd,
            "summarization_retry_scheduled" => K::SummarizationRetryScheduled,
            "summarization_retry_attempt_start" => K::SummarizationRetryAttemptStart,
            "summarization_retry_finished" => K::SummarizationRetryFinished,
            "bash_execution_update" => K::BashExecutionUpdate,
            "extension_error" => K::ExtensionError,
            _ => K::Other,
        }
    }

    /// Whether this event can change the transcript's structure or text.
    pub fn touches_transcript(self) -> bool {
        use EventKind as K;
        matches!(
            self,
            K::MessageStart
                | K::MessageUpdate
                | K::MessageEnd
                | K::TurnEnd
                | K::AgentEnd
                | K::CompactionStart
                | K::CompactionEnd
                | K::EntryAppended
        )
    }
}

/// One session event with its payload intact.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    ty: String,
    raw: Value,
}

impl Event {
    pub fn new(ty: String, raw: Value) -> Self {
        Self { ty, raw }
    }

    pub fn ty(&self) -> &str {
        &self.ty
    }

    pub fn raw(&self) -> &Value {
        &self.raw
    }

    pub fn kind(&self) -> EventKind {
        EventKind::parse(&self.ty)
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.raw.get(key)
    }

    pub fn str_field(&self, key: &str) -> Option<&str> {
        self.raw.get(key).and_then(Value::as_str)
    }

    pub fn u64_field(&self, key: &str) -> Option<u64> {
        self.raw.get(key).and_then(Value::as_u64)
    }

    /// `toolCallId` of a `tool_execution_*` or `bash_execution_update` event.
    pub fn tool_call_id(&self) -> Option<&str> {
        self.str_field("toolCallId")
    }

    /// The `assistantMessageEvent` of a `message_update`.
    pub fn assistant_update(&self) -> Option<AssistantUpdate<'_>> {
        if self.kind() != EventKind::MessageUpdate {
            return None;
        }
        let nested = self.raw.get("assistantMessageEvent")?;
        let ty = nested.get("type")?.as_str()?;
        let content_index = nested
            .get("contentIndex")
            .and_then(Value::as_u64)
            .map(|v| v.min(u32::MAX as u64) as u32);
        let s = |name: &str| nested.get(name).and_then(Value::as_str);

        let kind = match ty {
            "start" => AssistantEventKind::Start,
            "text_start" => AssistantEventKind::TextStart { content_index: content_index? },
            "text_delta" => AssistantEventKind::TextDelta {
                content_index: content_index?,
                delta: s("delta")?,
            },
            "text_end" => AssistantEventKind::TextEnd {
                content_index: content_index?,
                content: s("content").unwrap_or_default(),
            },
            "thinking_start" => AssistantEventKind::ThinkingStart { content_index: content_index? },
            "thinking_delta" => AssistantEventKind::ThinkingDelta {
                content_index: content_index?,
                delta: s("delta")?,
            },
            "thinking_end" => AssistantEventKind::ThinkingEnd {
                content_index: content_index?,
                content: s("content").unwrap_or_default(),
            },
            "toolcall_start" => AssistantEventKind::ToolCallStart {
                content_index: content_index?,
                id: s("id").unwrap_or_default(),
                tool_name: s("toolName").unwrap_or_default(),
            },
            "toolcall_delta" => AssistantEventKind::ToolCallDelta {
                content_index: content_index?,
                delta: s("delta")?,
            },
            "toolcall_end" => AssistantEventKind::ToolCallEnd {
                content_index: content_index?,
                tool_call: nested.get("toolCall").unwrap_or(&Value::Null),
            },
            "done" => AssistantEventKind::Done { reason: s("reason").unwrap_or_default() },
            "error" => AssistantEventKind::Error {
                reason: s("reason").unwrap_or_default(),
                error: s("error").unwrap_or_default(),
            },
            other => AssistantEventKind::Unknown { ty: other },
        };

        Some(AssistantUpdate { kind, usage: self.raw.get("usage") })
    }

    /// `queue_update`'s two complete queues.
    pub fn queue_update(&self) -> Option<QueueUpdate> {
        if self.kind() != EventKind::QueueUpdate {
            return None;
        }
        let strings = |name: &str| -> Vec<String> {
            self.raw
                .get(name)
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default()
        };
        Some(QueueUpdate { steering: strings("steering"), follow_up: strings("followUp") })
    }

    /// The `message` of `message_start` / `message_end`, or `turn_end`'s assistant message.
    pub fn message(&self) -> Option<&Value> {
        self.raw.get("message")
    }

    /// `entry_appended`'s persisted entry.
    pub fn entry(&self) -> Option<&Value> {
        self.raw.get("entry")
    }

    /// A `tool_execution_end`'s tool result payload.
    pub fn tool_result(&self) -> Option<&Value> {
        self.raw.get("result")
    }

    /// `tool_execution_update`'s latest partial result (a snapshot, not an increment).
    pub fn partial_result(&self) -> Option<&Value> {
        self.raw.get("partialResult")
    }

    /// Whether a tool execution ended in failure.
    pub fn is_error(&self) -> bool {
        self.raw.get("isError").and_then(Value::as_bool).unwrap_or(false)
    }

    /// `extension_error`'s message, for the diagnostics row.
    pub fn error_text(&self) -> Option<&str> {
        self.str_field("error").or_else(|| self.str_field("errorMessage"))
    }

    /// Folds `next` into `self` when both are deltas of the same content block.
    ///
    /// A fast stream otherwise queues one record per token, and a 30 s reply at 60 tok/s is 1 800
    /// records the UI will simply concatenate anyway. Merging here bounds the queue by *blocks*
    /// rather than by tokens, and it also carries the latest cumulative `usage` forward. Only
    /// `*_delta` events merge: an `*_end` must stay separate because it *replaces* the block.
    pub fn coalesce_from(&mut self, next: &Event) -> bool {
        if self.ty != "message_update" || next.ty != "message_update" {
            return false;
        }
        let Some(field) = self.raw.get_mut("assistantMessageEvent").and_then(Value::as_object_mut)
        else {
            return false;
        };
        let Some(incoming) = next.raw.get("assistantMessageEvent").and_then(Value::as_object)
        else {
            return false;
        };
        let kind = incoming.get("type").and_then(Value::as_str);
        if field.get("type").and_then(Value::as_str) != kind {
            return false;
        }
        if !matches!(kind, Some("text_delta" | "thinking_delta" | "toolcall_delta")) {
            return false;
        }
        if field.get("contentIndex") != incoming.get("contentIndex") {
            return false;
        }
        let Some(extra) = incoming.get("delta").and_then(Value::as_str) else {
            return false;
        };
        let Some(slot) = field.get_mut("delta") else {
            return false;
        };
        if !slot.is_string() {
            return false;
        }
        // Move the string out and push in place: rebuilding it would copy the whole accumulated
        // reply on every delta, which is quadratic over a long stream.
        let taken = std::mem::take(slot);
        let Value::String(mut text) = taken else {
            return false;
        };
        text.push_str(extra);
        *slot = Value::String(text);
        if let (Some(usage), Some(map)) = (next.raw.get("usage"), self.raw.as_object_mut()) {
            map.insert("usage".into(), usage.clone());
        }
        true
    }
}

/// The nested `assistantMessageEvent` of `message_update`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AssistantUpdate<'a> {
    pub kind: AssistantEventKind<'a>,
    /// Latest cumulative usage for the response; may stay zero until the response completes.
    pub usage: Option<&'a Value>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AssistantEventKind<'a> {
    Start,
    TextStart {
        content_index: u32,
    },
    TextDelta {
        content_index: u32,
        delta: &'a str,
    },
    /// Authoritative content for the block: replace what the deltas built.
    TextEnd {
        content_index: u32,
        content: &'a str,
    },
    ThinkingStart {
        content_index: u32,
    },
    ThinkingDelta {
        content_index: u32,
        delta: &'a str,
    },
    ThinkingEnd {
        content_index: u32,
        content: &'a str,
    },
    ToolCallStart {
        content_index: u32,
        id: &'a str,
        tool_name: &'a str,
    },
    ToolCallDelta {
        content_index: u32,
        delta: &'a str,
    },
    ToolCallEnd {
        content_index: u32,
        tool_call: &'a Value,
    },
    Done {
        reason: &'a str,
    },
    Error {
        reason: &'a str,
        error: &'a str,
    },
    Unknown {
        ty: &'a str,
    },
}

impl AssistantEventKind<'_> {
    /// The `contentIndex` this update targets, if it targets one.
    pub fn content_index(&self) -> Option<u32> {
        use AssistantEventKind as A;
        match *self {
            A::TextStart { content_index }
            | A::TextDelta { content_index, .. }
            | A::TextEnd { content_index, .. }
            | A::ThinkingStart { content_index }
            | A::ThinkingDelta { content_index, .. }
            | A::ThinkingEnd { content_index, .. }
            | A::ToolCallStart { content_index, .. }
            | A::ToolCallDelta { content_index, .. }
            | A::ToolCallEnd { content_index, .. } => Some(content_index),
            A::Start | A::Done { .. } | A::Error { .. } | A::Unknown { .. } => None,
        }
    }
}

/// `queue_update`'s pending work, as two complete snapshots.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueueUpdate {
    pub steering: Vec<String>,
    pub follow_up: Vec<String>,
}

impl QueueUpdate {
    pub fn is_empty(&self) -> bool {
        self.steering.is_empty() && self.follow_up.is_empty()
    }

    pub fn len(&self) -> usize {
        self.steering.len() + self.follow_up.len()
    }
}

/// A `message` object's role, for the reducer's dispatch.
pub fn message_role(message: &Value) -> Option<&str> {
    message.get("role").and_then(Value::as_str)
}

/// Content blocks of a message, as a slice. A user message's `content` may also be a bare string,
/// which this reports as `None` so the caller can handle it explicitly.
pub fn content_blocks(message: &Value) -> Option<&Vec<Value>> {
    message.get("content").and_then(Value::as_array)
}

/// The `usage` object of an assistant message or tool result.
pub fn usage_of(value: &Value) -> Option<&Map<String, Value>> {
    value.get("usage").and_then(Value::as_object)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(v: Value) -> Event {
        let ty = v["type"].as_str().unwrap_or_default().to_owned();
        Event::new(ty, v)
    }

    #[test]
    fn kind_routes_known_names() {
        assert_eq!(ev(json!({"type":"agent_start"})).kind(), EventKind::AgentStart);
        assert_eq!(ev(json!({"type":"agent_settled"})).kind(), EventKind::AgentSettled);
        assert_eq!(
            ev(json!({"type":"tool_execution_end"})).kind(),
            EventKind::ToolExecutionEnd
        );
        assert_eq!(ev(json!({"type":"whatever"})).kind(), EventKind::Other);
        assert!(ev(json!({"type":"message_end"})).kind().touches_transcript());
        assert!(!ev(json!({"type":"agent_start"})).kind().touches_transcript());
    }

    #[test]
    fn text_delta_and_authoritative_end() {
        let e = ev(json!({
            "type":"message_update",
            "usage":{"input":100,"output":1},
            "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"Hel"}
        }));
        let u = e.assistant_update().expect("assistant update");
        assert_eq!(u.kind, AssistantEventKind::TextDelta { content_index: 0, delta: "Hel" });
        assert!(u.usage.is_some());

        let e = ev(json!({
            "type":"message_update",
            "assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"Hello"}
        }));
        assert_eq!(
            e.assistant_update().unwrap().kind,
            AssistantEventKind::TextEnd { content_index: 0, content: "Hello" }
        );
    }

    #[test]
    fn toolcall_start_carries_name_and_id() {
        let e = ev(json!({
            "type":"message_update",
            "assistantMessageEvent":{"type":"toolcall_start","contentIndex":2,"id":"call_1","toolName":"bash"}
        }));
        assert_eq!(
            e.assistant_update().unwrap().kind,
            AssistantEventKind::ToolCallStart {
                content_index: 2,
                id: "call_1",
                tool_name: "bash"
            }
        );
    }

    #[test]
    fn unknown_assistant_event_stays_visible() {
        let e = ev(json!({
            "type":"message_update",
            "assistantMessageEvent":{"type":"image_block","contentIndex":1}
        }));
        assert_eq!(
            e.assistant_update().unwrap().kind,
            AssistantEventKind::Unknown { ty: "image_block" }
        );
    }

    #[test]
    fn queue_update_reports_both_snapshots() {
        let e = ev(json!({"type":"queue_update","steering":["a"],"followUp":["b","c"]}));
        let q = e.queue_update().expect("queue");
        assert_eq!(q.steering, vec!["a"]);
        assert_eq!(q.follow_up, vec!["b", "c"]);
        assert_eq!(q.len(), 3);
    }

    #[test]
    fn tool_execution_fields() {
        let e = ev(json!({
            "type":"tool_execution_end","toolCallId":"call_1","toolName":"bash",
            "result":{"content":[{"type":"text","text":"ok"}]},"isError":false,"durationMs":12
        }));
        assert_eq!(e.tool_call_id(), Some("call_1"));
        assert!(!e.is_error());
        assert!(e.tool_result().is_some());
        assert_eq!(e.u64_field("durationMs"), Some(12));
    }

    #[test]
    fn a_bare_string_user_content_is_not_a_block_list() {
        let message = json!({"role":"user","content":"hello","timestamp":1});
        assert!(content_blocks(&message).is_none());
        assert_eq!(message_role(&message), Some("user"));
    }

    #[test]
    fn deltas_of_one_block_coalesce_and_carry_usage() {
        let mut a = ev(json!({
            "type":"message_update","usage":{"input":1},
            "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"Hel"}
        }));
        let b = ev(json!({
            "type":"message_update","usage":{"input":2},
            "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"lo"}
        }));
        assert!(a.coalesce_from(&b));
        assert_eq!(a.assistant_update().unwrap().kind, AssistantEventKind::TextDelta {
            content_index: 0,
            delta: "Hello"
        });
        assert_eq!(a.raw()["usage"]["input"], json!(2));
    }

    #[test]
    fn many_deltas_stay_one_allocation_sized_string() {
        // Correctness check for the in-place append: 500 deltas must read back exactly, and the
        // merged block must still be one string (not a nested array or a lost prefix).
        let mut first = ev(json!({
            "type":"message_update",
            "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"0"}
        }));
        for i in 1..500 {
            let next = ev(json!({
                "type":"message_update",
                "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":i.to_string()}
            }));
            assert!(first.coalesce_from(&next));
        }
        let AssistantEventKind::TextDelta { delta, .. } = first.assistant_update().unwrap().kind
        else {
            panic!("still a text delta")
        };
        assert!(delta.starts_with("0123456789"));
        assert!(delta.ends_with("497498499"));
        assert_eq!(delta.len(), (1..500).map(|i: usize| i.to_string().len()).sum::<usize>() + 1);
    }

    #[test]
    fn deltas_do_not_coalesce_across_blocks_or_kinds() {
        let mut a = ev(json!({
            "type":"message_update",
            "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"a"}
        }));
        let other_block = ev(json!({
            "type":"message_update",
            "assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":"b"}
        }));
        let other_kind = ev(json!({
            "type":"message_update",
            "assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":"c"}
        }));
        let end = ev(json!({
            "type":"message_update",
            "assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"x"}
        }));
        assert!(!a.coalesce_from(&other_block));
        assert!(!a.coalesce_from(&other_kind));
        assert!(!a.coalesce_from(&end));
    }
}
