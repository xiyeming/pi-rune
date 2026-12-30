//! Turns wire records into state. Pure apart from the state it mutates, so every rule here is
//! testable from recorded JSONL without a window, a GPU, or a `pi` process.
//!
//! The transcript is OpenCode's (`opencode_kit::model`), which is what lets the reused timeline
//! render it. pi's events fold into it through public mutators — `Parts::update` for a streamed
//! word, `Part::tool` for a call, `ProseText::settled` for an authoritative block.

use opencode_kit::model::{
    Assistant, Compaction, CompactionStatus, Message, OptTimestamp, Part, Parts, ProseText,
    ReasoningText, Retry, StepError, Tokens, ToolPayload, ToolStatus,
};
use pi_protocol::event::{AssistantEventKind, Event, EventKind};
use pi_protocol::record::{Record, Response};
use pi_protocol::response;
use pi_protocol::ui::UiRequest;
use serde_json::{Value, json};

use crate::state::{Dialog, State};

/// Applies one record. Returns whether anything visible changed.
pub fn apply(state: &mut State, record: Record) -> bool {
    if let Record::Event(event) = &record {
        crate::script_plugins::on_timeline_event(state, event);
    }
    match record {
        Record::Response(response) => apply_response(state, response),
        Record::Event(event) => apply_event(state, &event),
        Record::ExtensionUi(request) => apply_ui(state, request),
        Record::Unknown(_) => false,
    }
}

fn apply_response(state: &mut State, response: Response) -> bool {
    let tag = response
        .id
        .as_deref()
        .and_then(|id| id.split_once('-'))
        .map(|(tag, _)| tag.to_owned());

    if !response.success {
        if tag.as_deref() == Some("autoreload") {
            state.models_auto_sync.poll_until = None;
            state.models_auto_sync.poll_next = None;
        }
        if response.id.as_deref().and_then(|id| id.split_once('-')).map(|(t, _)| t) == Some("handoff") {
            state.pending_handoff_kickoff = None;
        }
        let what = response.error.as_deref().unwrap_or("failed");
        if response.command == "compact" {
            // Let the auto-compaction watcher retry on a later turn instead of latching forever.
            crate::pi::mark_compact_requested(state, false);
            if state.compaction.is_none() {
                state.pi_is_compacting = false;
            }
            state.compact_latched_session = None;
            if let Some(sup) = state.supervisor.as_mut() {
                sup.send("state", &pi_protocol::Command::GetState);
            }
        }
        if response.command == "set_model" {
            state.pending_model_pick = None;
            if let Some(sup) = state.supervisor.as_mut() {
                sup.send("state", &pi_protocol::Command::GetState);
            }
        }
        if response.command == "set_thinking_level" {
            state.pending_thinking_pick = None;
            if let Some(sup) = state.supervisor.as_mut() {
                sup.send("levels", &pi_protocol::Command::GetAvailableThinkingLevels);
            }
        }
        // A rejected queued prompt already cleared the composer on send: hand the words (and
        // attachments, when still empty) back so nothing the user typed is lost.
        if matches!(response.command.as_str(), "prompt" | "steer" | "follow_up")
            && let Some(draft) = response.id.as_deref().and_then(|id| state.pending_prompt_drafts.remove(id))
        {
                if state.composer.text.trim().is_empty() {
                    state.composer = draft.composer;
                    state.attachments = draft.attachments;
                    state.path_attachments = draft.path_attachments;
                } else {
                    let mut merged = draft.composer.text.clone();
                    merged.push('\n');
                    merged.push_str(&state.composer.text);
                    state.composer.text = merged;
                }
        }
        state.note_fault(format!("{} refused: {what}", response.command), None);
        return true;
    }

    if let Some(id) = response.id.as_deref() {
        state.pending_prompt_drafts.remove(id);
    }

    match tag.as_deref() {
        // The new session exists only once pi says so: ask for its identity and history **now**.
        // Sending the queries alongside `new_session` reads the old session back (pi handles them
        // first — see `docs/pitfalls.md` #88).
        Some("new") => {
            // Only now is there a new session: forget the old one and read this one back.
            crate::pi::reset_session(state);
            state.history_pending = true;
            if let Some(supervisor) = state.supervisor.as_mut() {
                supervisor.send("state", &pi_protocol::Command::GetState);
                supervisor.send("messages", &pi_protocol::Command::GetMessages);
            }
            true
        }
        // `export_html` answers with the path it wrote. The client has no toast surface of its
        // own, so the notice rides the fault strip — it is one line, above the composer, and it
        // clears itself.
        Some("handoff") => {
            // New linked session exists; handoff kickoff prompt starts the fresh turn with the
            // previous session's handoff packet (parentSession linkage + exact recovery tools).
            let kickoff = state.pending_handoff_kickoff.take();
            crate::pi::reset_session(state);
            state.history_pending = true;
            state.sessions_dirty = true;
            if let Some(supervisor) = state.supervisor.as_mut() {
                supervisor.send("state", &pi_protocol::Command::GetState);
                supervisor.send("messages", &pi_protocol::Command::GetMessages);
                if let Some(text) = kickoff {
                    supervisor.send(
                        "prompt_action",
                        &pi_protocol::Command::Prompt {
                            message: text,
                            images: None,
                            streaming_behavior: None,
                        },
                    );
                }
            }
            state.note_said("Handoff", "Started a linked session with handoff context");
            true
        }
        Some("swrem") => {
            // RPC `switch_session` on a remote pi child; only clear transcript if not cancelled.
            let cancelled = response
                .data
                .as_ref()
                .and_then(|d| d.get("cancelled"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if cancelled {
                state.note_said("已取消切换远端会话", "");
                true
            } else {
                crate::pi::reset_session(state);
                state.history_pending = true;
                state.sessions_dirty = true;
                if let Some(supervisor) = state.supervisor.as_mut() {
                    supervisor.send("state", &pi_protocol::Command::GetState);
                    supervisor.send("messages", &pi_protocol::Command::GetMessages);
                }
                state.touch_chrome();
                true
            }
        }
        Some("fork_msg") => crate::session_tree::apply_fork_messages(state, &response),
        Some("get_tree" | "fork" | "clone") => crate::session_tree::apply_response(state, &response),
        Some("export") => {
            let path = response
                .data
                .as_ref()
                .and_then(|data| data.get("path"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if !path.is_empty() {
                state.note_written("Exported session", std::path::Path::new(&path));
            }
            true
        }
        Some("entries") => {
            let Some(data) = response.data.as_ref() else {
                return false;
            };
            let Some(todos) = crate::todos::todo_from_entries(data) else {
                return false;
            };
            let changed = state.todos != todos;
            state.todos = todos;
            if changed {
                state.touch_chrome();
            }
            changed
        }
        Some("state") => {
            let Some(parsed) = response.into_parsed::<response::State>() else {
                return false;
            };
            // A different session file means the sidebar has a row to add (or retitle), and the
            // todo snapshot has to be read from that file's active branch.
            let file_changed = state.identity.session_file != parsed.session_file;
            if file_changed {
                state.sessions_dirty = true;
            }
            state.identity.session_id = parsed.session_id;
            state.identity.session_file = parsed.session_file;
            if file_changed {
                if state.supervisor.as_ref().is_some_and(|sup| sup.is_remote()) {
                    if let Some(sup) = state.supervisor.as_mut() {
                        sup.send("entries", &pi_protocol::Command::GetEntries { since: None });
                    }
                } else {
                    crate::pi::reload_todos(state);
                }
            }
            // An export asked for on a closed session waits for it to be the loaded one.
            if let Some(wanted) = state.pending_export.clone()
                && state.identity.session_file.as_deref() == Some(wanted.session.as_str())
            {
                state.pending_export = None;
                crate::session_menu::export_to(state, &wanted.output);
            }
            state.identity.session_name = parsed.session_name;
            if let Some(pth) = state.pending_thinking_pick.clone() {
                if parsed.thinking_level.as_deref() == Some(pth.as_str()) {
                    state.pending_thinking_pick = None;
                    state.identity.thinking = parsed.thinking_level.clone();
                }
            } else {
                state.identity.thinking = parsed.thinking_level.clone();
            }
            state.identity.steering_mode = parsed
                .steering_mode
                .clone()
                .unwrap_or_else(|| "one-at-a-time".into());
            state.identity.follow_up_mode = parsed
                .follow_up_mode
                .clone()
                .unwrap_or_else(|| "one-at-a-time".into());
            // pi reports a stub `{id:"unknown", provider:"unknown"}` model when no model is
            // configured at session start; treat it as "no model yet" rather than a real model.
            let real_model = parsed.model.filter(|m| !(m.id == "unknown" && m.provider == "unknown"));
            let model_label_before_move = real_model.as_ref().map(|m| m.label().to_owned());
            let variant_effort = parsed.thinking_level.unwrap_or_default();
            let candidate_model = real_model.map(|m| opencode_kit::model::ModelRef {
                id: m.id,
                provider: m.provider,
                variant: if variant_effort.is_empty() { state.identity.thinking.clone().unwrap_or_default() } else { variant_effort },
            });
            state.models_auto_sync.pi_model_unknown = candidate_model.is_none();
            let apply_model = if let Some((pp, pid)) = state.pending_model_pick.clone() {
                if let Some(cm) = &candidate_model
                    && cm.provider == pp
                    && cm.id == pid
                {
                    state.pending_model_pick = None;
                    true
                } else {
                    // Older get_state snapshot arrived before our set_model took effect: keep optimistic pick.
                    false
                }
            } else if candidate_model.is_none() {
                // Only trust a null model when the catalog itself has no models (backend genuinely
                // has none configured / or list not known yet); otherwise keep the non-empty model
                // rather than flashing "Select model".
                state.pickers.catalog.models.is_empty()
            } else {
                true
            };
            if apply_model {
                if candidate_model.is_some() {
                    state.identity.model = model_label_before_move.clone();
                }
                if candidate_model.is_none() {
                    state.identity.model = None;
                }
                state.current_model = candidate_model;
                if let Some(cm) = state.current_model.clone() {
                    crate::pi::remember_active_model(state, &cm);
                }
            }
            if state.current_model.as_ref().is_none_or(|m| m.id.is_empty()) && state.pending_model_pick.is_none()
                && let Some(fb) = <State as opencode_pickers::PickerHost>::picker_fallback_model(state) {
                    state.current_model = Some(fb);
                }
            // pi's level list is per model, so it is asked for again whenever `get_state` lands.
            if let Some(supervisor) = state.supervisor.as_mut() {
                supervisor.send("levels", &pi_protocol::Command::GetAvailableThinkingLevels);
            }
            if parsed.is_compacting {
                state.pi_is_compacting = true;
            } else if state.compaction.is_none() {
                state.pi_is_compacting = false;
            }
            state.streaming = parsed.is_streaming;
            state.identity_loaded = true;
            state.clear_faults();
            request_stats(state);
            state.touch_chrome();
            true
        }
        Some("messages") => {
            // Consume the payload: a long session's `get_messages` is the largest record this
            // client ever holds.
            let Some(parsed) = response.into_parsed::<response::Messages>() else {
                state.history_pending = false;
                return false;
            };
            // A live reply owns the transcript: never replace rows that are still streaming.
            if state.streaming || !state.history_pending {
                state.history_pending = false;
                return false;
            }
            state.history_pending = false;
            let loaded = crate::apply::history(state, &parsed.messages);
            state.touch_rows();
            state.touch_chrome();
            loaded
        }
        Some("bash") => {
            let Some(id) = response.id.clone() else {
                return false;
            };
            let Some(parsed) = response.into_parsed::<response::BashResult>() else {
                return false;
            };
            apply_shell_result(state, &id, &parsed)
        }
        Some("clear_ui") => {
            // Queue strip's Clear button: only drop pending queue items. Never abort the running
            // turn and never paste cleared text into whatever the user is currently typing.
            state.queue = pi_protocol::event::QueueUpdate::default();
            state.touch_chrome();
            true
        }
        Some("clear") => {
            // Esc path: pi hands back what it dropped so the client can put it in the editor.
            let Some(parsed) = response.into_parsed::<response::ClearedQueue>() else {
                return false;
            };
            state.queue = pi_protocol::event::QueueUpdate::default();
            if !parsed.is_empty() {
                let mut text = state.composer.text.clone();
                for item in parsed.steering.iter().chain(parsed.follow_up.iter()) {
                    if !text.is_empty() && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    text.push_str(item);
                }
                state.composer.text = text;
            }
            // Always abort after Esc's clear_queue, even when the queue drained in between so the
            // cleared payload came back empty (otherwise Esc fails to stop the running turn).
            if let Some(supervisor) = state.supervisor.as_mut() {
                supervisor.send("abort", &pi_protocol::Command::Abort);
            }
            state.touch_chrome();
            true
        }
        Some("models") => {
            // pi's catalog becomes the picker's: OpenCode's `Model` is constructible from a
            // provider, an id and a name, and the picker groups by provider on its own.
            let Some(parsed) = response.into_parsed::<response::AvailableModels>() else {
                return false;
            };
            let mut order: Vec<String> = Vec::new();
            let models: Vec<opencode_kit::model::Model> = parsed
                .models
                .iter()
                .map(|model| {
                    if !order.iter().any(|p| p == &model.provider) {
                        order.push(model.provider.clone());
                    }
                    opencode_kit::model::Model::new(
                        &model.provider,
                        &model.id,
                        opencode_kit::model::ModelGroupName::new(&model.provider),
                        model.label(),
                    )
                })
                .collect();
            let cache_entry = (models.clone(), order.clone());
            let catalog = &mut *state.pickers.catalog;
            catalog.set_models(models);
            catalog.set_provider_order(order);
            let scope_key = crate::pi::catalog_scope_for_active(state);
            state.model_catalog_cache.insert(scope_key, cache_entry);
            if state.current_model.as_ref().is_none_or(|m| m.id.is_empty()) && state.pending_model_pick.is_none()
                && let Some(fb) = <State as opencode_pickers::PickerHost>::picker_fallback_model(state) {
                    if let Some(cat_m) = state.pickers.catalog.models.iter().find(|cm| cm.provider() == fb.provider && cm.id() == fb.id) {
                        state.identity.model = Some(cat_m.name.to_string());
                    }
                    state.current_model = Some(fb);
                }
            // A pi session started with 0 models keeps running on its `unknown` placeholder until
            // `set_model` is called (even after `/pi-rune-reload` reloads models.json from disk).
            // Once models appear, bind pi's session model to the chip's model (or the configured
            // default / first available one) so the first prompt doesn't fail or use a stub.
            if state.models_auto_sync.pi_model_unknown
                && state.pending_model_pick.is_none()
                && !state.pickers.catalog.models.is_empty()
            {
                let in_catalog = |m: &opencode_kit::model::ModelRef| {
                    state.pickers.catalog.models.iter().any(|cm| cm.provider() == m.provider && cm.id() == m.id)
                };
                let current_ok = state.current_model.as_ref().filter(|m| in_catalog(m)).cloned();
                let chosen_ref = current_ok
                    .or_else(|| crate::pi::preferred_default_model(&state.pickers.catalog.models))
                    .or_else(|| <State as opencode_pickers::PickerHost>::picker_fallback_model(state).filter(in_catalog))
                    .or_else(|| {
                        state.pickers.catalog.models.iter().find(|m| !m.hidden()).or_else(|| state.pickers.catalog.models.first()).map(|m| {
                            opencode_kit::model::ModelRef { id: m.id().to_owned(), provider: m.provider().to_owned(), variant: state.identity.thinking.clone().unwrap_or_default() }
                        })
                    });
                if let Some(mref) = chosen_ref {
                    if let Some(cat_m) = state.pickers.catalog.models.iter().find(|cm| cm.provider() == mref.provider && cm.id() == mref.id) {
                        state.identity.model = Some(cat_m.name.to_string());
                    }
                    state.current_model = Some(mref.clone());
                    state.models_auto_sync.pi_model_unknown = false;
                    state.models_auto_sync.poll_until = None;
                    state.models_auto_sync.poll_next = None;
                    if let Some(supervisor) = state.supervisor.as_mut() {
                        supervisor.send("set_model", &pi_protocol::Command::set_model(&mref.provider, &mref.id));
                    }
                }
            }
            state.touch_chrome();
            true
        }
        Some("set_model") => {
            // pi confirms the switch with the full model; keep the chip honest and re-read the
            // new model's thinking levels (they are per model, and pi clamps the current level).
            let Some(parsed) = response.into_parsed::<response::Model>() else {
                return false;
            };
            let level = state.identity.thinking.clone().unwrap_or_default();
            state.pending_model_pick = None;
            state.models_auto_sync.pi_model_unknown = false;
            state.identity.model = Some(parsed.label().to_owned());
            state.current_model = Some(opencode_kit::model::ModelRef {
                id: parsed.id,
                provider: parsed.provider,
                variant: level,
            });
            if let Some(m) = state.current_model.clone() {
                crate::pi::remember_active_model(state, &m);
            }
            if let Some(supervisor) = state.supervisor.as_mut() {
                supervisor.send("state", &pi_protocol::Command::GetState);
                supervisor.send("levels", &pi_protocol::Command::GetAvailableThinkingLevels);
            }
            state.touch_chrome();
            true
        }
        Some("switch") => {
            // `cancelled` is a success: an extension declined the switch and nothing moved.
            let Some(parsed) = response.into_parsed::<response::Cancellable>() else {
                return false;
            };
            if parsed.cancelled {
                return false;
            }
            crate::pi::reset_session(state);
            if let Some(supervisor) = state.supervisor.as_mut() {
                supervisor.send("state", &pi_protocol::Command::GetState);
                supervisor.send("messages", &pi_protocol::Command::GetMessages);
            }
            true
        }
        Some("levels") => {
            let Some(parsed) = response.into_parsed::<response::ThinkingLevels>() else {
                return false;
            };
            state.thinking_levels = parsed.levels;
            state.touch_chrome();
            true
        }
        Some("set_thinking_level") => {
            state.pending_thinking_pick = None;
            if let Some(sup) = state.supervisor.as_mut() {
                sup.send("levels", &pi_protocol::Command::GetAvailableThinkingLevels);
            }
            state.touch_chrome();
            true
        }
        Some("commands") => {
            let Some(parsed) = response.into_parsed::<response::Commands>() else {
                return false;
            };
            let mut commands = parsed.commands;
            commands.retain(|command| command.name != "pi-rune-todo" && command.name != "pi-rune-reload");
            state.commands = commands;
            state.touch_chrome();
            true
        }
        Some("compact") => {
            crate::pi::mark_compact_requested(state, false);
            request_stats(state);
            // Reconcile `is_compacting` (clears the SSE-attach fallback if compaction has ended).
            if let Some(sup) = state.supervisor.as_mut() {
                sup.send("state", &pi_protocol::Command::GetState);
            }
            true
        }
        Some("steer_mode" | "follow_mode") => {
            if let Some(supervisor) = state.supervisor.as_mut() {
                supervisor.send("state", &pi_protocol::Command::GetState);
            }
            true
        }
        Some("prompt" | "steer" | "follow_up") => {
            // Pi 1.11 `disposition`: "handled" means an extension command or input handler
            // consumed the prompt immediately and NO `agent_settled` will follow for it.
            let disposition = response
                .data
                .as_ref()
                .and_then(|d| d.get("disposition"))
                .and_then(Value::as_str);
            if disposition == Some("handled") {
                state.history_pending = true;
                if let Some(supervisor) = state.supervisor.as_mut() {
                    supervisor.send("state", &pi_protocol::Command::GetState);
                    if !state.streaming {
                        supervisor.send("messages", &pi_protocol::Command::GetMessages);
                    }
                }
                state.touch_chrome();
                true
            } else {
                false
            }
        }
        Some("stats") => {
            let Some(parsed) = response.clone().into_parsed::<response::SessionStats>() else {
                return false;
            };
            state.session_stats = Some(parsed.clone());
            state.identity.context_percent = parsed.context_usage.as_ref().and_then(|c| {
                c.percent.or(match (c.tokens, c.context_window) {
                    (Some(tokens), Some(window)) if window > 0 => Some(tokens as f64 * 100.0 / window as f64),
                    _ => None,
                })
            });
            state.identity.cost = Some(parsed.cost);
            state.touch_chrome();
            true
        }
        _ => false,
    }
}

/// What a step that produced no answer was: a refusal (`error` card) or an interruption
/// (`Interrupted`), which the timeline draws differently.
///
/// pi ends a refused or failed provider call with `stopReason: "error"` and an `errorMessage`
/// (a 429 quota refusal, an auth failure, a transport error); a user stop ends it with
/// `stopReason: "aborted"`. Both leave `content` empty, so without this the turn drew nothing.
fn step_outcome(message: &serde_json::Value) -> (Option<String>, Option<StepError>) {
    let stop = message.get("stopReason").and_then(serde_json::Value::as_str);
    let text = message.get("errorMessage").and_then(serde_json::Value::as_str);

    if stop == Some("aborted") {
        // The kind is what `interrupted()` matches on; the message is what a tooltip shows.
        return (
            None,
            Some(StepError {
                kind: "aborted".into(),
                message: text.unwrap_or("stopped").to_owned(),
                status: None,
                retry_after_ms: None,
                body: None,
            }),
        );
    }
    match (stop, text) {
        (_, Some(text)) if !text.trim().is_empty() => (Some(text.to_owned()), None),
        (Some("error"), _) => (Some("the model returned an error".to_owned()), None),
        _ => (None, None),
    }
}

/// Edits the newest assistant step, which is the one a retry or a stop belongs to.
fn with_last_assistant(state: &mut State, f: impl FnOnce(&mut Assistant)) -> bool {
    for message in state.transcript.messages.iter_mut().rev() {
        if let Message::Assistant(assistant) = message {
            f(assistant);
            state.touch_rows();
            return true;
        }
    }
    false
}

/// A message's `usage` as the timeline reads it: the step's tokens and what it cost.
///
/// pi reports cumulative usage per assistant step (`message_update.usage`, and the final
/// `message_end.message.usage`); `reasoning` is already inside `output`, so it is carried as its
/// own figure and never added again.
fn usage_of(message: &serde_json::Value) -> (Option<Tokens>, f64) {
    let Some(usage) = message.get("usage") else {
        return (None, 0.0);
    };
    let n = |value: Option<&serde_json::Value>| value.and_then(serde_json::Value::as_u64).unwrap_or(0);
    let tokens = Tokens {
        input: n(usage.get("input")),
        output: n(usage.get("output")),
        cache_read: n(usage.get("cacheRead")),
        cache_write: n(usage.get("cacheWrite")),
        reasoning: n(usage.get("reasoning")),
    };
    let cost = usage
        .get("cost")
        .and_then(|cost| cost.get("total").or(Some(cost)))
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    let any = tokens.input + tokens.output + tokens.cache_read + tokens.cache_write > 0;
    ((any || cost > 0.0).then_some(tokens), cost)
}

/// Rebuilds the transcript from `get_messages`. Ids are the contact sheet of a session: pi does
/// not send them, so they are minted here in document order and stay stable for a given page.
pub fn history(state: &mut State, messages: &[Value]) -> bool {
    let mut out = Vec::with_capacity(messages.len());
    let mut tools = tool_results(messages);
    let read_images_by_path = pi_adapter::read_image_blocks_by_path(messages);
    for (index, message) in messages.iter().enumerate() {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("assistant");
        let id = format!("h{index}");
        match role {
            "user" => {
                let raw_text = content_text(message);
                // `user_images_and_text` already extracts inline image blocks and strips pi's
                // generated `[Image: original ...]` coordinate hints; don't append the same
                // image blocks a second time from `user_images`.
                let (mut text, mut images) = pi_adapter::user_images_and_text(message, &raw_text);
                if !read_images_by_path.is_empty() && text.contains('/') {
                    let (rt, rfiles) = pi_adapter::recover_missing_path_images(&text, &read_images_by_path);
                    if !rfiles.is_empty() {
                        text = rt;
                        images.extend(rfiles);
                    }
                }
                if !text.is_empty() || !images.is_empty() {
                    if !images.is_empty() {
                        opencode_kit::model::set_user_files(&id, images);
                    }
                    out.push(Message::User { id, text: ProseText::settled(&text) });
                }
            }
            "assistant" => {
                let mut assistant = Assistant {
                    id,
                    created: timestamp(message),
                    completed: OptTimestamp::some(timestamp(message)),
                    ..Assistant::default()
                };
                assistant.parts = parts_of(message, &tools);
                let (tokens, cost) = usage_of(message);
                assistant.set_tokens(tokens);
                assistant.cost = cost;
                // Match live `message_end`: preserve stopReason error/aborted markers across reloads.
                let (error, failure) = step_outcome(message);
                assistant.set_error(error);
                assistant.set_failure(failure);
                out.push(Message::Assistant(assistant));
            }
            // Our tool rows own tool output; a `toolResult` message would duplicate it.
            "toolResult" => {}
            "custom" => {
                out.extend(custom_entry_messages(state, &id, message));
            }
            "bashExecution" => {
                let command = message.get("command").and_then(Value::as_str).unwrap_or("");
                let output = message.get("output").and_then(Value::as_str).unwrap_or("");
                let exit = message
                    .get("exitCode")
                    .and_then(Value::as_i64)
                    .map(|code| code as i32);
                let cancelled = message.get("cancelled").and_then(Value::as_bool).unwrap_or(false);
                let truncated = message.get("truncated").and_then(Value::as_bool).unwrap_or(false);
                let status = if cancelled { "killed" } else { "exited" };
                let stamp = timestamp(message);
                out.push(shell_note(
                    &id,
                    command,
                    output,
                    status,
                    exit,
                    cancelled,
                    truncated,
                    stamp,
                    Some(stamp),
                ));

            }
            _ => {
                let text = content_text(message);
                if !text.is_empty() {
                    out.push(Message::User { id, text: ProseText::settled(&text) });
                }
            }
        }
    }
    tools.clear();
    state.transcript.messages = out;
    state.transcript.session = state.session_id.clone();
    state.open_reply = None;
    state.enforce_budget();
    !state.transcript.messages.is_empty()
}

#[derive(Clone, Debug)]
struct ToolResult {
    text: String,
    is_error: bool,
    details: Value,
}

fn tool_results(messages: &[Value]) -> std::collections::HashMap<String, ToolResult> {
    let mut out = std::collections::HashMap::new();
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("toolResult") {
            continue;
        }
        let Some(id) = message
            .get("toolCallId")
            .or_else(|| message.get("tool_call_id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let is_error = message.get("isError").and_then(Value::as_bool).unwrap_or(false);
        let details = message.get("details").cloned().unwrap_or(Value::Null);
        out.insert(id.to_owned(), ToolResult { text: content_text(message), is_error, details });
    }
    out
}

/// Tool metadata in the shape the reused timeline reads: pi's `output` / `metadata.isError`
/// wrapper for ordinary tools, plus opencode-kit's `sessionID` / `status` for `subagent` calls.
fn tool_metadata(name: &str, output: &str, is_error: bool, details: Option<&Value>) -> Value {
    if crate::subagents::is_subagent_tool(name) {
        crate::subagents::result_metadata(name, output, is_error, details)
    } else {
        serde_json::json!({
            "output": output,
            "metadata": { "isError": is_error },
        })
    }
}

/// A message's parts, by content index.
fn parts_of(message: &Value, tools: &std::collections::HashMap<String, ToolResult>) -> Parts {
    let mut out = Vec::new();
    match message.get("content") {
        Some(Value::String(text)) => out.push(Part::Text { text: ProseText::settled(text) }),
        Some(Value::Array(blocks)) => {
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => out.push(Part::Text {
                        text: ProseText::settled(block.get("text").and_then(Value::as_str).unwrap_or_default()),
                    }),
                    Some("thinking") => out.push(Part::Reasoning {
                        text: ReasoningText::settled(
                            block.get("thinking").and_then(Value::as_str).unwrap_or_default(),
                        ),
                        started: 0,
                        completed: OptTimestamp::NONE,
                    }),
                    Some("toolCall") => {
                        let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                        let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let status = match tools.get(id) {
                            None => ToolStatus::Running,
                            Some(result) if result.is_error => ToolStatus::Error,
                            Some(_) => ToolStatus::Completed,
                        };
                        let input = crate::subagents::adapt_input(
                            name,
                            &block.get("arguments").cloned().unwrap_or(Value::Null),
                        );
                        let metadata = match tools.get(id) {
                            Some(result) => tool_metadata(name, &result.text, result.is_error, Some(&result.details)),
                            None => Value::Null,
                        };
                        out.push(Part::tool(id, name, status, Vec::new(), ToolPayload::new(name, input, metadata)));
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    Parts::from_vec(out)
}

/// Metadata shape opencode-kit's shell tool summary reads for a composer `!` command
/// (`SessionShellMessage`).
fn shell_metadata(
    status: &str,
    exit: Option<i32>,
    cancelled: bool,
    truncated: bool,
    output: &str,
) -> Value {
    let mut meta = json!({
        "status": status,
        "truncated": truncated,
        "output": output,
        "opencode-kit.shellMessage": true,
    });
    if let Some(exit) = exit {
        meta["exit"] = json!(exit);
    }
    if cancelled {
        meta["cancelled"] = json!(true);
    }
    meta
}

#[allow(clippy::too_many_arguments)]
fn shell_note(
    id: &str,
    command: &str,
    output: &str,
    status: &str,
    exit: Option<i32>,
    cancelled: bool,
    truncated: bool,
    created: i64,
    completed: Option<i64>,
) -> Message {
    let running = status == "running";
    let tool_status = if running { ToolStatus::Running } else { ToolStatus::Completed };
    let mut step = Assistant {
        id: id.to_owned(),
        created,
        completed: completed.map(OptTimestamp::some).unwrap_or_default(),
        ..Assistant::default()
    };
    step.parts = vec![Part::tool(
        id,
        "shell",
        tool_status,
        Vec::new(),
        ToolPayload::new(
            "shell",
            json!({ "command": command }),
            shell_metadata(status, exit, cancelled, truncated, output),
        ),
    )]
    .into();
    Message::Note {
        id: id.to_owned(),
        text: format!("$ {command}"),
        failed: cancelled || status == "timeout" || exit.is_some_and(|code| code != 0),
        step: Box::new(step),
    }
}

/// Adds the shell row for a direct `!` command before pi has answered, so the grant itself is
/// visibly acknowledged even while the command is still running.
pub fn shell_started(state: &mut State, id: &str, command: &str) {
    let now = state.now_ms();
    state
        .transcript
        .messages
        .push(shell_note(id, command, "", "running", None, false, false, now, None));
    state.touch_rows();
}

fn apply_shell_delta(state: &mut State, id: &str, delta: &str) -> bool {
    if delta.is_empty() {
        return false;
    }
    let changed = state
        .with_tool_mut(id, |part| {
            let Part::Tool(tool) = part else {
                return false;
            };
            let input = tool.payload.input();
            let mut meta = tool.payload.metadata();
            match meta.get_mut("output") {
                Some(Value::String(out)) => out.push_str(delta),
                _ => meta["output"] = Value::String(delta.to_owned()),
            }
            meta["status"] = json!("running");
            meta["opencode-kit.shellMessage"] = json!(true);
            tool.payload = ToolPayload::new("shell", input, meta);
            true
        })
        .unwrap_or(false);
    if changed {
        state.touch_text();
    }
    changed
}

fn apply_shell_result(state: &mut State, id: &str, result: &response::BashResult) -> bool {
    let now = state.now_ms();
    let mut changed = false;
    for message in state.transcript.messages.iter_mut().rev() {
        let Message::Note { failed, step, .. } = message else {
            continue;
        };
        let mut hit = false;
        step.parts.update_each(|_, part| {
            if let Part::Tool(tool) = part
                && &*tool.id == id
            {
                let input = tool.payload.input();
                let previous = tool.payload.metadata().get("output").and_then(Value::as_str).unwrap_or("").to_owned();
                let output = if result.truncated && previous.len() > result.output.len() {
                    previous
                } else {
                    result.output.clone()
                };
                let status = if result.cancelled { "killed" } else { "exited" };
                tool.status = ToolStatus::Completed;
                tool.payload = ToolPayload::new(
                    "shell",
                    input,
                    shell_metadata(status, result.exit_code, result.cancelled, result.truncated, &output),
                );
                *failed = result.cancelled || result.exit_code.is_some_and(|code| code != 0);
                step.completed = OptTimestamp::some(now);
                hit = true;
                return true;
            }
            false
        });
        if hit {
            changed = true;
            break;
        }
    }
    if changed {
        state.touch_rows();
    }
    changed
}

fn apply_event(state: &mut State, event: &Event) -> bool {
    match event.kind() {
        EventKind::AgentStart => {
            state.streaming = true;
            // The context figure moves as soon as a turn starts; ask once, then again when it ends.
            request_stats(state);
            state.touch_chrome();
            true
        }
        EventKind::AgentSettled => {
            state.streaming = false;
            state.open_reply = None;
            request_stats(state);
            state.touch_chrome();
            true
        }
        // A low-level run ended, but retries/steering may still follow: keep the stream open.
        EventKind::AgentEnd => {
            // The turn may have edited files: refresh the Git panel once the run settles.
            if state.git_panel.open {
                state.git_panel.needs_refresh = true;
            }
            false
        }
        EventKind::MessageStart => {
            let Some(message) = event.message() else {
                return false;
            };
            if message.get("role").and_then(Value::as_str) != Some("assistant") {
                return false;
            }
            state.begin_assistant();
            true
        }
        EventKind::MessageUpdate => apply_assistant_update(state, event),
        EventKind::MessageEnd => {
            let Some(message) = event.message() else {
                return false;
            };
            apply_message_end(state, message)
        }
        EventKind::ToolExecutionStart => {
            let Some(id) = event.tool_call_id() else {
                return false;
            };
            let changed = state
                .with_tool_mut(id, |part| {
                    if let Part::Tool(tool) = part {
                        tool.status = ToolStatus::Running;
                    }
                })
                .is_some();
            if changed {
                state.touch_text();
            }
            changed
        }
        EventKind::ToolExecutionEnd => {
            let Some(id) = event.tool_call_id() else {
                return false;
            };
            let output = event.tool_result().map(result_text).unwrap_or_default();
            let details = event.tool_result().and_then(|r| r.get("details")).cloned().unwrap_or(Value::Null);
            let is_error = event.is_error();
            let name = event.str_field("toolName").unwrap_or("tool").to_owned();
            let changed = state
                .with_tool_mut(id, |part| {
                    let Part::Tool(tool) = part else {
                        return;
                    };
                    tool.status = if is_error { ToolStatus::Error } else { ToolStatus::Completed };
                    // Keep the call's input (the row's title reads it) and add what it returned.
                    let input = crate::subagents::adapt_input(&name, &tool.payload.input());
                    tool.payload = ToolPayload::new(
                        &name,
                        input,
                        tool_metadata(&name, &output, is_error, Some(&details)),
                    );
                })
                .is_some();
            if changed {
                state.touch_text();
            }
            changed
        }
        EventKind::CompactionStart => {
            // The transcript keeps a compaction as its own message, so the timeline draws the
            // divider/notice pair around it (`Message::Compaction`).
            let manual = event.str_field("reason") == Some("manual");
            let id = state.next_id();
            let created = state.now_ms();
            state.transcript.messages.push(Message::Compaction(Compaction {
                id: id.clone(),
                status: CompactionStatus::Running,
                manual,
                summary: String::new(),
                tokens: None,
                native: false,
                error: None,
                created,
            }));
            state.compaction = Some(id);
            // `compaction` now tracks the in-flight run; clear the pre-start RPC latch.
            crate::pi::mark_compact_requested(state, false);
            state.pi_is_compacting = true;
            state.touch_rows();
            state.touch_chrome();
            true
        }
        EventKind::CompactionEnd => {
            let aborted = event.get("aborted").and_then(serde_json::Value::as_bool).unwrap_or(false);
            let failure = event.str_field("errorMessage").map(str::to_owned);
            let result = event.get("result").cloned().unwrap_or(serde_json::Value::Null);
            let summary = result.get("summary").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
            let tokens = usage_of(&serde_json::json!({ "usage": result.get("usage") })).0;
            let status = if aborted || failure.is_some() {
                CompactionStatus::Failed
            } else {
                CompactionStatus::Completed
            };
            let failure_message = failure.clone();
            let error = failure.map(|message| ("compaction".to_owned(), message));

            // Clear the compacting flags unconditionally BEFORE looking up the transcript card:
            // an early `return` on a missing card used to leave compaction latched forever (which
            // would now block sending permanently).
            let active_id = state.compaction.take();
            crate::pi::mark_compact_requested(state, false);
            state.pi_is_compacting = false;

            let index = active_id
                .as_deref()
                .and_then(|id| state.transcript.messages.iter().position(|m| m.id() == id));
            if let Some(index) = index
                && let Some(Message::Compaction(compaction)) = state.transcript.messages.get_mut(index)
            {
                compaction.status = status;
                compaction.summary = summary;
                compaction.tokens = tokens;
                compaction.error = error;
            }
            if status == CompactionStatus::Completed {
                // Reflect the compacted context immediately: pi reports `percent: null` until the
                // next assistant turn, so seed from `estimatedTokensAfter` and reload messages.
                if let Some(after) = result.get("estimatedTokensAfter").and_then(serde_json::Value::as_u64) {
                    let stats = state.session_stats.get_or_insert_with(Default::default);
                    let window = stats.context_usage.as_ref().and_then(|c| c.context_window);
                    stats.context_usage = Some(response::ContextUsage {
                        tokens: Some(after),
                        context_window: window,
                        percent: window.filter(|w| *w > 0).map(|w| after as f64 * 100.0 / w as f64),
                    });
                    state.identity.context_percent = stats.context_usage.as_ref().and_then(|c| c.percent);
                }
                if let Some(sup) = state.supervisor.as_mut() {
                    sup.send("messages", &pi_protocol::Command::GetMessages);
                    sup.send("state", &pi_protocol::Command::GetState);
                }
                request_stats(state);
            } else if state.supervisor.is_some() {
                // Even on abort/failure reconcile `is_compacting` with pi's authoritative state.
                if let Some(sup) = state.supervisor.as_mut() {
                    sup.send("state", &pi_protocol::Command::GetState);
                }
            }
            if status == CompactionStatus::Failed
                && !aborted
                && let Some(message) = failure_message.as_deref()
            {
                state.note_fault(
                    format!("{}: {message}", crate::i18n::t("Compaction failed")),
                    None,
                );
            }
            state.touch_rows();
            state.touch_chrome();
            true
        }
        EventKind::AutoRetryStart => {
            // The tail shows the attempt and a countdown, so `at` is when it fires, not when it was
            // scheduled.
            let attempt = event.u64_field("attempt").unwrap_or(1) as u32;
            let delay = event.u64_field("delayMs").unwrap_or(0) as i64;
            let message = event.str_field("errorMessage").unwrap_or("retrying").to_owned();
            let at = state.now_ms() + delay;
            with_last_assistant(state, |assistant| {
                assistant.set_retry(Some(Retry { attempt, at, message }));
            })
        }
        EventKind::AutoRetryEnd => {
            let success = event.get("success").and_then(serde_json::Value::as_bool).unwrap_or(true);
            let final_error = event.str_field("finalError").map(str::to_owned);
            let changed = with_last_assistant(state, |assistant| {
                assistant.set_retry(None);
                if !success {
                    assistant.set_error(final_error.clone().or_else(|| {
                        Some("the model kept failing; retries stopped".to_owned())
                    }));
                }
            });
            if !success {
                let message = final_error
                    .unwrap_or_else(|| "the model kept failing; retries stopped".to_owned());
                state.note_fault(
                    format!("{}: {message}", crate::i18n::t("Model request failed")),
                    None,
                );
                true
            } else {
                changed
            }
        }
        EventKind::QueueUpdate => {
            let Some(queue) = event.queue_update() else {
                return false;
            };
            let changed = state.set_queue(queue);
            if changed {
                state.touch_chrome();
            }
            changed
        }
        EventKind::ThinkingLevelChanged => {
            let level = event.str_field("level").unwrap_or_default().to_owned();
            state.identity.thinking = Some(level.clone());
            if let Some(model) = state.current_model.as_mut() {
                model.variant = level;
            }
            state.touch_chrome();
            true
        }
        EventKind::SessionInfoChanged => {
            state.identity.session_name = event.str_field("name").map(str::to_owned);
            state.touch_chrome();
            true
        }
        EventKind::EntryAppended => {
            let Some(entry) = event.entry() else {
                return false;
            };
            let Some(todos) = crate::todos::parse_todo_entry(entry) else {
                return false;
            };
            let changed = state.todos != todos;
            state.todos = todos;
            if changed {
                state.touch_chrome();
            }
            changed
        }
        EventKind::BashExecutionUpdate => {
            let Some(id) = event.str_field("id") else {
                return false;
            };
            let delta = event.str_field("delta").unwrap_or("");
            apply_shell_delta(state, id, delta)
        }
        EventKind::ExtensionError => {
            let path = event.str_field("extensionPath").unwrap_or("extension");
            let hook = event.str_field("event").unwrap_or("handler");
            let error = event.error_text().unwrap_or("error");
            state.note_fault(
                format!("{} ({path} · {hook}): {error}", crate::i18n::t("Extension error")),
                None,
            );
            true
        }
        _ => false,
    }
}

fn apply_assistant_update(state: &mut State, event: &Event) -> bool {
    let Some(update) = event.assistant_update() else {
        return false;
    };
    let message = state.open_assistant();
    match update.kind {
        AssistantEventKind::TextDelta { content_index, delta } => {
            state.append_delta(message, content_index as usize, false, delta);
            true
        }
        AssistantEventKind::TextEnd { content_index, content } => {
            state.replace_block(message, content_index as usize, false, content);
            true
        }
        AssistantEventKind::ThinkingDelta { content_index, delta } => {
            state.append_delta(message, content_index as usize, true, delta);
            true
        }
        AssistantEventKind::ThinkingEnd { content_index, content } => {
            state.replace_block(message, content_index as usize, true, content);
            true
        }
        AssistantEventKind::ToolCallStart { content_index, id, tool_name } => {
            state.set_tool(
                message,
                content_index as usize,
                Part::tool(
                    id,
                    tool_name,
                    ToolStatus::Pending,
                    Vec::new(),
                    ToolPayload::new(tool_name, Value::Null, Value::Null),
                ),
            );
            true
        }
        // Argument deltas stream JSON text; `toolcall_end` carries the finished object, so the
        // part is filled from there rather than re-parsed on every fragment.
        AssistantEventKind::ToolCallDelta { .. } => false,
        AssistantEventKind::ToolCallEnd { content_index, tool_call } => {
            let id = tool_call.get("id").and_then(Value::as_str).unwrap_or_default();
            let name = tool_call.get("name").and_then(Value::as_str).unwrap_or("tool");
            let input = crate::subagents::adapt_input(
                name,
                &tool_call.get("arguments").cloned().unwrap_or(Value::Null),
            );
            state.set_tool(
                message,
                content_index as usize,
                Part::tool(id, name, ToolStatus::Pending, Vec::new(), ToolPayload::new(name, input, Value::Null)),
            );
            true
        }
        _ => false,
    }
}

/// `message_end` carries the authoritative message; rebuild from it.
fn apply_message_end(state: &mut State, message: &Value) -> bool {
    let role = message.get("role").and_then(Value::as_str).unwrap_or("assistant");
    match role {
        "toolResult" => false,
        "assistant" => {
            let index = state.open_assistant();
            let parts = parts_of(message, &std::collections::HashMap::new());
            let stamp = OptTimestamp::some(timestamp(message));
            let (tokens, cost) = usage_of(message);
            let model = state.current_model.clone();
            let (refusal, interruption) = step_outcome(message);
            if let Some(Message::Assistant(assistant)) = state.transcript.messages.get_mut(index) {
                assistant.parts = parts;
                assistant.completed = stamp;
                // A step that ended in an error has no content at all: without this the turn drew
                // nothing, which reads as "the client is broken" rather than "the model refused"
                // (`docs/pitfalls.md` #42).
                assistant.set_error(refusal);
                // An aborted step keeps its failure: `session_view::timeline::interrupted` reads
                // the kind and draws Interrupted instead of an error card.
                assistant.set_failure(interruption);
                // The footer reads these: without them a finished turn shows no tokens or cost.
                assistant.set_tokens(tokens);
                assistant.cost = cost;
                if assistant.model.is_none() {
                    assistant.model = model.map(std::sync::Arc::new);
                }
            }
            state.open_reply = None;
            state.touch_rows();
            true
        }
        "user" => {
            let raw_text = content_text(message);
            let (text, images) = pi_adapter::user_images_and_text(message, &raw_text);
            // An image-only prompt has no words at all.
            if text.is_empty() && images.is_empty() {
                return false;
            }
            let id = state.next_id();
            if !images.is_empty() {
                opencode_kit::model::set_user_files(&id, images);
            }
            state.transcript.messages.push(Message::User { id, text: ProseText::settled(&text) });
            // The first user message is what names a session in the sidebar, and it is written to
            // the session file right about now: ask for a rescan.
            state.sessions_dirty = true;
            state.touch_rows();
            true
        }
        "custom" => {
            let base_id = state.next_id();
            let msgs = custom_entry_messages(state, &base_id, message);
            if msgs.is_empty() {
                return false;
            }
            state.transcript.messages.extend(msgs);
            state.touch_rows();
            true
        }
        _ => false,
    }
}

/// Custom extension messages: `subagent-notify` keeps its notice cards, internal todo snapshots and
/// `display: false` entries stay hidden, plugin `AddCustomEntry` renderers draw a native hook card,
/// and other `display: true` custom messages surface as a titled Markdown card instead of vanishing.
fn custom_entry_messages(state: &State, base_id: &str, message: &Value) -> Vec<Message> {
    let Some(custom_type) = message.get("customType").and_then(Value::as_str) else {
        return Vec::new();
    };
    if custom_type == "subagent-notify" {
        return crate::subagents::notices_from_custom(base_id, message);
    }
    let display = message.get("display").and_then(Value::as_bool).unwrap_or(true);
    if custom_type == "pi-rune-todos" || !display {
        return Vec::new();
    }
    let text = content_text(message);
    let details = message.get("details").cloned().unwrap_or(Value::Null);
    let md = if crate::script_plugins::has_custom_entry_hook(state, custom_type) {
        crate::script_plugins::custom_entry_fence_markdown(custom_type, &text, &details)
    } else {
        let body = if text.trim().is_empty() { details.to_string() } else { text.clone() };
        if body.trim().is_empty() {
            return Vec::new();
        }
        format!("`{custom_type}`\n\n{body}")
    };
    let mut a = Assistant {
        id: base_id.to_owned(),
        created: timestamp(message),
        completed: OptTimestamp::some(timestamp(message)),
        ..Assistant::default()
    };
    a.parts = opencode_kit::model::Parts::from_vec(vec![Part::Text { text: ProseText::settled(&md) }]);
    vec![Message::Assistant(a)]
}

/// The visible text of a message whose content is a block list.
fn content_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| match block.get("type").and_then(Value::as_str) {
                Some("text") => block.get("text").and_then(Value::as_str),
                // An image is not text: it rides the row's attachment store instead.
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The text of a `tool_execution_end` result.
fn result_text(result: &Value) -> String {
    match result.get("content") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn timestamp(message: &Value) -> i64 {
    message.get("timestamp").and_then(Value::as_i64).unwrap_or(0)
}

fn apply_ui(state: &mut State, request: UiRequest) -> bool {
    if !request.method.is_dialog() {
        // Fire-and-forget methods: pi does not wait for an answer, but the user asked for these
        // words with `ctx.ui.*` — dropping them silently loses the extension's side of the story.
        use pi_protocol::ui::{NotifyLevel, UiBody};
        match request.body {
            UiBody::Notify { message, level } => match level {
                NotifyLevel::Info => state.note_said("pi", message),
                NotifyLevel::Warning => state.note_warning(message),
                // An error from an extension is a failure to look at, not a line to scroll past.
                NotifyLevel::Error => state.note_fault(message, None),
            },
            UiBody::Status { key, text } => {
                match text {
                    Some(text) if !text.trim().is_empty() => {
                        state.statuses.insert(key, text);
                    }
                    // `undefined` clears the entry for that key.
                    _ => {
                        state.statuses.remove(&key);
                    }
                }
                state.touch_chrome();
            }
            UiBody::Widget { key, lines, placement } => {
                if state.subagents.handle_widget(&key, lines.as_deref()) {
                    state.touch_chrome();
                    return true;
                }
                match lines.filter(|lines| !lines.is_empty()) {
                    Some(lines) => {
                        state.widgets.insert(key, crate::state::Widget { lines, placement });
                    }
                    None => {
                        state.widgets.remove(&key);
                    }
                }
                state.touch_chrome();
            }
            UiBody::Title { title } => {
                state.window_title = (!title.trim().is_empty()).then_some(title);
                state.touch_chrome();
            }
            UiBody::EditorText { text } => {
                // `pasteToEditor` lands here: the words are the user's to send, so they go in the
                // composer rather than anywhere automatic.
                state.composer = rune::TextEdit::new(text);
                state.pill_values.clear();
                state.touch_chrome();
            }
            // A dialog body on a fire-and-forget method: nothing to show, and nothing to answer.
            _ => return false,
        }
        return true;
    }
    let rich = crate::dialog::RichAsk::parse(&request);
    let notice = crate::dialog::notice_detail(&request);
    let dialog = Dialog {
        request,
        answer: rune::TextEdit::default(),
        typing: false,
        rich,
    };
    if state.dialog.is_some() {
        // One dialog is shown at a time. If another is on screen (parallel tool calls can ask for
        // permission together), hold this request in the queue and show it as soon as the current
        // one is answered; cancelling it would make the second tool fail for no reason.
        const MAX_PENDING_DIALOGS: usize = 8;
        if state.pending_dialogs.len() >= MAX_PENDING_DIALOGS {
            let id = dialog.request.id.clone();
            state.defer_cancel(id);
        } else {
            state.pending_dialogs.push_back(dialog);
        }
        state.touch_chrome();
        return true;
    }
    state.dialog = Some(dialog);
    state.permission_raw_open = false;
    state.menu_index = 0;
    if !state.in_background_poll {
        state.note_active_input(notice.0, &notice.1);
    }
    state.touch_chrome();
    true
}

// The picker's own effort chip is driven by `Model::variants`, whose type (`ModelVariants`) is
// not exported from `opencode-kit`, so a level cannot be published into the catalog. The chip is
// ours instead (`menu::Open::Levels`), and it sends the same `set_thinking_level` command.

/// Asks pi for the session's tokens, cost and context window (`get_session_stats`).
fn request_stats(state: &mut State) {
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.send("stats", &pi_protocol::Command::GetSessionStats);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn switch_remote_session_respects_cancelled_flag() {
        let mut state = State::default();
        crate::apply::history(&mut state, &[json!({"role":"user","content":"keep me on cancel"})]);
        let cancelled = json!({"type":"response","id":"swrem-1","command":"switch_session","success":true,"data":{"cancelled":true}});
        apply(&mut state, Record::Response(serde_json::from_value(cancelled).unwrap()));
        assert_eq!(state.transcript.messages.len(), 1, "cancelled switch keeps old transcript");
        let ok = json!({"type":"response","id":"swrem-2","command":"switch_session","success":true,"data":{"cancelled":false}});
        apply(&mut state, Record::Response(serde_json::from_value(ok).unwrap()));
        assert!(state.transcript.messages.is_empty(), "confirmed switch resets for new history");
        assert!(state.history_pending);
    }

    #[test]
    fn handoff_response_resets_transcript_and_consumes_kickoff() {
        let mut state = State::default();
        crate::apply::history(&mut state, &[json!({"role":"user","content":"old session words"})]);
        state.pending_handoff_kickoff = Some("kickoff text".into());
        let response = json!({
            "type": "response", "id": "handoff-1", "command": "new_session",
            "success": true, "data": {"cancelled": false}
        });
        assert!(apply(&mut state, Record::Response(serde_json::from_value(response).unwrap())));
        assert!(state.transcript.messages.is_empty());
        assert!(state.pending_handoff_kickoff.is_none());
        assert!(state.history_pending);
    }

    use super::*;
    use pi_protocol::event::Event;
    use serde_json::json;

    fn ev(value: Value) -> Record {
        let ty = value["type"].as_str().unwrap_or_default().to_owned();
        Record::Event(Event::new(ty, value))
    }

    fn text_of(state: &State, index: usize) -> String {
        let Message::Assistant(assistant) = &state.transcript.messages[index] else {
            let Message::User { text, .. } = &state.transcript.messages[index] else {
                return String::new();
            };
            return text.to_string();
        };
        let mut out = String::new();
        for part in assistant.parts.iter() {
            if let Part::Text { text } = part {
                out.push_str(&text.to_string());
            }
        }
        out
    }

    #[test]
    fn deltas_build_then_message_end_replaces() {
        let mut state = State::default();
        assert!(apply(&mut state, ev(json!({"type":"agent_start"}))));
        apply(&mut state, ev(json!({"type":"message_start","message":{"role":"assistant","content":[]}})));
        for delta in ["Hel", "lo"] {
            apply(&mut state, ev(json!({
                "type":"message_update",
                "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":delta}
            })));
        }
        assert_eq!(text_of(&state, 0), "Hello");

        // The authoritative end disagrees (a delta was lost): it must win.
        apply(&mut state, ev(json!({
            "type":"message_end",
            "message":{"role":"assistant","content":[{"type":"text","text":"Hello there"}]}
        })));
        assert_eq!(text_of(&state, 0), "Hello there");
        assert_eq!(state.transcript.messages.len(), 1, "no duplicate message");
        let Message::Assistant(assistant) = &state.transcript.messages[0] else { panic!() };
        assert!(assistant.completed.get().is_some(), "a finished reply says so");
    }

    #[test]
    fn content_index_orders_parts_not_arrival() {
        let mut state = State::default();
        apply(&mut state, ev(json!({"type":"agent_start"})));
        apply(&mut state, ev(json!({"type":"message_start","message":{"role":"assistant","content":[]}})));
        // Text for index 2 arrives before a tool call for index 1.
        apply(&mut state, ev(json!({
            "type":"message_update",
            "assistantMessageEvent":{"type":"text_delta","contentIndex":2,"delta":"after"}
        })));
        apply(&mut state, ev(json!({
            "type":"message_update",
            "assistantMessageEvent":{"type":"toolcall_end","contentIndex":1,
                "toolCall":{"id":"c1","name":"bash","arguments":{"command":"ls"}}}
        })));
        let Message::Assistant(assistant) = &state.transcript.messages[0] else { panic!() };
        let parts: Vec<&Part> = assistant.parts.iter().collect();
        assert_eq!(parts.len(), 3, "indexes 0..=2, with a padded slot");
        assert!(matches!(parts[0], Part::Text { .. }));
        assert!(matches!(parts[1], Part::Tool(_)));
        assert!(matches!(parts[2], Part::Text { .. }));
    }

    #[test]
    fn a_user_message_is_added_once_on_message_end() {
        let mut state = State::default();
        apply(&mut state, ev(json!({"type":"message_start","message":{"role":"user","content":"hi"}})));
        assert!(state.transcript.messages.is_empty(), "message_start must not add a user row");
        apply(&mut state, ev(json!({"type":"message_end","message":{"role":"user","content":"hi"}})));
        assert_eq!(state.transcript.messages.len(), 1);
        assert_eq!(text_of(&state, 0), "hi");
    }

    #[test]
    fn tool_results_fill_their_call() {
        let mut state = State::default();
        apply(&mut state, ev(json!({"type":"agent_start"})));
        apply(&mut state, ev(json!({"type":"message_start","message":{"role":"assistant","content":[]}})));
        apply(&mut state, ev(json!({
            "type":"message_update",
            "assistantMessageEvent":{"type":"toolcall_end","contentIndex":0,
                "toolCall":{"id":"c1","name":"bash","arguments":{"command":"ls -la"}}}
        })));
        apply(&mut state, ev(json!({
            "type":"tool_execution_start","toolCallId":"c1","toolName":"bash","args":{"command":"ls -la"}
        })));
        apply(&mut state, ev(json!({
            "type":"tool_execution_end","toolCallId":"c1","toolName":"bash",
            "result":{"content":[{"type":"text","text":"total 0"}]},"isError":false,"durationMs":7
        })));

        let tool = state
            .with_tool_mut("c1", |part| match part {
                Part::Tool(tool) => (tool.status.clone(), tool.payload.input()),
                _ => panic!("not a tool"),
            })
            .expect("the tool part");
        assert_eq!(tool.0, ToolStatus::Completed);
        assert_eq!(tool.1["command"], json!("ls -la"), "the input survives the result");
        assert_eq!(state.transcript.messages.len(), 1, "the toolResult is not a second row");
    }

    #[test]
    fn a_pasted_image_reaches_the_timeline_attachment_store() {
        // A one-pixel PNG, base64, as pi sends it.
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGP4DwABAQEAGnGZlwAAAABJRU5ErkJggg==";
        let mut state = State::default();
        apply(&mut state, ev(json!({
            "type":"message_end",
            "message":{
                "role":"user","timestamp":1,
                "content":[
                    {"type":"text","text":"这张图怎么改？"},
                    {"type":"image","data":PNG,"mimeType":"image/png"}
                ]
            }
        })));

        let Message::User { id, text } = &state.transcript.messages[0] else { panic!() };
        assert_eq!(text.to_string(), "这张图怎么改？");
        let files = opencode_kit::model::user_files(id);
        assert_eq!(files.len(), 1, "the row's picture is stored under its own id");
        assert_eq!(files[0].mime, "image/png");
        assert!(!files[0].bytes.is_empty());
    }

    #[test]
    fn history_keeps_one_copy_of_images_and_strips_pi_coordinate_hints() {
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGP4DwABAQEAGnGZlwAAAABJRU5ErkJggg==";
        let mut state = State::default();
        let messages = vec![json!({
            "role":"user","timestamp":1,
            "content":[
                {"type":"text","text":"重启了，车间还是变了\n\n[Image: original 2324x526, displayed at 2000x453. Multiply coordinates by 1.16 to map to original image.]"},
                {"type":"image","data":PNG,"mimeType":"image/png"}
            ]
        })];
        history(&mut state, &messages);
        let Message::User { id, text } = &state.transcript.messages[0] else { panic!() };
        assert_eq!(text.to_string(), "重启了，车间还是变了");
        assert_eq!(opencode_kit::model::user_files(id).len(), 1, "history must not add the image twice");
    }

    #[test]
    fn an_image_only_prompt_is_still_a_message() {
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGP4DwABAQEAGnGZlwAAAABJRU5ErkJggg==";
        let mut state = State::default();
        apply(&mut state, ev(json!({
            "type":"message_end",
            "message":{"role":"user","timestamp":1,
                       "content":[{"type":"image","data":PNG,"mimeType":"image/png"}]}
        })));
        assert_eq!(state.transcript.messages.len(), 1, "a picture alone is a row");
        let Message::User { id, .. } = &state.transcript.messages[0] else { panic!() };
        assert_eq!(opencode_kit::model::user_files(id).len(), 1);
    }

    #[test]
    fn a_finished_step_carries_its_tokens_and_cost() {
        let mut state = State::default();
        apply(&mut state, ev(json!({"type":"agent_start"})));
        apply(&mut state, ev(json!({"type":"message_start","message":{"role":"assistant","content":[]}})));
        apply(&mut state, ev(json!({
            "type":"message_end",
            "message":{
                "role":"assistant","timestamp":20,
                "content":[{"type":"text","text":"done"}],
                "usage":{
                    "input":1200,"output":340,"cacheRead":900,"cacheWrite":10,"reasoning":120,
                    "totalTokens":1550,
                    "cost":{"input":0.0036,"output":0.0051,"cacheRead":0.0002,"cacheWrite":0.0001,"total":0.009}
                }
            }
        })));

        let Message::Assistant(assistant) = &state.transcript.messages[0] else { panic!() };
        let tokens = assistant.tokens().expect("the step reports usage");
        assert_eq!((tokens.input, tokens.output, tokens.cache_read), (1200, 340, 900));
        assert!((assistant.cost - 0.009).abs() < 1e-9, "cost was {}", assistant.cost);
    }

    #[test]
    fn a_refused_step_carries_its_error_instead_of_rendering_nothing() {
        let mut state = State::default();
        apply(&mut state, ev(json!({"type":"agent_start"})));
        apply(&mut state, ev(json!({"type":"message_start","message":{"role":"assistant","content":[]}})));
        apply(&mut state, ev(json!({
            "type":"message_end",
            "message":{
                "role":"assistant","timestamp":20,"content":[],
                "stopReason":"error",
                "errorMessage":"429: insufficient_quota"
            }
        })));

        let Message::Assistant(assistant) = &state.transcript.messages[0] else { panic!() };
        assert_eq!(assistant.error(), Some("429: insufficient_quota"));
        assert!(assistant.parts.is_empty(), "a refused step has no content");
    }

    #[test]
    fn a_stopped_step_is_an_interruption_not_an_error() {
        let mut state = State::default();
        apply(&mut state, ev(json!({"type":"agent_start"})));
        apply(&mut state, ev(json!({"type":"message_start","message":{"role":"assistant","content":[]}})));
        apply(&mut state, ev(json!({
            "type":"message_end",
            "message":{"role":"assistant","timestamp":20,"content":[],"stopReason":"aborted"}
        })));

        let Message::Assistant(assistant) = &state.transcript.messages[0] else { panic!() };
        let failure = assistant.failure().expect("a failure kind marks the stop");
        assert!(
            session_view::timeline::interrupted(&failure.kind),
            "the timeline draws Interrupted only for an abort/interrupt kind, got {:?}",
            failure.kind
        );
        assert!(assistant.error().is_none(), "a stop is not a refusal");
    }

    #[test]
    fn a_scheduled_retry_shows_on_the_step_and_clears_when_it_succeeds() {
        let mut state = State::default();
        apply(&mut state, ev(json!({"type":"agent_start"})));
        apply(&mut state, ev(json!({"type":"message_start","message":{"role":"assistant","content":[]}})));
        apply(&mut state, ev(json!({
            "type":"auto_retry_start","attempt":2,"maxAttempts":3,"delayMs":2000,
            "errorMessage":"529 overloaded"
        })));

        let Message::Assistant(assistant) = &state.transcript.messages[0] else { panic!() };
        let retry = assistant.retry().expect("the step is waiting to retry");
        assert_eq!(retry.attempt, 2);
        assert_eq!(retry.message, "529 overloaded");
        assert!(retry.at > state.now_ms() - 2_000, "the countdown targets the retry");

        apply(&mut state, ev(json!({"type":"auto_retry_end","success":true,"attempt":2})));
        let Message::Assistant(assistant) = &state.transcript.messages[0] else { panic!() };
        assert!(assistant.retry().is_none(), "a successful retry clears the row");
    }

    #[test]
    fn a_retry_that_gives_up_becomes_the_error() {
        let mut state = State::default();
        apply(&mut state, ev(json!({"type":"agent_start"})));
        apply(&mut state, ev(json!({"type":"message_start","message":{"role":"assistant","content":[]}})));
        apply(&mut state, ev(json!({
            "type":"auto_retry_end","success":false,"attempt":3,"finalError":"401 invalid api key"
        })));

        let Message::Assistant(assistant) = &state.transcript.messages[0] else { panic!() };
        assert_eq!(assistant.error(), Some("401 invalid api key"));
        assert!(assistant.retry().is_none());
    }

    #[test]
    fn a_compaction_becomes_a_message_that_settles_with_its_summary() {
        let mut state = State::default();
        apply(&mut state, ev(json!({"type":"agent_start"})));
        apply(&mut state, ev(json!({"type":"compaction_start","reason":"threshold"})));

        let Message::Compaction(compaction) = state.transcript.messages.last().expect("a row") else {
            panic!("expected a compaction message")
        };
        assert_eq!(compaction.status, CompactionStatus::Running);
        assert!(!compaction.manual, "`threshold` is automatic");
        assert_eq!(state.compaction.as_deref(), Some(compaction.id.as_str()));

        apply(&mut state, ev(json!({
            "type":"compaction_end","reason":"threshold",
            "result":{
                "summary":"Summary of conversation...",
                "tokensBefore":150000,"estimatedTokensAfter":32000,
                "usage":{"input":32000,"output":1200,"cacheRead":0,"cacheWrite":0,"totalTokens":33200}
            },
            "aborted":false,"willRetry":false
        })));

        let Message::Compaction(compaction) = state.transcript.messages.last().expect("the row") else {
            panic!()
        };
        assert_eq!(compaction.status, CompactionStatus::Completed);
        assert_eq!(compaction.summary, "Summary of conversation...");
        assert!(compaction.tokens.is_some(), "the compaction's own usage is kept");
        assert!(state.compaction.is_none(), "the flight marker clears");
    }

    #[test]
    fn direct_shell_commands_become_shell_notes_with_streamed_output() {
        let mut state = State::default();
        shell_started(&mut state, "bash-1", "echo hello");
        assert!(matches!(state.transcript.messages.last(), Some(Message::Note { failed: false, .. })));
        apply(&mut state, ev(json!({"type":"bash_execution_update","id":"bash-1","delta":"hello\n"})));
        let response = serde_json::from_value::<Response>(json!({
            "id":"bash-1","type":"response","command":"bash","success":true,
            "data":{"output":"hello\n","exitCode":0,"cancelled":false,"truncated":false}
        })).unwrap();
        assert!(apply(&mut state, Record::Response(response)));
        let Some(Message::Note { failed, step, .. }) = state.transcript.messages.last() else {
            panic!("shell note");
        };
        assert!(!failed);
        assert!(step.completed.is_some());
        let Some(Part::Tool(tool)) = step.parts.first() else { panic!("shell tool part") };
        assert_eq!(tool.status, ToolStatus::Completed);
        let meta = tool.payload.metadata();
        assert_eq!(meta.get("output").and_then(Value::as_str), Some("hello\n"));
        assert_eq!(meta.get("status").and_then(Value::as_str), Some("exited"));
    }

    #[test]
    fn failed_and_history_shell_commands_keep_their_state() {
        let mut state = State::default();
        shell_started(&mut state, "bash-2", "false");
        let response = serde_json::from_value::<Response>(json!({
            "id":"bash-2","type":"response","command":"bash","success":true,
            "data":{"output":"blocked\n","exitCode":1,"cancelled":false,"truncated":false}
        })).unwrap();
        apply(&mut state, Record::Response(response));
        let Some(Message::Note { failed, .. }) = state.transcript.messages.last() else { panic!() };
        assert!(failed);

        let mut state = State::default();
        history(&mut state, &[json!({
            "role":"bashExecution","command":"ls","output":"a.txt\n","exitCode":0,
            "cancelled":false,"truncated":false,"timestamp":1234
        })]);
        let Some(Message::Note { failed, text, step, .. }) = state.transcript.messages.last() else { panic!() };
        assert!(!failed);
        assert_eq!(text, "$ ls");
        assert!(step.completed.is_some());
    }

    #[test]
    fn a_failed_compaction_keeps_its_reason() {
        let mut state = State::default();
        apply(&mut state, ev(json!({"type":"compaction_start","reason":"manual"})));
        apply(&mut state, ev(json!({
            "type":"compaction_end","reason":"manual","aborted":false,
            "errorMessage":"context length exceeded"
        })));
        let Message::Compaction(compaction) = state.transcript.messages.last().expect("the row") else {
            panic!()
        };
        assert_eq!(compaction.status, CompactionStatus::Failed);
        assert_eq!(
            compaction.error.as_ref().map(|(_, m)| m.as_str()),
            Some("context length exceeded")
        );
    }

    #[test]
    fn agent_settled_closes_the_stream() {
        let mut state = State::default();
        apply(&mut state, ev(json!({"type":"agent_start"})));
        assert!(state.streaming);
        apply(&mut state, ev(json!({"type":"agent_settled","aborted":false})));
        assert!(!state.streaming);
        assert!(state.open_reply.is_none());
    }

    #[test]
    fn queue_update_replaces_both_lists() {
        let mut state = State::default();
        assert!(apply(&mut state, ev(json!({"type":"queue_update","steering":["a"],"followUp":[]}))));
        assert_eq!(state.queue.steering, vec!["a"]);
        assert!(!apply(&mut state, ev(json!({"type":"queue_update","steering":["a"],"followUp":[]}))));
        assert!(apply(&mut state, ev(json!({"type":"queue_update","steering":[],"followUp":[]}))));
        assert!(state.queue.is_empty());
    }

    #[test]
    fn a_second_dialog_is_queued_and_shown_after_the_first_is_answered() {
        let mut state = State::default();
        let first = json!({"type":"extension_ui_request","id":"u1","method":"confirm","title":"A","message":""});
        apply(&mut state, Record::ExtensionUi(UiRequest::from_value(&first).unwrap()));
        let second = json!({"type":"extension_ui_request","id":"u2","method":"confirm","title":"B","message":""});
        apply(&mut state, Record::ExtensionUi(UiRequest::from_value(&second).unwrap()));

        assert_eq!(state.dialog.as_ref().map(|d| d.request.id.as_str()), Some("u1"));
        assert!(state.pending_cancels.is_empty(), "the second request must not be cancelled");
        assert!(state.faults.is_empty(), "queueing is not an error");
        assert_eq!(state.pending_dialogs.len(), 1);
        let (id, reply) = crate::dialog::take_answer(&mut state, crate::dialog::Answer::Cancelled).unwrap();
        assert_eq!(id, "u1");
        assert_eq!(reply, crate::dialog::Reply::Cancelled);
        assert_eq!(state.dialog.as_ref().map(|d| d.request.id.as_str()), Some("u2"));
        assert!(state.pending_dialogs.is_empty());
    }

    #[test]
    fn tearing_down_a_session_cancels_queued_dialogs_too() {
        let mut state = State::default();
        for (id, title) in [("u1", "A"), ("u2", "B"), ("u3", "C")] {
            let req = json!({"type":"extension_ui_request","id":id,"method":"confirm","title":title,"message":""});
            apply(&mut state, Record::ExtensionUi(UiRequest::from_value(&req).unwrap()));
        }
        assert_eq!(state.pending_dialogs.len(), 2);
        state.defer_cancel_quietly();
        assert!(state.dialog.is_none());
        assert!(state.pending_dialogs.is_empty());
        assert_eq!(state.pending_cancels, vec!["u1".to_owned(), "u2".to_owned(), "u3".to_owned()]);
    }

    #[test]
    fn fire_and_forget_requests_show_without_blocking() {
        // No dialog is opened (the extension is not waiting), but the words do reach the screen.
        let mut state = State::default();
        let notify = json!({"type":"extension_ui_request","id":"u3","method":"notify","message":"hi"});
        assert!(apply(&mut state, Record::ExtensionUi(UiRequest::from_value(&notify).unwrap())));
        assert!(state.dialog.is_none(), "nothing to answer");
        assert!(state.pending_cancels.is_empty(), "and no `cancelled` reply is owed");
        assert!(state.toasts.current().is_some());
    }

    #[test]
    fn get_state_fills_the_header() {
        let mut state = State::default();
        let response = serde_json::from_value::<Response>(json!({
            "id":"state-1","type":"response","command":"get_state","success":true,
            "data":{"model":{"id":"m","provider":"p","name":"M"},"thinkingLevel":"high",
                    "isStreaming":false,"sessionId":"abc"}
        }))
        .unwrap();
        assert!(apply(&mut state, Record::Response(response)));
        assert_eq!(state.identity.model.as_deref(), Some("M"));
        assert_eq!(state.identity.thinking.as_deref(), Some("high"));
        assert_eq!(state.identity.session_id.as_deref(), Some("abc"));
    }

    #[test]
    fn get_state_loads_todos_from_the_session_file_without_a_huge_entry_list() {
        let dir = std::env::temp_dir().join(format!("pi-rune-apply-todos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.jsonl");
        let body = [
            json!({"type":"session","version":3,"id":"s"}),
            json!({"type":"custom","id":"a","parentId":null,"customType":"pi-rune-todos","data":{"revision":7,"items":[{"id":"1","content":"resume me","status":"in_progress"}]}}),
            json!({"type":"message","id":"b","parentId":"a","message":{"role":"user","content":"hi"}}),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n") + "\n";
        std::fs::write(&path, body).unwrap();
        let mut state = State::default();
        let response = serde_json::from_value::<Response>(json!({
            "id":"state-1","type":"response","command":"get_state","success":true,
            "data":{"sessionId":"s","sessionFile":path.display().to_string(),"isStreaming":false}
        })).unwrap();
        assert!(apply(&mut state, Record::Response(response)));
        assert_eq!(state.todos.revision, 7);
        assert_eq!(state.todos.items[0].content, "resume me");
        assert_eq!(state.todos.items[0].status, crate::todos::TodoStatus::InProgress);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_extension_notification_becomes_a_notice() {
        // `ctx.ui.notify` was dropped on the floor before: the extension said something the user
        // never saw.
        let mut state = State::default();
        assert!(apply(
            &mut state,
            Record::ExtensionUi(ui("notify", json!({"method":"notify","message":"Tests are green"})))
        ));
        assert!(state.toasts.current().is_some(), "a notice was shown");

        // An error is a failure, not a line to scroll past: it also lands in the fault record.
        let mut state = State::default();
        apply(
            &mut state,
            Record::ExtensionUi(ui(
                "notify",
                json!({"method":"notify","message":"Command blocked","notifyType":"error"}),
            )),
        );
        assert!(state.faults.iter().any(|fault| fault.message.contains("blocked")));
    }

    #[test]
    fn subagent_widgets_are_parsed_instead_of_rendered_as_raw_text() {
        let mut state = State::default();
        let snapshot = json!({
            "kind":"pi-subagents.async-status-snapshot","version":1,"runs":[{
                "id":"run-1","kind":"workflow","label":"delegate","state":"running","startedAt":10,
                "children":[{"id":"task-1","kind":"step","label":"frontend","state":"running","agent":"delegate"}]
            }]
        });
        let line = format!("PI_SUBAGENT_ASYNC_JSON:{}", snapshot);
        assert!(apply(&mut state, Record::ExtensionUi(ui("setWidget", json!({
            "method":"setWidget","widgetKey":"subagent-async","widgetLines":[line]
        })))));
        assert!(state.widgets.is_empty(), "the raw widget must not be shown");
        assert_eq!(state.subagents.active_count(&state.transcript), 1);
        assert!(state.subagents.is_busy());
        // Inspect replies are host-ignored, never shown either.
        assert!(apply(&mut state, Record::ExtensionUi(ui("setWidget", json!({
            "method":"setWidget","widgetKey":"subagent-inspect",
            "widgetLines":["PI_SUBAGENT_INSPECT_JSON:{\"kind\":\"pi-subagents.inspect-reply\"}"]
        })))));
        assert!(state.widgets.is_empty());
        // Clearing the widget ends the live capsule.
        assert!(apply(&mut state, Record::ExtensionUi(ui("setWidget", json!({
            "method":"setWidget","widgetKey":"subagent-async"
        })))));
        assert!(!state.subagents.is_busy());
        assert!(state.subagents.snapshot.is_none());
    }

    #[test]
    fn subagent_tool_results_carry_async_id_and_custom_messages_become_notices() {
        let mut state = State::default();
        let messages = vec![
            json!({"role":"assistant","content":[{"type":"toolCall","id":"c1","name":"subagent","arguments":{
                "workflow":"parallel","args":{"tasks":[{"agent":"delegate","label":"frontend","task":"read"}]}
            }}]}),
            json!({"role":"toolResult","toolCallId":"c1","toolName":"subagent","isError":false,
                   "content":[{"type":"text","text":"Run fan-out"}],
                   "details":{"mode":"workflow","runId":"run-1","asyncId":"run-1"}}),
            json!({"role":"custom","customType":"subagent-notify","content":"Background task failed",
                   "display":false,"details":{"runs":[{"agent":"workflow","status":"failed","runId":"run-1"}]}}),
        ];
        history(&mut state, &messages);
        let has_async = state.transcript.messages.iter().any(|m| match m {
            Message::Assistant(a) => a.parts.iter().any(|p| match p {
                Part::Tool(t) => t.payload.metadata().get("sessionID").and_then(Value::as_str) == Some("run-1")
                    && t.payload.input().get("agent").and_then(Value::as_str) == Some("delegate"),
                _ => false,
            }),
            _ => false,
        });
        assert!(has_async, "history must preserve the subagent async id and input");
        assert!(state.transcript.messages.iter().any(|m| matches!(m, Message::Notice(_))), "completion report became a notice row");

        // Live message_end for a custom message follows the same path.
        let mut live = State::default();
        assert!(apply(&mut live, ev(json!({
            "type":"message_end",
            "message":{"role":"custom","customType":"subagent-notify","content":"done","display":true,
                       "details":{"runs":[{"agent":"delegate","status":"completed","runId":"run-2"}]}}
        }))));
        assert!(live.transcript.messages.iter().any(|m| matches!(m, Message::Notice(_))));
    }

    #[test]
    fn status_and_widget_entries_set_and_clear_by_key() {
        let mut state = State::default();
        apply(&mut state, Record::ExtensionUi(ui("setStatus", json!({
            "method":"setStatus","statusKey":"ext","statusText":"Turn 3 running..."
        }))));
        assert_eq!(state.statuses.get("ext").map(String::as_str), Some("Turn 3 running..."));
        // Omitting the text clears that key only.
        apply(&mut state, Record::ExtensionUi(ui("setStatus", json!({
            "method":"setStatus","statusKey":"ext"
        }))));
        assert!(state.statuses.is_empty());

        apply(&mut state, Record::ExtensionUi(ui("setWidget", json!({
            "method":"setWidget","widgetKey":"w","widgetLines":["one","two"],
            "widgetPlacement":"belowEditor"
        }))));
        let widget = state.widgets.get("w").expect("the widget");
        assert_eq!(widget.lines, ["one", "two"]);
        assert_eq!(widget.placement, pi_protocol::ui::WidgetPlacement::BelowEditor);
        apply(&mut state, Record::ExtensionUi(ui("setWidget", json!({
            "method":"setWidget","widgetKey":"w"
        }))));
        assert!(state.widgets.is_empty(), "a widget with no lines is cleared");
    }

    #[test]
    fn a_title_and_an_editor_text_land_where_the_user_can_see_them() {
        let mut state = State::default();
        apply(&mut state, Record::ExtensionUi(ui("setTitle", json!({
            "method":"setTitle","title":"pi - my project"
        }))));
        assert_eq!(state.window_title.as_deref(), Some("pi - my project"));

        apply(&mut state, Record::ExtensionUi(ui("set_editor_text", json!({
            "method":"set_editor_text","text":"a prefilled prompt"
        }))));
        assert_eq!(state.composer.text.as_str(), "a prefilled prompt");
    }

    /// An `extension_ui_request` record with an id, for the tests above.
    fn ui(method: &str, body: Value) -> pi_protocol::ui::UiRequest {
        let mut value = body;
        value["type"] = json!("extension_ui_request");
        value["id"] = json!(format!("t-{method}"));
        pi_protocol::ui::UiRequest::from_value(&value).expect("a routable request")
    }

    #[test]
    fn a_prompt_marks_the_sidebar_for_a_rescan() {
        // The first user message is what names the session in the sidebar, and pi writes it to the
        // session file as the message ends.
        let mut state = State::default();
        state.sessions_dirty = false;
        let ev = Event::new(
            "message_end".to_owned(),
            json!({"type":"message_end","message":{"role":"user","content":"hello"}}),
        );
        assert!(apply(&mut state, Record::Event(ev)));
        assert!(state.sessions_dirty, "a prompt is a reason to re-scan the list");
    }

    #[test]
    fn a_new_session_answer_clears_the_old_transcript_and_asks_again() {
        // pi answers `new_session` **after** any query sent beside it, so the client must wait for
        // this response before asking for state and messages — and must not clear the transcript
        // before it (an extension may still cancel the switch).
        let mut state = State::default();
        state.history_pending = false;
        crate::apply::history(&mut state, &[json!({"role":"user","content":"old words","timestamp":1})]);
        assert!(!state.transcript.messages.is_empty());

        let response = json!({
            "type": "response", "id": "new-1", "command": "new_session",
            "success": true, "data": {"cancelled": false}
        });
        assert!(apply(&mut state, Record::Response(serde_json::from_value(response).expect("a response"))));
        assert!(state.transcript.messages.is_empty(), "the old session is forgotten");
        assert!(state.history_pending, "and the new one's history is on its way");
        assert!(state.identity.session_id.is_none(), "identity is re-read");
    }

    #[test]
    fn an_export_opens_a_notice_whose_buttons_name_the_file() {
        // The notice is the reference's own toast, and its buttons are the point: the path is one
        // press from the file, not something the user has to retype.
        let mut state = State::default();
        let response = json!({
            "type": "response", "id": "export-1", "command": "export_html",
            "success": true, "data": {"path": "/tmp/session.html"}
        });
        assert!(apply(&mut state, Record::Response(serde_json::from_value(response).expect("a response"))));
        let entry = state.toasts.current().expect("a notice");
        assert_eq!(entry.buttons.len(), 2, "Open and Show in folder");
        assert_eq!(entry.description.as_deref(), Some("/tmp/session.html"));
        assert_eq!(
            entry.buttons[0].action,
            crate::state::Notice::Open("/tmp/session.html".into())
        );
        assert_eq!(
            entry.buttons[1].action,
            crate::state::Notice::Reveal("/tmp/session.html".into())
        );
        assert!(entry.buttons[1].secondary, "revealing is the quieter of the two");
    }

    #[test]
    fn history_builds_rows_from_a_page() {
        let mut state = State::default();
        let messages = vec![
            json!({"role":"user","content":"what is in src?","timestamp":1}),
            json!({"role":"assistant","timestamp":2,"content":[
                {"type":"text","text":"Two files."},
                {"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"ls src"}}
            ]}),
            json!({"role":"toolResult","toolCallId":"c1","timestamp":3,
                   "content":[{"type":"text","text":"main.rs"}],"isError":false}),
        ];
        assert!(history(&mut state, &messages));
        assert_eq!(state.transcript.messages.len(), 2, "the tool result is folded in");
        let Message::Assistant(assistant) = &state.transcript.messages[1] else { panic!() };
        let status = assistant.parts.iter().find_map(|p| match p {
            Part::Tool(tool) => Some(tool.status.clone()),
            _ => None,
        });
        assert_eq!(status, Some(ToolStatus::Completed));
    }

    #[test]
    fn a_cleared_queue_gives_its_words_back_and_stops_the_run() {
        let mut state = State::default();
        state.composer = rune::TextEdit::new("draft");
        let response = serde_json::from_value::<Response>(json!({
            "id":"clear-1","type":"response","command":"clear_queue","success":true,
            "data":{"steering":["stop and check the logs"],"followUp":["then summarise"]}
        }))
        .unwrap();
        assert!(apply(&mut state, Record::Response(response)));
        assert_eq!(
            state.composer.text,
            "draft\nstop and check the logs\nthen summarise",
            "Esc must not lose the queued words, and must not clobber an existing draft"
        );
    }

    #[test]
    fn a_cleared_empty_queue_still_clears_local_queue_and_aborts() {
        let mut state = State::default();
        state.queue = pi_protocol::event::QueueUpdate {
            steering: vec!["raced item".into()],
            follow_up: Vec::new(),
        };
        let response = serde_json::from_value::<Response>(json!({
            "id":"clear-2","type":"response","command":"clear_queue","success":true,
            "data":{"steering":[],"followUp":[]}
        }))
        .unwrap();
        assert!(apply(&mut state, Record::Response(response)));
        assert!(state.queue.is_empty(), "local queue strip cleared from response");
        assert!(state.composer.text.is_empty(), "no words appended when response empty");
    }

    #[test]
    fn ui_clear_queue_response_neither_aborts_into_draft_nor_edits_composer() {
        let mut state = State::default();
        state.composer = rune::TextEdit::new("user is typing this");
        state.queue = pi_protocol::event::QueueUpdate {
            steering: vec!["queued steer".into()],
            follow_up: vec!["queued follow".into()],
        };
        let response = serde_json::from_value::<Response>(json!({
            "id":"clear_ui-7","type":"response","command":"clear_queue","success":true,
            "data":{"steering":["queued steer"],"followUp":["queued follow"]}
        }))
        .unwrap();
        assert!(apply(&mut state, Record::Response(response)));
        assert_eq!(state.composer.text, "user is typing this", "Clear button must not mix queue words into draft");
        assert!(state.queue.is_empty(), "queue strip cleared");
    }

    #[test]
    fn rejected_queued_prompt_restores_draft_and_attachments() {
        let mut state = State::default();
        state.composer = rune::TextEdit::new("/ext-task run it");
        state.remember_prompt_draft("follow_up-42");
        state.composer = rune::TextEdit::default(); // cleared optimistically on send
        let response = serde_json::from_value::<Response>(json!({
            "id":"follow_up-42","type":"response","command":"follow_up","success":false,
            "error":"Extension commands are not allowed"
        }))
        .unwrap();
        assert!(apply(&mut state, Record::Response(response)));
        assert_eq!(state.composer.text, "/ext-task run it", "rejected prompt draft restored");

        // If user has already started typing another draft, merge rather than clobber.
        state.composer = rune::TextEdit::new("second prompt");
        state.remember_prompt_draft("steer-43");
        state.composer = rune::TextEdit::new("already typing");
        let response2 = serde_json::from_value::<Response>(json!({
            "id":"steer-43","type":"response","command":"steer","success":false,
            "error":"rejected"
        }))
        .unwrap();
        assert!(apply(&mut state, Record::Response(response2)));
        assert_eq!(state.composer.text, "second prompt\nalready typing");
    }

    #[test]
    fn a_model_switch_preserves_the_level_and_refreshes_levels_from_state() {
        let mut state = State::default();
        state.identity.thinking = Some("high".into());
        state.thinking_levels = ["off", "low", "high", "max"].iter().map(|s| s.to_string()).collect();
        let switched = serde_json::from_value::<Response>(json!({
            "type":"response","id":"set_model-1","command":"set_model","success":true,
            "data":{"id":"b","provider":"p","name":"Model B","reasoning":true}
        }))
        .unwrap();
        assert!(apply(&mut state, Record::Response(switched)));
        let model = state.current_model.as_ref().expect("model");
        assert_eq!(model.id, "b");
        assert_eq!(model.variant, "high", "the current level is kept until pi reports the clamp");
        assert_eq!(state.identity.model.as_deref(), Some("Model B"));

        let state_response = serde_json::from_value::<Response>(json!({
            "type":"response","id":"state-1","command":"get_state","success":true,
            "data":{"model":{"id":"b","provider":"p","name":"Model B"},"thinkingLevel":"minimal",
                    "isStreaming":false,"isCompacting":false}
        }))
        .unwrap();
        assert!(apply(&mut state, Record::Response(state_response)));
        assert_eq!(state.identity.thinking.as_deref(), Some("minimal"));
        let levels = serde_json::from_value::<Response>(json!({
            "type":"response","id":"levels-1","command":"get_available_thinking_levels",
            "success":true,"data":{"levels":["off","minimal","high"]}
        }))
        .unwrap();
        assert!(apply(&mut state, Record::Response(levels)));
        assert_eq!(state.thinking_levels, vec!["off", "minimal", "high"]);
    }

    #[test]
    fn exceptions_and_permission_dialogs_produce_notifications() {
        let mut state = State::default();
        state.prefs.notices = true;
        state.prefs.desktop_notifications = false;
        state.prefs.notification_sound = false;
        state.window_focused = false;
        state.window_title = Some("Active".into());
        assert!(apply(
            &mut state,
            ev(json!({
                "type": "extension_error",
                "extensionPath": "/p/ext.ts",
                "event": "tool_call",
                "error": "boom"
            }))
        ));
        assert!(state.faults.iter().any(|fault| fault.message.contains("Extension error") && fault.message.contains("boom")));
        let toast = state.toasts.current().expect("extension error toast");
        assert!(toast.title.contains("Extension error") && toast.title.contains("boom"), "{}", toast.title);

        let mut state = State::default();
        state.prefs.notices = true;
        state.prefs.desktop_notifications = false;
        state.prefs.notification_sound = false;
        state.window_focused = false;
        assert!(apply(
            &mut state,
            ev(json!({
                "type": "auto_retry_end",
                "success": false,
                "attempt": 3,
                "finalError": "provider overloaded"
            }))
        ));
        assert!(state.faults.iter().any(|fault| fault.message.contains("Model request failed") && fault.message.contains("provider overloaded")));

        let mut state = State::default();
        state.prefs.notices = true;
        state.prefs.desktop_notifications = false;
        state.prefs.notification_sound = false;
        state.window_focused = false;
        apply(&mut state, ev(json!({"type": "compaction_start", "reason": "threshold"})));
        assert!(apply(
            &mut state,
            ev(json!({
                "type": "compaction_end",
                "reason": "threshold",
                "aborted": false,
                "errorMessage": "context summarizer failed"
            }))
        ));
        assert!(state.faults.iter().any(|fault| fault.message.contains("Compaction failed") && fault.message.contains("context summarizer failed")));

        let mut state = State::default();
        state.prefs.notices = true;
        state.prefs.desktop_notifications = false;
        state.prefs.notification_sound = false;
        state.window_focused = false;
        state.window_title = Some("Active".into());
        let permission = serde_json::json!({
            "kind": "shell",
            "command": "rm -rf build",
            "workspace": "/ws"
        });
        let request = UiRequest::from_value(&json!({
            "type": "extension_ui_request",
            "id": "perm-1",
            "method": "select",
            "title": format!("Allow shell command?\n{}\n{}", crate::dialog::PERMISSION_TITLE, permission),
            "options": ["Deny", "Allow once", "Allow for this session", "Always allow"]
        }))
        .expect("permission request");
        assert!(apply(&mut state, Record::ExtensionUi(request)));
        let toast = state.toasts.current().expect("permission toast");
        assert_eq!(toast.title, "Permission needed");
        let desc = toast.description.clone().unwrap_or_default();
        assert!(desc.contains("Allow shell command?") && desc.contains("rm -rf build"), "{desc}");
    }

    #[test]
    fn history_keeps_user_messages_beyond_the_old_two_thousand_row_cap() {
        let mut messages = Vec::new();
        for i in 0..1_200 {
            messages.push(json!({
                "role": "user",
                "content": format!("prompt {i}"),
                "timestamp": i * 2
            }));
            messages.push(json!({
                "role": "assistant",
                "content": [{"type": "text", "text": format!("reply {i}")}],
                "timestamp": i * 2 + 1
            }));
        }
        let mut state = State::default();
        assert!(crate::apply::history(&mut state, &messages));
        assert_eq!(state.transcript.messages.len(), 2_400, "long history must not drop old rows");
        assert_eq!(state.evicted, 0);
        let first_user = state.transcript.messages.first().expect("first row");
        assert!(matches!(first_user, Message::User { text, .. } if text.with_str(|s| s == "prompt 0")));
        let prompt_count = state
            .transcript
            .messages
            .iter()
            .filter(|message| matches!(message, Message::User { .. }))
            .count();
        assert_eq!(prompt_count, 1_200, "every user prompt is kept");
    }

    #[test]
    fn a_failed_command_becomes_a_fault() {
        let mut state = State::default();
        let response = serde_json::from_value::<Response>(json!({
            "id":"prompt-2","type":"response","command":"prompt","success":false,
            "error":"Model not found"
        }))
        .unwrap();
        assert!(apply(&mut state, Record::Response(response)));
        assert!(state.faults[0].message.contains("Model not found"));
    }
    #[test]
    fn prompt_disposition_handled_refreshes_instead_of_waiting_for_agent_settled() {
        let mut state = State::default();
        assert!(!state.history_pending);
        let handled = serde_json::from_value::<Response>(json!({
            "type":"response","id":"prompt-1","command":"prompt","success":true,
            "data":{"disposition":"handled"}
        })).unwrap();
        assert!(apply_response(&mut state, handled));
        assert!(state.history_pending, "handled prompt triggers transcript refresh");

        state.history_pending = false;
        let started = serde_json::from_value::<Response>(json!({
            "type":"response","id":"prompt-2","command":"prompt","success":true,
            "data":{"disposition":"started"}
        })).unwrap();
        assert!(!apply_response(&mut state, started));
        assert!(!state.history_pending);

        let queued_mode = serde_json::from_value::<Response>(json!({
            "type":"response","id":"steer_mode-1","command":"set_steering_mode","success":true
        })).unwrap();
        assert!(apply_response(&mut state, queued_mode));

        // get_state carries steeringMode / followUpMode into identity.
        let st = serde_json::from_value::<Response>(json!({
            "type":"response","id":"state-9","command":"get_state","success":true,
            "data":{"steeringMode":"all","followUpMode":"one-at-a-time","isStreaming":false,"isCompacting":false}
        })).unwrap();
        apply_response(&mut state, st);
        assert_eq!(state.identity.steering_mode, "all");
        assert_eq!(state.identity.follow_up_mode, "one-at-a-time");
    }


    #[test]
    fn history_recovers_deleted_clipboard_path_images_from_read_tool_results() {
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGP4DwABAQEAGnGZlwAAAABJRU5ErkJggg==";
        let missing_path = "/tmp/pi-clipboard-missing-test-777.png";
        let messages = vec![
            json!({"role":"user","timestamp":1,"content":[{"type":"text","text":format!("{missing_path}\n看下这个截图问题")}]}),
            json!({"role":"assistant","timestamp":2,"content":[{"type":"toolCall","id":"read-1","name":"read","arguments":{"path":missing_path}}]}),
            json!({"role":"toolResult","toolCallId":"read-1","timestamp":3,"content":[{"type":"text","text":"Read image file [image/png]"},{"type":"image","data":PNG,"mimeType":"image/png"}]}),
        ];
        let mut state = State::default();
        assert!(history(&mut state, &messages));
        let Message::User { id, text } = &state.transcript.messages[0] else { panic!() };
        assert_eq!(text.to_string(), "看下这个截图问题", "deleted tmp path line stripped once image recovered");
        let files = opencode_kit::model::user_files(id);
        assert_eq!(files.len(), 1, "recovered image attachment stored for user bubble");
        assert_eq!(files[0].mime, "image/png");
        assert_eq!(&files[0].bytes[..8], b"\x89PNG\r\n\x1a\n");
    }
}


#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod custom_entry_display_tests {
    #[test]
    fn display_true_custom_entries_become_cards_and_hidden_ones_stay_out() {
        let mut state = crate::state::State::default();
        let msgs = vec![
            serde_json::json!({"role":"custom","type":"custom","id":"c1","customType":"my-ext","display":true,"content":"Extension card body"}),
            serde_json::json!({"role":"custom","type":"custom","id":"c2","customType":"secret","display":false,"content":"hidden"}),
            serde_json::json!({"role":"custom","type":"custom","id":"c3","customType":"pi-rune-todos","content":"{}"}),
        ];
        assert!(super::history(&mut state, &msgs));
        assert_eq!(state.transcript.messages.len(), 1, "only display:true non-internal custom entry rendered");
        let opencode_kit::model::Message::Assistant(a) = &state.transcript.messages[0] else { panic!("expected assistant card") };
        let opencode_kit::model::Part::Text { text } = a.parts.first().unwrap() else { panic!("text part") };
        assert!(text.to_string().contains("Extension card body"));
    }
}
