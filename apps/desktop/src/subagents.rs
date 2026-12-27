//! pi-subagents rendering: the live async-status widget, opencode-rune's subagent capsule over the
//! composer, its running-work panel, and the notice rows that complete background runs.
//!
//! The timeline rows themselves are still `session_view`'s subagent event rows — the same UI
//! opencode-rune uses. This module only maps pi's shapes into what that UI reads:
//! * `PI_SUBAGENT_ASYNC_JSON:` widget snapshots → [`SubagentsState`] (never shown as raw text);
//! * `subagent` tool calls → opencode-kit's `description` / `agent` input and `sessionID` /
//!   `status` metadata;
//! * pi `custom` completion messages (`subagent-notify`, `subagent-incremental-child-notify`) →
//!   opencode-kit `NoticeKind::Finished` rows.

use std::collections::BTreeMap;

use opencode_ui::palette::{Elevate, Pal};
use opencode_ui::style::{UI, UI_SMALL};
use opencode_kit::model::{Finished, Message, Notice, NoticeKind, Outcome, Part, ToolStatus, Transcript};
use rune::{El, Tx, col, el, row, text};
use session_view::focus::FocusExt;
use session_view::style::INSTANT;
use serde_json::{Value, json};

use crate::state::State;

pub const ASYNC_WIDGET_KEY: &str = "subagent-async";
pub const ASYNC_WIDGET_PREFIX: &str = "PI_SUBAGENT_ASYNC_JSON:";
pub const INSPECT_WIDGET_KEY: &str = "subagent-inspect";
pub const INSPECT_WIDGET_PREFIX: &str = "PI_SUBAGENT_INSPECT_JSON:";

const MAX_NODES: usize = 256;
const MAX_DEPTH: usize = 8;

/// Live state for the active session's pi-subagents async runs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubagentsState {
    pub snapshot: Option<Snapshot>,
    /// Whether the activity popover above the composer is open.
    pub panel_open: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub generated_at: i64,
    pub runs: Vec<Node>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub state: String,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub thinking: Option<String>,
    pub activity: Option<String>,
    pub progress_text: Option<String>,
    pub children: Vec<Node>,
}

/// One running (queued or active) subagent leaf, as the capsule list shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Leaf {
    pub run_id: String,
    pub id: String,
    pub agent: Option<String>,
    pub label: String,
    pub state: String,
    pub started_at: Option<i64>,
    pub model: Option<String>,
    pub thinking: Option<String>,
    pub activity: Option<String>,
    pub progress_text: Option<String>,
}

impl Node {
    fn active(&self) -> bool {
        matches!(self.state.as_str(), "running" | "queued")
    }

    fn state_run(&self) -> session_view::subagent_card::State {
        match self.state.as_str() {
            "running" | "queued" => session_view::subagent_card::State::Running,
            "failed" | "rejected" | "partial" => session_view::subagent_card::State::Failed,
            "stopped" | "paused" => session_view::subagent_card::State::Stopped,
            _ => session_view::subagent_card::State::Done,
        }
    }

    fn summary(&self) -> String {
        if let Some(progress) = self.progress_text.as_deref().filter(|s| !s.trim().is_empty()) {
            return progress.trim().to_owned();
        }
        if let Some(activity) = self.activity.as_deref().filter(|s| !s.trim().is_empty()) {
            return activity.trim().to_owned();
        }
        state_label(&self.state).to_owned()
    }
}

fn parse_time(value: Option<&Value>) -> Option<i64> {
    value.and_then(|v| v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f.round() as i64)))
}

fn parse_activity(v: &Value) -> Option<String> {
    let a = v.get("activity")?;
    let mut parts = Vec::new();
    if let Some(tool) = a.get("currentTool").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        parts.push(format!("tool {tool}"));
    }
    if let Some(n) = a.get("turnCount").and_then(Value::as_u64) {
        parts.push(format!("{n} turns"));
    }
    if let Some(n) = a.get("toolCount").and_then(Value::as_u64) {
        parts.push(format!("{n} tools"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn parse_node(v: &Value, depth: usize, budget: &mut usize) -> Option<Node> {
    if *budget == 0 {
        return None;
    }
    let obj = v.as_object()?;
    *budget -= 1;
    let state = obj.get("state").and_then(Value::as_str).unwrap_or("partial").to_ascii_lowercase();
    let state = match state.as_str() {
        "completed" => "complete".to_owned(),
        "pending" => "queued".to_owned(),
        other => other.to_owned(),
    };
    let mut children = Vec::new();
    if depth < MAX_DEPTH
        && let Some(items) = obj.get("children").and_then(Value::as_array)
    {
        for item in items {
            if *budget == 0 {
                break;
            }
            if let Some(child) = parse_node(item, depth + 1, budget) {
                children.push(child);
            }
        }
    }
    Some(Node {
        id: obj.get("id").and_then(Value::as_str).unwrap_or_default().to_owned(),
        kind: obj.get("kind").and_then(Value::as_str).unwrap_or("subagent").to_owned(),
        label: obj.get("label").and_then(Value::as_str).unwrap_or_default().to_owned(),
        state,
        started_at: parse_time(obj.get("startedAt")),
        ended_at: parse_time(obj.get("endedAt")),
        agent: obj.get("agent").and_then(Value::as_str).map(str::to_owned),
        model: obj.get("model").and_then(Value::as_str).map(str::to_owned),
        thinking: obj.get("thinking").and_then(Value::as_str).map(str::to_owned),
        activity: parse_activity(v),
        progress_text: obj.get("progressText").and_then(Value::as_str).map(str::to_owned),
        children,
    })
}

impl Snapshot {
    pub fn parse(value: &Value) -> Option<Self> {
        let kind = value.get("kind").and_then(Value::as_str);
        if kind.is_some_and(|k| k != "pi-subagents.async-status-snapshot") {
            return None;
        }
        let runs = value.get("runs")?.as_array()?;
        let mut budget = MAX_NODES;
        let mut parsed = Vec::new();
        for run in runs {
            if budget == 0 {
                break;
            }
            if let Some(node) = parse_node(run, 0, &mut budget) {
                parsed.push(node);
            }
        }
        Some(Self { generated_at: parse_time(value.get("generatedAt")).unwrap_or(0), runs: parsed })
    }
}

impl SubagentsState {
    /// Consumes the extension widget request. Returns `true` when the widget belongs to
    /// pi-subagents and must not be rendered as a raw text card (including the inspect reply
    /// widget, which the RPC protocol says hosts must ignore).
    pub fn handle_widget(&mut self, key: &str, lines: Option<&[String]>) -> bool {
        if key == ASYNC_WIDGET_KEY || lines.is_some_and(|ls| ls.iter().any(|l| l.starts_with(ASYNC_WIDGET_PREFIX))) {
            let parsed = lines
                .and_then(|ls| ls.iter().find_map(|l| l.strip_prefix(ASYNC_WIDGET_PREFIX)))
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .and_then(|value| Snapshot::parse(&value));
            self.snapshot = parsed;
            if !self.has_running() {
                self.panel_open = false;
            }
            return true;
        }
        if key == INSPECT_WIDGET_KEY || lines.is_some_and(|ls| ls.iter().any(|l| l.starts_with(INSPECT_WIDGET_PREFIX))) {
            return true;
        }
        false
    }

    pub fn clear(&mut self) {
        self.snapshot = None;
        self.panel_open = false;
    }

    pub fn has_running(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| s.runs.iter().any(|n| n.active() || contains_active(&n.children)))
    }

    /// Running subagents (workflow child steps when present, otherwise the run itself).
    pub fn active_leaves(&self, transcript: &Transcript) -> Vec<Leaf> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };
        let mut leaves = Vec::new();
        for run in &snapshot.runs {
            collect_leaves(run, run, transcript, None, None, &mut leaves);
        }
        leaves
    }

    pub fn active_count(&self, transcript: &Transcript) -> usize {
        self.active_leaves(transcript).len()
    }

    pub fn is_busy(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| s.runs.iter().any(|n| n.active() || contains_active(&n.children)))
    }
}

fn contains_active(nodes: &[Node]) -> bool {
    nodes.iter().any(|n| n.active() || contains_active(&n.children))
}

fn walk_leaf(node: &Node, root: &Node, transcript: &Transcript, model: Option<&str>, thinking: Option<&str>, out: &mut Vec<Leaf>) {
    let model = node.model.as_deref().or(model);
    let thinking = node.thinking.as_deref().or(thinking);
    let started = node.started_at.or(root.started_at);
    if node.children.is_empty() {
        if !node.active() {
            return;
        }
        let root_info = if node.id == root.id { tool_info_for_async(transcript, &root.id) } else { None };
        let agent = node.agent.clone().or_else(|| root_info.as_ref().and_then(|(_, a, _)| a.clone())).or_else(|| {
            if node.kind == "subagent" && !node.label.trim().is_empty() { Some(node.label.clone()) } else { None }
        });
        let label = if !node.label.trim().is_empty() && node.kind == "step" {
            node.label.clone()
        } else if let Some((desc, _, _)) = root_info.as_ref().filter(|(desc, _, _)| !desc.trim().is_empty()) {
            desc.clone()
        } else if !node.label.trim().is_empty() && node.agent.is_none() && node.kind != "subagent" {
            node.label.clone()
        } else {
            node.progress_text.clone().or_else(|| node.activity.clone()).unwrap_or_default()
        };
        out.push(Leaf {
            run_id: root.id.clone(),
            id: node.id.clone(),
            agent,
            label,
            state: node.state.clone(),
            started_at: started,
            model: model.map(str::to_owned),
            thinking: thinking.map(str::to_owned),
            activity: node.activity.clone(),
            progress_text: node.progress_text.clone(),
        });
        return;
    }
    for child in &node.children {
        walk_leaf(child, root, transcript, model, thinking, out);
    }
}

fn collect_leaves(
    node: &Node,
    root: &Node,
    transcript: &Transcript,
    model: Option<&str>,
    thinking: Option<&str>,
    out: &mut Vec<Leaf>,
) {
    let before = out.len();
    walk_leaf(node, root, transcript, model, thinking, out);
    // A running workflow whose children are all between steps still counts as one running job.
    if out.len() == before && node.id == root.id && node.active() && !node.children.is_empty() {
        let (desc, agent, _) = tool_info_for_async(transcript, &root.id).unwrap_or_default();
        let agent = agent.or_else(|| if node.kind == "workflow" { Some("workflow".into()) } else { None });
        out.push(Leaf {
            run_id: root.id.clone(),
            id: root.id.clone(),
            agent,
            label: if !desc.trim().is_empty() { desc } else { node.summary() },
            state: node.state.clone(),
            started_at: root.started_at,
            model: root.model.clone(),
            thinking: root.thinking.clone(),
            activity: root.activity.clone(),
            progress_text: root.progress_text.clone(),
        });
    }
}

/// `(description, agent, args)` for the `subagent` tool call that owns `async_id`.
fn tool_info_for_async(transcript: &Transcript, async_id: &str) -> Option<(String, Option<String>, Value)> {
    if async_id.is_empty() {
        return None;
    }
    for message in transcript.messages.iter().rev() {
        let Message::Assistant(assistant) = message else { continue };
        for part in &assistant.parts {
            let Part::Tool(tool) = part else { continue };
            if !is_subagent_tool(tool.name.as_ref()) {
                continue;
            }
            let meta = tool.payload.metadata();
            let sid = meta
                .get("sessionID")
                .and_then(Value::as_str)
                .or_else(|| meta.pointer("/details/asyncId").and_then(Value::as_str))
                .or_else(|| meta.pointer("/details/runId").and_then(Value::as_str));
            if sid != Some(async_id) {
                continue;
            }
            let input = tool.payload.input();
            let description = input.get("description").and_then(Value::as_str).unwrap_or("").to_owned();
            let agent = input.get("agent").and_then(Value::as_str).map(str::to_owned);
            return Some((description, agent, input));
        }
    }
    None
}

fn call_async_id(transcript: &Transcript, call: &str) -> Option<String> {
    for message in transcript.messages.iter().rev() {
        let Message::Assistant(assistant) = message else { continue };
        for part in &assistant.parts {
            let Part::Tool(tool) = part else { continue };
            if tool.id.as_ref() != call || !is_subagent_tool(tool.name.as_ref()) {
                continue;
            }
            let meta = tool.payload.metadata();
            if let Some(id) = meta.get("sessionID").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                return Some(id.to_owned());
            }
            if let Some(id) = meta.pointer("/details/asyncId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                return Some(id.to_owned());
            }
        }
    }
    None
}

fn find_node<'a>(nodes: &'a [Node], id: &str) -> Option<&'a Node> {
    for node in nodes {
        if node.id == id {
            return Some(node);
        }
        if let Some(found) = find_node(&node.children, id) {
            return Some(found);
        }
    }
    None
}

fn node_steps(node: &Node, out: &mut Vec<String>) {
    for child in node.children.iter().rev().take(4).rev() {
        let mut line = String::new();
        if let Some(agent) = child.agent.as_deref().filter(|a| !a.eq_ignore_ascii_case("general")) {
            line.push_str(agent);
            line.push_str(" · ");
        }
        if !child.label.trim().is_empty() {
            line.push_str(child.label.trim());
            line.push_str(" · ");
        }
        line.push_str(&child.summary());
        out.push(line);
    }
}

/// The run `session_view` reads for a subagent tool call's row (`TimelineHost::subagent_run`).
pub fn run_for_call(
    transcript: &Transcript,
    state: &SubagentsState,
    call: &str,
    status: &ToolStatus,
    now_ms: i64,
) -> session_view::subagent_card::Run {
    if let Some(async_id) = call_async_id(transcript, call)
        && let Some(node) = state.snapshot.as_ref().and_then(|s| find_node(&s.runs, &async_id))
    {
        let run_state = node.state_run();
        let mut steps = Vec::new();
        node_steps(node, &mut steps);
        let started = node.started_at;
        let ended = node.ended_at;
        let ms = started.map(|s| ended.unwrap_or(now_ms).saturating_sub(s).max(0));
        let error = (run_state == session_view::subagent_card::State::Failed).then(|| {
            node.children
                .iter()
                .find(|c| matches!(c.state.as_str(), "failed" | "rejected"))
                .map(|c| c.label.clone())
                .unwrap_or_else(|| "subagent failed".into())
        });
        return session_view::subagent_card::Run { state: run_state, steps, taken: 0, ms, live_time: None, live_time_id: 0, result: None, error };
    }
    session_view::subagent_card::Run::from_status(status)
}

pub fn is_subagent_tool(name: &str) -> bool {
    matches!(name, "subagent" | "task")
}

fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    line.chars().take(160).collect()
}

/// Ensures a pi `subagent` call carries the `description` / `agent` fields opencode-kit's
/// subagent event row reads, keeping pi's own `workflow` / `args` intact for the input panel.
pub fn adapt_input(name: &str, input: &Value) -> Value {
    if !is_subagent_tool(name) {
        return input.clone();
    }
    let Some(obj) = input.as_object() else {
        return input.clone();
    };
    let mut out = obj.clone();
    let tasks = input.pointer("/args/tasks").and_then(Value::as_array);
    let task_list: Vec<&Value> = tasks.into_iter().flatten().collect();
    let description = if !task_list.is_empty() {
        let mut labels: Vec<String> = task_list
            .iter()
            .filter_map(|task| {
                task.get("label")
                    .or_else(|| task.get("description"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| task.get("task").and_then(Value::as_str).map(first_line).filter(|s| !s.is_empty()))
            })
            .collect();
        if labels.len() > 3 {
            let extra = labels.len() - 3;
            labels.truncate(3);
            labels.push(format!("+{extra}"));
        }
        (!labels.is_empty()).then(|| labels.join(" · "))
    } else {
        obj.get("label")
            .or_else(|| obj.get("description"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| obj.get("task").and_then(Value::as_str).map(first_line).filter(|s| !s.is_empty()))
            .or_else(|| obj.get("action").and_then(Value::as_str).map(|s| s.to_owned()))
    };
    let agent = task_list
        .iter()
        .find_map(|task| task.get("agent").and_then(Value::as_str).map(str::to_owned))
        .or_else(|| obj.get("agent").and_then(Value::as_str).map(str::to_owned))
        .or_else(|| obj.get("workflow").and_then(Value::as_str).map(str::to_owned));
    if !out.contains_key("description")
        && let Some(description) = description
    {
        out.insert("description".into(), Value::String(description));
    }
    if !out.contains_key("agent")
        && let Some(agent) = agent
    {
        out.insert("agent".into(), Value::String(agent));
    }
    Value::Object(out)
}

/// Only pi's explicit `asyncId` marks a detached run; a foreground workflow also carries a
/// `runId` on its result, but that call has already completed when its tool result arrives.
pub fn async_id_of(details: &Value) -> Option<&str> {
    details.get("asyncId").and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// pi's tool result as opencode-kit's metadata: keeps the output/details, and for a `subagent`
/// call sets the `sessionID` / `status` pair that makes session-view draw its subagent event row.
pub fn result_metadata(name: &str, output: &str, is_error: bool, details: Option<&Value>) -> Value {
    let details = details.cloned().unwrap_or(Value::Null);
    let mut meta = json!({
        "output": output,
        "metadata": { "isError": is_error },
        "details": details,
    });
    if is_subagent_tool(name) {
        if let Some(id) = async_id_of(&details).map(str::to_owned) {
            meta["sessionID"] = Value::String(id);
            meta["status"] = Value::String(if is_error { "error" } else { "running" }.into());
        } else {
            meta["status"] = Value::String(if is_error { "error" } else { "completed" }.into());
        }
    }
    meta
}

fn outcome_of(status: &str) -> Outcome {
    match status.to_ascii_lowercase().as_str() {
        "failed" | "fail" | "error" | "rejected" | "partial" => Outcome::Error,
        "stopped" | "stop" | "paused" | "cancelled" | "canceled" => Outcome::Cancelled,
        _ => Outcome::Completed,
    }
}

fn content_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| {
                (block.get("type").and_then(Value::as_str) == Some("text"))
                    .then(|| block.get("text").and_then(Value::as_str))
                    .flatten()
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn notice_text(id: String, content: String) -> Message {
    Message::Notice(Notice { id, kind: NoticeKind::Text(content) })
}

/// Maps a pi `custom` message (extension-injected context) to opencode-rune notice rows.
///
/// `subagent-notify` completion reports always become `Finished` rows (as opencode-rune's
/// synthetic reports do); incremental child reports only show when pi marks them display-worthy
/// (failures); other visible extension messages become a text notice so slash-command replies are
/// not silently dropped.
pub fn notices_from_custom(base_id: &str, message: &Value) -> Vec<Message> {
    let Some(custom_type) = message.get("customType").and_then(Value::as_str) else {
        return Vec::new();
    };
    let display = message.get("display").and_then(Value::as_bool).unwrap_or(true);
    let content = content_text(message);
    let details = message.get("details").unwrap_or(&Value::Null);
    match custom_type {
        "subagent-notify" => {
            let mut out = Vec::new();
            if let Some(runs) = details.get("runs").and_then(Value::as_array) {
                for (index, run) in runs.iter().enumerate() {
                    let status = run.get("status").and_then(Value::as_str).unwrap_or("completed");
                    let outcome = outcome_of(status);
                    let agent = run.get("agent").and_then(Value::as_str).map(str::to_owned);
                    let data = run
                        .get("taskInfo")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .map(|s| s.trim_start_matches([':', ' ']).trim().to_owned())
                        .filter(|s| !s.is_empty());
                    let child = run
                        .get("runId")
                        .or_else(|| run.get("workflowRunId"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    out.push(Message::Notice(Notice {
                        id: format!("{base_id}-{index}"),
                        kind: NoticeKind::Finished(Finished {
                            agent: agent.map(String::into_boxed_str),
                            subagent: true,
                            outcome,
                            data,
                            required: outcome == Outcome::Error,
                            shell: None,
                            child,
                            shell_result: None,
                        }),
                    }));
                }
            }
            if out.is_empty() && display && !content.trim().is_empty() {
                out.push(notice_text(base_id.to_owned(), content));
            }
            out
        }
        "subagent-incremental-child-notify" => {
            if !display {
                return Vec::new();
            }
            let outcome = outcome_of(details.get("outcome").and_then(Value::as_str).unwrap_or("failed"));
            let data = details.get("childKey").and_then(Value::as_str).map(str::to_owned);
            vec![Message::Notice(Notice {
                id: base_id.to_owned(),
                kind: NoticeKind::Finished(Finished {
                    agent: None,
                    subagent: true,
                    outcome,
                    data,
                    required: outcome == Outcome::Error,
                    shell: None,
                    child: None,
                    shell_result: None,
                }),
            })]
        }
        _ if display && !content.trim().is_empty() => vec![notice_text(base_id.to_owned(), content)],
        _ => Vec::new(),
    }
}

fn state_label(state: &str) -> &'static str {
    match state {
        "queued" => "Queued",
        "running" => "Running",
        "complete" => "Completed",
        "failed" | "rejected" | "partial" => "Failed",
        "stopped" => "Stopped",
        "paused" => "Paused",
        _ => "Running",
    }
}

fn states_text(state: &str) -> String {
    crate::i18n::t(state_label(state)).into_owned()
}

fn agent_name(agent: Option<&str>) -> String {
    session_view::activity::events::agent_name(agent).unwrap_or_default()
}

fn leaf_tooltip(leaf: &Leaf) -> String {
    let mut lines = vec![states_text(&leaf.state)];
    if let Some(agent) = leaf.agent.as_deref().filter(|a| !a.trim().is_empty()) {
        lines.push(format!("{}: {}", crate::i18n::t("Agent"), agent));
    }
    if let Some(model) = leaf.model.as_deref().filter(|m| !m.trim().is_empty()) {
        let model_line = match leaf.thinking.as_deref().filter(|t| !t.trim().is_empty()) {
            Some(thinking) => format!("{model} · {thinking}"),
            None => model.to_owned(),
        };
        lines.push(model_line);
    }
    if let Some(activity) = leaf.activity.as_deref().filter(|a| !a.trim().is_empty()) {
        lines.push(activity.to_owned());
    }
    if let Some(progress) = leaf.progress_text.as_deref().filter(|p| !p.trim().is_empty()) {
        lines.push(progress.to_owned());
    }
    if !leaf.label.trim().is_empty() && !lines.iter().any(|l| l.contains(leaf.label.trim())) {
        lines.push(leaf.label.clone());
    }
    lines.join("\n")
}

/// opencode-rune's activity capsule above the composer: a 32 pt composer-matched pill with the
/// busy ring and "N subagents" count. Pressing it opens the running-work list.
pub fn capsule(state: &State, p: &Pal) -> Option<El> {
    let leaves = state.subagents.active_leaves(&state.transcript);
    if leaves.is_empty() {
        return None;
    }
    let label = opencode_i18n::plural!("session.activity.subagents", leaves.len());
    let open = state.subagents.panel_open;
    let solid = state.knobs.get(&session_view::knobs::CAPSULE_FILL);
    let bg = match (open, p.dark) {
        (false, _) => session_view::composer::composer_fill(p),
        (true, false) => p.layer1,
        (true, true) => p.layer2,
    };
    let [far, near, ring, edge] = p.raised;
    let thin = |sh: rune::Shadow| rune::Shadow { color: sh.color.alpha(sh.color.a * solid), ..sh };
    let ring = rune::Shadow {
        color: p.border_muted.mix(ring.color, state.knobs.get(&session_view::knobs::CAPSULE_RING)),
        ..ring
    };
    let mut chip = row()
        .key("subagent-chip")
        .role("button")
        .label(label.clone())
        .expanded(open)
        .focus_default(p)
        .h(session_view::jump::chip_height())
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(state.knobs.get(&session_view::knobs::CAPSULE_RADIUS))
        .fill(bg.alpha(bg.a * solid))
        .box_shadow(thin(edge))
        .box_shadow(ring)
        .box_shadow(thin(near))
        .box_shadow(thin(far))
        .hover_motion(INSTANT, INSTANT)
        .hover(p.hover)
        .press(p.pressed)
        .hit()
        .on_press(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.subagents.panel_open = !s.subagents.panel_open;
            s.touch_chrome();
        })
        .child(session_view::style::activity_ring_sized(p, 16.0).a11y_hidden());
    chip = chip.child(text(label).font(UI).color(p.text));
    Some(chip)
}

fn provider_icon(model: Option<&str>) -> Option<&'static rune::Icon> {
    let model = model?.trim();
    if model.is_empty() {
        return None;
    }
    let provider = model.split('/').next().unwrap_or(model);
    opencode_ui::provider_mark::icon_for(provider, None, Some(model))
}

/// The activity list over the composer (opencode-rune's `session-activity-panel`): one 28 pt row
/// per running subagent with its model mark, named-agent badge, task and elapsed time.
pub fn layers(state: &State, p: &Pal) -> Vec<El> {
    if !state.subagents.panel_open {
        return Vec::new();
    }
    let leaves = state.subagents.active_leaves(&state.transcript);
    if leaves.is_empty() {
        return Vec::new();
    }
    let now = state.now_ms();
    let label = opencode_i18n::plural!("session.activity.subagents", leaves.len());
    let mut list = col().key("subagent-list").w_full().padding(4.0).gap(1.0);
    for leaf in &leaves {
        let name = agent_name(leaf.agent.as_deref());
        let started = leaf.started_at.unwrap_or(now);
        let ms = now.saturating_sub(started).max(0);
        let mut line = row()
            .key(format!("subagent-row-{}-{}", leaf.run_id, leaf.id))
            .role("group")
            .label(if name.is_empty() { leaf.label.clone() } else if leaf.label.is_empty() { name.clone() } else { format!("{name} {}", leaf.label) })
            .help(leaf_tooltip(leaf))
            .w_full()
            .h(28.0)
            .px(4.0)
            .gap(6.0)
            .center_y()
            .radius(4.0)
            .hover(p.row_active)
            .hover_motion(INSTANT, INSTANT);
        if let Some(icon) = provider_icon(leaf.model.as_deref()) {
            line = line.child(rune::icon(icon, 16.0).color(p.muted));
        } else {
            line = line.child(session_view::style::activity_ring_static(p, 14.0));
        }
        if !name.is_empty() {
            line = line.child(session_view::popover::badge(p, &name).key("agent"));
        }
        let shown = if leaf.label.trim().is_empty() {
            leaf.progress_text.clone().or_else(|| leaf.activity.clone()).unwrap_or_else(|| states_text(&leaf.state))
        } else {
            leaf.label.clone()
        };
        line = line
            .child(text(shown).font(UI).color(p.muted).truncate_fade().grow(1.0).shrink().min_w(0.0))
            .child(
                session_view::subagent_card::run_time(
                    format!("subagent-time-{}-{}", leaf.run_id, leaf.id).as_str(),
                    ms,
                    UI_SMALL.features("\"tnum\""),
                    p.faint,
                ),
            );
        list = list.child(line);
    }
    let height = (leaves.len() as f32 * 29.0 + 9.0).min(270.0);
    let panel = col()
        .key("subagent-panel")
        .role("menu")
        .label(label)
        .above("subagent-chip", 8.0)
        .w(360.0)
        .radius(8.0)
        .fill(p.layer1)
        .elevate(p.floating)
        .clip_soft(0.0)
        .child(
            session_view::scroller::scroller("subagent-panel-scroll")
                .bar(session_view::scroller::Bar::MenuScroll)
                .build::<State>(p, col().key("subagent-panel-viewport").w_full().h(height).shrink().min_h(0.0), list),
        );
    let dismiss = el()
        .key("subagent-dismiss")
        .anchored_backdrop("subagent-chip")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .on_background_press(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.subagents.panel_open = false;
            s.touch_chrome();
        });
    vec![dismiss, panel]
}

/// Escape closes the activity list before it interrupts the turn.
pub fn escape(state: &mut State) -> bool {
    if state.subagents.panel_open {
        state.subagents.panel_open = false;
        state.touch_chrome();
        true
    } else {
        false
    }
}

/// Active-run lookup used by tests and diagnostics: `(run_id, leaf_id)` sorted by start time.
pub fn active_ids(state: &State) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for leaf in state.subagents.active_leaves(&state.transcript) {
        out.entry(leaf.run_id).or_default().push(leaf.id);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot_json() -> Value {
        json!({
            "kind": "pi-subagents.async-status-snapshot",
            "version": 1,
            "generatedAt": 1_700_000_000_000i64,
            "runs": [{
                "id": "run-1",
                "kind": "workflow",
                "label": "delegate",
                "state": "running",
                "startedAt": 1_700_000_000_000i64,
                "updatedAt": 1_700_000_005_000i64,
                "children": [
                    {
                        "id": "task-1",
                        "kind": "step",
                        "label": "前端首屏与WS合并排查",
                        "state": "running",
                        "agent": "delegate",
                        "model": "magpie/deepseek-v4.1-flash",
                        "thinking": "high",
                        "startedAt": 1_700_000_001_000i64,
                        "activity": { "currentTool": "read", "turnCount": 3, "toolCount": 7 }
                    },
                    {
                        "id": "task-2",
                        "kind": "step",
                        "label": "后端状态机与缓存重建排查",
                        "state": "queued",
                        "agent": "delegate",
                        "startedAt": 1_700_000_002_000i64
                    }
                ]
            }]
        })
    }

    #[test]
    fn parses_the_async_status_snapshot_and_counts_running_leaves() {
        let snapshot = Snapshot::parse(&snapshot_json()).expect("snapshot");
        assert_eq!(snapshot.runs.len(), 1);
        let root = &snapshot.runs[0];
        assert_eq!(root.state, "running");
        assert_eq!(root.children.len(), 2);
        assert_eq!(root.children[0].activity.as_deref(), Some("tool read · 3 turns · 7 tools"));
        let host = SubagentsState { snapshot: Some(snapshot), panel_open: false };
        let leaves = host.active_leaves(&Transcript::default());
        assert_eq!(leaves.len(), 2);
        assert_eq!(leaves[0].label, "前端首屏与WS合并排查");
        assert_eq!(leaves[0].agent.as_deref(), Some("delegate"));
        assert_eq!(leaves[1].state, "queued");
        assert!(host.is_busy());
    }

    #[test]
    fn malformed_or_foreign_widgets_are_ignored() {
        assert!(Snapshot::parse(&json!({"kind": "other", "runs": []})).is_none());
        assert!(Snapshot::parse(&json!({"runs": "nope"})).is_none());
        let mut state = SubagentsState::default();
        assert!(state.handle_widget(ASYNC_WIDGET_KEY, Some(&["PI_SUBAGENT_ASYNC_JSON:{bad".to_owned()])));
        assert!(state.snapshot.is_none());
        assert!(state.handle_widget(INSPECT_WIDGET_KEY, Some(&["PI_SUBAGENT_INSPECT_JSON:{}".to_owned()])));
        assert!(!state.handle_widget("other-widget", Some(&["hello".to_owned()])));
    }

    #[test]
    fn subagent_tool_input_and_metadata_match_opencode_kits_readers() {
        let input = json!({
            "workflow": "parallel",
            "args": { "tasks": [
                { "agent": "delegate", "label": "前端分析", "task": "read files" },
                { "agent": "delegate", "label": "后端分析", "task": "read files" }
            ]}
        });
        let adapted = adapt_input("subagent", &input);
        assert_eq!(adapted["description"], "前端分析 · 后端分析");
        assert_eq!(adapted["agent"], "delegate");
        assert_eq!(adapted["workflow"], "parallel");
        let details = json!({"mode":"workflow","runId":"run-1","asyncId":"run-1"});
        let meta = result_metadata("subagent", "Run fan-out", false, Some(&details));
        assert_eq!(meta["sessionID"], "run-1");
        assert_eq!(meta["status"], "running");
        // Foreground subagent (no async id) is a completed call.
        let foreground = result_metadata("subagent", "done", false, Some(&json!({"mode":"single"})));
        assert_eq!(foreground["status"], "completed");
        let failed = result_metadata("subagent", "boom", true, None);
        assert_eq!(failed["status"], "error");
    }

    #[test]
    fn custom_messages_become_opencode_notice_rows() {
        let failed = json!({
            "role": "custom",
            "customType": "subagent-notify",
            "content": "Background task failed",
            "display": false,
            "details": {"runs": [{"agent": "workflow", "status": "failed", "runId": "run-1", "taskInfo": ": 前后端排查"}]}
        });
        let rows = notices_from_custom("c1", &failed);
        assert_eq!(rows.len(), 1);
        match &rows[0] {
            Message::Notice(Notice { kind: NoticeKind::Finished(f), .. }) => {
                assert_eq!(f.agent.as_deref(), Some("workflow"));
                assert_eq!(f.outcome, Outcome::Error);
                assert_eq!(f.data.as_deref(), Some("前后端排查"));
                assert!(f.required && f.subagent);
            }
            other => panic!("unexpected row: {other:?}"),
        }
        let child = json!({
            "role": "custom",
            "customType": "subagent-incremental-child-notify",
            "content": "Workflow child failed: task-2",
            "display": true,
            "details": {"childKey": "task-2", "outcome": "failed"}
        });
        assert_eq!(notices_from_custom("c2", &child).len(), 1);
        let hidden_child = json!({
            "role": "custom",
            "customType": "subagent-incremental-child-notify",
            "content": "Workflow child completed: task-1",
            "display": false,
            "details": {"childKey": "task-1", "outcome": "completed"}
        });
        assert!(notices_from_custom("c3", &hidden_child).is_empty());
        let generic = json!({"role":"custom","customType":"slash-result","content":"subagents list","display":true});
        assert_eq!(notices_from_custom("c4", &generic).len(), 1);
        let hidden = json!({"role":"custom","customType":"context","content":"secret","display":false});
        assert!(notices_from_custom("c5", &hidden).is_empty());
    }

    #[test]
    fn run_for_call_tracks_the_snapshot_for_its_async_id() {
        let mut transcript = Transcript::default();
        let call = opencode_kit::model::Part::tool(
            "call-sub-1",
            "subagent",
            ToolStatus::Completed,
            Vec::new(),
            opencode_kit::model::ToolPayload::new(
                "subagent",
                json!({"description":"前后端排查","agent":"delegate"}),
                json!({"sessionID":"run-1","status":"running","output":"Run fan-out"}),
            ),
        );
        let mut assistant = opencode_kit::model::Assistant::default();
        assistant.parts.push(call);
        transcript.messages.push(Message::Assistant(assistant));
        let state = SubagentsState { snapshot: Snapshot::parse(&snapshot_json()), panel_open: false };
        let run = run_for_call(&transcript, &state, "call-sub-1", &ToolStatus::Completed, 1_700_000_006_000);
        assert_eq!(run.state, session_view::subagent_card::State::Running);
        assert_eq!(run.ms, Some(6_000));
        assert!(run.steps.iter().any(|s| s.contains("前端首屏与WS合并排查")));
        // A failed snapshot maps to Failed and carries an error line.
        let mut failed = snapshot_json();
        failed["runs"][0]["state"] = json!("failed");
        failed["runs"][0]["children"][0]["state"] = json!("failed");
        let state = SubagentsState { snapshot: Snapshot::parse(&failed), panel_open: false };
        let run = run_for_call(&transcript, &state, "call-sub-1", &ToolStatus::Completed, 1_700_000_006_000);
        assert_eq!(run.state, session_view::subagent_card::State::Failed);
        assert!(run.error.is_some());
    }
}
