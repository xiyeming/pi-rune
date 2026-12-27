//! Decoding pi's stdout into the three record families.
//!
//! stdout carries `response`, session events, and `extension_ui_request`. Dispatch happens on the
//! `type` string *before* deserializing into a typed shape, so an event this client has never
//! heard of still arrives as [`Record::Event`] with its payload intact instead of failing the
//! whole frame. Losing one record would desynchronize nothing (records are independent), but
//! dropping unknown kinds would silently hide new pi features.

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::event::Event;
use crate::ui::UiRequest;

/// A protocol-level failure. Distinct from a *command* failure, which is a normal [`Response`]
/// with `success: false`.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("record is not JSON: {0}")]
    Json(String),
    #[error("record is not a JSON object")]
    NotObject,
    #[error("record has no `type` string")]
    MissingType,
}

/// One line of pi's stdout.
#[derive(Clone, Debug, PartialEq)]
pub enum Record {
    /// The answer to one command.
    Response(Response),
    /// Session activity (`message_start`, `tool_execution_end`, …).
    Event(Event),
    /// A request from an extension through `ctx.ui`.
    ExtensionUi(UiRequest),
    /// A record with a `type` this client does not route (forward compatible).
    Unknown(Value),
}

/// A command's answer.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Response {
    /// Echoed from the command. Absent for a protocol-level parse failure.
    #[serde(default)]
    pub id: Option<String>,
    /// The command name, or `"parse"` when pi could not read the line.
    pub command: String,
    pub success: bool,
    /// Command-specific payload. Shape depends on `command`; see [`crate::response`] for typed
    /// readers of the ones this client uses.
    #[serde(default)]
    pub data: Option<Value>,
    /// Set when `success` is false.
    #[serde(default)]
    pub error: Option<String>,
}

impl Response {
    /// pi could not read the line we wrote: our bug, not the command's.
    pub fn is_parse_failure(&self) -> bool {
        self.command == "parse"
    }

    /// The typed payload, or `None` when the shape is not what this client expects. A shape
    /// mismatch must never be fatal: pi may add fields, and a missing one only costs a UI feature.
    ///
    /// Borrows the payload: `get_messages` answers with the whole conversation, and cloning that
    /// `Value` to parse it would double the cost of the largest message on the wire.
    pub fn parsed<T: for<'de> Deserialize<'de>>(&self) -> Option<T> {
        T::deserialize(self.data.as_ref()?).ok()
    }

    /// Like [`Response::parsed`], consuming the payload.
    ///
    /// Use it when the caller is about to drop the response anyway and the parsed form owns its
    /// strings: moving the `Value` in avoids the one remaining copy of a large page.
    pub fn into_parsed<T: DeserializeOwned>(self) -> Option<T> {
        T::deserialize(self.data?).ok()
    }
}

/// Parse an untrusted protocol JSON object without serde_json's 128-level cap and immediately
/// compact any deep `get_tree` response into a shallow shape.
///
/// Callers MUST run this on a thread with at least a 32 MiB stack (both pi-rune's stdout reader and
/// remote SSE reader threads use 64 MiB / 32 MiB stacks); `disable_recursion_limit` + Drop of a
/// deep `Value` otherwise overflows small stacks.
pub fn parse_deep_json_value(text: &str) -> Result<Value, String> {
    let mut de = serde_json::Deserializer::from_str(text);
    de.disable_recursion_limit();
    let mut value: Value = Value::deserialize(&mut de).map_err(|e| e.to_string())?;
    compact_deep_tree_response(&mut value);
    Ok(value)
}

/// Non-recursively flattens a nested `get_tree` response `data.tree` into `data.flatTree` (a flat
/// array of `{entry, label, labelTimestamp, parentIndex}` nodes in DFS pre-order, where each node's
/// `parentIndex` is smaller than its own index) and clears `data.tree` to `[]`. Returns whether it
/// flattened anything. Idempotent on already-flattened payloads.
pub fn compact_deep_tree_response(value: &mut Value) -> bool {
    let is_get_tree = value.get("type").and_then(Value::as_str) == Some("response")
        && value.get("command").and_then(Value::as_str) == Some("get_tree");
    if !is_get_tree {
        return false;
    }
    let Some(data) = value.get_mut("data").and_then(Value::as_object_mut) else { return false };
    if data.get("flatTree").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
        return false;
    }
    let roots: Vec<Value> = match data.remove("tree") {
        Some(Value::Array(roots)) => roots,
        other => {
            if let Some(v) = other { data.insert("tree".to_owned(), v); }
            return false;
        }
    };
    if roots.is_empty() {
        data.insert("tree".to_owned(), Value::Array(Vec::new()));
        return false;
    }
    // Ownership-based move: peel `children` and `entry` off each node so no subtree is ever cloned
    // or recursively dropped as a deep `Value` (all drops left are shallow string/label maps).
    let mut flat: Vec<Value> = Vec::with_capacity(roots.len());
    let mut stack: Vec<(Value, Option<usize>)> = Vec::new();
    for root in roots.into_iter().rev() {
        stack.push((root, None));
    }
    while let Some((node, parent_idx)) = stack.pop() {
        let Value::Object(mut map) = node else { continue };
        let my_idx = flat.len();
        let entry = map.remove("entry").unwrap_or(Value::Null);
        let label = map.remove("label").unwrap_or(Value::Null);
        let label_ts = map.remove("labelTimestamp").unwrap_or(Value::Null);
        let children = map.remove("children");
        drop(map);
        let mut obj = serde_json::Map::new();
        obj.insert("entry".to_owned(), entry);
        obj.insert("label".to_owned(), label);
        obj.insert("labelTimestamp".to_owned(), label_ts);
        obj.insert("parentIndex".to_owned(), match parent_idx {
            Some(p) => Value::from(p),
            None => Value::Null,
        });
        flat.push(Value::Object(obj));
        if let Some(Value::Array(kids)) = children {
            for child in kids.into_iter().rev() {
                stack.push((child, Some(my_idx)));
            }
        }
    }
    data.insert("tree".to_owned(), Value::Array(Vec::new()));
    data.insert("flatTree".to_owned(), Value::Array(flat));
    true
}

/// Decode one record.
///
/// [ProtocolError::Json] means the pipe carried something that is not JSON at all — a real fault,
/// so it is reported rather than skipped. Everything that *is* JSON ends up in a variant.
/// Maximum JSON bracket nesting accepted by [`decode`]. Sized for deep `get_tree` session chains
/// (one linear chain of N entries nests `children` about 2*N deep), while still bounding stack use
/// in `pi-supervisor`'s 64 MiB stdout reader stack.
pub const MAX_DEPTH: usize = 16384;

pub fn decode(line: &str) -> Result<Record, ProtocolError> {
    // Non-object lines (stray stdout log lines, terminal OSC sequences without LF, etc.) are not
    // protocol records; reject them as NotObject before the bracket pre-scan so brackets inside
    // non-JSON text never misreport as "nested JSON exceeds depth limit".
    let mut depth = 0usize;
    let mut max_depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for ch in line.chars() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' | '[' => {
                depth += 1;
                max_depth = max_depth.max(depth);
                if max_depth > MAX_DEPTH {
                    if !line.trim_start().starts_with('{') {
                        return Err(ProtocolError::NotObject);
                    }
                    return Err(ProtocolError::Json(format!("nested JSON exceeds depth limit ({MAX_DEPTH})")));
                }
            }
            '}' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let mut de = serde_json::Deserializer::from_str(line);
    de.disable_recursion_limit();
    let mut value: Value = Value::deserialize(&mut de).map_err(|e| ProtocolError::Json(e.to_string()))?;
    // `get_tree` on a long linear session nests `children` thousands of levels deep. Flatten it to
    // a shallow index-linked array right here (on the caller's large reader stack) so downstream
    // clone / serialize / main-thread use never recurses on a deep `Value` or `TreeNode`.
    compact_deep_tree_response(&mut value);
    if !value.is_object() {
        return Err(ProtocolError::NotObject);
    }
    let ty = value
        .get("type")
        .and_then(Value::as_str)
        .ok_or(ProtocolError::MissingType)?
        .to_owned();

    Ok(match ty.as_str() {
        "response" => {
            let response: Response =
                serde_json::from_value(value).map_err(|e| ProtocolError::Json(e.to_string()))?;
            Record::Response(response)
        }
        "extension_ui_request" => match UiRequest::from_value(&value) {
            Some(request) => Record::ExtensionUi(request),
            // A UI method this client cannot route yet: keep it inspectable.
            None => Record::Unknown(value),
        },
        _ => Record::Event(Event::new(ty, value)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn d(s: &str) -> Record {
        match decode(s) {
            Ok(r) => r,
            Err(e) => panic!("decode failed: {e}"),
        }
    }

    #[test]
    fn response_round_trip() {
        let r = d(r#"{"id":"req-1","type":"response","command":"prompt","success":true,"data":{"disposition":"started"}}"#);
        let Record::Response(resp) = r else { panic!("not a response") };
        assert_eq!(resp.id.as_deref(), Some("req-1"));
        assert_eq!(resp.command, "prompt");
        assert!(resp.success);
        assert_eq!(resp.data.unwrap()["disposition"], json!("started"));
    }

    #[test]
    fn parse_failure_has_no_id() {
        let r = d(r#"{"type":"response","command":"parse","success":false,"error":"bad"}"#);
        let Record::Response(resp) = r else { panic!() };
        assert!(resp.id.is_none());
        assert!(resp.is_parse_failure());
        assert_eq!(resp.error.as_deref(), Some("bad"));
    }

    #[test]
    fn unknown_event_kind_is_still_an_event() {
        let r = d(r#"{"type":"some_future_event","payload":42}"#);
        let Record::Event(e) = r else { panic!() };
        assert_eq!(e.ty(), "some_future_event");
        assert_eq!(e.get("payload"), Some(&json!(42)));
    }

    #[test]
    fn non_json_is_an_error_not_a_record() {
        assert!(matches!(decode("not json"), Err(ProtocolError::Json(_))));
        assert!(matches!(decode("[1,2]"), Err(ProtocolError::NotObject)));
        assert!(matches!(decode(r#"{"no_type":1}"#), Err(ProtocolError::MissingType)));
    }

    #[test]
    fn ui_request_is_routed() {
        let r = d(r#"{"type":"extension_ui_request","id":"u1","method":"confirm","title":"Sure?"}"#);
        let Record::ExtensionUi(req) = r else { panic!("not a ui request") };
        assert_eq!(req.id, "u1");
        assert_eq!(req.method, crate::ui::UiMethod::Confirm);
    }
}

#[cfg(test)]
mod deep_nesting_tests {
    #[test]
    fn rejects_pathological_nesting_without_overflowing() {
        let depth = super::MAX_DEPTH + 16;
        // Build nested brackets as text (no deep Value allocation/drop on the 2 MiB test thread),
        // and run decode on a production-sized stack.
        let line = format!("{{\"type\":\"message_start\",\"message\":{}leaf{}}}", "[".repeat(depth), "]".repeat(depth));
        let handle = std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || super::decode(&line))
            .unwrap();
        assert!(handle.join().unwrap().is_err());
    }

    #[test]
    fn decodes_records_nested_beyond_128_levels() {
        let mut nested = serde_json::json!("leaf");
        for _ in 0..200 {
            nested = serde_json::json!({ "child": nested });
        }
        let line = serde_json::json!({ "type": "message_start", "message": { "role": "assistant", "content": nested } }).to_string();
        assert!(super::decode(&line).is_ok());
    }

    #[test]
    fn non_object_noise_lines_are_not_misreported_as_depth_overflow() {
        let noisy = format!("extension stdout log: {} end", "[".repeat(20_000));
        assert!(matches!(super::decode(&noisy), Err(super::ProtocolError::NotObject)));
    }

    #[test]
    fn deep_get_tree_6000_node_chain_decodes_to_shallow_data_and_restores_exactly() {
        use std::fmt::Write as _;
        const N: usize = 6000;
        let mut body = String::with_capacity(N * 80);
        for i in 0..N - 1 {
            write!(body, "{{\"entry\":{{\"id\":\"n{i}\",\"type\":\"message\"}},\"children\":[").unwrap();
        }
        write!(body, "{{\"entry\":{{\"id\":\"n{}\",\"type\":\"message\"}},\"children\":[]}}", N - 1).unwrap();
        for _ in 0..N - 1 {
            body.push_str("]}");
        }
        let line = format!("{{\"type\":\"response\",\"id\":\"gt-1\",\"command\":\"get_tree\",\"success\":true,\"data\":{{\"leafId\":\"n{}\",\"tree\":[{body}]}}}}", N - 1);

        // Run both decode and Tree assembly on a production-sized stack, then verify shallow data.
        let handle = std::thread::Builder::new().name("deep-tree-test".into()).stack_size(64 * 1024 * 1024).spawn(move || {
            let rec = super::decode(&line).expect("deep get_tree must decode instead of exceeding depth limit");
            let super::Record::Response(resp) = rec else { panic!("expected response") };
            assert_eq!(resp.command, "get_tree");
            let data = resp.data.as_ref().expect("response data");
            assert_eq!(data.get("tree").and_then(|t| t.as_array()).map(Vec::len), Some(0));
            assert_eq!(data.get("flatTree").and_then(|t| t.as_array()).map(Vec::len), Some(N));

            // Re-serialized wire form is now shallow (< 40 levels), so no downstream parser/stack ever recurses deep.
            let wire = serde_json::to_string(data).unwrap();
            let mut depth = 0usize;
            let mut max_d = 0usize;
            let mut in_str = false;
            let mut esc = false;
            for ch in wire.chars() {
                if in_str {
                    if esc { esc = false; } else if ch == '\\' { esc = true; } else if ch == '"' { in_str = false; }
                } else if ch == '"' { in_str = true; } else if ch == '{' || ch == '[' { depth += 1; max_d = max_d.max(depth); } else if ch == '}' || ch == ']' { depth = depth.saturating_sub(1); }
            }
            assert!(max_d < 40, "compacted get_tree payload must be shallow, got depth {max_d}");

            let tree = crate::response::Tree::from_data(data).expect("tree rebuilds");
            assert_eq!(tree.leaf_id.as_deref(), Some("n5999"));
            assert_eq!(tree.tree.len(), 1);
            let mut cur = &tree.tree[0];
            let mut count = 1usize;
            while let Some(next) = cur.children.first() {
                assert!(cur.children.len() == 1);
                cur = next;
                count += 1;
            }
            assert_eq!(count, N);
            assert_eq!(cur.entry.id, "n5999");
        }).unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn get_tree_compaction_preserves_sibling_order_and_labels() {
        let line = r#"{"type":"response","id":"gt-2","command":"get_tree","success":true,"data":{"leafId":"g1","tree":[{"entry":{"id":"r1"},"label":"root-one","children":[{"entry":{"id":"c1"},"label":"kid-one","children":[{"entry":{"id":"g1"}}]},{"entry":{"id":"c2"}}]},{"entry":{"id":"r2"},"children":[]}]}}"#;
        let rec = super::decode(line).unwrap();
        let super::Record::Response(resp) = rec else { panic!("response") };
        let tree = crate::response::Tree::from_data(resp.data.as_ref().unwrap()).unwrap();
        assert_eq!(tree.leaf_id.as_deref(), Some("g1"));
        assert_eq!(tree.tree.len(), 2);
        assert_eq!(tree.tree[0].entry.id, "r1");
        assert_eq!(tree.tree[1].entry.id, "r2");
        assert_eq!(tree.tree[0].label.as_deref(), Some("root-one"));
        assert_eq!(tree.tree[0].children.len(), 2);
        assert_eq!(tree.tree[0].children[0].entry.id, "c1");
        assert_eq!(tree.tree[0].children[0].label.as_deref(), Some("kid-one"));
        assert_eq!(tree.tree[0].children[0].children[0].entry.id, "g1");
        assert_eq!(tree.tree[0].children[1].entry.id, "c2");
    }
}
