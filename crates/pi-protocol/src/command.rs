//! Commands written to pi's stdin (RPC mode).
//!
//! Command names come from its own `type` field, so the enum is internally tagged. `id` is not a
//! field here: [`Command::record`] stamps it in, which keeps every variant free of plumbing and
//! makes it impossible to build a command whose `id` disagrees with the router's.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// One image attached to a prompt, steer, or follow-up (`ImageContent`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageContent {
    #[serde(rename = "type")]
    pub kind: ImageKind,
    /// Base64-encoded bytes.
    pub data: String,
    #[serde(rename = "mimeType")]
    pub mime_type: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageKind {
    Image,
}

impl ImageContent {
    pub fn png(data: impl Into<String>) -> Self {
        Self { kind: ImageKind::Image, data: data.into(), mime_type: "image/png".into() }
    }

    pub fn jpeg(data: impl Into<String>) -> Self {
        Self { kind: ImageKind::Image, data: data.into(), mime_type: "image/jpeg".into() }
    }
}

/// How a prompt sent mid-run is queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StreamingBehavior {
    /// Delivered after the current assistant turn finishes its tool calls, before the next call.
    Steer,
    /// Delivered only once the agent stops.
    #[serde(rename = "followUp")]
    FollowUp,
}

impl StreamingBehavior {
    pub fn as_str(self) -> &'static str {
        match self {
            StreamingBehavior::Steer => "steer",
            StreamingBehavior::FollowUp => "followUp",
        }
    }
}

/// `all` delivers every queued message at once; `one-at-a-time` (pi's default) one per turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueueMode {
    All,
    OneAtATime,
}

impl QueueMode {
    pub fn as_str(self) -> &'static str {
        match self {
            QueueMode::All => "all",
            QueueMode::OneAtATime => "one-at-a-time",
        }
    }
}

/// Thinking levels pi accepts today. `xhigh` and `max` are exposed only by models that support
/// them, which [`crate::response::ThinkingLevels`] reports.
pub const THINKING_LEVELS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    Prompt {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        images: Option<Vec<ImageContent>>,
        #[serde(
            rename = "streamingBehavior",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        streaming_behavior: Option<StreamingBehavior>,
    },
    Steer {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        images: Option<Vec<ImageContent>>,
    },
    FollowUp {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        images: Option<Vec<ImageContent>>,
    },
    Abort,
    ClearQueue,
    NewSession {
        #[serde(
            rename = "parentSession",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        parent_session: Option<String>,
    },
    GetState,
    GetMessages,
    SetModel {
        provider: String,
        #[serde(rename = "modelId")]
        model_id: String,
    },
    CycleModel,
    GetAvailableModels,
    SetThinkingLevel {
        level: String,
    },
    CycleThinkingLevel,
    GetAvailableThinkingLevels,
    SetSteeringMode {
        mode: QueueMode,
    },
    SetFollowUpMode {
        mode: QueueMode,
    },
    Compact {
        #[serde(
            rename = "customInstructions",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        custom_instructions: Option<String>,
    },
    SetAutoCompaction {
        enabled: bool,
    },
    SetAutoRetry {
        enabled: bool,
    },
    AbortRetry,
    Bash {
        command: String,
        #[serde(
            rename = "excludeFromContext",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        exclude_from_context: Option<bool>,
    },
    AbortBash,
    GetSessionStats,
    ExportHtml {
        #[serde(
            rename = "outputPath",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        output_path: Option<String>,
    },
    SwitchSession {
        #[serde(rename = "sessionPath")]
        session_path: String,
    },
    Fork {
        #[serde(rename = "entryId")]
        entry_id: String,
    },
    Clone,
    GetForkMessages,
    GetEntries {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<String>,
    },
    GetTree,
    GetLastAssistantText,
    SetSessionName {
        name: String,
    },
    GetCommands,
}

impl Command {
    /// The `type` string this command sends.
    pub fn name(&self) -> &'static str {
        use Command as C;
        match self {
            C::Prompt { .. } => "prompt",
            C::Steer { .. } => "steer",
            C::FollowUp { .. } => "follow_up",
            C::Abort => "abort",
            C::ClearQueue => "clear_queue",
            C::NewSession { .. } => "new_session",
            C::GetState => "get_state",
            C::GetMessages => "get_messages",
            C::SetModel { .. } => "set_model",
            C::CycleModel => "cycle_model",
            C::GetAvailableModels => "get_available_models",
            C::SetThinkingLevel { .. } => "set_thinking_level",
            C::CycleThinkingLevel => "cycle_thinking_level",
            C::GetAvailableThinkingLevels => "get_available_thinking_levels",
            C::SetSteeringMode { .. } => "set_steering_mode",
            C::SetFollowUpMode { .. } => "set_follow_up_mode",
            C::Compact { .. } => "compact",
            C::SetAutoCompaction { .. } => "set_auto_compaction",
            C::SetAutoRetry { .. } => "set_auto_retry",
            C::AbortRetry => "abort_retry",
            C::Bash { .. } => "bash",
            C::AbortBash => "abort_bash",
            C::GetSessionStats => "get_session_stats",
            C::ExportHtml { .. } => "export_html",
            C::SwitchSession { .. } => "switch_session",
            C::Fork { .. } => "fork",
            C::Clone => "clone",
            C::GetForkMessages => "get_fork_messages",
            C::GetEntries { .. } => "get_entries",
            C::GetTree => "get_tree",
            C::GetLastAssistantText => "get_last_assistant_text",
            C::SetSessionName { .. } => "set_session_name",
            C::GetCommands => "get_commands",
        }
    }

    /// The wire object, with `id` stamped in when the caller has one.
    ///
    /// `id` is inserted after serialization rather than stored in every variant, so the two can
    /// never drift apart.
    pub fn record(&self, id: Option<&str>) -> Value {
        let mut map = match serde_json::to_value(self) {
            Ok(Value::Object(map)) => map,
            // `Command` is a plain struct-like enum: this arm cannot be reached, but a panic in
            // the writer thread would take the process down, so degrade to a bare object.
            _ => Map::new(),
        };
        if let Some(id) = id {
            map.insert("id".into(), Value::String(id.to_owned()));
        }
        Value::Object(map)
    }

    /// Convenience for tests and for reading back what was sent.
    pub fn to_line(&self, id: Option<&str>) -> String {
        self.record(id).to_string()
    }

    // Common constructors keep call sites readable.

    pub fn prompt(message: impl Into<String>) -> Self {
        Command::Prompt { message: message.into(), images: None, streaming_behavior: None }
    }

    pub fn prompt_with(message: impl Into<String>, images: Vec<ImageContent>) -> Self {
        Command::Prompt {
            message: message.into(),
            images: (!images.is_empty()).then_some(images),
            streaming_behavior: None,
        }
    }

    pub fn steer(message: impl Into<String>) -> Self {
        Command::Steer { message: message.into(), images: None }
    }

    pub fn follow_up(message: impl Into<String>) -> Self {
        Command::FollowUp { message: message.into(), images: None }
    }

    pub fn bash(command: impl Into<String>) -> Self {
        Command::Bash { command: command.into(), exclude_from_context: None }
    }

    pub fn fork(entry_id: impl Into<String>) -> Self {
        Command::Fork { entry_id: entry_id.into() }
    }

    pub fn set_model(provider: impl Into<String>, model_id: impl Into<String>) -> Self {
        Command::SetModel { provider: provider.into(), model_id: model_id.into() }
    }

    pub fn set_thinking_level(level: impl Into<String>) -> Self {
        Command::SetThinkingLevel { level: level.into() }
    }
}

/// Serialize `command` framed as one JSONL line (trailing LF included).
pub fn frame(command: &Command, id: Option<&str>) -> String {
    let mut line = command.to_line(id);
    line.push('\n');
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prompt_record_has_type_and_id() {
        let v = Command::prompt("hi").record(Some("req-1"));
        assert_eq!(v["type"], json!("prompt"));
        assert_eq!(v["message"], json!("hi"));
        assert_eq!(v["id"], json!("req-1"));
        assert!(v.get("images").is_none());
        assert!(v.get("streamingBehavior").is_none());
    }

    #[test]
    fn camel_case_fields_match_the_protocol() {
        let v = Command::SetModel { provider: "anthropic".into(), model_id: "m".into() }
            .record(None);
        assert_eq!(v["modelId"], json!("m"));

        let v = Command::Bash { command: "ls".into(), exclude_from_context: Some(true) }
            .record(None);
        assert_eq!(v["excludeFromContext"], json!(true));

        let v = Command::GetEntries { since: Some("abc".into()) }.record(None);
        assert_eq!(v["since"], json!("abc"));

        let v = Command::Fork { entry_id: "e1".into() }.record(None);
        assert_eq!(v["entryId"], json!("e1"));

        let v = Command::Prompt {
            message: "x".into(),
            images: None,
            streaming_behavior: Some(StreamingBehavior::FollowUp),
        }
        .record(None);
        assert_eq!(v["streamingBehavior"], json!("followUp"));
    }

    #[test]
    fn queue_mode_is_kebab_case() {
        let v = Command::SetSteeringMode { mode: QueueMode::OneAtATime }.record(None);
        assert_eq!(v["type"], json!("set_steering_mode"));
        assert_eq!(v["mode"], json!("one-at-a-time"));
    }

    #[test]
    fn every_command_name_is_snake_case_of_its_type() {
        let all = [
            Command::prompt("x"),
            Command::Abort,
            Command::ClearQueue,
            Command::GetState,
            Command::GetAvailableThinkingLevels,
            Command::SetFollowUpMode { mode: QueueMode::All },
            Command::AbortBash,
            Command::GetForkMessages,
            Command::GetSessionStats,
            Command::SetSessionName { name: "n".into() },
            Command::GetCommands,
        ];
        for c in all {
            assert_eq!(c.record(None)["type"], json!(c.name()));
        }
    }

    #[test]
    fn frame_appends_one_lf() {
        let line = frame(&Command::Abort, None);
        assert!(line.ends_with('\n'));
        assert_eq!(line.matches('\n').count(), 1);
    }

    #[test]
    fn images_serialize_as_image_content() {
        let v = Command::prompt_with("look", vec![ImageContent::png("AAA")]).record(None);
        assert_eq!(v["images"][0]["type"], json!("image"));
        assert_eq!(v["images"][0]["mimeType"], json!("image/png"));
    }
}
