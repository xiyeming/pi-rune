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

impl Record {
    /// The `type` string as sent, for logging and for the unknown arm.
    pub fn type_name(&self) -> &str {
        match self {
            Record::Response(_) => "response",
            Record::Event(e) => e.ty(),
            Record::ExtensionUi(_) => "extension_ui_request",
            Record::Unknown(v) => v.get("type").and_then(Value::as_str).unwrap_or(""),
        }
    }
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

/// Decode one record.
///
/// [ProtocolError::Json] means the pipe carried something that is not JSON at all — a real fault,
/// so it is reported rather than skipped. Everything that *is* JSON ends up in a variant.
pub fn decode(line: &str) -> Result<Record, ProtocolError> {
    // Tool results from MCP servers can exceed serde_json's default 128-level recursion limit,
    // but unbounded recursion overflows the reader thread's stack. Bound nesting to a safe depth
    // before lifting serde_json's limit.
    const MAX_DEPTH: usize = 512;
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
                    return Err(ProtocolError::Json("nested JSON exceeds depth limit".into()));
                }
            }
            '}' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let mut de = serde_json::Deserializer::from_str(line);
    de.disable_recursion_limit();
    let value: Value = Value::deserialize(&mut de).map_err(|e| ProtocolError::Json(e.to_string()))?;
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
        let mut nested = serde_json::json!("leaf");
        for _ in 0..600 {
            nested = serde_json::json!({ "c": nested });
        }
        let line = serde_json::json!({ "type": "message_start", "message": nested }).to_string();
        assert!(super::decode(&line).is_err());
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
}
