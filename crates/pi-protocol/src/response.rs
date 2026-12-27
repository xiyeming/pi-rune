//! Typed readers for the `data` payloads this client acts on.
//!
//! Every type here is permissive: unknown fields are ignored and optional fields default, because
//! pi adds fields within a release. A payload that does not fit still leaves the raw
//! [`crate::record::Response`] available, so a shape change costs one feature, not the connection.

use serde::Deserialize;
use serde_json::Value;

/// `get_state`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    #[serde(default)]
    pub model: Option<Model>,
    #[serde(default)]
    pub thinking_level: Option<String>,
    #[serde(default, rename = "isStreaming")]
    pub is_streaming: bool,
    #[serde(default, rename = "isCompacting")]
    pub is_compacting: bool,
    #[serde(default)]
    pub steering_mode: Option<String>,
    #[serde(default)]
    pub follow_up_mode: Option<String>,
    #[serde(default)]
    pub session_file: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub session_name: Option<String>,
    #[serde(default)]
    pub auto_compaction_enabled: bool,
    #[serde(default)]
    pub message_count: u64,
    #[serde(default)]
    pub pending_message_count: u64,
}

/// A configured model, as `get_available_models` / `set_model` / `get_state` report it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub api: Option<String>,
    pub provider: String,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub max_tokens: Option<u64>,
    #[serde(default)]
    pub cost: Option<ModelCost>,
}

impl Model {
    /// `provider/id`, the stable key the picker groups and remembers by.
    pub fn key(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }

    /// What a picker row shows.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }

    /// Whether two reports name the same model. `set_model` may echo the model without optional
    /// fields, so identity is the `provider` + `id` pair, never the whole struct.
    pub fn same(&self, other: &Model) -> bool {
        self.provider == other.provider && self.id == other.id
    }
}

/// US dollars per million tokens.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCost {
    #[serde(default)]
    pub input: f64,
    #[serde(default)]
    pub output: f64,
    #[serde(default)]
    pub cache_read: f64,
    #[serde(default)]
    pub cache_write: f64,
}

/// `get_available_models`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct AvailableModels {
    #[serde(default)]
    pub models: Vec<Model>,
}

/// `get_available_thinking_levels`. pi answers `["off"]` for a model without reasoning support.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct ThinkingLevels {
    #[serde(default)]
    pub levels: Vec<String>,
}

/// `prompt` / `steer` / `follow_up`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Disposition {
    /// `started`, `queued`, or `handled`.
    #[serde(default)]
    pub disposition: Option<String>,
}

impl Disposition {
    /// An input handler consumed the prompt, so no run will start and `agent_settled` will not
    /// follow. The composer should not enter its "waiting for the model" state.
    pub fn was_handled(&self) -> bool {
        self.disposition.as_deref() == Some("handled")
    }
}

/// `get_messages`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Messages {
    #[serde(default)]
    pub messages: Vec<Value>,
}

/// One persisted session entry. `id`/`parentId` make the session a tree and a durable cursor.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    /// The entry kind: `message`, `custom`, `compaction`, `branch`, …
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub message: Option<Value>,
    /// Extension entries carry a `customType` and arbitrary `data`.
    #[serde(default)]
    pub custom_type: Option<String>,
    /// The entry's own payload, kept untyped: entry shapes are extension-extensible.
    #[serde(default)]
    pub data: Option<Value>,
}

/// `get_entries`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entries {
    #[serde(default)]
    pub entries: Vec<Entry>,
    /// Current leaf, `None` for an empty session. One round trip says whether the branch moved.
    #[serde(default)]
    pub leaf_id: Option<String>,
}

/// `get_tree`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tree {
    #[serde(default)]
    pub tree: Vec<TreeNode>,
    #[serde(default)]
    pub leaf_id: Option<String>,
}

impl Tree {
    /// Builds a `Tree` from `get_tree` response data. Prefers the shallow `flatTree` payload that
    /// `record::compact_deep_tree_response` produces (assembled non-recursively via an arena so
    /// arbitrarily long linear chains never recurse on the main thread); falls back to standard
    /// nested `tree` for shallow/other-server responses.
    pub fn from_data(data: &Value) -> Option<Self> {
        let leaf_id = data.get("leafId").and_then(Value::as_str).map(str::to_owned);
        if let Some(flat) = data.get("flatTree").and_then(Value::as_array) {
            let n = flat.len();
            let mut arena: Vec<Option<TreeNode>> = Vec::with_capacity(n);
            let mut parents: Vec<Option<usize>> = Vec::with_capacity(n);
            for item in flat {
                let entry: Entry = serde_json::from_value(item.get("entry")?.clone()).ok()?;
                let label = item.get("label").and_then(Value::as_str).map(str::to_owned);
                let label_timestamp = item.get("labelTimestamp").and_then(Value::as_str).map(str::to_owned);
                let parent = item.get("parentIndex").and_then(Value::as_u64).map(|v| v as usize).filter(|p| *p < n);
                parents.push(parent);
                arena.push(Some(TreeNode { entry, children: Vec::new(), label, label_timestamp }));
            }
            let mut kids = vec![Vec::new(); n];
            let mut root_indices = Vec::new();
            for (i, parent) in parents.iter().enumerate() {
                match parent {
                    Some(p) => kids[*p].push(i),
                    None => root_indices.push(i),
                }
            }
            let mut built: Vec<Option<TreeNode>> = (0..n).map(|_| None).collect();
            let mut roots = Vec::with_capacity(root_indices.len());
            for &root in &root_indices {
                let mut stack = vec![(root, false)];
                while let Some((idx, expanded)) = stack.pop() {
                    if expanded {
                        let mut node = arena[idx].take().unwrap_or_default();
                        node.children = kids[idx].iter().filter_map(|c| built[*c].take()).collect();
                        if idx == root {
                            roots.push(node);
                        } else {
                            built[idx] = Some(node);
                        }
                    } else {
                        stack.push((idx, true));
                        for &c in kids[idx].iter().rev() {
                            stack.push((c, false));
                        }
                    }
                }
            }
            // Any unreachable/orphan entries are still surfaced rather than silently dropped.
            for leftover in arena.into_iter().flatten() {
                roots.push(leftover);
            }
            return Some(Tree { tree: roots, leaf_id });
        }
        serde_json::from_value::<Tree>(data.clone()).ok()
    }
}

/// A node of `get_tree`. An array of roots comes back because navigation APIs can create several.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    pub entry: Entry,
    #[serde(default)]
    pub children: Vec<TreeNode>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub label_timestamp: Option<String>,
}

impl TreeNode {
    /// Depth-first pre-order walk (iterative, safe on deep chains). `depth` is for indentation.
    pub fn walk(&self, depth: usize, f: &mut impl FnMut(&TreeNode, usize)) {
        let mut stack = vec![(self, depth)];
        while let Some((node, d)) = stack.pop() {
            f(node, d);
            for child in node.children.iter().rev() {
                stack.push((child, d + 1));
            }
        }
    }
}

/// `fork`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkResult {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub cancelled: bool,
}

/// `get_fork_messages`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkMessages {
    #[serde(default)]
    pub messages: Vec<ForkMessage>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkMessage {
    pub entry_id: String,
    #[serde(default)]
    pub text: String,
}

/// `new_session` / `switch_session` / `clone`: a cancellation is a success with `cancelled`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Cancellable {
    #[serde(default)]
    pub cancelled: bool,
}

/// `get_session_stats`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStats {
    #[serde(default)]
    pub session_file: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub user_messages: u64,
    #[serde(default)]
    pub assistant_messages: u64,
    #[serde(default)]
    pub tool_calls: u64,
    #[serde(default)]
    pub tool_results: u64,
    #[serde(default)]
    pub total_messages: u64,
    #[serde(default)]
    pub tokens: Tokens,
    #[serde(default)]
    pub cost: f64,
    /// Omitted when no model or context window is known.
    #[serde(default)]
    pub context_usage: Option<ContextUsage>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default)]
    pub total: u64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    /// `None` right after compaction until a fresh response reports usage.
    #[serde(default)]
    pub tokens: Option<u64>,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub percent: Option<f64>,
}

/// `get_commands`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Commands {
    #[serde(default)]
    pub commands: Vec<CommandInfo>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandInfo {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// `extension`, `prompt`, or `skill`.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub source_info: Option<Value>,
}

/// `bash`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BashResult {
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub full_output_path: Option<String>,
    #[serde(default)]
    pub full_output_error: Option<String>,
}

/// `clear_queue`: the removed messages, so the client can restore them in the editor.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearedQueue {
    #[serde(default)]
    pub steering: Vec<String>,
    #[serde(default)]
    pub follow_up: Vec<String>,
}

impl ClearedQueue {
    pub fn is_empty(&self) -> bool {
        self.steering.is_empty() && self.follow_up.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse<T: for<'de> Deserialize<'de>>(v: Value) -> T {
        match serde_json::from_value(v) {
            Ok(x) => x,
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn state_parses_camel_case() {
        let s: State = parse(json!({
            "model":{"id":"m","provider":"p","name":"M","contextWindow":200000,
                     "cost":{"input":3.0,"output":15.0,"cacheRead":0.3,"cacheWrite":3.75}},
            "thinkingLevel":"medium","isStreaming":false,
            "sessionFile":"/s.jsonl","sessionId":"abc","messageCount":5,"pendingMessageCount":0
        }));
        assert_eq!(s.thinking_level.as_deref(), Some("medium"));
        let model = s.model.expect("model");
        assert_eq!(model.key(), "p/m");
        assert_eq!(model.context_window, Some(200_000));
        assert_eq!(model.cost.map(|c| c.output), Some(15.0));
    }

    #[test]
    fn missing_optional_fields_default() {
        let s: State = parse(json!({}));
        assert!(s.model.is_none());
        assert!(!s.is_streaming);
        let m: Model = parse(json!({"id":"m","provider":"p"}));
        assert_eq!(m.label(), "m");
        assert!(!m.reasoning);
    }

    #[test]
    fn handled_disposition_is_distinguishable() {
        assert!(parse::<Disposition>(json!({"disposition":"handled"})).was_handled());
        assert!(!parse::<Disposition>(json!({"disposition":"started"})).was_handled());
        assert!(!parse::<Disposition>(json!({})).was_handled());
    }

    #[test]
    fn tree_walks_depth_first() {
        let t: Tree = parse(json!({
            "leafId":"b",
            "tree":[{"entry":{"type":"message","id":"a"},"children":[
                {"entry":{"type":"message","id":"b","parentId":"a"},"children":[]}
            ]}]
        }));
        let mut ids = Vec::new();
        for root in &t.tree {
            root.walk(0, &mut |node, depth| ids.push((node.entry.id.clone(), depth)));
        }
        assert_eq!(ids, vec![("a".into(), 0), ("b".into(), 1)]);
    }

    #[test]
    fn entries_carry_leaf_and_custom_payloads() {
        let e: Entries = parse(json!({
            "leafId":"x",
            "entries":[{"type":"custom","id":"x","customType":"pi-client/subagents","data":{"runs":[]}}]
        }));
        assert_eq!(e.leaf_id.as_deref(), Some("x"));
        assert_eq!(e.entries[0].custom_type.as_deref(), Some("pi-client/subagents"));
        assert!(e.entries[0].data.is_some());
    }

    #[test]
    fn stats_context_usage_is_nullable() {
        let s: SessionStats = parse(json!({
            "sessionId":"a","cost":0.45,
            "tokens":{"input":1,"output":2,"total":3},
            "contextUsage":{"tokens":null,"contextWindow":200000,"percent":null}
        }));
        let usage = s.context_usage.expect("usage");
        assert_eq!(usage.tokens, None);
        assert_eq!(usage.percent, None);
        assert_eq!(s.tokens.total, 3);
    }

    #[test]
    fn model_identity_ignores_optional_fields() {
        let a: Model = parse(json!({"id":"m","provider":"p"}));
        let b: Model = parse(json!({"id":"m","provider":"p","name":"M","contextWindow":1}));
        assert!(a.same(&b));
        assert!(!a.same(&Model { id: "m".into(), provider: "q".into(), ..Model::default() }));
    }
}
