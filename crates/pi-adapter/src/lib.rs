//! Maps pi's persisted messages onto `opencode-kit`'s model, so the vendored-by-path
//! `session-view` timeline renders a pi session.
//!
//! This is the seam that makes reuse possible at all: `session-view` is written against
//! [`opencode_kit::model::Transcript`], and that model's constructors — `prepare_page`,
//! `Parts::from_vec`, `ProseText::settled`, `Part::tool` — are public. Nothing in
//! `opencode-rune` needs patching to accept pi data.
//!
//! # What pi gives, and what this needs
//!
//! | pi | here |
//! |---|---|
//! | `message.role == "user"`, `content: string \| Block[]` | `Message::User` |
//! | `role == "assistant"`, blocks of `text` / `thinking` / `toolCall` | `Message::Assistant` with `Part`s |
//! | `role == "toolResult"`, `toolCallId` | folded into the call's `Part::Tool` payload |
//! | `role == "custom"` / `"bashExecution"` | not mapped yet (see [`skipped`]) |
//!
//! Two invariants the timeline relies on:
//!
//! * **ids must be unique and non-empty**, and `prepare_page` rejects the page otherwise. pi
//!   messages carry no id on the wire, so the caller passes the *session entry* id — which is also
//!   what makes a row's identity stable across a re-read.
//! * **a finished message must say so.** `Assistant::completed` left empty makes the timeline draw
//!   a live "Working" tail on a reply that ended long ago.

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use opencode_kit::model::{
    Assistant, Message, OptTimestamp, Part, Parts, ProseText, ReasoningText, ToolPayload,
    ToolStatus, Transcript,
};
use serde_json::Value;

/// One pi entry to map: its session-entry id and the message it holds.
#[derive(Clone, Copy, Debug)]
pub struct Entry<'a> {
    /// The session entry id (`get_entries`/session JSONL `id`). Must be unique and non-empty.
    pub id: &'a str,
    /// The `message` value: `{ role, content, timestamp, usage?, stopReason?, ... }`.
    pub message: &'a Value,
}

/// Why a page could not become a transcript.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AdapterError {
    /// Nothing in the page maps to a row. The report still says what was skipped and why, so a UI
    /// can explain an empty session instead of showing a blank one.
    #[error("nothing in this page maps to a transcript row")]
    NothingMapped { skipped: Vec<Skipped> },
    /// `prepare_page` refused the page: duplicate or empty ids. A caller that minted ids itself
    /// (rather than using session entry ids) is the usual cause.
    #[error("the timeline refused {messages} messages: ids must be unique and non-empty")]
    Refused { messages: usize },
}

/// Roles this adapter does not map yet, and why. Kept explicit so a UI can count them rather than
/// silently dropping content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skipped {
    /// A `custom` message from an extension (`customType` in the entry).
    Custom,
    /// A `bashExecution` message from pi's own `bash` command.
    BashExecution,
    /// A `toolResult` that matched no `toolCall`.
    OrphanToolResult,
    /// A message with no role this adapter knows.
    UnknownRole,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub messages: usize,
    pub skipped: Vec<Skipped>,
}

/// Builds a transcript for `session`.
///
/// Messages are mapped in order; a tool result is attached to its call wherever that call lives,
/// so a `toolResult` that arrives after later messages still fills the right row.
pub fn build(session: &str, entries: &[Entry<'_>]) -> Result<(Transcript, Report), AdapterError> {
    let outputs = tool_outputs(entries);
    let mut report = Report::default();
    let mut messages = Vec::with_capacity(entries.len());

    for entry in entries {
        let role = entry.message.get("role").and_then(Value::as_str).unwrap_or_default();
        match role {
            "user" => {
                let raw_text = user_text(entry.message);
                let (text, images) = user_images_and_text(entry.message, &raw_text);
                if !images.is_empty() {
                    opencode_kit::model::set_user_files(entry.id, images);
                }
                messages.push(Message::User {
                    id: entry.id.to_owned(),
                    text: ProseText::settled(&text),
                });
            }
            "assistant" => {
                messages.push(Message::Assistant(assistant(entry, &outputs)));
            }
            "toolResult" => {
                if !outputs.contains_key(entry.id) && tool_call_id(entry.message).is_none() {
                    report.skipped.push(Skipped::OrphanToolResult);
                }
            }
            "custom" => report.skipped.push(Skipped::Custom),
            "bashExecution" => report.skipped.push(Skipped::BashExecution),
            _ => report.skipped.push(Skipped::UnknownRole),
        }
    }

    report.messages = messages.len();
    if messages.is_empty() {
        return Err(AdapterError::NothingMapped { skipped: report.skipped });
    }
    match Transcript::prepare_page(session.to_owned(), messages) {
        Ok(transcript) => Ok((transcript, report)),
        Err(refused) => Err(AdapterError::Refused { messages: refused.len() }),
    }
}

/// Tool outputs by call id, so an assistant's `toolCall` block can carry what the call returned.
fn tool_outputs(entries: &[Entry<'_>]) -> std::collections::HashMap<String, Output> {
    let mut out = std::collections::HashMap::new();
    for entry in entries {
        if entry.message.get("role").and_then(Value::as_str) != Some("toolResult") {
            continue;
        }
        let Some(id) = tool_call_id(entry.message) else {
            continue;
        };
        out.insert(
            id.to_owned(),
            Output {
                text: content_text(entry.message),
                is_error: entry
                    .message
                    .get("isError")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            },
        );
    }
    out
}

#[derive(Clone, Debug)]
struct Output {
    text: String,
    is_error: bool,
}

fn tool_call_id(message: &Value) -> Option<&str> {
    message
        .get("toolCallId")
        .or_else(|| message.get("tool_call_id"))
        .and_then(Value::as_str)
}


/// pi's own coordinate hint, inserted into the user text for each image block. The timeline draws
/// the pictures themselves, so showing both the picture and this generated text duplicates the
/// image as a second pseudo-message.
fn is_pi_image_placeholder(line: &str) -> bool {
    let text = line.trim();
    let Some(rest) = text.strip_prefix("[Image: original ") else { return false };
    let Some((orig, rest)) = rest.split_once(", displayed at ") else { return false };
    let Some((display, rest)) = rest.split_once(". Multiply coordinates by ") else { return false };
    let Some(scale) = rest.strip_suffix(" to map to original image.]") else { return false };
    let dims = |part: &str| {
        part.split_once('x').is_some_and(|(w, h)| {
            !w.is_empty()
                && !h.is_empty()
                && w.bytes().all(|b| b.is_ascii_digit())
                && h.bytes().all(|b| b.is_ascii_digit())
        })
    };
    dims(orig) && dims(display) && scale.parse::<f32>().is_ok()
}

/// Extracts image attachments from pi's `{ "type": "image", "data", "mimeType" }` blocks and from
/// standalone image-path lines (`@/tmp/shot.png`), returning the cleaned text and attachments.
pub fn user_images_and_text(message: &Value, raw_text: &str) -> (String, Vec<opencode_kit::model::Attachment>) {
    use base64::Engine as _;
    let mut files = Vec::new();
    let mut strip_paths = std::collections::HashSet::new();
    if let Some(Value::Array(blocks)) = message.get("content") {
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("image") {
                continue;
            }
            let Some(data) = block.get("data").and_then(Value::as_str) else { continue };
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.trim()) else { continue };
            if bytes.is_empty() {
                continue;
            }
            let mime = block.get("mimeType").or_else(|| block.get("mime_type")).and_then(Value::as_str).unwrap_or("image/png");
            let ext = mime.rsplit('/').next().unwrap_or("png");
            files.push(opencode_kit::model::Attachment {
                mime: mime.to_owned(),
                name: format!("pasted-{}.{}", files.len() + 1, ext),
                bytes: bytes.into(),
                media: None,
            });
        }
    }
    for line in raw_text.lines() {
        let candidate = line.trim().strip_prefix('@').unwrap_or(line.trim());
        if !candidate.starts_with('/') {
            continue;
        }
        let path = std::path::Path::new(candidate);
        let is_image = path.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
            matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp")
        });
        if !is_image || !path.is_file() {
            continue;
        }
        if let Ok(bytes) = std::fs::read(path)
            && !bytes.is_empty()
        {
            let mime = match path.extension().and_then(|e| e.to_str()).unwrap_or("png").to_ascii_lowercase().as_str() {
                "jpg" | "jpeg" => "image/jpeg",
                "webp" => "image/webp",
                "gif" => "image/gif",
                "bmp" => "image/bmp",
                _ => "image/png",
            };
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "image.png".into());
            files.push(opencode_kit::model::Attachment { mime: mime.to_owned(), name, bytes: bytes.into(), media: None });
            strip_paths.insert(line.to_owned());
        }
    }
    let strip_image_hints = !files.is_empty();
    let mut lines: Vec<&str> = raw_text
        .lines()
        .filter(|line| !strip_paths.contains(*line))
        .filter(|line| !(strip_image_hints && is_pi_image_placeholder(line)))
        .collect();
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let text = lines.join("\n");
    (text, files)
}

/// Maps image file paths passed to `read` tool calls to their result's base64 `image` block,
/// borrowed without decoding yet. Older clients (or Pi TUI) persisted user images as plain
/// `/tmp/pi-clipboard-*.png` path text with no inline `image` block on the user message, while the
/// bytes later entered the session when the agent `read` that path. If `/tmp` later cleans the
/// file, those tool results are still on disk in the session and can restore the echo.
pub fn read_image_blocks_by_path(messages: &[Value]) -> std::collections::HashMap<&str, &Value> {
    let mut calls: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for m in messages {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("");
        if role != "assistant" {
            continue;
        }
        let Some(Value::Array(blocks)) = m.get("content") else { continue };
        for b in blocks {
            if b.get("type").and_then(Value::as_str) != Some("toolCall")
                || b.get("name").and_then(Value::as_str) != Some("read")
            {
                continue;
            }
            let Some(id) = b.get("id").and_then(Value::as_str) else { continue };
            let path = b
                .get("arguments")
                .and_then(|args| args.get("path").or_else(|| args.get("filePath")).or_else(|| args.get("file_path")))
                .and_then(Value::as_str);
            if let Some(path) = path {
                calls.insert(id, path);
            }
        }
    }
    let mut out: std::collections::HashMap<&str, &Value> = std::collections::HashMap::new();
    if calls.is_empty() {
        return out;
    }
    for m in messages {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("");
        if role != "toolResult" && role != "tool" {
            continue;
        }
        let Some(cid) = m.get("toolCallId").or_else(|| m.get("tool_call_id")).and_then(Value::as_str) else { continue };
        let Some(path) = calls.get(cid).copied() else { continue };
        if out.contains_key(path) {
            continue;
        }
        if !path_is_image_name(path) {
            continue;
        }
        let Some(Value::Array(blocks)) = m.get("content") else { continue };
        if let Some(img) = blocks.iter().find(|b| {
            b.get("type").and_then(Value::as_str) == Some("image")
                && b.get("data").and_then(Value::as_str).is_some_and(|d| !d.trim().is_empty())
        }) {
            out.insert(path, img);
        }
    }
    out
}

fn path_is_image_name(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"))
}

/// Replaces standalone image path lines in `text` that have a matching recovered `read` image
/// block with decoded attachments, dropping only those recovered path lines from `text`.
/// Paths with no recovered bytes (and paths mentioned mid-sentence) are left untouched.
pub fn recover_missing_path_images(
    text: &str,
    blocks: &std::collections::HashMap<&str, &Value>,
) -> (String, Vec<opencode_kit::model::Attachment>) {
    use base64::Engine as _;
    if blocks.is_empty() || !text.contains('/') {
        return (text.to_owned(), Vec::new());
    }
    let mut files: Vec<opencode_kit::model::Attachment> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut strip_lines: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for line in text.lines() {
        let cand = line.trim().strip_prefix('@').unwrap_or(line.trim());
        if !cand.starts_with('/') || !seen.insert(cand.to_owned()) {
            continue;
        }
        let Some(img_block) = blocks.get(cand).copied() else { continue };
        let Some(data) = img_block.get("data").and_then(Value::as_str) else { continue };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.trim()) else { continue };
        if bytes.is_empty() {
            continue;
        }
        let mime = img_block
            .get("mimeType")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| match std::path::Path::new(cand).extension().and_then(|e| e.to_str()).unwrap_or("png").to_ascii_lowercase().as_str() {
                _ if cand.to_ascii_lowercase().ends_with(".jpg") || cand.to_ascii_lowercase().ends_with(".jpeg") => Some("image/jpeg".to_owned()),
                _ if cand.to_ascii_lowercase().ends_with(".webp") => Some("image/webp".to_owned()),
                _ if cand.to_ascii_lowercase().ends_with(".gif") => Some("image/gif".to_owned()),
                _ if cand.to_ascii_lowercase().ends_with(".bmp") => Some("image/bmp".to_owned()),
                _ => None,
            })
            .unwrap_or_else(|| "image/png".to_owned());
        let name = std::path::Path::new(cand)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image.png".into());
        files.push(opencode_kit::model::Attachment {
            mime,
            name,
            bytes: bytes.into(),
            media: None,
        });
        strip_lines.insert(line);
    }
    if files.is_empty() {
        return (text.to_owned(), Vec::new());
    }
    let mut lines: Vec<&str> = text.lines().filter(|l| !strip_lines.contains(*l)).collect();
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    (lines.join("\n"), files)
}

fn user_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| match block.get("type").and_then(Value::as_str) {
                Some("text") => block.get("text").and_then(Value::as_str),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The visible text of a message whose content is a block list (a tool result, a custom message).
fn content_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn timestamp(message: &Value) -> i64 {
    message.get("timestamp").and_then(Value::as_i64).unwrap_or(0)
}

fn assistant(entry: &Entry<'_>, outputs: &std::collections::HashMap<String, Output>) -> Assistant {
    let message = entry.message;
    let mut parts = Vec::new();

    if let Some(Value::Array(blocks)) = message.get("content") {
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    let text = block.get("text").and_then(Value::as_str).unwrap_or_default();
                    parts.push(Part::Text { text: ProseText::settled(text) });
                }
                Some("thinking") => {
                    let text = block.get("thinking").and_then(Value::as_str).unwrap_or_default();
                    parts.push(Part::Reasoning {
                        text: ReasoningText::settled(text),
                        started: 0,
                        completed: OptTimestamp::NONE,
                    });
                }
                Some("toolCall") => {
                    let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let input = block.get("arguments").cloned().unwrap_or(Value::Null);
                    let output = outputs.get(id);
                    // A call with no result never finished: pi either is still running it or the
                    // turn was interrupted, and the timeline draws both differently.
                    let status = match output {
                        None => ToolStatus::Running,
                        Some(output) if output.is_error => ToolStatus::Error,
                        Some(_) => ToolStatus::Completed,
                    };
                    let metadata = match output {
                        Some(output) => serde_json::json!({
                            "output": output.text,
                            "metadata": { "isError": output.is_error },
                        }),
                        None => Value::Null,
                    };
                    parts.push(Part::tool(id, name, status, Vec::new(), ToolPayload::new(name, input, metadata)));
                }
                // Images and unknown blocks: the timeline has its own image rows, which need
                // decoded media the adapter does not own.
                _ => {}
            }
        }
    }

    let mut assistant = Assistant {
        id: entry.id.to_owned(),
        parts: Parts::from_vec(parts),
        created: timestamp(message),
        completed: OptTimestamp::some(timestamp(message)),
        ..Assistant::default()
    };
    if let Some(usage) = message.get("usage") {
        assistant.cost = usage
            .get("cost")
            .and_then(|cost| cost.get("total"))
            .and_then(Value::as_f64)
            .unwrap_or_else(|| usage.get("cost").and_then(Value::as_f64).unwrap_or(0.0));
    }
    assistant
}

#[cfg(test)]
mod tests {
    #[test]
    fn read_result_recovery_restores_deleted_clipboard_path_without_decoding_unmatched() {
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGP4DwABAQEAGnGZlwAAAABJRU5ErkJggg==";
        let path = "/tmp/pi-rune-test-definitely-missing-clipboard-123.png";
        let msgs = vec![
            serde_json::json!({"role":"assistant","content":[{"type":"toolCall","id":"c1","name":"read","arguments":{"path":path}}]}),
            serde_json::json!({"role":"toolResult","toolCallId":"c1","content":[{"type":"text","text":"Read image file"},{"type":"image","data":PNG,"mimeType":"image/png"}]}),
        ];
        let map = read_image_blocks_by_path(&msgs);
        assert_eq!(map.len(), 1);
        let raw = format!("{path}\n帮我看看按钮颜色");
        let (text, files) = recover_missing_path_images(&raw, &map);
        assert_eq!(text, "帮我看看按钮颜色");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "pi-rune-test-definitely-missing-clipboard-123.png");
        assert_eq!(&files[0].bytes[..8], b"\x89PNG\r\n\x1a\n");

        // Unmatched path line and inline mention stay untouched.
        let other = "/tmp/no-such-recovery-image-zzz.png\n还有这个 /tmp/no-such-recovery-image-zzz.png 句子里的保留";
        let (t2, f2) = recover_missing_path_images(other, &map);
        assert_eq!(t2, other);
        assert!(f2.is_empty());
    }

    use super::*;
    use serde_json::json;

    fn entry<'a>(id: &'a str, message: &'a Value) -> Entry<'a> {
        Entry { id, message }
    }

    #[test]
    fn a_user_turn_and_a_reply_become_two_messages() {
        let user = json!({"role":"user","content":"what is in src?","timestamp":10});
        let assistant = json!({
            "role":"assistant","timestamp":20,
            "content":[{"type":"text","text":"Two files."}]
        });
        let (transcript, report) =
            build("s1", &[entry("e1", &user), entry("e2", &assistant)]).expect("mapped");
        assert_eq!(report.messages, 2);
        assert_eq!(transcript.messages.len(), 2);
        assert!(report.skipped.is_empty());
    }

    #[test]
    fn a_tool_result_fills_its_call() {
        let assistant = json!({
            "role":"assistant","timestamp":20,
            "content":[
                {"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"ls"}},
                {"type":"text","text":"done"}
            ]
        });
        let result = json!({
            "role":"toolResult","timestamp":21,"toolCallId":"c1",
            "content":[{"type":"text","text":"main.rs"}],"isError":false
        });
        let (transcript, _) = build("s1", &[entry("a", &assistant), entry("r", &result)])
            .expect("mapped");

        let Message::Assistant(reply) = &transcript.messages[0] else {
            panic!("expected an assistant message")
        };
        assert_eq!(reply.parts.len(), 2, "tool call and trailing text");
        let Part::Tool(tool) = &reply.parts.clone().into_iter().next().expect("a part") else {
            panic!("expected a tool part")
        };
        assert_eq!(&*tool.id, "c1");
        assert_eq!(tool.status, ToolStatus::Completed);
    }

    #[test]
    fn an_unfinished_call_stays_running() {
        let assistant = json!({
            "role":"assistant","timestamp":20,
            "content":[{"type":"toolCall","id":"c1","name":"bash","arguments":{}}]
        });
        let (transcript, _) = build("s1", &[entry("a", &assistant)]).expect("mapped");
        let Message::Assistant(reply) = &transcript.messages[0] else { panic!() };
        let Part::Tool(tool) = &reply.parts.clone().into_iter().next().expect("a part") else {
            panic!()
        };
        assert_eq!(tool.status, ToolStatus::Running);
    }

    #[test]
    fn a_finished_reply_is_not_left_streaming() {
        // The timeline draws a "Working" tail on any assistant message without `completed`.
        let assistant = json!({"role":"assistant","timestamp":33,"content":[{"type":"text","text":"hi"}]});
        let (transcript, _) = build("s1", &[entry("a", &assistant)]).expect("mapped");
        let Message::Assistant(reply) = &transcript.messages[0] else { panic!() };
        assert_eq!(reply.completed.get(), Some(33));
    }

    #[test]
    fn unmapped_roles_are_counted_not_dropped_silently() {
        let custom = json!({"role":"custom","content":"note from an extension","timestamp":1});
        let bash = json!({"role":"bashExecution","content":[{"type":"text","text":"$ ls"}],"timestamp":2});
        let refused = build("s1", &[entry("c", &custom), entry("b", &bash)]);
        match refused {
            Err(AdapterError::NothingMapped { skipped }) => {
                assert_eq!(skipped, vec![Skipped::Custom, Skipped::BashExecution]);
            }
            other => panic!("expected NothingMapped, got {other:?}"),
        }
    }

    #[test]
    fn duplicate_ids_are_refused_rather_than_rendered() {
        let first = json!({"role":"user","content":"a","timestamp":1});
        let second = json!({"role":"user","content":"b","timestamp":2});
        let refused = build("s1", &[entry("same", &first), entry("same", &second)]);
        assert!(
            matches!(refused, Err(AdapterError::Refused { messages: 2 })),
            "got {refused:?}"
        );
    }

    #[test]
    fn an_empty_page_says_so() {
        assert!(matches!(build("s1", &[]), Err(AdapterError::NothingMapped { .. })));
    }
}

#[cfg(test)]
mod user_image_tests {
    #[test]
    fn pi_image_coordinate_hints_are_not_shown_as_text() {
        use base64::Engine as _;
        let png = [137u8, 80, 78, 71, 13, 10, 26, 10];
        let b64 = base64::engine::general_purpose::STANDARD.encode(png);
        let raw = "重启了, 车间还是变了, 车辆段没有问题\n\n[Image: original 2324x526, displayed at 2000x453. Multiply coordinates by 1.16 to map to original image.]\n[Image: original 2378x483, displayed at 2000x406. Multiply coordinates by 1.19 to map to original image.]";
        let msg = serde_json::json!({
            "role": "user",
            "content": [
                { "type": "text", "text": raw },
                { "type": "image", "data": b64, "mimeType": "image/jpeg" },
                { "type": "image", "data": b64, "mimeType": "image/jpeg" }
            ]
        });
        let (text, files) = super::user_images_and_text(&msg, raw);
        assert_eq!(files.len(), 2);
        assert_eq!(text, "重启了, 车间还是变了, 车辆段没有问题");
        // A user-typed line that merely looks similar is still stripped only when images exist.
        let quoted = "[Image: original 10x20, displayed at 5x10. Multiply coordinates by 2.00 to map to original image.]";
        let (kept, no_files) = super::user_images_and_text(
            &serde_json::json!({"role":"user","content":[{"type":"text","text":quoted}]}),
            quoted,
        );
        assert!(no_files.is_empty());
        assert_eq!(kept, quoted);
    }

    #[test]
    fn decodes_inline_image_blocks_and_strips_missing_paths() {
        use base64::Engine as _;
        let png = [137u8, 80, 78, 71, 13, 10, 26, 10];
        let b64 = base64::engine::general_purpose::STANDARD.encode(png);
        let msg = serde_json::json!({
            "role": "user",
            "content": [
                { "type": "image", "data": b64, "mimeType": "image/png" },
                { "type": "text", "text": "/tmp/definitely-missing.png\n看看这个" }
            ]
        });
        let (text, files) = super::user_images_and_text(&msg, "/tmp/definitely-missing.png\n看看这个");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].bytes.as_ref(), png);
        assert_eq!(text, "/tmp/definitely-missing.png\n看看这个");
    }
}
