//! The extension UI sub-protocol: requests pi sends, responses the client writes back.
//!
//! Dialog methods (`select`, `confirm`, `input`, `editor`) block the extension until a response
//! with the same `id` arrives, so every dialog that leaves the screen — answered, dismissed, or
//! superseded — must still write a `cancelled` response, or that extension call hangs until pi's
//! own `timeout` fires. Fire-and-forget methods never answer.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Which `ctx.ui` method an extension called.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiMethod {
    Select,
    Confirm,
    Input,
    Editor,
    Notify,
    #[serde(rename = "setStatus")]
    SetStatus,
    #[serde(rename = "setWidget")]
    SetWidget,
    #[serde(rename = "setTitle")]
    SetTitle,
    #[serde(rename = "set_editor_text")]
    SetEditorText,
}

impl UiMethod {
    /// Dialog methods block their extension until answered.
    pub fn is_dialog(self) -> bool {
        matches!(
            self,
            UiMethod::Select | UiMethod::Confirm | UiMethod::Input | UiMethod::Editor
        )
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "select" => UiMethod::Select,
            "confirm" => UiMethod::Confirm,
            "input" => UiMethod::Input,
            "editor" => UiMethod::Editor,
            "notify" => UiMethod::Notify,
            "setStatus" => UiMethod::SetStatus,
            "setWidget" => UiMethod::SetWidget,
            "setTitle" => UiMethod::SetTitle,
            "set_editor_text" => UiMethod::SetEditorText,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyLevel {
    #[default]
    Info,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WidgetPlacement {
    #[default]
    AboveEditor,
    BelowEditor,
}

/// One `extension_ui_request`, already unpacked by method.
#[derive(Clone, Debug, PartialEq)]
pub struct UiRequest {
    pub id: String,
    pub method: UiMethod,
    pub body: UiBody,
    /// pi auto-resolves the dialog with a default when this elapses; the client only displays it.
    pub timeout_ms: Option<u64>,
}

/// The method-specific payload.
#[derive(Clone, Debug, PartialEq)]
pub enum UiBody {
    Select {
        title: String,
        options: Vec<String>,
    },
    Confirm {
        title: String,
        message: String,
    },
    Input {
        title: String,
        placeholder: Option<String>,
    },
    Editor {
        title: String,
        prefill: Option<String>,
    },
    Notify {
        message: String,
        level: NotifyLevel,
    },
    Status {
        key: String,
        /// `None` clears this key's entry.
        text: Option<String>,
    },
    Widget {
        key: String,
        /// `None` clears this key's widget.
        lines: Option<Vec<String>>,
        placement: WidgetPlacement,
    },
    Title {
        title: String,
    },
    EditorText {
        text: String,
    },
}

impl UiRequest {
    /// Unpacks a request. `None` means the method is not one this client routes (a newer pi),
    /// and the caller should keep the raw record rather than guess.
    pub fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let id = object.get("id")?.as_str()?.to_owned();
        let method = UiMethod::parse(object.get("method")?.as_str()?)?;
        let text = |name: &str| object.get(name).and_then(Value::as_str).map(str::to_owned);
        let timeout_ms = object.get("timeout").and_then(Value::as_u64);

        let body = match method {
            UiMethod::Select => UiBody::Select {
                title: text("title").unwrap_or_default(),
                options: object
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                    .unwrap_or_default(),
            },
            UiMethod::Confirm => UiBody::Confirm {
                title: text("title").unwrap_or_default(),
                message: text("message").unwrap_or_default(),
            },
            UiMethod::Input => UiBody::Input {
                title: text("title").unwrap_or_default(),
                placeholder: text("placeholder"),
            },
            UiMethod::Editor => UiBody::Editor {
                title: text("title").unwrap_or_default(),
                prefill: text("prefill"),
            },
            UiMethod::Notify => UiBody::Notify {
                message: text("message").unwrap_or_default(),
                level: match text("notifyType").as_deref() {
                    Some("warning") => NotifyLevel::Warning,
                    Some("error") => NotifyLevel::Error,
                    _ => NotifyLevel::Info,
                },
            },
            UiMethod::SetStatus => UiBody::Status { key: text("statusKey")?, text: text("statusText") },
            UiMethod::SetWidget => UiBody::Widget {
                key: text("widgetKey")?,
                lines: object.get("widgetLines").and_then(Value::as_array).map(|a| {
                    a.iter().filter_map(Value::as_str).map(str::to_owned).collect()
                }),
                placement: match text("widgetPlacement").as_deref() {
                    Some("belowEditor") => WidgetPlacement::BelowEditor,
                    _ => WidgetPlacement::AboveEditor,
                },
            },
            UiMethod::SetTitle => UiBody::Title { title: text("title").unwrap_or_default() },
            UiMethod::SetEditorText => UiBody::EditorText { text: text("text").unwrap_or_default() },
        };

        Some(Self { id, method, body, timeout_ms })
    }

    /// The dialog's heading, for the dock's title row.
    pub fn heading(&self) -> &str {
        match &self.body {
            UiBody::Select { title, .. }
            | UiBody::Confirm { title, .. }
            | UiBody::Input { title, .. }
            | UiBody::Editor { title, .. } => title,
            UiBody::Notify { .. } => "",
            UiBody::Title { title } => title,
            UiBody::Status { key, .. } | UiBody::Widget { key, .. } => key,
            UiBody::EditorText { .. } => "",
        }
    }
}

/// The answer written back to pi.
#[derive(Clone, Debug, PartialEq)]
pub enum UiResponse<'a> {
    /// `select`, `input`, and `editor` answer with a value.
    Value(&'a str),
    /// `confirm` answers with a boolean.
    Confirmed(bool),
    /// Any dialog may be dismissed; the extension sees `undefined` (or `false` for confirm).
    Cancelled,
}

impl UiResponse<'_> {
    pub fn record(&self, id: &str) -> Value {
        let mut value = json!({ "type": "extension_ui_response", "id": id });
        if let Value::Object(map) = &mut value {
            match self {
                UiResponse::Value(v) => {
                    map.insert("value".into(), json!(v));
                }
                UiResponse::Confirmed(c) => {
                    map.insert("confirmed".into(), json!(c));
                }
                UiResponse::Cancelled => {
                    map.insert("cancelled".into(), json!(true));
                }
            }
        }
        value
    }

    pub fn frame(&self, id: &str) -> String {
        let mut line = self.record(id).to_string();
        line.push('\n');
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(s: &str) -> UiRequest {
        let value: Value = serde_json::from_str(s).unwrap_or(Value::Null);
        match UiRequest::from_value(&value) {
            Some(r) => r,
            None => panic!("not a routable request: {s}"),
        }
    }

    #[test]
    fn select_carries_options_and_timeout() {
        let r = req(r#"{"type":"extension_ui_request","id":"u1","method":"select","title":"Allow?","options":["Allow","Block"],"timeout":10000}"#);
        assert_eq!(r.method, UiMethod::Select);
        assert_eq!(r.timeout_ms, Some(10_000));
        assert_eq!(
            r.body,
            UiBody::Select { title: "Allow?".into(), options: vec!["Allow".into(), "Block".into()] }
        );
        assert!(r.method.is_dialog());
    }

    #[test]
    fn confirm_carries_message() {
        let r = req(r#"{"type":"extension_ui_request","id":"u2","method":"confirm","title":"Clear?","message":"All messages will be lost."}"#);
        assert_eq!(
            r.body,
            UiBody::Confirm {
                title: "Clear?".into(),
                message: "All messages will be lost.".into()
            }
        );
    }

    #[test]
    fn notify_levels_default_to_info() {
        let r = req(r#"{"type":"extension_ui_request","id":"u5","method":"notify","message":"blocked"}"#);
        assert_eq!(r.body, UiBody::Notify { message: "blocked".into(), level: NotifyLevel::Info });
        assert!(!r.method.is_dialog());

        let r = req(r#"{"type":"extension_ui_request","id":"u5","method":"notify","message":"x","notifyType":"error"}"#);
        assert!(matches!(r.body, UiBody::Notify { level: NotifyLevel::Error, .. }));
    }

    #[test]
    fn status_without_text_clears() {
        let r = req(r#"{"type":"extension_ui_request","id":"u6","method":"setStatus","statusKey":"my-ext"}"#);
        assert_eq!(r.body, UiBody::Status { key: "my-ext".into(), text: None });
    }

    #[test]
    fn widget_placement_parses() {
        let r = req(r#"{"type":"extension_ui_request","id":"u7","method":"setWidget","widgetKey":"w","widgetLines":["a","b"],"widgetPlacement":"belowEditor"}"#);
        assert_eq!(
            r.body,
            UiBody::Widget {
                key: "w".into(),
                lines: Some(vec!["a".into(), "b".into()]),
                placement: WidgetPlacement::BelowEditor
            }
        );
    }

    #[test]
    fn unknown_method_is_not_routed() {
        assert!(UiRequest::from_value(&json!({"type":"extension_ui_request","id":"x","method":"custom"})).is_none());
    }

    #[test]
    fn responses_have_the_right_shape() {
        assert_eq!(
            UiResponse::Value("Allow").record("u1"),
            json!({"type":"extension_ui_response","id":"u1","value":"Allow"})
        );
        assert_eq!(
            UiResponse::Confirmed(true).record("u2"),
            json!({"type":"extension_ui_response","id":"u2","confirmed":true})
        );
        assert_eq!(
            UiResponse::Cancelled.record("u3"),
            json!({"type":"extension_ui_response","id":"u3","cancelled":true})
        );
    }
}
