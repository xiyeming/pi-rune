//! Per-session todo list state, persistence parsing and the built-in right-panel Todo UI.
//!
//! Canonical state lives in pi's session JSONL as a `pi-rune-todos` custom entry appended by the
//! bundled `pi-rune-todos` extension. The client mirrors it in `SessionState.todos`, updates it
//! from `entry_appended` events and `get_entries` branch walks, and sends panel edits back through
//! the extension's hidden `/pi-rune-todo` command.

use opencode_ui::palette::Pal;
use opencode_ui::style::{UI, UI_MED, UI_SMALL};
use opencode_ui::widgets::{LABEL, button};
use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::ButtonVariant;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TodoStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
}

impl TodoStatus {
    pub fn id(self) -> &'static str {
        match self {
            TodoStatus::Pending => "pending",
            TodoStatus::InProgress => "in_progress",
            TodoStatus::Completed => "completed",
        }
    }
    pub fn parse(text: &str) -> Self {
        match text.to_ascii_lowercase().as_str() {
            "completed" | "complete" | "done" => TodoStatus::Completed,
            "in_progress" | "in-progress" | "active" | "doing" => TodoStatus::InProgress,
            _ => TodoStatus::Pending,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            TodoStatus::Pending => "Pending",
            TodoStatus::InProgress => "In progress",
            TodoStatus::Completed => "Completed",
        }
    }
    pub fn next(self) -> Self {
        match self {
            TodoStatus::Pending => TodoStatus::InProgress,
            TodoStatus::InProgress => TodoStatus::Completed,
            TodoStatus::Completed => TodoStatus::Pending,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    pub status: TodoStatus,
    pub priority: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TodoState {
    pub revision: u64,
    pub items: Vec<TodoItem>,
}

impl TodoState {
    pub fn parse(value: &Value) -> Option<Self> {
        let raw_items = value
            .get("items")
            .and_then(Value::as_array)
            .or_else(|| value.get("todos").and_then(Value::as_array))?;
        let mut items = Vec::new();
        for raw in raw_items.iter().take(200) {
            let Some(obj) = raw.as_object() else { continue };
            let content = obj
                .get("content")
                .or_else(|| obj.get("text"))
                .or_else(|| obj.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .chars()
                .take(4000)
                .collect::<String>();
            if content.is_empty() {
                continue;
            }
            let mut id = obj
                .get("id")
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                })
                .unwrap_or_default();
            if id.is_empty() || items.iter().any(|item: &TodoItem| item.id == id) {
                let mut n = 1usize;
                while items.iter().any(|item: &TodoItem| item.id == n.to_string()) {
                    n += 1;
                }
                id = n.to_string();
            }
            items.push(TodoItem {
                id,
                content,
                status: TodoStatus::parse(obj.get("status").and_then(Value::as_str).unwrap_or("")),
                priority: obj
                    .get("priority")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase(),
            });
        }
        Some(TodoState {
            revision: value.get("revision").and_then(Value::as_u64).unwrap_or(0),
            items,
        })
    }

    pub fn to_json(&self) -> Value {
        json!({
            "version": 1,
            "revision": self.revision,
            "updatedAt": 0,
            "items": self.items.iter().map(|item| json!({
                "id": item.id,
                "content": item.content,
                "status": item.status.id(),
                "priority": item.priority,
            })).collect::<Vec<_>>(),
        })
    }

    pub fn open(&self) -> usize {
        self.items.iter().filter(|item| item.status != TodoStatus::Completed).count()
    }
    pub fn done(&self) -> usize {
        self.items.iter().filter(|item| item.status == TodoStatus::Completed).count()
    }

    /// Applies a panel operation locally (optimistic) and mirrors the extension's semantics.
    pub fn apply_op(&mut self, op: &Value) -> bool {
        let kind = op.get("op").and_then(Value::as_str).unwrap_or("list");
        let id = |op: &Value| op.get("id").map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        }).unwrap_or_default();
        match kind {
            "add" => {
                let content = op.get("content").and_then(Value::as_str).unwrap_or("").trim().chars().take(4000).collect::<String>();
                if content.is_empty() || self.items.len() >= 200 {
                    return false;
                }
                let mut n = 1usize;
                while self.items.iter().any(|item| item.id == n.to_string()) {
                    n += 1;
                }
                self.items.push(TodoItem {
                    id: n.to_string(),
                    content,
                    status: TodoStatus::parse(op.get("status").and_then(Value::as_str).unwrap_or("")),
                    priority: op.get("priority").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
                });
            }
            "update" => {
                let Some(item) = self.items.iter_mut().find(|item| item.id == id(op)) else { return false };
                if let Some(content) = op.get("content").and_then(Value::as_str) {
                    let content = content.trim().chars().take(4000).collect::<String>();
                    if content.is_empty() {
                        return false;
                    }
                    item.content = content;
                }
                if let Some(status) = op.get("status").and_then(Value::as_str) {
                    item.status = TodoStatus::parse(status);
                }
                if let Some(priority) = op.get("priority").and_then(Value::as_str) {
                    item.priority = priority.to_ascii_lowercase();
                }
            }
            "toggle" | "complete" | "uncomplete" | "in_progress" => {
                let Some(item) = self.items.iter_mut().find(|item| item.id == id(op)) else { return false };
                item.status = match kind {
                    "complete" => TodoStatus::Completed,
                    "uncomplete" => TodoStatus::Pending,
                    "in_progress" => TodoStatus::InProgress,
                    _ if item.status == TodoStatus::Completed => TodoStatus::Pending,
                    _ => TodoStatus::Completed,
                };
            }
            "remove" => {
                let before = self.items.len();
                self.items.retain(|item| item.id != id(op));
                if self.items.len() == before {
                    return false;
                }
            }
            "clear" => self.items.clear(),
            "clear_completed" => self.items.retain(|item| item.status != TodoStatus::Completed),
            "replace" => {
                let Some(todos) = op.get("todos") else { return false };
                let Some(parsed) = TodoState::parse(&json!({"items": todos, "revision": self.revision})) else { return false };
                self.items = parsed.items;
            }
            "reorder" => {
                let Some(ids) = op.get("ids").and_then(Value::as_array) else { return false };
                let mut ordered = Vec::new();
                for id in ids.iter().filter_map(Value::as_str) {
                    if let Some(pos) = self.items.iter().position(|item| item.id == id)
                        && !ordered.iter().any(|item: &TodoItem| item.id == id)
                    {
                        ordered.push(self.items[pos].clone());
                    }
                }
                for item in &self.items {
                    if !ordered.iter().any(|other| other.id == item.id) {
                        ordered.push(item.clone());
                    }
                }
                self.items = ordered;
            }
            _ => return false,
        }
        true
    }
}

/// Parses a `pi-rune-todos` custom entry payload.
pub fn parse_todo_entry(entry: &Value) -> Option<TodoState> {
    let ty = entry.get("type").and_then(Value::as_str).unwrap_or("");
    let custom = entry
        .get("customType")
        .or_else(|| entry.get("custom_type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !((ty == "custom" || ty == "pi-rune-todos") && (custom == "pi-rune-todos" || ty == "pi-rune-todos")) {
        return None;
    }
    TodoState::parse(entry.get("data").unwrap_or(entry))
}

/// Rebuilds the todo list for the *active branch* from a `get_entries` response. `get_entries`
/// includes abandoned branches, so we walk `leafId -> parentId` and take the newest custom todo
/// entry on that path; old sessions fall back to `todowrite` tool result details.
pub fn todo_from_entries(data: &Value) -> Option<TodoState> {
    let entries = data.get("entries")?.as_array()?;
    let leaf = data.get("leafId").and_then(Value::as_str);
    let mut by_id: std::collections::HashMap<&str, &Value> = std::collections::HashMap::new();
    for entry in entries {
        if let Some(id) = entry.get("id").and_then(Value::as_str) {
            by_id.insert(id, entry);
        }
    }
    let mut chain: Vec<&Value> = Vec::new();
    let mut cursor = leaf.map(str::to_owned);
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = cursor {
        if !seen.insert(id.clone()) {
            break;
        }
        let Some(entry) = by_id.get(id.as_str()).copied() else { break };
        chain.push(entry);
        cursor = entry.get("parentId").and_then(Value::as_str).map(str::to_owned);
    }
    // Newest-first: chain was collected leaf -> root.
    let mut tool_fallback = None;
    for entry in chain {
        if let Some(todos) = parse_todo_entry(entry) {
            return Some(todos);
        }
        if tool_fallback.is_none()
            && entry.get("type").and_then(Value::as_str) == Some("message")
            && let Some(message) = entry.get("message")
            && message.get("role").and_then(Value::as_str) == Some("toolResult")
            && message.get("toolName").and_then(Value::as_str) == Some("todowrite")
            && let Some(details) = message.get("details")
            && let Some(parsed) = TodoState::parse(details)
        {
            tool_fallback = Some(parsed);
        }
    }
    tool_fallback
}

/// Loads the todo snapshot from a session JSONL file directly.
///
/// `get_entries` returns the entire session in one RPC frame. Long sessions can be hundreds of
/// MiB (tool results dominate), which trips the 64 MiB frame cap and produces a `bad record`
/// fault on startup. Read the file line by line instead, keeping only parent links and the small
/// todo entries, then walk the active branch from the last entry (the leaf) to the root.
pub fn from_session_file(path: &std::path::Path) -> Option<TodoState> {
    use std::io::BufRead;

    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let mut line = String::new();
    let mut parents: std::collections::HashMap<String, Option<String>> = std::collections::HashMap::new();
    let mut todos: std::collections::HashMap<String, TodoState> = std::collections::HashMap::new();
    let mut leaf: Option<String> = None;
    loop {
        line.clear();
        let read = reader.read_line(&mut line).ok()?;
        if read == 0 {
            break;
        }
        let text = line.trim_end_matches(['\n', '\r']);
        if text.is_empty() {
            continue;
        }
        let Some((id, parent)) = entry_head(text) else { continue };
        parents.insert(id.clone(), parent);
        leaf = Some(id.clone());
        let custom = text.starts_with("{\"type\":\"custom\"") && text.contains("pi-rune-todos");
        let tool = text.contains("\"toolName\":\"todowrite\"");
        if !custom && !tool {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(text) else { continue };
        if custom {
            if let Some(todo) = parse_todo_entry(&entry) {
                todos.insert(id, todo);
            }
        } else if entry.get("type").and_then(Value::as_str) == Some("message")
            && let Some(message) = entry.get("message")
            && message.get("role").and_then(Value::as_str) == Some("toolResult")
            && message.get("toolName").and_then(Value::as_str) == Some("todowrite")
            && let Some(details) = message.get("details")
            && let Some(todo) = TodoState::parse(details)
        {
            todos.entry(id).or_insert(todo);
        }
    }
    let mut cursor = leaf;
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = cursor {
        if !seen.insert(id.clone()) {
            break;
        }
        if let Some(todo) = todos.get(&id) {
            return Some(todo.clone());
        }
        cursor = parents.get(&id).and_then(|parent| parent.clone());
    }
    None
}

/// Extracts `id` and `parentId` from the head of a JSONL entry without parsing a huge `message`
/// payload. Falls back to serde only for unusual layouts.
fn entry_head(line: &str) -> Option<(String, Option<String>)> {
    let mut end = line.len().min(512);
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    let head = &line[..end];
    let parse = |head: &str| -> Option<(String, Option<String>)> {
        let id_start = head.find("\"id\":")? + 5;
        let id = json_string_at(&head[id_start..])?;
        let parent_start = head.find("\"parentId\":")? + 11;
        let rest = &head[parent_start..];
        if rest.starts_with("null") {
            return Some((id, None));
        }
        let parent = json_string_at(rest)?;
        Some((id, Some(parent)))
    };
    if let Some(found) = parse(head) {
        return Some(found);
    }
    // A session header has no parentId and is not part of the entry tree.
    if line.starts_with("{\"type\":\"session\"") || line.len() > 1 << 20 {
        return None;
    }
    let value: Value = serde_json::from_str(line).ok()?;
    let id = value.get("id")?.as_str()?.to_owned();
    let parent = match value.get("parentId") {
        Some(Value::Null) | None => None,
        Some(Value::String(text)) => Some(text.clone()),
        _ => return None,
    };
    Some((id, parent))
}

fn json_string_at(rest: &str) -> Option<String> {
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TodoFilter {
    #[default]
    All,
    Open,
    Done,
}

impl TodoFilter {
    pub fn label(self) -> &'static str {
        match self {
            TodoFilter::All => "All",
            TodoFilter::Open => "Open",
            TodoFilter::Done => "Done",
        }
    }
}

fn commit(state: &mut crate::state::State, op: Value) {
    if state.todos.apply_op(&op) {
        state.todos.revision = state.todos.revision.saturating_add(1);
        crate::pi::send_todo_op(state, op);
        state.touch_chrome();
    }
}

fn set_status(state: &mut crate::state::State, id: &str, status: TodoStatus) {
    commit(state, json!({"op": "update", "id": id, "status": status.id()}));
}

fn submit_add(state: &mut crate::state::State) {
    let content = state.git_panel.todo_input.text.trim().to_owned();
    if content.is_empty() {
        return;
    }
    state.git_panel.todo_input = TextEdit::default();
    commit(state, json!({"op": "add", "content": content}));
}

fn submit_edit(state: &mut crate::state::State) {
    let Some((id, edit)) = state.git_panel.todo_editing.clone() else { return };
    let content = edit.text.trim().to_owned();
    state.git_panel.todo_editing = None;
    if !content.is_empty() {
        commit(state, json!({"op": "update", "id": id, "content": content}));
    } else {
        state.touch_chrome();
    }
}

/// The built-in right-panel Todo tab body.
pub fn panel(state: &crate::state::State, p: &Pal) -> El {
    let todos = &state.todos;
    let total = todos.items.len();
    let done = todos.done();
    let open = total.saturating_sub(done);
    let ratio = if total == 0 { 0.0 } else { done as f32 / total as f32 };
    let filter = state.git_panel.todo_filter;

    let head = row()
        .key("todo-head")
        .w_full()
        .h(24.0)
        .gap(8.0)
        .center_y()
        .child(
            text(format!("{} {done}/{total}", crate::i18n::t("Completed")))
                .font(LABEL)
                .color(if total > 0 && done == total { p.success } else { p.muted }),
        )
        .child(el().grow(1.0))
        .children((done > 0).then(|| {
            row()
                .key("todo-clear-done")
                .role("button")
                .label(crate::i18n::t("Clear completed"))
                .help(crate::i18n::t("Clear completed"))
                .px(6.0)
                .h(22.0)
                .center_y()
                .radius(5.0)
                .hover(p.hover)
                .hit()
                .on_press(|s: &mut State, _tx: &mut Tx| commit(s, json!({"op": "clear_completed"})))
                .child(
                    text(crate::i18n::t("Clear completed"))
                        .font(UI_SMALL)
                        .color(p.muted),
                )
        }));

    let progress = el()
        .key("todo-progress")
        .w_full()
        .h(4.0)
        .radius(2.0)
        .fill(p.layer2.alpha(0.75))
        .child(
            el()
                .w_frac(ratio.clamp(0.0, 1.0))
                .h(4.0)
                .radius(2.0)
                .fill(if done == total && total > 0 { p.success } else { p.accent }),
        );

    let add_row = row()
        .key("todo-add-row")
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            row()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h(32.0)
                .px(10.0)
                .radius(7.0)
                .fill(p.layer1.alpha(0.45))
                .border(1.0, p.border.alpha(0.75))
                .center_y()
                .child(
                    opencode_ui::style::field(&state.git_panel.todo_input, UI)
                        .key("todo-add-input")
                        .label(crate::i18n::t("Add a task…"))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .color(p.text)
                        .caret(p.text, p.selection)
                        .placeholder(crate::i18n::t("Add a task…"), p.faint)
                        .on_edit_opt(|s: &mut State| Some(&mut s.git_panel.todo_input))
                        .on_submit(|s: &mut State, _tx: &mut Tx| submit_add(s)),
                ),
        )
        .child(
            button(crate::i18n::t("Add"), ButtonVariant::Contrast)
                .on_press(|s: &mut State, _tx: &mut Tx| submit_add(s))
                .build(&opencode_ui::palette::kit(p))
                .key("todo-add-button")
                .h(32.0),
        );

    // Segmented filter control, with counts so an empty bucket reads before switching tabs.
    let mut filters = row()
        .key("todo-filters")
        .w_full()
        .gap(2.0)
        .padding(2.0)
        .radius(7.0)
        .fill(p.layer2.alpha(0.35))
        .center_y();
    for (option, count) in [
        (TodoFilter::All, total),
        (TodoFilter::Open, open),
        (TodoFilter::Done, done),
    ] {
        let active = filter == option;
        filters = filters.child(
            row()
                .key(format!("todo-filter-{}", option.label().to_lowercase()))
                .role("button")
                .label(crate::i18n::t(option.label()))
                .h(26.0)
                .px(6.0)
                .grow(1.0)
                .justify_center()
                .center_y()
                .gap(4.0)
                .radius(5.0)
                .fill(if active { p.layer3.alpha(0.85) } else { rune::Color::TRANSPARENT })
                .hover(p.hover.alpha(0.6))
                .hit()
                .on_press(move |s: &mut State, _tx: &mut Tx| {
                    s.git_panel.todo_filter = option;
                    s.touch_chrome();
                })
                .child(
                    text(crate::i18n::t(option.label()))
                        .font(UI_SMALL)
                        .color(if active { p.text } else { p.muted }),
                )
                .child(
                    text(count.to_string())
                        .font(LABEL)
                        .color(if active { p.muted } else { p.faint }),
                ),
        );
    }

    let body = col()
        .key("todo-panel")
        .w_full()
        .gap(10.0)
        .child(head)
        .child(progress)
        .child(add_row)
        .child(filters);
    let visible: Vec<&TodoItem> = state
        .todos
        .items
        .iter()
        .filter(|item| match filter {
            TodoFilter::All => true,
            TodoFilter::Open => item.status != TodoStatus::Completed,
            TodoFilter::Done => item.status == TodoStatus::Completed,
        })
        .collect();
    if visible.is_empty() {
        return body.child(
            col()
                .key("todo-empty")
                .w_full()
                .gap(8.0)
                .padding(18.0)
                .items_center()
                .child(rune::icon(&rune_theme_opencode::icons::CHECKLIST, 24.0).color(p.faint))
                .child(
                    text(crate::i18n::t("No todos yet. Ask the agent to plan tasks or add one above."))
                        .font(UI)
                        .color(p.faint)
                        .wrap(),
                ),
        );
    }
    let mut list = col().key("todo-items").w_full().gap(1.0);
    for item in visible {
        let id = item.id.clone();
        let completed = item.status == TodoStatus::Completed;
        let in_progress = item.status == TodoStatus::InProgress;
        let status_color = match item.status {
            TodoStatus::Completed => p.success,
            TodoStatus::InProgress => p.accent,
            TodoStatus::Pending => p.muted,
        };
        let editing = state
            .git_panel
            .todo_editing
            .as_ref()
            .is_some_and(|(editing_id, _)| editing_id == &id);
        let mut row_el = row()
            .key(format!("todo-item-{}", id))
            .w_full()
            .gap(8.0)
            .items_start()
            .pt(7.0)
            .pb(7.0)
            .pl(6.0)
            .pr(3.0)
            .radius(6.0)
            .fill(if in_progress { p.accent.alpha(0.08) } else { rune::Color::TRANSPARENT })
            .hover(p.hover.alpha(0.35));

        // Checkbox: the same flat mark language as the permission todo list — check for done,
        // accent dot for active, faint ring for pending — inside a 22 pt hit target.
        let id_check = id.clone();
        let check_label = if completed { crate::i18n::t("Uncomplete") } else { crate::i18n::t("Complete") };
        let mut check = row()
            .key(format!("todo-check-{}", id))
            .role("button")
            .label(check_label.clone())
            .help(check_label)
            .w(22.0)
            .h(22.0)
            .shrink()
            .center()
            .radius(5.0)
            .hover(p.hover)
            .hit()
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                commit(
                    s,
                    json!({
                        "op": if completed { "uncomplete" } else { "complete" },
                        "id": id_check,
                    }),
                );
            });
        check = match item.status {
            TodoStatus::Completed => check.child(rune::icon(&rune_theme_opencode::icons::CHECK, 13.0).color(p.success)),
            TodoStatus::InProgress => check.child(el().size(7.0, 7.0).radius(4.0).fill(p.accent)),
            TodoStatus::Pending => check.child(el().size(10.0, 10.0).radius(5.0).border(1.25, p.faint)),
        };
        row_el = row_el.child(check);

        if let Some((_, edit)) = state.git_panel.todo_editing.as_ref().filter(|(editing_id, _)| editing_id == &id) {
            let field = opencode_ui::style::field(edit, UI)
            .key(format!("todo-edit-input-{}", id))
            .label(crate::i18n::t("Todo text"))
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .color(p.text)
            .caret(p.text, p.selection)
            .on_edit_opt(|s: &mut State| s.git_panel.todo_editing.as_mut().map(|(_, e)| e))
            .on_submit(|s: &mut State, _tx: &mut Tx| submit_edit(s));
            row_el = row_el.child(
                row()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .h(28.0)
                    .gap(6.0)
                    .center_y()
                    .child(field)
                    .child(
                        button(crate::i18n::t("Save"), ButtonVariant::Contrast)
                            .on_press(|s: &mut State, _tx: &mut Tx| submit_edit(s))
                            .build(&opencode_ui::palette::kit(p))
                            .key(format!("todo-save-{}", id))
                            .h(26.0),
                    ),
            );
        } else {
            let id_status = id.clone();
            let id_edit = id.clone();
            let status_tip = format!("{}: {}", crate::i18n::t("Status"), crate::i18n::t(item.status.label()));
            let priority = match item.priority.as_str() {
                "high" => Some((crate::i18n::t("High"), p.warning)),
                "medium" => Some((crate::i18n::t("Medium"), p.faint)),
                "low" => Some((crate::i18n::t("Low"), p.faint)),
                "" => None,
                other => Some((other.to_ascii_uppercase(), p.faint)),
            };
            let mut meta = row()
                .key(format!("todo-meta-{}", id))
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    row()
                        .key(format!("todo-status-{}", id))
                        .role("button")
                        .label(status_tip.clone())
                        .help(status_tip)
                        .h(20.0)
                        .px(3.0)
                        .gap(4.0)
                        .center_y()
                        .radius(4.0)
                        .hover(p.hover)
                        .hit()
                        .on_press(move |s: &mut State, _tx: &mut Tx| {
                            let next = s
                                .todos
                                .items
                                .iter()
                                .find(|it| it.id == id_status)
                                .map(|it| it.status.next())
                                .unwrap_or(TodoStatus::Pending);
                            set_status(s, &id_status, next);
                        })
                        .child(el().size(5.0, 5.0).radius(3.0).fill(status_color))
                        .child(
                            text(crate::i18n::t(item.status.label()))
                                .font(UI_SMALL)
                                .color(status_color),
                        ),
                );
            if let Some((label, color)) = priority {
                meta = meta.child(text(label).font(LABEL).color(color));
            }
            meta = meta
                .child(el().grow(1.0))
                .child(
                    row()
                        .key(format!("todo-edit-{}", id))
                        .role("button")
                        .label(crate::i18n::t("Edit"))
                        .help(crate::i18n::t("Edit"))
                        .w(22.0)
                        .h(22.0)
                        .justify_center()
                        .center_y()
                        .radius(4.0)
                        .hover(p.hover)
                        .hit()
                        .on_press(move |s: &mut State, _tx: &mut Tx| {
                            let current = s.todos.items.iter().find(|it| it.id == id_edit).map(|it| it.content.clone()).unwrap_or_default();
                            s.git_panel.todo_editing = Some((id_edit.clone(), TextEdit::new(current)));
                            s.touch_chrome();
                        })
                        .child(
                            rune::icon(&rune_theme_opencode::icons::PENCIL_LINE, 13.0)
                                .color(p.faint),
                        ),
                );
            let id_delete = id.clone();
            let meta = meta.child(
                row()
                    .key(format!("todo-delete-{}", id))
                    .role("button")
                    .label(crate::i18n::t("Delete"))
                    .help(crate::i18n::t("Delete"))
                    .w(22.0)
                    .h(22.0)
                    .justify_center()
                    .center_y()
                    .radius(4.0)
                    .hover(p.danger.alpha(0.14))
                    .hit()
                    .on_press(move |s: &mut State, _tx: &mut Tx| {
                        commit(s, json!({"op": "remove", "id": id_delete}));
                    })
                    .child(
                        rune::icon(&rune_theme_opencode::icons::CLOSE, 12.0)
                            .color(p.faint),
                    ),
            );
            row_el = row_el.child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(3.0)
                    .child(
                        text(item.content.clone())
                            .font(if in_progress { UI_MED } else { UI })
                            .color(if completed { p.faint } else { p.text })
                            .w_full()
                            .wrap(),
                    )
                    .child(meta),
            );
        }
        if editing {
            let id_delete = id.clone();
            row_el = row_el.child(
                row()
                    .key(format!("todo-delete-{}", id))
                    .role("button")
                    .label(crate::i18n::t("Delete"))
                    .help(crate::i18n::t("Delete"))
                    .w(22.0)
                    .h(22.0)
                    .justify_center()
                    .center_y()
                    .radius(4.0)
                    .hover(p.danger.alpha(0.14))
                    .hit()
                    .on_press(move |s: &mut State, _tx: &mut Tx| {
                        commit(s, json!({"op": "remove", "id": id_delete}));
                    })
                    .child(rune::icon(&rune_theme_opencode::icons::CLOSE, 12.0).color(p.faint)),
            );
        }
        list = list.child(row_el);
    }
    body.child(list)
}

use crate::state::State;


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_appended_payload_parses_and_normalizes() {
        let entry = json!({
            "type": "custom",
            "customType": "pi-rune-todos",
            "data": {"revision": 4, "items": [
                {"id": "1", "content": "First", "status": "in_progress", "priority": "high"},
                {"id": "2", "content": "Second", "status": "completed"},
                {"id": "2", "content": "Duplicate id", "status": "pending"}
            ]}
        });
        let state = parse_todo_entry(&entry).expect("todo entry");
        assert_eq!(state.revision, 4);
        assert_eq!(state.items.len(), 3);
        assert_eq!(state.items[0].status, TodoStatus::InProgress);
        assert_eq!(state.items[1].status, TodoStatus::Completed);
        assert_ne!(state.items[1].id, state.items[2].id, "duplicate ids are replaced");
        assert!(parse_todo_entry(&json!({"type":"custom","customType":"other","data":{}})).is_none());
    }

    #[test]
    fn entries_walk_only_the_active_branch() {
        let data = json!({
            "leafId": "b2",
            "entries": [
                {"type":"custom","id":"a0","parentId":null,"customType":"pi-rune-todos","data":{"revision":1,"items":[{"id":"1","content":"root","status":"pending"}]}},
                {"type":"custom","id":"a1","parentId":"a0","customType":"pi-rune-todos","data":{"revision":2,"items":[{"id":"1","content":"abandoned branch","status":"completed"}]}},
                {"type":"custom","id":"b1","parentId":"a0","customType":"other","data":{}},
                {"type":"custom","id":"b2","parentId":"b1","customType":"pi-rune-todos","data":{"revision":3,"items":[{"id":"1","content":"active branch","status":"in_progress"}]}}
            ]
        });
        let state = todo_from_entries(&data).expect("active todo");
        assert_eq!(state.revision, 3);
        assert_eq!(state.items[0].content, "active branch");
        assert_eq!(state.items[0].status, TodoStatus::InProgress);
    }

    #[test]
    fn entries_fall_back_to_todowrite_tool_result_details() {
        let data = json!({
            "leafId": "m2",
            "entries": [
                {"type":"message","id":"m1","parentId":null,"message":{"role":"toolResult","toolName":"todowrite","details":{"todos":[{"id":"1","content":"legacy","status":"completed"}]}}},
                {"type":"message","id":"m2","parentId":"m1","message":{"role":"assistant","content":[]}}
            ]
        });
        let state = todo_from_entries(&data).expect("fallback");
        assert_eq!(state.items[0].content, "legacy");
        assert_eq!(state.items[0].status, TodoStatus::Completed);
    }

    #[test]
    fn session_file_todos_follow_active_branch() {
        let dir = std::env::temp_dir().join(format!("pi-rune-todos-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.jsonl");
        let huge = "x".repeat(1 << 18);
        let lines = [
            json!({"type":"session","version":3,"id":"s","timestamp":"2026-01-01T00:00:00Z","cwd":"/tmp"}),
            json!({"type":"message","id":"a","parentId":null,"message":{"role":"user","content":"hi"}}),
            json!({"type":"custom","id":"b","parentId":"a","customType":"pi-rune-todos","data":{"revision":1,"items":[{"id":"1","content":"active","status":"pending"}]}}),
            json!({"type":"custom","id":"c","parentId":"a","customType":"pi-rune-todos","data":{"revision":2,"items":[{"id":"1","content":"abandoned","status":"completed"}]}}),
            json!({"type":"message","id":"d","parentId":"b","message":{"role":"toolResult","toolName":"read","content":huge}}),
            json!({"type":"message","id":"e","parentId":"d","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}),
        ];
        let body = lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n";
        std::fs::write(&path, body).unwrap();
        let loaded = from_session_file(&path).expect("todos");
        assert_eq!(loaded.revision, 1);
        assert_eq!(loaded.items[0].content, "active");
        assert_eq!(loaded.items[0].status, TodoStatus::Pending);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_file_todos_fall_back_to_todowrite_details() {
        let dir = std::env::temp_dir().join(format!("pi-rune-todos-fallback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.jsonl");
        let lines = [
            json!({"type":"session","version":3,"id":"s"}),
            json!({"type":"message","id":"a","parentId":null,"message":{"role":"toolResult","toolName":"todowrite","details":{"todos":[{"id":"1","content":"legacy","status":"completed"}]}}}),
            json!({"type":"message","id":"b","parentId":"a","message":{"role":"assistant","content":[]}}),
        ];
        std::fs::write(&path, lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n").unwrap();
        let loaded = from_session_file(&path).expect("fallback");
        assert_eq!(loaded.items[0].content, "legacy");
        assert_eq!(loaded.items[0].status, TodoStatus::Completed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entry_head_handles_multibyte_at_the_prefix_boundary() {
        let line = format!("{{\"type\":\"custom\",\"id\":\"a1\",\"parentId\":null,\"pad\":\"{}\"}}", "你".repeat(300));
        let (id, parent) = entry_head(&line).expect("head");
        assert_eq!(id, "a1");
        assert!(parent.is_none());
    }

    #[test]
    fn local_ops_mirror_extension_semantics() {
        let mut state = TodoState::default();
        assert!(state.apply_op(&json!({"op":"add","content":"one"})));
        assert!(state.apply_op(&json!({"op":"add","content":"two"})));
        assert_eq!(state.items.len(), 2);
        assert!(state.apply_op(&json!({"op":"complete","id":"1"})));
        assert_eq!(state.done(), 1);
        assert!(state.apply_op(&json!({"op":"update","id":"2","content":"second","status":"in_progress"})));
        assert_eq!(state.items[1].content, "second");
        assert_eq!(state.items[1].status, TodoStatus::InProgress);
        assert!(state.apply_op(&json!({"op":"remove","id":"1"})));
        assert_eq!(state.items.len(), 1);
        assert!(state.apply_op(&json!({"op":"clear_completed"})));
        assert_eq!(state.items.len(), 1);
        assert!(!state.apply_op(&json!({"op":"remove","id":"missing"})));
    }
}
