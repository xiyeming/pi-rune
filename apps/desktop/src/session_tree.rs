//! Session tree viewer (`get_tree`) with branch forking (`fork`) and branch cloning (`clone`).
//!
//! pi stores a session as an append-only tree of entries: forking an earlier user message creates
//! a sibling branch while keeping the old one intact.

use opencode_ui::palette::Pal;
use opencode_ui::style::{CODE, UI, UI_MED};
use opencode_ui::widgets::{LABEL, button};
use pi_protocol::Response;
use pi_protocol::response::{ForkResult, Tree, TreeNode};
use rune::{Cx, El, Key, KeyEvent, Tx, col, el, row, text};

use crate::state::State;

#[derive(Default)]
pub struct SessionTreeState {
    pub open: bool,
    pub tree: Vec<TreeNode>,
    pub leaf_id: Option<String>,
    pub selected: Option<String>,
}

pub fn open(state: &mut State) {
    state.session_tree.open = true;
    state.session_tree.selected = None;
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send("get_tree", &pi_protocol::Command::GetTree);
    } else {
        state.note_fault("pi is not running", None);
    }
    state.touch_chrome();
}

fn refresh_active(state: &mut State) {
    state.session_tree.tree.clear();
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send("get_tree", &pi_protocol::Command::GetTree);
        supervisor.send("state", &pi_protocol::Command::GetState);
        supervisor.send("messages", &pi_protocol::Command::GetMessages);
    }
}

/// Handles `get_tree`, `fork` and `clone` responses. Returns whether `state` changed.
pub fn apply_response(state: &mut State, response: &Response) -> bool {
    match response.command.as_str() {
        "get_tree" => {
            let Some(data) = response.data.clone() else { return false };
            let Some(tree) = Tree::from_data(&data) else { return false };
            state.session_tree.leaf_id = tree.leaf_id;
            state.session_tree.tree = tree.tree;
            if state.session_tree.selected.is_none()
                && let Some(leaf) = state.session_tree.leaf_id.clone()
            {
                state.session_tree.selected = Some(leaf);
            }
            true
        }
        "fork" => {
            let Some(data) = response.data.clone() else { return false };
            let Ok(result) = serde_json::from_value::<ForkResult>(data) else { return false };
            state.session_tree.open = false;
            if result.cancelled {
                state.note_said("Fork cancelled", "an extension cancelled the fork");
            } else {
                if let Some(text) = result.text.filter(|t| !t.is_empty()) {
                    state.composer = rune::TextEdit::new(text);
                }
                refresh_active(state);
                state.note_said("Forked session", "edit the prompt and send to continue on the new branch");
            }
            true
        }
        "clone" => {
            state.session_tree.open = false;
            refresh_active(state);
            state.note_said("Cloned branch", "continuing in the duplicated branch");
            true
        }
        _ => false,
    }
}

/// Index of the user bubble `msg_id` among user messages on the displayed transcript (0-based).
pub fn user_message_ordinal(messages: &[opencode_kit::model::Message], msg_id: &str) -> Option<usize> {
    let mut ordinal = 0usize;
    for message in messages {
        if let opencode_kit::model::Message::User { id, .. } = message {
            if id == msg_id {
                return Some(ordinal);
            }
            ordinal += 1;
        }
    }
    None
}

/// Picks the `entryId` from `get_fork_messages` for `(ordinal, expected_text)`: ordinal with
/// matching text first (handles edits), then unique text match, then raw ordinal.
pub fn pick_fork_entry_id(
    entries: &[pi_protocol::response::ForkMessage],
    ordinal: usize,
    expected_text: &str,
) -> Option<String> {
    let want = expected_text.trim();
    if let Some(at) = entries.get(ordinal)
        && (want.is_empty() || at.text.trim() == want)
    {
        return Some(at.entry_id.clone());
    }
    if !want.is_empty()
        && let Some(found) = entries.iter().find(|m| m.text.trim() == want)
    {
        return Some(found.entry_id.clone());
    }
    entries.get(ordinal).map(|m| m.entry_id.clone())
}

fn user_expected_text(message: &opencode_kit::model::Message) -> String {
    match message {
        opencode_kit::model::Message::User { text, .. } => text.to_string(),
        _ => String::new(),
    }
}

/// Inline user-bubble Fork button: `fork` needs a session entryId (pi-rune transcript ids are
/// local row ids), so resolve via `get_fork_messages` and then run the normal `fork` command.
pub fn fork_from_user_message(state: &mut State, msg_id: &str) {
    if state.streaming {
        state.note_said("Stop the current turn before forking", "");
        return;
    }
    if state.supervisor.is_none() {
        state.note_fault("cannot fork: pi is not running", None);
        return;
    }
    let Some(ordinal) = user_message_ordinal(&state.transcript.messages, msg_id) else {
        state.note_fault("fork point message not found", None);
        return;
    };
    let expected = state
        .transcript
        .messages
        .iter()
        .find(|m| matches!(m, opencode_kit::model::Message::User { id, .. } if id == msg_id))
        .map(user_expected_text)
        .unwrap_or_default();
    state.inline_fork = Some((ordinal, expected));
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send("fork_msg", &pi_protocol::Command::GetForkMessages);
    }
    state.touch_chrome();
}

/// `fork_msg` response: turn the resolved entryId into a `fork` command handled by `apply_response`.
pub fn apply_fork_messages(state: &mut State, response: &pi_protocol::Response) -> bool {
    let Some(data) = response.data.as_ref() else { return false };
    let Ok(parsed) = serde_json::from_value::<pi_protocol::response::ForkMessages>(data.clone()) else {
        return false;
    };
    let Some((ordinal, expected)) = state.inline_fork.take() else { return false };
    let Some(entry_id) = pick_fork_entry_id(&parsed.messages, ordinal, &expected) else {
        state.note_fault("no fork point found for this message", None);
        state.touch_chrome();
        return true;
    };
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send("fork", &pi_protocol::Command::fork(&entry_id));
        return true;
    }
    false
}

fn active_path(node: &TreeNode, leaf: Option<&str>, out: &mut std::collections::HashSet<String>) -> bool {
    let leaf = leaf.unwrap_or("");
    let mut post: Vec<(&TreeNode, bool)> = vec![(node, false)];
    let mut memo: std::collections::HashMap<&str, bool> = std::collections::HashMap::new();
    while let Some((n, expanded)) = post.pop() {
        if expanded {
            let active = n.entry.id == leaf
                || n.children.iter().any(|c| memo.get(c.entry.id.as_str()).copied().unwrap_or(false));
            memo.insert(n.entry.id.as_str(), active);
            if active {
                out.insert(n.entry.id.clone());
            }
        } else {
            post.push((n, true));
            for c in n.children.iter().rev() {
                post.push((c, false));
            }
        }
    }
    memo.get(node.entry.id.as_str()).copied().unwrap_or(false)
}

fn node_preview(node: &TreeNode) -> (String, &str) {
    let msg = node.entry.message.as_ref();
    let role = msg.and_then(|m| m.get("role")).and_then(|v| v.as_str()).unwrap_or(node.entry.kind.as_str());
    let text = match msg.and_then(|m| m.get("content")) {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| match b.get("type").and_then(|v| v.as_str()) {
                Some("text") => b.get("text").and_then(|v| v.as_str()),
                Some("thinking") => b.get("thinking").and_then(|v| v.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => node.entry.custom_type.clone().unwrap_or_default(),
    };
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let preview = if flat.is_empty() { "(empty)".to_owned() } else { flat.chars().take(90).collect() };
    let icon = match role {
        "user" => "●",
        "assistant" => "π",
        "toolResult" => "⚙",
        _ => "·",
    };
    (format!("{icon}  {preview}"), role)
}

pub fn keys(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if state.session_tree.open && ev.key == Key::Escape {
        state.session_tree.open = false;
        state.touch_chrome();
        return true;
    }
    false
}

pub fn layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    if !state.session_tree.open {
        return None;
    }
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([1100.0, 760.0]);
    let w = (win[0] * 0.84).clamp(640.0, 1060.0);
    let h = (win[1] * 0.80).clamp(360.0, 740.0);

    let mut active = std::collections::HashSet::new();
    for root in &state.session_tree.tree {
        active_path(root, state.session_tree.leaf_id.as_deref(), &mut active);
    }

    let mut rows_col = col().key("session-tree-rows").w_full().gap(1.0).padding(6.0);
    if state.session_tree.tree.is_empty() {
        rows_col = rows_col.child(text(crate::i18n::t("No entries yet")).font(UI).color(p.muted).padding(10.0));
    }
    fn render_nodes(
        nodes: &[TreeNode],
        depth: usize,
        active: &std::collections::HashSet<String>,
        leaf: Option<&str>,
        selected: Option<&str>,
        p: &Pal,
        out: &mut El,
    ) {
        let mut stack: Vec<(&TreeNode, usize)> = nodes.iter().rev().map(|n| (n, depth)).collect();
        while let Some((node, depth)) = stack.pop() {
            for child in node.children.iter().rev() {
                stack.push((child, depth + 1));
            }
            let id = node.entry.id.clone();
            let on_path = active.contains(&id);
            let is_leaf = leaf == Some(id.as_str());
            let is_sel = selected == Some(id.as_str());
            let (preview, role) = node_preview(node);
            let color = if is_sel || on_path { p.text } else { p.faint };
            let forkable = role == "user";
            let mut line = row()
                .key(format!("tree-node-{}", node.entry.id))
                .w_full()
                .h(26.0)
                .pl((6 + depth * 16) as f32)
                .pr(6.0)
                .gap(6.0)
                .center_y()
                .radius(5.0)
                .fill(if is_sel { p.row_active.alpha(0.5) } else if on_path { p.layer1.alpha(0.35) } else { rune::Color::TRANSPARENT })
                .hover(p.hover.alpha(0.4))
                .hit()
                .on_press(move |s: &mut State| {
                    s.session_tree.selected = Some(id.clone());
                    s.touch_chrome();
                })
                .child(
                    text(preview)
                        .font(if is_sel || forkable { UI_MED } else { UI })
                        .color(color)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate_fade(),
                )
                .children(is_leaf.then(|| text(crate::i18n::t("Current")).font(LABEL).color(p.accent)))
                .children((!is_leaf && forkable).then(|| text("⑂").font(UI).color(p.muted)));
            if let Some(label) = node.label.as_ref().filter(|l| !l.is_empty()) {
                line = line.child(text(label.clone()).font(LABEL).color(p.muted));
            }
            *out = out.clone().child(line);
        }
    }
    let mut tree_el = rows_col;
    render_nodes(
        &state.session_tree.tree,
        0,
        &active,
        state.session_tree.leaf_id.as_deref(),
        state.session_tree.selected.as_deref(),
        p,
        &mut tree_el,
    );

    let detail = if let Some(sel) = state.session_tree.selected.as_ref() {
        fn find<'a>(nodes: &'a [TreeNode], id: &str) -> Option<&'a TreeNode> {
            let mut stack: Vec<&'a TreeNode> = nodes.iter().rev().collect();
            while let Some(n) = stack.pop() {
                if n.entry.id == id {
                    return Some(n);
                }
                for c in n.children.iter().rev() {
                    stack.push(c);
                }
            }
            None
        }
        let found = find(&state.session_tree.tree, sel);
        if let Some(node) = found {
            let full = match node.entry.message.as_ref().and_then(|m| m.get("content")) {
                Some(serde_json::Value::String(s)) => s.clone(),
                Some(serde_json::Value::Array(blocks)) => blocks
                    .iter()
                    .filter_map(|b| b.get("text").or_else(|| b.get("thinking")).and_then(|v| v.as_str()))
                    .collect::<Vec<_>>()
                    .join("\n\n"),
                _ => String::new(),
            };
            let is_user = node.entry.message.as_ref().and_then(|m| m.get("role")).and_then(|v| v.as_str()) == Some("user");
            let eid = node.entry.id.clone();
            col()
                .key("session-tree-detail")
                .w(300.0)
                .h_full()
                .padding(14.0)
                .gap(8.0)
                .child(text(format!("ID: {}", node.entry.id)).font(CODE).color(p.faint))
                .children(node.entry.timestamp.as_ref().map(|t| text(t.clone()).font(LABEL).color(p.muted)))
                .child(
                    col().key("session-tree-detail-text").w_full().grow(1.0).shrink().min_h(0.0).fill(p.layer1).radius(6.0).padding(10.0).scroll(rune::ScrollSpec { stick_bottom: false })
                        .child(text(if full.is_empty() { node.entry.kind.clone() } else { full }).font(UI).color(p.text).wrap().selectable(true)),
                )
                .children(is_user.then(|| {
                    col().key("session-tree-fork-box").w_full().gap(6.0)
                        .child(text(crate::i18n::t("Fork from this user message into a new branch; the original prompt is placed in the composer for editing.")).font(LABEL).color(p.muted).wrap())
                        .child(
                            button(crate::i18n::t("Fork from here"), rune_kit::ButtonVariant::Contrast)
                                .on_press(move |s: &mut State| {
                                    if let Some(sup) = s.supervisor.as_mut() {
                                        sup.send("fork", &pi_protocol::Command::fork(&eid));
                                    }
                                })
                                .build(&opencode_ui::palette::kit(p)),
                        )
                }))
        } else {
            col().w(280.0).h_full()
        }
    } else {
        col().w(280.0).h_full().center().child(text(crate::i18n::t("Select a node")).font(UI).color(p.muted))
    };

    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::List)
        .key("session-tree-card")
        .w(w)
        .h(h)
        .border(1.0, p.border)
        .clip_rounded(12.0)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| { s.session_tree.open = false; s.touch_chrome(); })
        .child(
            row().key("session-tree-head").w_full().h(40.0).pl(14.0).pr(8.0).gap(8.0).center_y()
                .child(text(crate::i18n::t("Session tree")).font(UI_MED).color(p.text))
                .child(el().grow(1.0))
                .child(
                    button(crate::i18n::t("Refresh"), rune_kit::ButtonVariant::Ghost)
                        .on_press(|s: &mut State| {
                            if let Some(sup) = s.supervisor.as_mut() {
                                sup.send("get_tree", &pi_protocol::Command::GetTree);
                            }
                        })
                        .build(&opencode_ui::palette::kit(p)),
                )
                .child(
                    button(crate::i18n::t("Clone branch"), rune_kit::ButtonVariant::Neutral)
                        .on_press(|s: &mut State| {
                            if let Some(sup) = s.supervisor.as_mut() {
                                sup.send("clone", &pi_protocol::Command::Clone);
                            }
                        })
                        .build(&opencode_ui::palette::kit(p)),
                )
                .child(
                    row().key("session-tree-close").w(22.0).h(22.0).justify_center().center_y().pb(4.0).radius(5.0).hover(p.hover).hit()
                        .on_press(|s: &mut State| { s.session_tree.open = false; s.touch_chrome(); })
                        .child(text("×").font(UI).color(p.muted)),
                ),
        )
        .child(
            row().key("session-tree-split").w_full().grow(1.0).shrink().min_h(0.0)
                .child(
                    col().key("session-tree-list").w(420.0).h_full().border(1.0, p.border)
                        .child(col().key("session-tree-scroll").w_full().grow(1.0).shrink().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(tree_el)),
                )
                .child(detail),
        );

    Some(
        col().key("session-tree-overlay").absolute(0.0, 0.0).w_full().h_full().fill(p.bg_deep.alpha(0.45)).justify_center().center_y().child(card),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn active_path_marks_ancestors_of_leaf_only() {
        let leaf = pi_protocol::response::TreeNode {
            entry: pi_protocol::response::Entry { id: "c".into(), ..Default::default() },
            ..Default::default()
        };
        let sibling = pi_protocol::response::TreeNode {
            entry: pi_protocol::response::Entry { id: "b".into(), ..Default::default() },
            ..Default::default()
        };
        let root = pi_protocol::response::TreeNode {
            entry: pi_protocol::response::Entry { id: "a".into(), ..Default::default() },
            children: vec![sibling, leaf],
            ..Default::default()
        };
        let mut set = std::collections::HashSet::new();
        assert!(super::active_path(&root, Some("c"), &mut set));
        assert!(set.contains("a") && set.contains("c") && !set.contains("b"));
    }
}
    #[test]
    fn user_ordinal_and_fork_entry_resolution_handle_duplicates_and_shift() {
        use opencode_kit::model::{Message, ProseText};
        let msgs = vec![
            Message::User { id: "h0".into(), text: ProseText::settled("first") },
            Message::Assistant(opencode_kit::model::Assistant::default()),
            Message::User { id: "h2".into(), text: ProseText::settled("dup") },
            Message::User { id: "h3".into(), text: ProseText::settled("last") },
        ];
        assert_eq!(user_message_ordinal(&msgs, "h0"), Some(0));
        assert_eq!(user_message_ordinal(&msgs, "h2"), Some(1));
        assert_eq!(user_message_ordinal(&msgs, "missing"), None);

        let entries = vec![
            pi_protocol::response::ForkMessage { entry_id: "e1".into(), text: "first".into() },
            pi_protocol::response::ForkMessage { entry_id: "e2".into(), text: "dup".into() },
            pi_protocol::response::ForkMessage { entry_id: "e3".into(), text: "last".into() },
        ];
        assert_eq!(pick_fork_entry_id(&entries, 1, "dup").as_deref(), Some("e2"));
        // Ordinal drifted but text matches uniquely -> text wins.
        assert_eq!(pick_fork_entry_id(&entries, 0, "last").as_deref(), Some("e3"));
        // Text mismatch (e.g. image placeholder stripped locally) falls back to ordinal.
        assert_eq!(pick_fork_entry_id(&entries, 0, "different").as_deref(), Some("e1"));
        assert_eq!(pick_fork_entry_id(&entries, 99, "missing"), None);
    }


