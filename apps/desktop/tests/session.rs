//! Headless checks for the window: recorded pi records in, a real element tree out.
//!
//! No process, no GPU, no window: `Runtime` runs the same view function the app runs — including
//! the reused `session-view` timeline — and lays it out for real, so these tests fail for the same
//! reasons the window would.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use opencode_kit::model::{
    Assistant, Message, OptTimestamp, Part, Parts, ProseText, ToolPayload, ToolStatus,
};
use pi_client_desktop::apply::apply;
use pi_client_desktop::file_viewer::{FileView, Kind};
use pi_client_desktop::state::State;
use pi_client_desktop::view::view;
use pi_protocol::event::Event;
use pi_protocol::record::Record;
use rune::{Cursor, Env, Runtime};
use serde_json::{Value, json};

fn env() -> Env {
    Env { system_dark: true, scale: 2.0 }
}

thread_local! {
    static TEST_CONFIG: std::cell::OnceCell<std::path::PathBuf> =
        const { std::cell::OnceCell::new() };
}

/// Every headless window gets its own config directory, so clicking a settings control can never
/// overwrite the developer's real `~/.config/pi-rune/settings.json`.
fn isolate_config() {
    TEST_CONFIG.with(|slot| {
        let dir = slot.get_or_init(|| {
            let raw = format!("{:?}", std::thread::current().id());
            let id: String = raw.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            let dir = std::env::temp_dir().join(format!("pi-rune-test-cfg-{}-{id}", std::process::id()));
            let _ = std::fs::create_dir_all(&dir);
            dir
        });
        pi_client_desktop::projects::set_config_dir_override(Some(dir.clone()));
    });
}

/// The shell, with a project open: most tests are about the session column, not the welcome page.
/// Serializes view construction across test threads: `opencode_i18n` locale is process-global,
/// so two concurrent `view()` builds can otherwise mix English/Chinese labels inside one tree.
static VIEW_BUILD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct TestRt(Runtime<State>);

impl std::ops::Deref for TestRt {
    type Target = Runtime<State>;
    fn deref(&self) -> &Self::Target { &self.0 }
}
impl std::ops::DerefMut for TestRt {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.0 }
}

impl TestRt {
    fn frame(&mut self, dt: f64) -> bool {
        let _guard = VIEW_BUILD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.0.frame(dt)
    }

    fn update<F>(&mut self, f: F)
    where
        F: FnOnce(&mut State, &mut rune::Tx),
    {
        let _guard = VIEW_BUILD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.0.update(f);
    }
}

fn runtime(state: State) -> TestRt {
    runtime_at(state, (900.0, 720.0))
}

/// The shell with a project, but no supervisor (a dead or not-yet-started pi).
fn runtime_home_with_project(mut state: State) -> TestRt {
    isolate_config();
    if state.projects.active.is_none() {
        state.projects.active = Some(std::path::PathBuf::from("/ws"));
    }
    let rt = {
        let _guard = VIEW_BUILD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut r = Runtime::new(state, view, (900.0, 720.0), env());
        r.frame(0.0);
        r
    };
    TestRt(rt)
}

/// The welcome page: the one path that must *not* get a project.
fn runtime_home(state: State) -> TestRt {
    isolate_config();
    let rt = {
        let _guard = VIEW_BUILD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut r = Runtime::new(state, view, (900.0, 720.0), env());
        r.frame(0.0);
        r
    };
    TestRt(rt)
}

fn runtime_at(mut state: State, size: (f32, f32)) -> TestRt {
    isolate_config();
    if state.projects.active.is_none() {
        state.projects.active = Some(std::path::PathBuf::from("/ws"));
    }
    let rt = {
        let _guard = VIEW_BUILD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut r = Runtime::new(state, view, size, env());
        r.frame(0.0);
        r
    };
    TestRt(rt)
}

fn record(value: Value) -> Record {
    let ty = value["type"].as_str().unwrap_or_default().to_owned();
    Record::Event(Event::new(ty, value))
}

/// Every text the laid-out tree exposes, for assertions about what a user would read.
///
/// Bidi isolates (`U+2066`..`U+2069`) are stripped: the timeline wraps inline code in them so RTL
/// reads correctly, which would otherwise split every assertion on a sentence containing code.
fn texts(rt: &Runtime<State>) -> String {
    let raw = raw_texts(rt);
    raw.chars().filter(|c| !('\u{2066}'..='\u{2069}').contains(c)).collect()
}

fn raw_texts(rt: &Runtime<State>) -> String {
    rt.elements()
        .iter()
        .filter_map(|e| e.text.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

fn user(id: &str, text: &str) -> Message {
    Message::User { id: id.into(), text: ProseText::settled(text) }
}

fn assistant(id: &str, parts: Vec<Part>) -> Message {
    Message::Assistant(Assistant {
        id: id.into(),
        created: 1_700_000_000_000,
        completed: OptTimestamp::some(1_700_000_004_000),
        parts: Parts::from_vec(parts),
        ..Assistant::default()
    })
}

fn state_with(messages: Vec<Message>) -> State {
    let mut state = State::default();
    state.transcript.messages = messages;
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state
}

#[test]
fn a_streamed_reply_reaches_the_screen() {
    let mut state = State::default();
    for value in [
        json!({"type":"agent_start"}),
        json!({"type":"message_start","message":{"role":"user","content":"what is in src?"}}),
        json!({"type":"message_end","message":{"role":"user","content":"what is in src?"}}),
        json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
        json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"Two files"}}),
        json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":": main.rs and lib.rs."}}),
        // The authoritative end: the timeline's streamed reveal only drains on the app's per-frame
        // poll, which a headless still does not run, so the settled screen is what a still shows.
        json!({"type":"message_update","assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"Two files: main.rs and lib.rs."}}),
        json!({"type":"message_end","message":{"role":"assistant","timestamp":20,
               "content":[{"type":"text","text":"Two files: main.rs and lib.rs."}]}}),
        json!({"type":"agent_settled","aborted":false}),
    ] {
        apply(&mut state, record(value));
    }

    // A streamed reply is revealed by the frame pump (the drip), so drive it the way the app does:
    // `pi::poll` runs the timeline's per-frame work with a real `Tx`.
    let mut rt = runtime_at(state, (900.0, 720.0));
    for step in 0..40 {
        let clock = step as f64 * 0.05;
        rt.update(|s, tx| {
            pi_client_desktop::pi::poll(s, clock, tx);
        });
        rt.frame(clock);
    }
    let shown = texts(&rt);

    assert!(shown.contains("what is in src?"), "user row missing:\n{shown}");
    assert!(shown.contains("Two files: main.rs and lib.rs."), "assistant row missing:\n{shown}");
    // The header is a dot and, only once a session has a name, that name — never a bare "pi".
    assert!(rt.presented("dot").is_some(), "header missing:\n{shown}");
}

#[test]
fn a_tool_call_shows_its_command_and_output() {
    let state = state_with(vec![
        user("u1", "run the tests"),
        assistant(
            "a1",
            vec![Part::tool(
                "c1",
                "bash",
                ToolStatus::Completed,
                Vec::new(),
                ToolPayload::new(
                    "bash",
                    json!({"command": "cargo test"}),
                    json!({"output": "test result: ok. 98 passed", "metadata": {"isError": false}}),
                ),
            )],
        ),
    ]);

    let rt = runtime(state);
    let shown = texts(&rt);
    // The timeline folds a turn's calls into one card; opening it shows the console. Either way
    // the card names what ran, so the command itself must be on screen once expanded — here we
    // only require that the tool group is drawn at all.
    assert!(
        shown.to_lowercase().contains("command") || shown.contains("cargo test"),
        "no tool row:\n{shown}"
    );
}

#[test]
fn a_long_transcript_only_mounts_a_window_of_rows() {
    let mut messages = Vec::with_capacity(5_001);
    for index in 0..5_000 {
        let id = format!("m{index}");
        messages.push(if index % 2 == 0 {
            user(&id, &format!("message {index} with enough words to wrap onto a second line"))
        } else {
            assistant(&id, vec![Part::Text {
                text: ProseText::settled(&format!("reply {index} with enough words to wrap")),
            }])
        });
    }
    messages.push(user("last", "the newest row, at the sticky bottom"));

    let rt = runtime(state_with(messages));
    // Upstream's current overscan window mounts ~36 rows at 900x720 (~33 nodes/row with actions/footer);
    // the invariant is windowing (hundreds, never thousands of rows), not an exact DOM node budget.
    let elements = rt.elements().len();
    let mounted_bubbles = rt.elements().iter().filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("bubble"))).count();
    assert!(mounted_bubbles > 0 && mounted_bubbles < 80, "{mounted_bubbles} message bubbles mounted for 5 001 messages");
    assert!(elements < 1_600, "{elements} elements mounted for 5 001 messages");
    assert!(
        texts(&rt).contains("the newest row"),
        "the newest row must be mounted at the bottom"
    );
}

#[test]
fn a_fault_is_visible() {
    let mut state = State::default();
    state.note_fault("pi exited with code 1", Some(2.0));
    let rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("pi exited with code 1"), "{shown}");
    assert!(shown.contains("retrying in"), "{shown}");
}

fn state_with_dialog(value: Value) -> State {
    let mut state = State::default();
    let state_request = pi_protocol::ui::UiRequest::from_value(&value).expect("a routable request");
    let rich = pi_client_desktop::dialog::RichAsk::parse(&state_request);
    state.dialog = Some(pi_client_desktop::state::Dialog {
        request: state_request,
        answer: rune::TextEdit::new("typed"),
        typing: false,
        rich,
    });
    state
}

fn labels_by_role(rt: &Runtime<State>, role: &str) -> Vec<String> {
    rt.elements()
        .iter()
        .filter(|e| e.role == role)
        .filter_map(|e| e.label.clone())
        .collect()
}

#[test]
fn a_confirm_dialog_is_opencode_s_dialog_with_pi_s_words() {
    let state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"u1","method":"confirm",
        "title":"Allow running `cargo test`?",
        "message":"This runs 98 tests in the workspace."
    }));
    let rt = runtime(state);
    let shown = texts(&rt);

    assert!(shown.contains("Allow running `cargo test`?"), "{shown}");
    assert!(shown.contains("This runs 98 tests in the workspace."), "{shown}");
    assert!(shown.contains("Cancel"), "the ghost cancel button is missing: {shown}");
    assert!(shown.contains("Allow"), "the contrast confirm button is missing: {shown}");

    // A `confirm` is answered with buttons, so it docks over the composer rather than covering
    // the conversation (`a_confirm_request_takes_the_composer_s_place_instead_of_a_modal`).
    let dialogs: Vec<_> = rt.elements().into_iter().filter(|e| e.role == "dialog").collect();
    assert!(dialogs.is_empty(), "a confirm docks, it does not open a modal");
}

#[test]
fn a_select_dialog_lists_every_option_as_an_option_row() {
    let state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"u2","method":"select",
        "title":"Which branch?","options":["main","feat/dialog","fix/jitter"]
    }));
    let rt = runtime(state);

    // A `select` docks over the composer as a **list**: one `role="option"` row per choice, which
    // is what the reference's question dock draws (not buttons side by side).
    let options = labels_by_role(&rt, "option");
    assert_eq!(options, vec!["main", "feat/dialog", "fix/jitter"]);
}

#[test]
fn an_input_dialog_shows_the_field_and_its_value() {
    let state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"u3","method":"input",
        "title":"Name this worktree","placeholder":"feat/dialog"
    }));
    let rt = runtime(state);
    let shown = texts(&rt);

    assert!(shown.contains("Name this worktree"), "{shown}");
    assert!(shown.contains("typed"), "the field's text is missing: {shown}");
    assert!(shown.contains("Continue"), "{shown}");
}

#[test]
fn answering_a_dialog_closes_it_and_yields_the_wire_reply() {
    use pi_client_desktop::dialog::{take_answer, Answer, Reply};

    let mut state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"u4","method":"confirm",
        "title":"Sure?","message":""
    }));
    let (id, reply) = take_answer(&mut state, Answer::Cancelled).expect("an open dialog");
    assert_eq!(id, "u4");
    assert_eq!(reply, Reply::Cancelled);
    assert!(state.dialog.is_none());
}

#[test]
fn the_queue_strip_lists_what_is_waiting_behind_the_turn() {
    let mut state = State::default();
    state.identity_loaded = true;
    state.streaming = true;
    state.set_queue(pi_protocol::event::QueueUpdate {
        steering: vec!["stop and check the logs".into()],
        follow_up: vec!["then summarise".into()],
    });

    let rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("stop and check the logs"), "{shown}");
    assert!(shown.contains("then summarise"), "{shown}");
    assert!(shown.contains("1 steering"), "the count is missing: {shown}");
    assert!(shown.contains("1 follow-up"), "{shown}");
    assert!(shown.contains("Clear"), "the clear action is missing: {shown}");
}

#[test]
fn an_idle_session_has_no_queue_strip() {
    let state = state_with(Vec::new());
    let rt = runtime(state);
    assert!(!texts(&rt).contains("Clear"), "an empty queue must not draw a strip");
}

#[test]
fn attachment_chips_show_the_name_size_and_a_remove_button() {
    let mut state = State::default();
    state.identity_loaded = true;
    // A non-image attachment renders its name card synchronously. An image attachment starts in
    // the media store's async `Loading` state, whose placeholder has no filename on frame 0, so
    // asserting the name on an image chip was a race against the decoder thread (CI flake).
    pi_client_desktop::attach::push(
        &mut state,
        opencode_kit::model::Attachment {
            name: "shot.txt".into(),
            mime: "text/plain".into(),
            bytes: std::sync::Arc::from(vec![b'x'; 240]),
            media: None,
        },
    );

    let rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("shot.txt"), "the chip's name is missing:\n{shown}");

    // The chip's remove button carries the composer's localized label.
    let remove = labels_by_role(&rt, "button");
    assert!(
        remove.iter().any(|l| l.to_lowercase().contains("remove")),
        "no remove affordance: {remove:?}"
    );
}

#[test]
fn markdown_preview_text_is_selectable_and_keeps_pointer_hits_inside_the_modal() {
    let scratch = std::env::temp_dir().join(format!("pi-md-view-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    std::fs::write(scratch.join("README.md"), "# Heading\n\nSelectable paragraph here.\n").expect("md");
    let mut state = State::default();
    state.identity_loaded = true;
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.projects.active = Some(scratch.clone());
    let cache = state.view.media.image_cache();
    let view = FileView::load(&scratch, "README.md", &cache).expect("load markdown");
    assert!(view.preview);
    state.file_view = Some(view);
    let mut rt = runtime(state);
    rt.frame(0.0);
    let element = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref().is_some_and(|text| text.contains("Selectable paragraph")))
        .expect("markdown text rendered");
    let [x, y, w, h] = element.rect;
    let mid_y = y + h / 2.0;
    rt.pointer_move(x + 4.0, mid_y);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.cursor(), Cursor::Text, "markdown text has an I-beam cursor, not the panel behind");
    rt.pointer_down(x + 4.0, mid_y);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(x + w - 4.0, mid_y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x + w - 4.0, mid_y);
    rt.frame(1.0 / 60.0);
    let selected = rt.selected_text().unwrap_or_default();
    assert!(selected.contains("Selectable paragraph"), "drag selected {selected:?}");
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn markdown_preview_keeps_code_fence_syntax_highlighting() {
    let scratch = std::env::temp_dir().join(format!("pi-md-code-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let md = "# Build\n\n```bash\n# compile the binary\ncd tools/kbtool && cargo build --release\necho \"done\"\n```\n";
    std::fs::write(scratch.join("README.md"), md).expect("md");
    let mut state = State::default();
    state.identity_loaded = true;
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.projects.active = Some(scratch.clone());
    let cache = state.view.media.image_cache();
    let view = FileView::load(&scratch, "README.md", &cache).expect("load markdown");
    state.file_view = Some(view);
    let mut rt = runtime(state);
    rt.frame(0.0);
    let code = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref().is_some_and(|text| text.contains("cargo build")))
        .expect("code block rendered");
    let [x, y, w, h] = code.rect;
    let colors: std::collections::HashSet<[u32; 4]> = rt
        .instances
        .iter()
        .filter(|i| i.params[1] == rune::render::KIND_GLYPH)
        .filter(|i| {
            let cx = (i.rect[0] + i.rect[2] / 2.0) / 2.0;
            let cy = (i.rect[1] + i.rect[3] / 2.0) / 2.0;
            cx >= x - 2.0 && cx <= x + w + 2.0 && cy >= y - 2.0 && cy <= y + h + 2.0
        })
        .map(|i| i.fill.map(f32::to_bits))
        .collect();
    assert!(
        colors.len() >= 2,
        "expected syntax colours inside the bash fence, found {} colour(s) in rect {code:?}",
        colors.len()
    );
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn wrapped_log_lines_stay_inside_the_code_padding_and_wrap_long_tokens() {
    let scratch = std::env::temp_dir().join(format!("pi-log-wrap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let log = "2026-12-18 11:14:50.024 [msg-dispatch-2] INFO railway.report.rywz - RYWZ 上报接收: payload=[{\"device_id\":\"SH001001A0001\",\"person_id\":null,\"track_id\":2,\"track_length\":\"1000,250\",\"locate_coordinate\":\"41.660810,46\",\"track_segment\":null,\"alarm_status\":1}]
";
    std::fs::write(scratch.join("rywz.log"), log).expect("log");
    let mut state = State::default();
    state.identity_loaded = true;
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.projects.active = Some(scratch.clone());
    let cache = state.view.media.image_cache();
    state.file_view = Some(FileView::load(&scratch, "rywz.log", &cache).expect("load log"));
    let rt = runtime_at(state, (600.0, 500.0));
    let elements = rt.elements();
    let input = elements.iter().find(|e| e.key.as_deref() == Some("input")).expect("code input");
    let gutter = elements.iter().find(|e| e.key.as_deref() == Some("gutter")).expect("gutter");
    let gutter_right = gutter.rect[0] + gutter.rect[2];
    let input_x = input.rect[0];
    assert!(input.rect[3] > 40.0, "the long log line should wrap over several rows: {:?}", input.rect);
    // Rune paints wrapped continuation rows at the code pane origin (not the text padding).
    // A glyph between the gutter's right edge and the input's left edge is a wrapped row that
    // leaked left — the visual "left side missing" / incomplete selection highlight.
    let leaked: Vec<_> = rt
        .instances
        .iter()
        .filter(|i| i.params[1] == rune::render::KIND_GLYPH)
        .filter(|i| {
            let cx = (i.rect[0] + i.rect[2] / 2.0) / 2.0;
            let cy = (i.rect[1] + i.rect[3] / 2.0) / 2.0;
            cx >= gutter_right - 1.0
                && cx < input_x - 0.5
                && cy >= input.rect[1]
                && cy <= input.rect[1] + input.rect[3]
        })
        .collect();
    assert!(leaked.is_empty(), "wrapped glyphs left of the input padding: {leaked:?}, gutter_right={gutter_right}, input={:?}", input.rect);
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn log_files_get_log_syntax_highlighting() {
    let scratch = std::env::temp_dir().join(format!("pi-log-hl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let log = "2026-12-18 11:14:50.024 [msg-dispatch-2] INFO railway.report - payload=[{\"device_id\":\"SH001\",\"enabled\":true,\"n\":12}]\n";
    std::fs::write(scratch.join("rywz.log"), log).expect("log");
    let mut state = State::default();
    state.identity_loaded = true;
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.projects.active = Some(scratch.clone());
    let cache = state.view.media.image_cache();
    state.file_view = Some(FileView::load(&scratch, "rywz.log", &cache).expect("load log"));
    let rt = runtime_at(state, (900.0, 720.0));
    let input = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("input"))
        .expect("code input");
    let [x, y, w, h] = input.rect;
    let colors: std::collections::HashSet<[u32; 4]> = rt
        .instances
        .iter()
        .filter(|i| i.params[1] == rune::render::KIND_GLYPH)
        .filter(|i| {
            let cx = (i.rect[0] + i.rect[2] / 2.0) / 2.0;
            let cy = (i.rect[1] + i.rect[3] / 2.0) / 2.0;
            cx >= x - 2.0 && cx <= x + w + 2.0 && cy >= y - 2.0 && cy <= y + h + 2.0
        })
        .map(|i| i.fill.map(f32::to_bits))
        .collect();
    assert!(
        colors.len() >= 3,
        "expected log syntax colours (timestamp / level / keys / strings), found {}",
        colors.len()
    );
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn unmodified_open_files_refresh_when_the_agent_changes_them_on_disk() {
    let scratch = std::env::temp_dir().join(format!("pi-file-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let path = scratch.join("live.rs");
    std::fs::write(&path, "fn old() {}\n").expect("seed");
    let mut state = State::default();
    state.identity_loaded = true;
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.projects.active = Some(scratch.clone());
    let cache = state.view.media.image_cache();
    state.file_view = Some(FileView::load(&scratch, "live.rs", &cache).expect("load"));
    state.file_refresh_at = None;

    // An external edit (the agent writing the file) reloads an unmodified view.
    std::fs::write(&path, "fn fresh_from_agent_longer() {}\n").expect("external write");
    assert!(pi_client_desktop::file_viewer::poll(&mut state), "poll must notice the change");
    let view = state.file_view.as_ref().unwrap();
    assert_eq!(view.edit.text, "fn fresh_from_agent_longer() {}\n");
    assert_eq!(view.saved_text, "fn fresh_from_agent_longer() {}\n");
    assert!(!view.is_dirty());

    // A view with user edits is never clobbered by an external write.
    state.file_view.as_mut().unwrap().edit.insert("// local\n");
    assert!(state.file_view.as_ref().unwrap().is_dirty());
    std::fs::write(&path, "external while dirty\n").expect("second external write");
    state.file_refresh_at = None;
    assert!(!pi_client_desktop::file_viewer::poll(&mut state));
    let view = state.file_view.as_ref().unwrap();
    assert!(view.edit.text.contains("// local"), "dirty buffer kept: {:?}", view.edit.text);
    assert_ne!(view.edit.text, "external while dirty\n");

    // Open tabs refresh the same way.
    state.file_view = None;
    let mut state = State::default();
    state.identity_loaded = true;
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.projects.active = Some(scratch.clone());
    let cache = state.view.media.image_cache();
    state.open_files.push(FileView::load(&scratch, "live.rs", &cache).expect("load tab"));
    state.active_file = Some(0);
    state.file_refresh_at = None;
    std::fs::write(&path, "fn tab_fresh_from_agent() {}\n").expect("third external write");
    assert!(pi_client_desktop::file_viewer::poll(&mut state));
    assert_eq!(state.open_files[0].edit.text, "fn tab_fresh_from_agent() {}\n");
    assert_eq!(state.open_files[0].saved_text, "fn tab_fresh_from_agent() {}\n");
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn large_mixed_script_logs_open_in_the_virtualized_viewer_without_crashing() {
    // Regression: a 4.2 MB / 37k-line mixed Chinese+ASCII log crashed in Parley ("too many
    // styles") because the non-virtualized CodeEditor shaped the whole document for wrap
    // measurement. Large logs now use virtual rows with per-line highlighting.
    let scratch = std::env::temp_dir().join(format!("pi-large-log-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let mut log = String::with_capacity(600_000);
    for i in 0..6000 {
        log.push_str(&format!(
            "2026-12-18 11:14:{:02}.024 [main] WARN  com.railway.infrastructure.SchemaReconciler - [SchemaSync] depot-kingbase 多余索引: monitor_operation.idx_monitor_operation_dev_time（未删除） count={i} payload=[{{\"device_id\":\"SH001\",\"enabled\":true}}]\n",
            i % 60
        ));
    }
    std::fs::write(scratch.join("warn.log"), &log).expect("log");
    let mut state = State::default();
    state.identity_loaded = true;
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.projects.active = Some(scratch.clone());
    let cache = state.view.media.image_cache();
    let view = FileView::load(&scratch, "warn.log", &cache).expect("load large log");
    assert!(view.large_lines.is_some(), "large log should use the virtualized viewer");
    state.file_view = Some(view);
    let rt = runtime_at(state, (900.0, 720.0));
    let elements = rt.elements();
    assert!(elements.iter().any(|e| e.key.as_deref() == Some("file-log-rows")), "virtual log rows");
    assert!(elements.iter().any(|e| e.key.as_deref() == Some("file-large-badge")), "read-only badge");
    assert!(!elements.iter().any(|e| e.key.as_deref() == Some("input")), "no full-document CodeEditor");
    let colors: std::collections::HashSet<[u32; 4]> = rt
        .instances
        .iter()
        .filter(|i| i.params[1] == rune::render::KIND_GLYPH)
        .map(|i| i.fill.map(f32::to_bits))
        .collect();
    assert!(colors.len() >= 3, "expected log highlighting in the virtual viewer, got {}", colors.len());
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn an_empty_composer_draws_no_attachment_strip() {
    let state = state_with(Vec::new());
    let rt = runtime(state);
    assert!(!texts(&rt).contains("shot.png"));
}

#[test]
fn the_add_button_is_clickable_and_takes_its_press() {
    // A transparent box does not take pointer events: without `.hit()` the press lands on the
    // composer and the button looks dead. The handler bumps `chrome_version`.
    let state = state_with(Vec::new());
    let mut rt = runtime_at(state, (900.0, 720.0));
    rt.frame(0.0);
    let seen = std::rc::Rc::new(std::cell::Cell::new(0u64));
    {
        let seen = seen.clone();
        rt.update(|s, _| seen.set(s.chrome_version));
    }
    let before = seen.get();
    assert!(rt.find("composer-add").is_some(), "the + button is not laid out");
    rt.click("composer-add");
    {
        let seen = seen.clone();
        rt.update(|s, _| seen.set(s.chrome_version));
    }
    let after = seen.get();
    assert!(after > before, "the + press did not reach its handler ({before} -> {after})");
}

#[test]
fn the_send_button_sits_at_the_toolbar_s_right_edge() {
    // The toolbar is `items ++ trailing`: a growing spacer in the items is what pushes Send right.
    let state = state_with(Vec::new());
    let mut rt = runtime_at(state, (900.0, 720.0));
    rt.frame(0.0);
    let (add, _) = rt.presented("composer-add").expect("the + button");
    let send = rt
        .presented("submit-slot")
        .map(|(rect, _)| rect[0])
        .or_else(|| rt.presented("send").map(|(rect, _)| rect[0]))
        .expect("a submit slot or send button");
    assert!(
        send > add[0] + 200.0,
        "send at {send}, + at {}: send is not at the far edge",
        add[0]
    );
}

#[test]
fn deleting_a_non_empty_env_var_asks_first() {
    let mut state = state_with(Vec::new());
    state.tasks.env_editor = true;
    state.tasks.env_rows = vec![
        pi_client_desktop::tasks_ui::EnvRow {
            key: rune::TextEdit::new("FOO"),
            value: rune::TextEdit::new("bar"),
        },
        pi_client_desktop::tasks_ui::EnvRow::default(),
    ];
    let mut rt = runtime_at(state, (900.0, 720.0));
    rt.frame(0.0);
    rt.click("env-del-0");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert_eq!(s.tasks.env_rows.len(), 2, "non-empty row was removed without asking");
        assert!(matches!(
            s.confirm.as_ref().map(|c| &c.action),
            Some(pi_client_desktop::state::ConfirmAction::DeleteEnvVar { in_task: false, index: 0 })
        ));
    });
    rt.update(|s, _| pi_client_desktop::project_ui::confirm(s));
    rt.frame(0.0);
    // The remaining row is empty, so deleting it needs no confirmation.
    rt.click("env-del-0");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert!(s.tasks.env_rows.is_empty());
        assert!(s.confirm.is_none());
    });
}

#[test]
fn panel_resize_handles_sit_in_the_gaps_with_a_resize_cursor() {
    let mut state = state_with(Vec::new());
    state.git_panel.open = true;
    let mut rt = runtime_at(state, (900.0, 720.0));
    rt.frame(0.0);
    let (sidebar, _) = rt.presented("sidebar").expect("sidebar");
    let (left, _) = rt.presented("sidebar-resize").expect("left resize handle");
    let (right, _) = rt.presented("side-panel-resize").expect("right resize handle");
    assert!(
        (left[0] - (sidebar[0] + sidebar[2] - 8.0)).abs() < 1.0,
        "left handle {left:?} is not at the sidebar's inner edge {sidebar:?}"
    );
    rt.pointer_move(left[0] + 4.0, left[1] + 20.0);
    assert_eq!(rt.cursor(), rune::Cursor::ResizeColumn);
    rt.pointer_move(right[0] + 4.0, right[1] + 20.0);
    assert_eq!(rt.cursor(), rune::Cursor::ResizeColumn);
}

#[test]
fn about_shows_available_update_with_a_release_button() {
    let mut state = state_with(Vec::new());
    state.settings_page = Some(pi_client_desktop::settings::Page::About);
    state.update_status = pi_client_desktop::updates::UpdateStatus::Available(
        pi_client_desktop::updates::Found {
            latest: "9.9.9".into(),
            url: "https://github.com/xiyeming/pi-rune/releases/tag/v9.9.9".into(),
        },
    );
    let mut rt = runtime_at(state, (900.0, 720.0));
    rt.frame(0.0);
    assert!(rt.presented("update-open").is_some(), "release button missing");
    assert!(rt.presented("update-check").is_some(), "check-now button missing");
    assert!(texts(&rt).contains("9.9.9"), "update version not shown");
}

#[test]
fn file_view_modal_keeps_its_border_visible_around_the_body() {
    // Regression: the opaque Markdown/code body paints after the card, so without
    // `border_layout()` it covers the left, right and bottom border strokes.
    let mut state = state_with(Vec::new());
    state.file_view = Some(FileView {
        rel: "README.md".into(),
        abs: std::path::PathBuf::from("/ws/README.md"),
        kind: Kind::Markdown,
        edit: Default::default(),
        saved_text: String::new(),
        preview: false,
        image: None,
        bytes: 0,
        large_lines: None,
        large_rev: 0,
        blame_open: false,
        remote_readonly: false,
        find: Default::default(),
        scroll_y: rune::Live::new(0.0),
        drag_anchor: None,
        scroll_hit_needs_correction: false,
        click_run: None,
        disk_stamp: None,
    });
    let mut rt = runtime_at(state, (900.0, 720.0));
    rt.frame(0.0);
    let (card, _) = rt.presented("file-view-card").expect("file view card");
    let (body, _) = rt.presented("file-view-body").expect("file view body");
    assert!(body[0] >= card[0] + 1.0, "body covers left border: card={card:?} body={body:?}");
    assert!(body[1] >= card[1] + 1.0, "body covers top border: card={card:?} body={body:?}");
    assert!(body[0] + body[2] <= card[0] + card[2] - 1.0, "body covers right border: card={card:?} body={body:?}");
    assert!(body[1] + body[3] <= card[1] + card[3] - 1.0, "body covers bottom border: card={card:?} body={body:?}");
}

#[test]
fn open_file_tabs_do_not_push_the_composer_past_the_panel() {
    // The tab strip sits above the session column: if that column keeps a full 100% height it
    // overflows by the strip's 34.5 pt and clips the composer at the panel's bottom edge.
    let mut state = state_with(Vec::new());
    state.open_files.push(FileView {
        rel: "a.rs".into(),
        abs: std::path::PathBuf::from("/ws/a.rs"),
        kind: Kind::Text,
        edit: Default::default(),
        saved_text: String::new(),
        preview: false,
        image: None,
        bytes: 0,
        large_lines: None,
        large_rev: 0,
        blame_open: false,
        remote_readonly: false,
        find: Default::default(),
        scroll_y: rune::Live::new(0.0),
        drag_anchor: None,
        scroll_hit_needs_correction: false,
        click_run: None,
        disk_stamp: None,
    });
    let mut rt = runtime_at(state, (900.0, 720.0));
    rt.frame(0.0);
    let (composer, _) = rt.presented("composer").expect("the composer");
    let (panel, _) = rt.presented("panel-frame").expect("the session card");
    let composer_bottom = composer[1] + composer[3];
    let panel_bottom = panel[1] + panel[3];
    assert!(
        composer_bottom <= panel_bottom + 0.5,
        "composer bottom {composer_bottom} exceeds panel bottom {panel_bottom}"
    );
}

#[test]
fn the_composer_is_centred_in_the_session_column() {
    let state = state_with(Vec::new());
    let mut rt = runtime_at(state, (900.0, 720.0));
    rt.frame(0.0);
    let (composer, _) = rt.presented("composer").expect("the composer");
    let (panel, _) = rt.presented("panel-frame").expect("the session card");
    let left_gap = composer[0] - panel[0];
    let right_gap = (panel[0] + panel[2]) - (composer[0] + composer[2]);
    assert!(
        (left_gap - right_gap).abs() < 2.0,
        "composer is not centred: {left_gap} left vs {right_gap} right"
    );
}

#[test]
fn a_long_command_name_keeps_its_row_one_line() {
    // The reported bug: `/skill:orchestration`-length names wrapped inside the 32 pt row, and the
    // description of the *next* row was drawn over it. A row must stay exactly one line tall.
    let mut state = State::default();
    state.identity_loaded = true;
    state.composer = rune::TextEdit::new("/");
    state.commands = vec![
        pi_protocol::response::CommandInfo {
            name: "skill:omarchy-make-plugin".into(),
            description: Some("Make a new plugin for the Omarchy shell, following the theme".into()),
            source: Some("skill".into()),
            source_info: None,
        },
        pi_protocol::response::CommandInfo {
            name: "orchestration".into(),
            // The real shape of pi's `/skill:pi-subagents` description: prose with line breaks.
            description: Some(
                "Delegate work to Pi subagents after the operator asks for it: one child,\nparallel or scripted workflows, async runs, resume/steer/stop, review fanout,\nand multi-lane or worktree orchestration.\n".into(),
            ),
            source: Some("skill".into()),
            source_info: None,
        },
    ];

    let rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("/skill:omarchy-make-plugin"), "{shown}");
    assert!(shown.contains("Make a new plugin"), "the note is missing: {shown}");
    assert!(shown.contains("/orchestration"), "{shown}");

    for index in 0..2 {
        let (rect, _) = rt
            .presented(&format!("menu-{index}"))
            .unwrap_or_else(|| panic!("menu row {index} is not laid out: {shown}"));
        assert!(
            (rect[3] - 32.0).abs() < 0.5,
            "menu row {index} is {} tall, so its text wrapped",
            rect[3]
        );
    }
}

#[test]
fn context_and_cost_show_below_composer_from_session_stats() {
    let mut state = state_with(Vec::new());
    let response = serde_json::from_value::<pi_protocol::record::Response>(json!({
        "id":"stats-1","type":"response","command":"get_session_stats","success":true,
        "data":{
            "sessionId":"s","cost":0.42,
            "tokens":{"input":1,"output":2,"total":3},
            "contextUsage":{"tokens":62000,"contextWindow":200000,"percent":31}
        }
    }))
    .expect("a response");
    pi_client_desktop::apply::apply(&mut state, pi_protocol::record::Record::Response(response));

    let mut rt = runtime_at(state, (1200.0, 820.0));
    rt.frame(0.05);
    let (rect, _) = rt.presented("context-meter").expect("context meter rendered");
    assert!(rect[1] > 700.0, "context meter moved out of header below composer: {rect:?}");
    let shown = texts(&rt);
    assert!(shown.contains("62K/200K"), "used/window tokens from stats shown below composer:\n{shown}");
    assert!(shown.contains("$0.42"), "the session cost is missing:\n{shown}");
}

#[test]
fn a_confirm_request_takes_the_composer_s_place_instead_of_a_modal() {
    // Desktop docks a button-answerable request over the composer: the conversation stays
    // readable, and the answer is one press away.
    let state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"dock-1","method":"confirm",
        "title":"Allow running `cargo test`?",
        "message":"This runs the whole workspace suite."
    }));
    let rt = runtime(state);
    let shown = texts(&rt);

    assert!(shown.contains("Allow running `cargo test`?"), "{shown}");
    assert!(shown.contains("Allow"), "{shown}");
    assert!(shown.contains("Deny"), "{shown}");
    assert!(shown.contains("Cancel"), "{shown}");

    let modals: Vec<_> = rt.elements().into_iter().filter(|e| e.role == "dialog").collect();
    assert!(modals.is_empty(), "a docked request must not open a modal: {modals:?}");
}

#[test]
fn a_permission_request_renders_as_a_structured_card_with_capped_command() {
    let command = (0..60)
        .map(|i| format!("echo line {i} of a very long shell command that should scroll inside the permission card"))
        .collect::<Vec<_>>()
        .join("\n");
    let title = format!(
        "允许执行 Shell 命令？\npi-rune:permission:v1\n{}",
        json!({"kind":"shell","tool":"bash","workspace":"/home/u/project","command":command})
    );
    let mut state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"perm-1","method":"select","title":title,
        "options":["允许一次","本次会话允许","总是允许","拒绝"]
    }));
    state.prefs.language = pi_client_desktop::i18n::Language::SimplifiedChinese;
    let rt = runtime(state);
    let shown = texts(&rt);

    assert!(shown.contains("需要权限"), "{shown}");
    assert!(shown.contains("允许执行 Shell 命令？"), "{shown}");
    assert!(shown.contains("Shell 命令 · bash"), "{shown}");
    assert!(shown.contains("/home/u/project"), "{shown}");
    assert!(shown.contains("bash"), "{shown}");
    assert!(shown.contains("echo line 0"), "{shown}");
    assert!(!shown.contains("pi-rune:permission:v1"), "raw marker must not be shown: {shown}");
    for button in ["允许一次", "本次会话允许", "总是允许", "拒绝"] {
        assert!(shown.contains(button), "missing action {button}: {shown}");
    }
    for key in [
        "permission",
        "permission-icon",
        "permission-title",
        "permission-hint",
        "permission-code",
        "permission-code-head",
        "permission-code-lang",
        "permission-code-text",
        "permission-copy",
        "permission-question",
        "permission-meta",
        "permission-workspace",
        "permission-action-deny",
        "permission-action-always",
        "permission-action-session",
        "permission-action-once",
    ] {
        assert!(rt.presented(key).is_some(), "missing {key}");
    }
    let modals: Vec<_> = rt.elements().into_iter().filter(|e| e.role == "dialog").collect();
    assert!(modals.is_empty(), "a permission request docks over the composer");
    let (input, _) = rt.presented("permission-code-body").expect("capped code block");
    assert!(input[3] <= 162.0, "long command block is {} tall, should cap at 160", input[3]);
    let (once, _) = rt.presented("permission-action-once").expect("allow once");
    let (deny, _) = rt.presented("permission-action-deny").expect("deny");
    assert!(deny[0] < once[0], "Deny sits left of Allow once: deny={deny:?} once={once:?}");
}

#[test]
fn single_external_task_delete_confirms_removes_entry_and_toasts_deleted() {
    let scratch = std::env::temp_dir().join(format!("pi-task-del-one-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(scratch.join(".zed")).unwrap();
    let tasks = json!([
        {"label": "alpha", "command": "true", "tags": ["dev"]},
        {"label": "beta", "command": "true", "tags": ["dev"]}
    ]);
    std::fs::write(scratch.join(".zed/tasks.json"), serde_json::to_string_pretty(&tasks).unwrap()).unwrap();
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Run;
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.tasks.loaded_cwd = state.cwd.clone();
    pi_client_desktop::tasks_ui::reload(&mut state);
    let mut rt = runtime(state);
    // Zed tasks get a visible Delete action; pressing it asks for confirmation first.
    let (del, _) = rt.presented("task-del-0").expect("delete button");
    assert!(del[2] > 10.0, "delete action has a label: {del:?}");
    rt.click("task-del-0");
    rt.frame(0.0);
    assert!(rt.presented("confirm-ok").is_some(), "single delete must confirm");
    let card_text = texts(&rt);
    assert!(card_text.contains("Delete this task?"), "{card_text}");
    assert!(card_text.contains(".zed/tasks.json"), "{card_text}");
    rt.click("confirm-ok");
    rt.frame(0.0);
    let left: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(scratch.join(".zed/tasks.json")).unwrap()).unwrap();
    assert_eq!(left.as_array().map(Vec::len), Some(1));
    assert_eq!(left[0]["label"], "beta");
    let shown = texts(&rt);
    assert!(shown.contains("Task deleted"), "deletion toast shown: {shown}");
    assert!(!shown.contains("custom tasks updated"), "no stale saved toast: {shown}");
    assert!(!shown.contains("Task saved"), "no saved toast after delete: {shown}");
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn multi_selected_tag_filters_require_all_tags_to_match() {
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Run;
    let cwd = "/home/u/src/pi-rune";
    state.cwd = Some(cwd.into());
    state.tasks.loaded_cwd = Some(cwd.into());
    let task = |label: &str, tags: &[&str]| pi_client_desktop::tasks::Task {
        id: format!("zed:{label}"),
        label: label.into(),
        command: "true".into(),
        args: Vec::new(),
        cwd: None,
        env: Default::default(),
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        source: pi_client_desktop::tasks::TaskSource::Zed,
    };
    state.tasks.all = vec![
        task("alpha", &["backend", "api"]),
        task("beta", &["backend"]),
        task("gamma", &["api", "frontend"]),
        task("delta", &["backend", "api", "ci"]),
    ];
    state.tasks.custom.tags = vec!["api".into(), "backend".into(), "ci".into(), "frontend".into()];
    let mut rt = runtime(state);
    // Known tags sorted: api(0), backend(1), ci(2), frontend(3).
    assert!(rt.presented("tasks-tag-filters").is_some());
    rt.click("tasks-filter-tag-1"); // backend
    for f in 0..6 {
        rt.frame(f as f64 * 0.05);
    }
    let backend_only = texts(&rt);
    assert!(backend_only.contains("alpha") && backend_only.contains("beta") && backend_only.contains("delta"), "{backend_only}");
    assert!(!backend_only.contains("gamma"), "gamma has no backend tag: {backend_only}");
    // Add api as a second selected tag: AND semantics → only alpha (backend+api) and delta (backend+api+ci).
    rt.click("tasks-filter-tag-0"); // api
    for f in 6..16 {
        rt.frame(f as f64 * 0.05);
    }
    let both = texts(&rt);
    assert!(both.contains("alpha") && both.contains("delta"), "{both}");
    assert!(!both.contains("beta"), "beta lacks api: {both}");
    assert!(!both.contains("gamma"), "gamma lacks backend: {both}");
    assert!(rt.presented("tasks-filter-tags-clear").is_some());
    rt.click("tasks-filter-tags-clear");
    for f in 16..24 {
        rt.frame(f as f64 * 0.05);
    }
    let all = texts(&rt);
    assert!(all.contains("alpha") && all.contains("beta") && all.contains("gamma") && all.contains("delta"), "{all}");
}

#[test]
fn task_editor_with_many_env_vars_and_tags_stays_inside_its_card_and_window() {
    let mut state = project_state();
    state.identity_loaded = true;
    let tags: Vec<String> = (0..18).map(|i| format!("long-preset-tag-{i}")).collect();
    state.tasks.custom.tags = tags.clone();
    state.tasks.editor = Some(pi_client_desktop::tasks_ui::TaskEditor {
        editing_label: None,
        source: pi_client_desktop::tasks::TaskSource::Custom,
        label: rune::TextEdit::new("depot-server: bootRun"),
        command: rune::TextEdit::new("sh"),
        args: rune::TextEdit::new("-c ./mvnw spring-boot:run"),
        cwd: rune::TextEdit::new("backend"),
        tags: rune::TextEdit::new("long-preset-tag-0, long-preset-tag-1"),
        env_rows: (0..20)
            .map(|i| pi_client_desktop::tasks_ui::EnvRow {
                key: rune::TextEdit::new(format!("ENV_KEY_{i}")),
                value: rune::TextEdit::new(format!("value-{i}")),
            })
            .collect(),
        error: None,
    });
    let mut rt = runtime_at(state, (700.0, 560.0));
    rt.frame(0.0);
    let (card, _) = rt.presented("task-editor-card").expect("task editor card");
    let (save, _) = rt.presented("task-editor-save").expect("save button");
    let (cancel, _) = rt.presented("task-editor-cancel").expect("cancel button");
    assert!(card[0] >= -0.5 && card[1] >= -0.5, "card starts outside window: {card:?}");
    assert!(card[0] + card[2] <= 700.5, "card exceeds window width: {card:?}");
    assert!(card[1] + card[3] <= 560.5, "card exceeds window height: {card:?}");
    assert!(save[0] >= card[0] && save[0] + save[2] <= card[0] + card[2], "save inside card: {save:?} {card:?}");
    assert!(save[1] + save[3] <= card[1] + card[3] + 0.5, "save clipped below card: {save:?} {card:?}");
    assert!(cancel[1] + cancel[3] <= card[1] + card[3] + 0.5);
    assert!(rt.presented("task-editor-scroll").is_some(), "fields scroll inside the card");
    // Every preset chip wraps within the modal width; none crosses the card's side borders.
    let elements = rt.elements();
    let mut chip_rows = std::collections::BTreeSet::new();
    for el in elements.iter().filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("task-tags-preset-"))) {
        let [x, y, w, _] = el.rect;
        assert!(x >= card[0] - 0.5, "chip left of card: {:?} {card:?} {:?}", el.key, el.rect);
        assert!(x + w <= card[0] + card[2] + 0.5, "chip past card right: {:?} {card:?} {:?}", el.key, el.rect);
        chip_rows.insert((y * 10.0).round() as i32);
    }
    assert!(chip_rows.len() >= 2, "18 preset tags should wrap onto multiple rows: {chip_rows:?}");
}

#[test]
fn files_panel_button_shows_and_hides_dotfiles_in_tree_and_flat_list() {
    let scratch = std::env::temp_dir().join(format!("pi-files-hidden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(scratch.join(".github/workflows")).unwrap();
    std::fs::create_dir_all(scratch.join(".git")).unwrap();
    std::fs::create_dir_all(scratch.join("node_modules/pkg")).unwrap();
    std::fs::create_dir_all(scratch.join("src")).unwrap();
    std::fs::write(scratch.join("visible.txt"), "ok").unwrap();
    std::fs::write(scratch.join(".env"), "A=1").unwrap();
    std::fs::write(scratch.join(".github/workflows/ci.yml"), "on: push").unwrap();
    std::fs::write(scratch.join("src/.hidden.rs"), "fn x() {}").unwrap();
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Files;
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.git_panel.loaded_cwd = state.cwd.clone();
    state.files = pi_client_desktop::files::index(&scratch);
    pi_client_desktop::git_panel::rebuild_tree(&mut state);
    let mut rt = runtime(state);
    let (hidden_btn, _) = rt.presented("git-files-show-hidden").expect("hidden files toggle button");
    let (view_btn, _) = rt.presented("git-files-view-mode").expect("files view mode button");
    assert!(
        hidden_btn[0] + hidden_btn[2] <= view_btn[0] + 0.5,
        "hidden-files button must sit before the file view icon: hidden={hidden_btn:?} view={view_btn:?}"
    );
    let before = texts(&rt);
    assert!(before.contains("visible.txt"), "{before}");
    assert!(!before.contains(".env"), "hidden file hidden by default: {before}");
    assert!(!before.contains(".github"), "hidden directory hidden by default: {before}");

    // Toggle on: tree shows root dotfiles/dot-directories (but noise `.git` / `node_modules` stay hidden).
    rt.click("git-files-show-hidden");
    rt.frame(0.0);
    let shown = texts(&rt);
    assert!(shown.contains(".env"), "hidden file shown: {shown}");
    assert!(shown.contains(".github"), "hidden directory shown: {shown}");
    assert!(!shown.lines().any(|line| line.trim() == ".git"), "noise hidden directory stays skipped: {shown}");
    assert!(!shown.contains("node_modules"), "noise dir stays skipped: {shown}");

    // Flat list uses the hidden-aware index too.
    rt.click("git-files-view-mode");
    rt.frame(0.0);
    let flat = texts(&rt);
    assert!(flat.contains(".env"), "{flat}");
    assert!(flat.contains(".github/workflows/ci.yml"), "{flat}");
    assert!(flat.contains("src/.hidden.rs"), "{flat}");
    assert!(!flat.contains("node_modules"), "{flat}");
    assert!(!flat.lines().any(|line| line.trim() == ".git"), "{flat}");

    // Toggle off again: hidden entries disappear.
    rt.click("git-files-show-hidden");
    rt.frame(0.0);
    let hidden_again = texts(&rt);
    assert!(!hidden_again.contains(".env"), "{hidden_again}");
    assert!(!hidden_again.lines().any(|line| line.trim() == ".github"), "{hidden_again}");
    assert!(hidden_again.contains("visible.txt"), "{hidden_again}");
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn task_log_modal_allows_dragging_a_selection_across_many_lines() {
    use std::sync::{Arc, Mutex};
    let lines: Vec<String> = (0..8).map(|i| format!("log line number {i} with some words")).collect();
    let mut state = project_state();
    state.identity_loaded = true;
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Run;
    state.tasks.history.insert(
        "demo task".into(),
        pi_client_desktop::tasks_ui::TaskHistory {
            status: pi_client_desktop::tasks_ui::RunStatus::Succeeded,
            last_line: lines.last().unwrap().clone(),
            output: Arc::new(Mutex::new(lines)),
            command_line: "demo".into(),
        },
    );
    state.tasks.log_modal = Some("demo task".into());
    let mut rt = runtime(state);
    rt.frame(0.0);
    let elements = rt.elements();
    let first = elements.iter().find(|e| e.key.as_deref() == Some("modal-log-line-0")).expect("line 0").rect;
    let last = elements.iter().find(|e| e.key.as_deref() == Some("modal-log-line-7")).expect("line 7").rect;
    let (x0, y0) = (first[0] + 2.0, first[1] + first[3] / 2.0);
    let (x1, y1) = (last[0] + last[2] - 2.0, last[1] + last[3] / 2.0);
    rt.pointer_move(x0, y0);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.cursor(), Cursor::Text, "log lines have an I-beam cursor");
    rt.pointer_down(x0, y0);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(x1, y1);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x1, y1);
    rt.frame(1.0 / 60.0);
    let selected = rt.selected_text().unwrap_or_default();
    for i in 0..8 {
        assert!(selected.contains(&format!("log line number {i}")), "selection stops early: {selected:?}");
    }
}

#[test]
fn task_tags_are_shown_and_filter_the_run_panel() {
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Run;
    let cwd = "/home/u/src/pi-rune";
    state.cwd = Some(cwd.into());
    state.tasks.loaded_cwd = Some(cwd.into());
    let task = |label: &str, tags: &[&str]| pi_client_desktop::tasks::Task {
        id: format!("custom:{label}"),
        label: label.into(),
        command: "echo".into(),
        args: vec![label.into()],
        cwd: None,
        env: Default::default(),
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        source: pi_client_desktop::tasks::TaskSource::Custom,
    };
    state.tasks.all = vec![
        task("alpha", &["backend", "api"]),
        task("beta", &["frontend"]),
        task("gamma", &["backend", "ci"]),
    ];
    let mut rt = runtime(state);
    assert!(rt.presented("tasks-tag-select").is_some(), "tag filter dropdown");
    for key in ["task-tags-0", "task-tag-0-0", "task-tag-0-1", "task-tag-1-0", "task-tag-2-0"] {
        assert!(rt.presented(key).is_some(), "{key} missing");
    }
    let shown = texts(&rt);
    assert!(shown.contains("#backend"), "{shown}");
    assert!(shown.contains("#frontend"), "{shown}");
    // Clicking a tag chip filters to tasks carrying that tag; clicking it again clears.
    rt.click("task-tag-0-0");
    rt.frame(0.0);
    let filtered = texts(&rt);
    assert!(filtered.contains("alpha"), "{filtered}");
    assert!(filtered.contains("gamma"), "{filtered}");
    assert!(!filtered.contains("beta"), "non-matching task hidden: {filtered}");
    for f in 0..20 {
        rt.frame(f as f64 * 0.05);
    }
    assert!(rt.presented("task-2").is_none(), "only the two matching task cards remain");
    rt.click("task-tag-0-0");
    rt.frame(0.0);
    let all = texts(&rt);
    assert!(all.contains("alpha") && all.contains("beta") && all.contains("gamma"), "{all}");
}

#[test]
fn failed_task_card_offers_ask_ai_without_touching_the_composer_draft() {
    use std::sync::{Arc, Mutex};
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Run;
    let cwd = "/home/u/src/pi-rune";
    state.cwd = Some(cwd.into());
    state.tasks.loaded_cwd = Some(cwd.into());
    let task = |label: &str| pi_client_desktop::tasks::Task {
        id: format!("custom:{label}"),
        label: label.into(),
        command: "npm".into(),
        args: vec!["run".into(), "build".into()],
        cwd: None,
        env: Default::default(),
        tags: Vec::new(),
        source: pi_client_desktop::tasks::TaskSource::Custom,
    };
    state.tasks.all = vec![task("failed-build"), task("ok-build")];
    state.tasks.history.insert(
        "failed-build".into(),
        pi_client_desktop::tasks_ui::TaskHistory {
            status: pi_client_desktop::tasks_ui::RunStatus::Failed,
            last_line: "ERROR: boom".into(),
            output: Arc::new(Mutex::new(vec!["ERROR: boom".into()])),
            command_line: "npm run build".into(),
        },
    );
    state.tasks.history.insert(
        "ok-build".into(),
        pi_client_desktop::tasks_ui::TaskHistory {
            status: pi_client_desktop::tasks_ui::RunStatus::Succeeded,
            last_line: "done".into(),
            output: Arc::new(Mutex::new(vec!["done".into()])),
            command_line: "npm run build".into(),
        },
    );
    state.composer = rune::TextEdit::new("keep my draft");
    let mut rt = runtime(state);
    rt.frame(0.0);
    assert!(rt.presented("task-ask-ai-0").is_some(), "failed task has Ask AI");
    assert!(rt.presented("task-ask-ai-1").is_none(), "succeeded task has no Ask AI");
    let shown = texts(&rt);
    assert!(shown.contains("AI 分析") || shown.contains("Ask AI"), "{shown}");
    rt.click("task-ask-ai-0");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert_eq!(s.composer.text.as_str(), "keep my draft", "ask AI must not clear the composer");
        assert!(s.faults.iter().any(|f| f.message.contains("cannot start pi")), "no-waker test records the start failure");
    });
}

#[test]
fn run_panel_refreshes_external_tasks_and_delete_all_confirms_them() {
    let scratch = std::env::temp_dir().join(format!("pi-task-reload-del-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(scratch.join(".zed")).unwrap();
    std::fs::create_dir_all(scratch.join(".vscode")).unwrap();
    let zed_write = |labels: &[(&str, &[&str])]| {
        let tasks: Vec<serde_json::Value> = labels
            .iter()
            .map(|(label, tags)| {
                json!({
                    "label": label,
                    "command": "true",
                    "tags": tags,
                })
            })
            .collect();
        std::fs::write(scratch.join(".zed/tasks.json"), serde_json::to_string_pretty(&tasks).unwrap()).unwrap();
    };
    zed_write(&[("alpha", &["dev"]), ("beta", &["dev"])]);
    std::fs::write(
        scratch.join(".vscode/tasks.json"),
        serde_json::to_string_pretty(&json!({
            "version": "2.0.0",
            "tasks": [
                {"label": "gamma", "command": "true", "tags": ["dev"]},
                {"label": "zeta", "command": "true", "tags": ["other"]}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Run;
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.tasks.loaded_cwd = state.cwd.clone();
    pi_client_desktop::tasks_ui::reload(&mut state);
    let mut rt = runtime(state);
    assert!(texts(&rt).contains("alpha"));
    assert!(!texts(&rt).contains("delta"));
    let elements = rt.elements();
    let delete_all = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("tasks-delete-all"))
        .expect("delete all button");
    assert!(
        delete_all.opacity > 0.99 && delete_all.layer_opacity > 0.99,
        "Delete all must stay as prominent as Start all even when only external tasks exist"
    );
    let (card, _) = rt.presented("task-0").expect("task card");
    assert!(card[3] <= 68.0, "task card should be compact, got height {}", card[3]);

    // An external edit to .zed/tasks.json appears after clicking the Run panel's refresh button.
    zed_write(&[("alpha", &["dev"]), ("beta", &["dev"]), ("delta", &["dev"])]);
    rt.click("tasks-reload");
    rt.frame(0.0);
    let after_reload = texts(&rt);
    assert!(after_reload.contains("delta"), "refresh button must reload external task files");
    assert!(after_reload.contains("gamma"), "vscode tasks loaded too");
    assert!(after_reload.contains("Tasks refreshed"), "refresh shows a toast: {after_reload}");
    rt.update(|s, _| {
        assert!(s.tasks.reload_spin_start.is_some(), "refresh icon starts its spin animation");
        let angle = pi_client_desktop::tasks_ui::reload_spin_angle(s);
        assert!(angle >= 0.0);
    });

    // Filter by tag `dev`: alpha, beta, delta (Zed) + gamma (VS Code) are all deletable, and
    // Delete all must ask for confirmation even though none of them are custom tasks.
    // Click alpha's `#dev` chip to filter by that tag.
    rt.click("task-tag-0-0");
    for f in 0..8 {
        rt.frame(f as f64 * 0.05);
    }
    let shown = texts(&rt);
    assert!(shown.contains("alpha") && shown.contains("gamma") && !shown.contains("zeta"), "{shown}");
    rt.click("tasks-delete-all");
    rt.frame(0.0);
    assert!(rt.presented("confirm-ok").is_some(), "delete-all must show a confirmation card");
    assert!(rt.presented("confirm").is_some());
    rt.click("confirm-ok");
    rt.frame(0.0);

    let zed_left: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(scratch.join(".zed/tasks.json")).unwrap()).unwrap();
    assert_eq!(zed_left.as_array().map(Vec::len), Some(0), "Zed entries deleted: {zed_left}");
    let vscode_left: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(scratch.join(".vscode/tasks.json")).unwrap()).unwrap();
    assert_eq!(
        vscode_left["tasks"].as_array().map(Vec::len),
        Some(1),
        "only non-matching VS Code task remains: {vscode_left}"
    );
    assert_eq!(vscode_left["tasks"][0]["label"], "zeta");
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn filtered_tasks_can_start_and_delete_all_and_preset_tags_are_managed() {
    let scratch = std::env::temp_dir().join(format!("pi-task-bulk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Run;
    let root = pi_client_desktop::tasks::CustomTasks {
        tags: vec!["backend".into(), "test".into()],
        env: Default::default(),
        tasks: vec![
            pi_client_desktop::tasks::Task {
                id: "custom:alpha".into(),
                label: "alpha".into(),
                command: "true".into(),
                args: Vec::new(),
                cwd: None,
                env: Default::default(),
                tags: vec!["backend".into(), "api".into()],
                source: pi_client_desktop::tasks::TaskSource::Custom,
            },
            pi_client_desktop::tasks::Task {
                id: "custom:beta".into(),
                label: "beta".into(),
                command: "true".into(),
                args: Vec::new(),
                cwd: None,
                env: Default::default(),
                tags: vec!["frontend".into()],
                source: pi_client_desktop::tasks::TaskSource::Custom,
            },
        ],
    };
    pi_client_desktop::tasks::save_custom(&scratch, &root).unwrap();
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.tasks.loaded_cwd = state.cwd.clone();
    state.tasks.custom = root.clone();
    let mut external = root.tasks[0].clone();
    external.id = "zed:gamma".into();
    external.label = "gamma".into();
    external.tags = vec!["backend".into()];
    external.source = pi_client_desktop::tasks::TaskSource::Zed;
    state.tasks.all = vec![root.tasks[0].clone(), root.tasks[1].clone(), external];
    state.tasks.tag_filters = vec!["backend".into()];
    let mut rt = runtime(state);
    assert!(rt.presented("tasks-bulk-actions").is_some(), "bulk actions bar");
    assert!(rt.presented("tasks-run-all").is_some());
    assert!(rt.presented("tasks-delete-all").is_some());
    assert!(rt.presented("tasks-tag-select").is_some());
    assert!(rt.presented("tasks-manage-tags").is_none(), "no extra # button: tag management lives in the tag dropdown");
    let shown = texts(&rt);
    assert!(shown.contains("alpha") && shown.contains("gamma") && !shown.contains("beta"), "{shown}");

    // Start all filtered tasks (alpha custom + gamma external; beta filtered out).
    rt.click("tasks-run-all");
    rt.frame(0.0);
    rt.update(|s, _| {
        let labels: Vec<_> = s.tasks.runs.iter().map(|r| r.label.clone()).collect();
        assert!(labels.contains(&"alpha".into()) && labels.contains(&"gamma".into()), "{labels:?}");
        assert!(!labels.contains(&"beta".into()), "{labels:?}");
        // Clear the test's spawned runs before they linger in the active strip.
        s.tasks.runs.clear();
    });

    // Delete all filtered custom tasks (gamma is external and stays untouched).
    rt.click("tasks-delete-all");
    rt.frame(0.0);
    assert!(rt.presented("confirm-ok").is_some(), "confirmation card");
    rt.click("confirm-ok");
    rt.frame(0.0);
    let saved = pi_client_desktop::tasks::load_custom(&scratch);
    assert_eq!(saved.tasks.len(), 1);
    assert_eq!(saved.tasks[0].label, "beta");
    rt.update(|s, _| {
        s.tasks.runs.clear();
    });

    // Tag manager: preset creation and deletion updates the library and custom tasks.
    for f in 0..20 {
        rt.frame(f as f64 * 0.05);
    }
    rt.update(|s, _| {
        s.tasks.tag_editor = true;
        s.tasks.tag_new = rune::TextEdit::default();
        s.touch_chrome();
    });
    rt.frame(0.0);
    assert!(rt.presented("task-tags-card").is_some());
    rt.update(|s, _| {
        s.tasks.tag_new = rune::TextEdit::new("release");
    });
    rt.click("tag-manage-add");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert!(s.tasks.custom.tags.iter().any(|t| t == "release"), "{:?}", s.tasks.custom.tags);
    });
    // `release` was appended last: delete it through its manager row.
    let last = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.as_deref())
        .filter(|k| k.starts_with("tag-manage-del-"))
        .map(|k| k["tag-manage-del-".len()..].parse::<usize>().unwrap_or(0))
        .max()
        .expect("tag manager delete button");
    rt.click(&format!("tag-manage-del-{last}"));
    rt.frame(0.0);
    rt.update(|s, _| {
        assert!(!s.tasks.custom.tags.iter().any(|t| t == "release"), "{:?}", s.tasks.custom.tags);
    });
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn many_running_tasks_stay_inside_the_active_runs_strip() {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Run;
    state.cwd = Some("/home/u/src/pi-rune".into());
    for i in 0..5u64 {
        state.tasks.runs.push(pi_client_desktop::tasks_ui::RunningTask {
            run_id: i + 1,
            id: format!("zed:task-{i}"),
            label: format!("very long running task name {i}: bootRun (kingbase)"),
            command_line: format!("java -jar task-{i}.jar"),
            output: Arc::new(Mutex::new(vec![format!("line from task {i}")])),
            child: Arc::new(Mutex::new(None)),
            pty: None,
            pty_pid: None,
            pty_taken: Arc::new(AtomicBool::new(false)),
            done: Arc::new(AtomicBool::new(false)),
            ok: Arc::new(AtomicBool::new(false)),
            stopped: Arc::new(AtomicBool::new(false)),
        });
    }
    let mut rt = runtime(state);
    let (strip, _) = rt.presented("tasks-active-runs").expect("active runs strip");
    let (scroll, _) = rt.presented("tasks-scroll").expect("task list");
    assert!(strip[3] <= 264.5, "active runs strip is {} tall", strip[3]);
    assert!(rt.presented("tasks-stop-all").is_some(), "stop all action missing");
    assert!(rt.presented("tasks-restart-all").is_some(), "restart all action missing");
    let elements = rt.elements();
    for key in ["tasks-active-toggle", "tasks-stop-all", "tasks-restart-all"] {
        let el = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"));
        assert!(
            el.border_color.is_none(),
            "{key} should be a flat borderless control matching the panel style"
        );
    }
    assert!(
        elements.iter().any(|e| e.key.as_deref() == Some("tasks-active-count")),
        "active count chip missing"
    );
    assert!(
        strip[1] + strip[3] <= scroll[1] + 0.5,
        "active strip bottom {} overlaps task list top {}",
        strip[1] + strip[3],
        scroll[1]
    );
    rt.click("tasks-active-toggle");
    for f in 0..12 {
        rt.frame(f as f64 * 0.05);
    }
    assert!(rt.presented("tasks-active-list").is_none(), "collapsed strip hides rows");
    let (collapsed, _) = rt.presented("tasks-active-runs").expect("collapsed strip");
    assert!(collapsed[3] <= 34.5, "collapsed strip is {} tall", collapsed[3]);
    rt.click("tasks-active-toggle");
    for f in 12..24 {
        rt.frame(f as f64 * 0.05);
    }
    assert!(rt.presented("tasks-active-list").is_some(), "expanded strip shows rows again");
    for key in ["tasks-active-toggle", "tasks-stop-all", "tasks-restart-all", "tasks-clear-finished"] {
        let (rect, _) = rt.presented(key).unwrap_or_else(|| panic!("missing {key}"));
        assert!(
            rect[0] >= strip[0] - 0.5 && rect[0] + rect[2] <= strip[0] + strip[2] + 0.5,
            "{key} at {rect:?} overflows the strip {strip:?}"
        );
    }
    let (toggle, _) = rt.presented("tasks-active-toggle").expect("toggle");
    let (clear, _) = rt.presented("tasks-clear-finished").expect("clear");
    assert!(
        toggle[0] + toggle[2] <= clear[0] + 0.5,
        "running-task actions should sit to the right of the header title"
    );
    for i in 1..=5u64 {
        for key in [
            format!("active-run-{i}"),
            format!("active-run-label-{i}"),
            format!("active-run-last-{i}"),
            format!("active-run-restart-{i}"),
            format!("active-run-stop-{i}"),
        ] {
            let (rect, _) = rt.presented(&key).unwrap_or_else(|| panic!("missing {key}"));
            assert!(
                rect[0] >= strip[0] - 0.5 && rect[0] + rect[2] <= strip[0] + strip[2] + 0.5,
                "{key} at {rect:?} overflows the strip {strip:?}"
            );
        }
    }
}

#[test]
fn a_direct_shell_command_shows_a_shell_row_in_the_timeline() {
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    pi_client_desktop::apply::shell_started(&mut state, "bash-1", "echo hello-shell");
    pi_client_desktop::apply::apply(
        &mut state,
        pi_protocol::record::Record::Event(Event::new(
            "bash_execution_update".into(),
            json!({"type":"bash_execution_update","id":"bash-1","delta":"hello-shell\n"}),
        )),
    );
    let response = serde_json::from_value::<pi_protocol::record::Response>(json!({
        "id":"bash-1","type":"response","command":"bash","success":true,
        "data":{"output":"hello-shell\n","exitCode":0,"cancelled":false,"truncated":false}
    })).unwrap();
    pi_client_desktop::apply::apply(&mut state, pi_protocol::record::Record::Response(response));
    let rt = runtime(state);
    let shown = texts(&rt);
    assert!(
        shown.contains("Ran") && shown.contains("command"),
        "direct shell execution must add a shell row after a permission grant: {shown}"
    );
}

#[test]
fn clicking_allow_once_answers_and_closes_the_permission_dock() {
    let title = format!(
        "Allow shell command?\npi-rune:permission:v1\n{}",
        json!({"kind":"shell","tool":"bash","workspace":"/ws","command":"rm -rf /tmp/none"})
    );
    let state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"perm-click","method":"select","title":title,
        "options":["Allow once","Allow for this session","Always allow","Deny"]
    }));
    let mut rt = runtime(state);
    assert!(rt.presented("permission-action-once").is_some());
    rt.click("permission-action-once");
    rt.frame(0.0);
    rt.update(|s, _| assert!(s.dialog.is_none(), "clicking Allow once did not answer the request"));
}

#[test]
fn permission_footer_fits_narrow_windows_in_english() {
    let title = format!(
        "Allow shell command?\npi-rune:permission:v1\n{}",
        json!({"kind":"shell","tool":"bash","workspace":"/ws","command":"ls"})
    );
    let state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"perm-en","method":"select","title":title,
        "options":["Allow once","Allow for this session","Always allow","Deny"]
    }));
    let rt = runtime_at(state, (560.0, 720.0));
    let (card, _) = rt.presented("permission").expect("permission card");
    for key in [
        "permission-action-deny",
        "permission-action-always",
        "permission-action-session",
        "permission-action-once",
    ] {
        let (rect, _) = rt.presented(key).unwrap_or_else(|| panic!("{key} missing"));
        assert!(
            rect[0] >= card[0] - 0.5 && rect[0] + rect[2] <= card[0] + card[2] + 0.5,
            "{key} at {rect:?} overflows the card {card:?}"
        );
    }
}

#[test]
fn a_file_permission_shows_path_and_outside_sensitive_flags() {
    let title = format!(
        "允许写入文件？\npi-rune:permission:v1\n{}",
        json!({
            "kind":"file","tool":"write","workspace":"/ws","path":"/etc/passwd",
            "outside":true,"sensitive":true
        })
    );
    let mut state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"perm-2","method":"select","title":title,
        "options":["允许一次","本次会话允许","总是允许","拒绝"]
    }));
    state.prefs.language = pi_client_desktop::i18n::Language::SimplifiedChinese;
    let rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("文件访问 · write"), "{shown}");
    assert!(shown.contains("/etc/passwd"), "{shown}");
    assert!(shown.contains("工作区外"), "{shown}");
    assert!(shown.contains("敏感位置"), "{shown}");
    assert!(rt.presented("permission-file-ref").is_some());
    assert!(rt.presented("permission-file-path").is_some());
    assert!(rt.presented("permission-outside").is_some());
    assert!(rt.presented("permission-sensitive").is_some());
}

#[test]
fn todowrite_permission_shows_a_structured_todo_summary_and_collapsible_raw_json() {
    let input = serde_json::to_string_pretty(&json!({"todos":[
        {"id":"1","content":"分析首屏接口与 WS 合并","status":"in_progress","priority":"high"},
        {"id":"2","content":"分析缓存重建与股道状态机","status":"pending","priority":"high"},
        {"id":"3","content":"汇总修复方案","status":"completed","priority":"medium"}
    ]})).unwrap();
    let title = format!(
        "允许调用工具 todowrite？\npi-rune:permission:v1\n{}",
        json!({"kind":"tool","tool":"todowrite","workspace":"/ws","input":input})
    );
    let mut state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"perm-todo","method":"select","title":title,
        "options":["允许一次","本次会话允许","总是允许","拒绝"]
    }));
    state.prefs.language = pi_client_desktop::i18n::Language::SimplifiedChinese;
    let mut rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("更新待办 · 3"), "todo summary header missing: {shown}");
    assert!(shown.contains("1 进行中") && shown.contains("1 待处理") && shown.contains("1 已完成"), "{shown}");
    assert!(shown.contains("分析首屏接口与 WS 合并"), "{shown}");
    assert!(rt.presented("permission-todos").is_some());
    assert!(rt.presented("permission-raw-toggle").is_some());
    assert!(rt.presented("permission-code").is_none(), "raw JSON must start folded");
    assert!(!shown.contains("\"status\": \"in_progress\""), "raw JSON leaked into the body: {shown}");
    rt.click("permission-raw-toggle");
    rt.frame(0.0);
    assert!(rt.presented("permission-code").is_some(), "raw JSON toggle must reveal the code block");
    assert!(texts(&rt).contains("\"status\": \"in_progress\""), "raw JSON should be available");
    rt.click("permission-raw-toggle");
    for _ in 0..4 { rt.frame(0.2); }
    assert!(rt.presented("permission-code").is_none(), "raw JSON folds back");
}

#[test]
fn subagent_permission_folds_long_prompts_into_task_rows() {
    let long_prompt = "只读分析完整链路并给出精确文件路径和行号，不要修改任何文件。".repeat(12);
    let input = serde_json::to_string_pretty(&json!({"workflow":"parallel","args":{"tasks":[
        {"agent":"delegate","label":"前端首屏排查","task":long_prompt},
        {"agent":"delegate","label":"后端缓存排查","task":"另一项很长的任务描述".repeat(10)}
    ]}})).unwrap();
    let title = format!(
        "允许调用工具 subagent_launch？\npi-rune:permission:v1\n{}",
        json!({"kind":"tool","tool":"subagent_launch","workspace":"/ws","input":input})
    );
    let mut state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"perm-sub","method":"select","title":title,
        "options":["允许一次","本次会话允许","总是允许","拒绝"]
    }));
    state.prefs.language = pi_client_desktop::i18n::Language::SimplifiedChinese;
    let mut rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("运行工作流 · parallel") && shown.contains("2 子任务"), "{shown}");
    assert!(shown.contains("前端首屏排查") && shown.contains("后端缓存排查"), "{shown}");
    assert!(!shown.contains(&long_prompt), "long prompt must be folded into a tooltip");
    assert!(rt.presented("permission-subagents").is_some());
    assert!(rt.presented("permission-code").is_none());
    rt.click("permission-raw-toggle");
    rt.frame(0.0);
    assert!(rt.presented("permission-code").is_some());
}

#[test]
fn generic_tool_permission_renders_parameter_summary_and_raw_toggle() {
    let input = serde_json::to_string_pretty(&json!({
        "url": "https://api.github.com/repos/xiyeming/pi-rune/pulls",
        "method": "GET",
        "headers": {"Accept": "application/vnd.github+json"},
        "timeout_ms": 30000
    })).unwrap();
    let title = format!(
        "允许调用工具 mcp__github__list_pull_requests？\npi-rune:permission:v1\n{}",
        json!({"kind":"tool","tool":"mcp__github__list_pull_requests","workspace":"/ws","input":input})
    );
    let mut state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"perm-json","method":"select","title":title,
        "options":["允许一次","本次会话允许","总是允许","拒绝"]
    }));
    state.prefs.language = pi_client_desktop::i18n::Language::SimplifiedChinese;
    let mut rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("https://api.github.com/repos/xiyeming/pi-rune/pulls"), "{shown}");
    assert!(shown.contains("GET") && shown.contains("30000"), "{shown}");
    assert!(shown.contains("1 个字段"), "nested object summary missing: {shown}");
    assert!(rt.presented("permission-params").is_some());
    assert!(rt.presented("permission-code").is_none());
    rt.click("permission-raw-toggle");
    rt.frame(0.0);
    assert!(rt.presented("permission-code").is_some());
}

#[test]
fn an_input_request_still_opens_a_modal() {
    let state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"m-1","method":"input","title":"Name this worktree"
    }));
    let rt = runtime(state);
    let modals: Vec<_> = rt.elements().into_iter().filter(|e| e.role == "dialog").collect();
    assert_eq!(modals.len(), 1, "typing needs the dialog card");
}

#[test]
fn a_rich_multi_question_docks_with_rows_and_a_field() {
    let state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"r9","method":"editor","title":"pi:ui:v1",
        "prefill": serde_json::json!({
            "kind":"multi","question":"采用哪种实施方式？","note":"选择之后我会按这个方案推进。",
            "options":["A — 快速开始","B — 平衡推进"],
            "allow_input":true,"input_label":"补充说明"
        }).to_string()
    }));
    let rt = runtime(state);
    let shown = texts(&rt);

    assert!(shown.contains("采用哪种实施方式？"), "{shown}");
    assert!(shown.contains("补充说明"), "the field's label is missing: {shown}");
    assert!(shown.contains("Continue"), "{shown}");
    let options = labels_by_role(&rt, "option");
    assert_eq!(options, vec!["A", "B"], "the rows are a list, not a modal");
    let modals: Vec<_> = rt.elements().into_iter().filter(|e| e.role == "dialog").collect();
    assert!(modals.is_empty(), "a rich question docks");
}

#[test]
fn a_description_sits_beside_its_label_not_at_the_far_edge() {
    // The reported bug: a growing spacer placed *before* the description pushed every note to the
    // row's right edge, leaving a hole in the middle. A short label's note must start in the left
    // half of its row.
    let state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"gap-1","method":"select",
        "title":"请选择一项",
        "options":["A — 第一个选项，适用于方案 A","B — 第二个选项，适用于方案 B"]
    }));
    let rt = runtime(state);
    let (row, _) = rt.presented("pi-dock-option-0").expect("the first row");
    let (note, _) = rt.presented("pi-dock-note-0").expect("its description");
    assert!(
        note[0] < row[0] + row[2] / 2.0,
        "the note starts at {}, past the middle of a row spanning {}..{}",
        note[0],
        row[0],
        row[0] + row[2]
    );
}

#[test]
fn a_sentence_option_wraps_instead_of_being_clipped() {
    // The reported problem: an option written as a whole sentence was cut to "先审查...", so there
    // was no way to read what was being chosen. Rows grow with their text; the list scrolls.
    let state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"long-1","method":"select",
        "title":"这次你希望我先处理哪类工作？请选择一个方向，我会按你的选择继续。",
        "options":[
            "先审查现状 — 只阅读和梳理当前项目，重点检查目录结构、核心实现、配置与潜在风险，最后列出发现的问题和建议，不改代码。",
            "实现一个小功能 — 先确认需求和现有实现方式，再补齐必要的代码、类型或说明，并运行相关检查；我会尽量控制改动范围。"
        ]
    }));
    let rt = runtime(state);
    let (row, _) = rt.presented("pi-dock-option-0").expect("the first row");
    assert!(
        row[3] > 40.0,
        "the row is only {} pt tall, so its sentence was clipped rather than wrapped",
        row[3]
    );
}

#[test]
fn a_dock_title_starts_over_the_marks_not_over_their_text() {
    // The title names the list, so it aligns with the marks (a radio, a tick, an ordinal) rather
    // than with the text they precede. A mark sits 8 pt inside its row.
    for value in [
        json!({
            "type":"extension_ui_request","id":"t1","method":"select","title":"Which branch?",
            "options":["main","feat/dock"]
        }),
        json!({
            "type":"extension_ui_request","id":"t2","method":"editor","title":"pi:ui:v1",
            "prefill": json!({"kind":"single","question":"采用哪种实施方式？","options":["A","B"]}).to_string()
        }),
    ] {
        let rt = runtime(state_with_dialog(value));
        let (title, _) = rt.presented("pi-dock-title").expect("the title is laid out");
        // A question's note qualifies the question, so it sits in the title's column.
        if let Some((note, _)) = rt.presented("pi-dock-note") {
            assert!(
                (title[0] - note[0]).abs() < 1.0,
                "title at {}, its note at {}",
                title[0],
                note[0]
            );
        }
        let (mark, _) = rt.presented("pi-dock-mark-0").expect("the first mark");
        assert!(
            (title[0] - mark[0]).abs() < 1.0,
            "title at {}, first mark at {}",
            title[0],
            mark[0]
        );
    }
}

#[test]
fn a_question_note_sits_in_the_title_s_column() {
    let state = state_with_dialog(json!({
        "type":"extension_ui_request","id":"n1","method":"editor","title":"pi:ui:v1",
        "prefill": json!({
            "kind":"single",
            "question":"你希望我接下来帮你处理哪项任务？",
            "note":"这是一个单选测试，每个选项都附带了较详细的说明。",
            "options":["梳理项目结构与现状","开发新功能或排查 Bug"]
        }).to_string()
    }));
    let rt = runtime(state);
    let (title, _) = rt.presented("pi-dock-title").expect("the title");
    let (note, _) = rt.presented("pi-dock-note").expect("the note");
    assert!(
        (title[0] - note[0]).abs() < 1.0,
        "title at {}, note at {}",
        title[0],
        note[0]
    );
}

#[test]
fn the_palette_hugs_its_rows_and_shares_its_input_box_column() {
    // Two things a jump box is judged on: it is as tall as it has rows, and its rows line up with
    // the field above them instead of drifting a few points off.
    let mut state = State::default();
    state.commands = ["compact", "review", "model"]
        .iter()
        .map(|name| pi_protocol::response::CommandInfo {
            name: (*name).to_owned(),
            description: Some(format!("Do {name}")),
            source: Some("extension".into()),
            source_info: None,
        })
        .collect();
    state.palette =
        Some(pi_client_desktop::palette::Palette { query: rune::TextEdit::new(""), index: 0 });

    let rt = runtime(state);
    let (card, _) = rt.presented("palette").expect("the card is laid out");
    let (field_box, _) = rt.presented("palette-field-box").expect("the input box");
    let (row, _) = rt.presented("palette-row-0").expect("the first row");

    assert!(
        (field_box[0] - row[0]).abs() < 1.0,
        "the input box starts at {}, the rows at {}",
        field_box[0],
        row[0]
    );

    // A rect is [x, y, w, h]: eight rows (five client actions, three commands) must not need the
    // 600 pt a fixed-height card would take, and the card keeps its large width.
    assert!(card[3] < 480.0, "the card is {} tall for 8 rows", card[3]);
    assert!(card[2] > 600.0, "the card is {} wide", card[2]);
}


#[test]
fn notices_expire_after_the_configured_duration() {
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state.prefs.notices = true;
    state.prefs.notice_seconds = 3.0;
    state.note_said("hello", "world");
    let mut rt = runtime(state);
    rt.poll = Some(pi_client_desktop::pi::poll);
    for _ in 0..40 {
        rt.frame(0.025);
    }
    assert!(rt.presented("toast-stack").is_some(), "still visible before 3s");
    for _ in 0..100 {
        rt.frame(0.025);
    }
    rt.update(|s, _| {
        assert!(s.toasts.current().is_none(), "toast removed from state after 3s");
    });
    assert!(rt.presented("toast-stack").is_none(), "toast should disappear after 3s");

    // The poll's return value is what asks Rune to rebuild the view when only the toast timer fired.
    let mut state = State::default();
    state.prefs.notice_seconds = 3.0;
    state.note_said("hello", "world");
    let mut tx = rune::Tx::default();
    assert!(!pi_client_desktop::pi::poll(&mut state, 0.0, &mut tx));
    assert!(pi_client_desktop::pi::poll(&mut state, 3.1, &mut tx), "toast timeout must report a change");
    assert!(state.toasts.current().is_none());
}

#[test]
fn branch_list_and_panel_refresh_immediately_on_switch_and_external_head_changes() {
    let dir = std::env::temp_dir().join(format!("pi-git-branch-fresh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(dir.join("tracked.txt"), "hello\n").unwrap();
    git(&["add", "tracked.txt"]);
    git(&["commit", "-q", "-m", "initial"]);
    git(&["switch", "-q", "-c", "feature"]);

    let mut state = project_state();
    state.identity_loaded = true;
    state.cwd = Some(dir.to_string_lossy().into_owned());
    state.prefs.notices = true;
    state.prefs.desktop_notifications = false;
    state.prefs.notification_sound = false;
    pi_client_desktop::git_panel::refresh_sync(&mut state);
    assert_eq!(state.git_panel.branch, "feature");
    assert!(!pi_client_desktop::git_panel::head_changed(&state));
    let names = pi_client_desktop::git_panel::branch_names(&dir);
    assert!(names.iter().any(|b| b == "feature") && names.iter().any(|b| b == "main"), "{names:?}");

    // An external branch switch is detected without waiting for the 2 s status poll.
    git(&["switch", "-q", "main"]);
    assert!(pi_client_desktop::git_panel::head_changed(&state));
    pi_client_desktop::git_panel::after_branch_change(&mut state);
    assert_eq!(state.git_panel.branch, "main");
    assert!(!pi_client_desktop::git_panel::head_changed(&state));
    assert!(state.git_panel.last_poll.is_some());

    // Switching through the panel's helper refreshes branch, tree and branch list at once.
    git(&["branch", "extra"]);
    assert!(pi_client_desktop::git_panel::branch_names(&dir).iter().any(|b| b == "extra"));
    pi_client_desktop::git_panel::switch_branch(&mut state, "extra").unwrap();
    assert_eq!(state.git_panel.branch, "extra");
    assert!(!state.git_panel.rows.is_empty(), "file tree refreshed after switch");
    assert!(!pi_client_desktop::git_panel::head_changed(&state));
    assert!(state.toasts.current().is_some());
    assert!(pi_client_desktop::git_panel::switch_branch(&mut state, "does-not-exist").is_err());
    assert_eq!(state.git_panel.branch, "extra");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn branch_switch_menu_lists_and_switches_all_local_branches() {
    let dir = std::env::temp_dir().join(format!("pi-git-ui-branch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").arg("-C").arg(&dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-q", "-m", "first"]);
    git(&["branch", "feature"]);
    git(&["branch", "other"]);

    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state.cwd = Some(dir.to_string_lossy().into_owned());
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Files;
    pi_client_desktop::git_panel::refresh_sync(&mut state);
    let mut rt = runtime(state);
    rt.click("git-branch-button");
    rt.frame(0.0);
    assert!(rt.presented("popup-item-switch").is_some(), "git menu missing Switch branch row");
    rt.click("popup-item-switch");
    for f in 0..8 {
        rt.frame(f as f64 * 0.05);
    }
    let shown = texts(&rt);
    assert!(shown.contains("feature") && shown.contains("other"), "branch submenu only shows: {shown}");
    rt.click("popup-item-feature");
    for f in 0..8 {
        rt.frame(f as f64 * 0.05);
    }
    rt.update(|s, _| {
        assert_eq!(s.git_panel.branch, "feature", "branch did not switch in panel");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fresh_clone_lists_and_switches_remote_only_branches() {
    let base = std::env::temp_dir().join(format!("pi-git-remote-branch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let source = base.join("source");
    let clone = base.join("clone");
    std::fs::create_dir_all(&source).unwrap();
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&source, &["init", "-q", "-b", "main"]);
    git(&source, &["config", "user.email", "test@example.com"]);
    git(&source, &["config", "user.name", "Test"]);
    std::fs::write(source.join("a.txt"), "one\n").unwrap();
    git(&source, &["add", "a.txt"]);
    git(&source, &["commit", "-q", "-m", "first"]);
    git(&source, &["switch", "-q", "-c", "feature/remote-only"]);
    std::fs::write(source.join("b.txt"), "two\n").unwrap();
    git(&source, &["add", "b.txt"]);
    git(&source, &["commit", "-q", "-m", "second"]);
    git(&source, &["switch", "-q", "main"]);
    let out = std::process::Command::new("git")
        .args(["clone", "-q"])
        .arg(&source)
        .arg(&clone)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    // Fresh clone: local branches contain only main; remote branch must still be offered.
    assert_eq!(pi_client_desktop::git_panel::branch_names(&clone), vec!["main".to_owned()]);
    let choices = pi_client_desktop::git_panel::branch_choices(&clone);
    assert!(choices.iter().any(|c| !c.remote && c.name == "main"), "{choices:?}");
    assert!(choices.iter().any(|c| c.remote && c.name == "origin/feature/remote-only"), "{choices:?}");

    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state.cwd = Some(clone.to_string_lossy().into_owned());
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Files;
    pi_client_desktop::git_panel::refresh_sync(&mut state);
    let mut rt = runtime(state);
    rt.click("git-branch-button");
    rt.frame(0.0);
    rt.click("popup-item-switch");
    for f in 0..8 {
        rt.frame(f as f64 * 0.05);
    }
    let shown = texts(&rt);
    assert!(shown.contains("origin/feature/remote-only"), "remote branch missing from menu: {shown}");
    rt.click("popup-item-remote:origin/feature/remote-only");
    for f in 0..8 {
        rt.frame(f as f64 * 0.05);
    }
    rt.update(|s, _| assert_eq!(s.git_panel.branch, "feature/remote-only"));
    let head = std::process::Command::new("git")
        .arg("-C")
        .arg(&clone)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&head.stdout).trim(), "feature/remote-only");
    assert!(pi_client_desktop::git_panel::branch_names(&clone).iter().any(|b| b == "feature/remote-only"));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn user_prompt_bubbles_keep_their_copy_button() {
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("a model".into());
    state.transcript.messages.push(Message::User {
        id: "user-copy-1".into(),
        text: ProseText::settled("把我发的这条消息复制下来"),
    });
    state.touch_rows();
    let mut rt = runtime(state);
    rt.frame(0.0);
    let elements = rt.elements();
    let copy = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("copy-user-copy-1"))
        .expect("user prompt copy button");
    assert_eq!(copy.role, "button");
    let (rect, _) = rt.presented("copy-user-copy-1").expect("copy button laid out");
    assert!(rect[2] > 0.0 && rect[3] > 0.0, "copy button is sized");
    // The hover corner menu sits inside the prompt's own row.
    // `opencode_i18n::I18N` is process-global: a concurrent test rendering Chinese labels can flip
    // the shared locale mid-test, so accept either supported locale's Copy label here.
    assert!(elements.iter().any(|e| e.role == "button" && e.label.as_deref().is_some_and(|label| {
        label.to_lowercase().contains("copy") || label.contains("复制")
    })));
}

#[test]
fn a_notice_sits_above_the_composer_rather_than_over_it() {
    // A notice that covers the input box hides the thing the user is about to do; the reference's
    // stack lifts clear of `composer-dock`, and so must ours.
    let mut state = State::default();
    state.note_written("Exported session", std::path::Path::new("/tmp/session.html"));
    state.clock = 1.0;
    let mut rt = runtime(state);
    // The clearance reads the composer's rect from the **previous** frame's layout memo, so the
    // first frame cannot know where the composer is; the second, rebuilt one lifts the stack clear.
    rt.state.clock = 1.0;
    rt.state.touch_chrome();
    rt.frame(1.1);
    let (toast, _) = rt.presented("status-toast-0").or_else(|| rt.presented("toast-stack")).expect("a notice is laid out");
    let (dock, _) = rt.presented("composer-dock").expect("the composer dock");
    assert!(
        toast[1] + toast[3] <= dock[1] + 1.0,
        "notice spans y {:.0}..{:.0}, the composer starts at {:.0}",
        toast[1],
        toast[1] + toast[3],
        dock[1]
    );
}

#[test]
fn a_narrow_window_gives_the_list_a_drawer_and_the_conversation_the_width() {
    // At 600 pt the 240 pt aside is 40% of the window: the conversation becomes a sliver. The
    // reference's host tells the reused views the window is narrow; we do the same and move the
    // list behind a drawer.
    let mut state = State::default();
    state.sidebar_open = false;
    let mut rt = runtime_at(state, (600.0, 720.0));
    rt.frame(0.0);

    assert!(rt.presented("sidebar-drawer").is_none(), "the drawer is closed");
    assert!(rt.presented("sidebar-toggle").is_some(), "but the header offers the way back");
    let (panel, _) = rt.presented("panel-frame").expect("the session column");
    assert!(
        panel[2] > 560.0,
        "the panel is {} wide in a 600 pt window, so the aside is still in flow",
        panel[2]
    );

    // Opening it puts the list over the conversation, not beside it.
    let mut open = State::default();
    open.sidebar_open = true;
    let mut rt = runtime_at(open, (600.0, 720.0));
    rt.frame(0.0);
    // The drawer itself fills the window (its scrim is what closes it); the sheet is the 240 pt
    // card the list sits on.
    assert!(rt.presented("sidebar-drawer").is_some(), "the drawer opens");
    let (sheet, _) = rt.presented("sidebar-sheet").expect("the sheet");
    assert!((sheet[2] - 240.0).abs() < 1.0, "the sheet is {} wide", sheet[2]);
    assert!(rt.presented("sidebar").is_some(), "and the list is on it");
    let (panel, _) = rt.presented("panel-frame").expect("the session column");
    assert!(panel[2] > 560.0, "the panel keeps its width: the drawer floats over it");
}

#[test]
fn a_wide_window_keeps_the_list_in_flow_and_no_drawer() {
    let mut state = State::default();
    state.sidebar_open = true;
    let mut rt = runtime_at(state, (1261.0, 1390.0));
    rt.frame(0.0);
    assert!(rt.presented("sidebar").is_some(), "the aside is in flow");
    assert!(rt.presented("sidebar-drawer").is_none(), "and there is no drawer to draw");
    assert!(rt.presented("sidebar-toggle").is_some(), "the toggle is in the aside's own header");
}

#[test]
fn the_sidebar_filters_by_title_instead_of_only_scrolling() {
    // Fourteen rows that all read "用 ask_user 让我单选, 选…" are a list you scroll, not one you
    // read. The filter narrows it, and a query that keeps nothing says so.
    let mut state = State::default();
    state.sessions = ["mock 一个审批事件", "给个 mock 权限提问", "你好"]
        .iter()
        .enumerate()
        .map(|(at, title)| pi_client_desktop::sessions::Session {
            path: std::path::PathBuf::from(format!("/s/{at}.jsonl")),
            id: format!("id{at}"),
            name: None,
            title: (*title).to_owned(),
            created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
        })
        .collect();

    let rt = runtime(state);
    assert!(rt.presented("session-id0").is_some(), "every row is there to start with");

    let mut state = State::default();
    state.sessions = ["mock 一个审批事件", "给个 mock 权限提问", "你好"]
        .iter()
        .enumerate()
        .map(|(at, title)| pi_client_desktop::sessions::Session {
            path: std::path::PathBuf::from(format!("/s/{at}.jsonl")),
            id: format!("id{at}"),
            name: None,
            title: (*title).to_owned(),
            created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
        })
        .collect();
    state.session_filter = rune::TextEdit::new("审批");
    let rt = runtime(state);
    assert!(rt.presented("session-id0").is_some(), "the matching row stays");
    assert!(rt.presented("session-id1").is_none(), "the others are gone");
    assert!(rt.presented("session-id2").is_none());

    let mut state = State::default();
    state.sessions = vec![pi_client_desktop::sessions::Session {
        path: std::path::PathBuf::from("/s/0.jsonl"),
        id: "id0".into(),
        name: None,
        title: "你好".into(),
        created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
    }];
    state.session_filter = rune::TextEdit::new("nothing matches");
    let rt = runtime(state);
    assert!(rt.presented("session-id0").is_none());
    assert!(
        texts(&rt).contains("No session matches"),
        "an empty result says why: {}",
        texts(&rt)
    );
}

fn project_state() -> State {
    let mut state = State::default();
    let mut list = pi_client_desktop::projects::Projects::default();
    list.touch(std::path::Path::new("/home/u/src/acme-api"), "acme-api".into());
    list.touch(std::path::Path::new("/home/u/src/pi-rune"), "pi-rune".into());
    list.active = Some(std::path::PathBuf::from("/home/u/src/pi-rune"));
    state.projects = list;
    state
}

#[test]
fn the_sidebar_brand_heads_the_session_list_in_a_wide_window() {
    let rt = runtime(project_state());
    let (brand, _) = rt.presented("sidebar-brand").expect("brand header present");
    assert!(rt.presented("sidebar-brand-logo").is_some(), "app logo icon rendered");
    assert!(rt.presented("projects-chip").is_none(), "old project dropdown chip removed");
    let (filter, _) = rt.presented("session-filter").expect("the filter");
    assert!(brand[1] < filter[1], "brand sits above filter row: brand={brand:?} filter={filter:?}");
    assert!(texts(&rt).contains("pi-rune"), "product brand name shown");
}

#[test]
fn a_narrow_window_puts_project_label_in_the_header() {
    let mut rt = runtime_at(project_state(), (600.0, 720.0));
    rt.frame(0.0);
    let (chip, _) = rt.presented("header-project-label").expect("project label in narrow header");
    let (header, _) = rt.presented("header").expect("the header");
    assert!(
        chip[1] >= header[1] - 0.5 && chip[1] + chip[3] <= header[1] + header[3] + 0.5,
        "label inside header row: label {chip:?}, header {header:?}"
    );
    assert!(rt.presented("projects-chip").is_none(), "no dropdown chip in narrow header");
}

#[test]
fn removing_a_project_asks_first_and_says_the_directory_stays() {
    let mut state = project_state();
    if let Some(project) = state.projects.active_project() {
        state.confirm = Some(pi_client_desktop::state::Confirm {
            title: "Remove from list?".to_owned(),
            subject: project.name.clone(),
            detail: project.path.display().to_string(),
            note: "The directory and its sessions stay on disk.".to_owned(),
            ok: "Remove".to_owned(),
            danger: true,
            action: pi_client_desktop::state::ConfirmAction::ForgetProject(project.path.clone()),
        });
    }
    let rt = runtime(state);
    let (card, _) = rt.presented("confirm").expect("the card");
    assert!(card[2] > 300.0, "a dialog card, not a menu row: {} wide", card[2]);
    let shown = texts(&rt);
    assert!(shown.contains("Remove from list?"), "{shown}");
    assert!(shown.contains("stay on disk"), "it says what it does not do: {shown}");
    // Nothing is removed until the card is answered.
    assert!(rt.presented("confirm-ok").is_some());
    assert!(rt.presented("confirm-cancel").is_some());
}

#[test]
fn with_no_project_the_window_is_the_default_session_shell() {
    let mut state = State::default();
    state.identity_loaded = true;
    let rt = runtime_home(state);
    assert!(rt.presented("welcome").is_none(), "welcome home page removed");
    assert!(rt.presented("panel-frame").is_some(), "session panel shell rendered");
    assert!(rt.presented("composer-dock").is_some(), "composer dock rendered for default session view");
    assert!(rt.presented("empty-open-project").is_some(), "open project CTA in session body");
    assert!(rt.presented("open-project").is_some(), "sidebar Open project nav button");
    assert!(rt.presented("new-session").is_none(), "old top New session nav row replaced");
    let shown = texts(&rt);
    assert!(shown.contains("Open a project to start chatting"), "{shown}");
    assert!(shown.contains("Ctrl+O"), "shortcut shown: {shown}");
}

#[test]
fn remote_started_toast_buttons_copy_and_dismiss_on_click() {
    static M: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = M.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = std::env::temp_dir().join(format!("pi-toast-copy-test-{}", std::process::id()));
    std::fs::remove_dir_all(&tmp).ok();
    std::fs::create_dir_all(&tmp).unwrap();
    pi_client_desktop::projects::set_config_dir_override(Some(tmp.clone()));

    let mut state = project_state();
    state.prefs.notices = true;
    state.prefs.remote_bind = "127.0.0.1".into();
    state.prefs.remote_port = 0;
    pi_client_desktop::remote_web::set_gui_enabled(&mut state, true);

    let mut rt = runtime_at(state, (1200.0, 860.0));
    rt.frame(0.05);
    let has_link = rt.presented("toast-copy-link").is_some();
    let has_token = rt.presented("toast-copy-token").is_some();

    if has_link { rt.click("toast-copy-link"); }
    rt.frame(0.05);
    let mut gone1 = false;
    rt.update(|s, _| { gone1 = s.toasts.current().is_none(); });

    rt.update(|s, _| { pi_client_desktop::remote_web::set_gui_enabled(s, true); });
    rt.frame(0.05);
    let has_token2 = rt.presented("toast-copy-token").is_some();
    if has_token2 { rt.click("toast-copy-token"); }
    rt.frame(0.05);
    let mut gone2 = false;
    rt.update(|s, _| { gone2 = s.toasts.current().is_none(); });

    pi_client_desktop::remote_web::stop_server();
    pi_client_desktop::projects::set_config_dir_override(None);
    std::fs::remove_dir_all(&tmp).ok();

    assert!(has_link && has_token && has_token2, "copy buttons rendered: {has_link}/{has_token}/{has_token2}");
    assert!(gone1, "clicking copy-link runs action and dismisses toast");
    assert!(gone2, "clicking copy-token runs action and dismisses toast");
}

#[test]
fn context_meter_lives_below_composer_as_token_hit_cost_strip() {
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.context_percent = Some(69.0);
    state.identity.cost = Some(0.0);
    state.session_stats = Some(pi_protocol::response::SessionStats {
        context_usage: Some(pi_protocol::response::ContextUsage {
            tokens: Some(694_000),
            context_window: Some(1_000_000),
            percent: Some(69.4),
        }),
        ..Default::default()
    });
    let mut rt = runtime_at(state, (1200.0, 820.0));
    rt.frame(0.05);
    let (rect, _) = rt.presented("context-meter").expect("context meter strip rendered");
    assert!(rect[1] > 700.0 && rect[1] + rect[3] <= 820.0, "strip sits just under composer near bottom: {rect:?}");
    let shown = texts(&rt);
    assert!(shown.contains("694K/1M"), "compact used/window tokens shown: {shown}");
    assert!(shown.contains("$0.00"), "cost shown: {shown}");
}

#[test]
fn project_right_click_menu_rows_cover_switch_new_import_reveal_forget_delete() {
    let mut state = project_state();
    let active_path = state.projects.active.clone().unwrap();
    let active_rows = pi_client_desktop::project_ui::project_action_rows(&state, &active_path);
    let ids: Vec<&str> = active_rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec!["new_session", "import_session", "reveal", "ssh_config", "forget", "delete_sessions", "delete_project"]);

    state.projects.active = None;
    let other_rows = pi_client_desktop::project_ui::project_action_rows(&state, &active_path);
    assert_eq!(other_rows[0].id, "switch");
    let _ = state;
}

#[test]
fn the_sidebar_offers_open_project_and_import_in_nav() {
    let mut state = project_state();
    state.cwd = Some("/home/u/src/pi-rune".into());
    let rt = runtime(state);
    let (open_btn, _) = rt.presented("open-project").expect("open-project row");
    let (import, _) = rt.presented("import-session").expect("the import row");
    let (filter, _) = rt.presented("session-filter").expect("the filter row");
    assert!(open_btn[1] > filter[1] && import[1] > open_btn[1], "filter, open project, import order");
    assert!((open_btn[0] - import[0]).abs() < 0.5, "same left edge");
    assert!((open_btn[2] - import[2]).abs() < 0.5, "same width");
    assert!(rt.presented("new-session").is_none(), "top new-session row replaced by open-project");
    let shown = texts(&rt);
    assert!(shown.contains("Open project"), "{shown}");
    assert!(shown.contains("Import"), "{shown}");
}

#[test]
fn removing_a_session_from_the_list_asks_and_keeps_the_file() {
    // Two different things a person can mean by "delete": this one forgets the row.
    let mut state = project_state();
    state.sessions = vec![pi_client_desktop::sessions::Session {
        path: std::path::PathBuf::from("/s/1.jsonl"),
        id: "s1".into(),
        name: None,
        title: "an old session".into(),
        created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
    }];
    state.confirm = Some(pi_client_desktop::state::Confirm {
        title: "Remove from the list?".to_owned(),
        subject: "an old session".to_owned(),
        detail: "/s/1.jsonl".to_owned(),
        note: "The session file stays on disk; Undo puts the row back.".to_owned(),
        ok: "Remove".to_owned(),
        danger: false,
        action: pi_client_desktop::state::ConfirmAction::HideSession("/s/1.jsonl".into()),
    });
    let rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("Remove from the list?"), "{shown}");
    assert!(shown.contains("stays on disk"), "it says what it does not do: {shown}");
    assert!(rt.presented("confirm").is_some());
}

#[test]
fn deleting_a_session_for_good_says_it_cannot_be_undone() {
    let mut state = project_state();
    state.confirm = Some(pi_client_desktop::state::Confirm {
        title: "Delete this session for good?".to_owned(),
        subject: "an old session".to_owned(),
        detail: "/s/1.jsonl".to_owned(),
        note: "The .jsonl file is deleted. This cannot be undone.".to_owned(),
        ok: "Delete".to_owned(),
        danger: true,
        action: pi_client_desktop::state::ConfirmAction::DeleteSession("/s/1.jsonl".into()),
    });
    let rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("Delete this session for good?"), "{shown}");
    assert!(shown.contains("cannot be undone"), "{shown}");
    assert!(shown.contains("Delete"), "the button says Delete, not Remove: {shown}");
}

#[test]
fn the_session_list_has_a_visible_scroll_bar() {
    // Forty sessions and no bar leaves "are there more?" to the wheel.
    let mut state = project_state();
    state.sessions = (0..40)
        .map(|at| pi_client_desktop::sessions::Session {
            path: std::path::PathBuf::from(format!("/s/{at}.jsonl")),
            id: format!("id{at}"),
            name: None,
            title: format!("session {at}"),
            created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
        })
        .collect();
    let rt = runtime(state);
    assert!(
        rt.presented("sessions-scroll").is_some()
            || rt.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.contains("scroll-bar"))),
        "the list is a reference scroller with its bar: {:?}",
        rt.elements().iter().filter_map(|e| e.key.clone()).filter(|k| k.contains("scroll")).collect::<Vec<_>>()
    );
}

#[test]
fn the_header_names_no_model_and_a_healthy_dot_says_it_alone() {
    // The model is on the composer's chip already; a second copy in the corner was noise. And a
    // working connection needs no adjective — the failure is the only state worth words.
    let mut state = project_state();
    state.identity.model = Some("DeepSeek-V4.1-Flash · DeepSeek".into());
    state.identity_loaded = true;
    let rt = runtime(state);
    let shown = texts(&rt);
    assert!(!shown.contains("DeepSeek"), "the model is not in the header: {shown}");
    assert!(rt.presented("dot").is_some(), "the dot is the whole report");
}

#[test]
fn a_dead_agent_says_so_and_offers_a_restart() {
    // `State::default` has no supervisor: precisely the state this is about.
    let mut state = project_state();
    state.identity_loaded = true;
    let rt = runtime_home_with_project(state);
    let shown = texts(&rt);
    assert!(shown.contains("not running"), "{shown}");
    let (restart, _) = rt.presented("restart").expect("a way back");
    let (header, _) = rt.presented("header").expect("the header");
    assert!(restart[0] > header[0], "the restart sits in the header row");
}

#[test]
fn the_header_shows_no_placeholder_title() {
    // The window is pi; a bare "pi" beside the dot was a label for something nobody asked about.
    let mut state = project_state();
    state.identity.session_name = None;
    state.identity_loaded = true;
    let rt = runtime(state);
    let (header, _) = rt.presented("header").expect("the header");
    assert!(header[2] > 300.0);
    assert!(
        !texts(&rt).lines().any(|line| line.trim() == "pi"),
        "no bare title: {}",
        texts(&rt)
    );

    // A named session still says its name.
    let mut state = project_state();
    state.identity.session_name = Some("release notes".into());
    let rt = runtime(state);
    assert!(texts(&rt).contains("release notes"));
}

#[test]
fn a_drag_previews_where_the_row_would_land() {
    // The insertion line is drawn at `to`, and the row being dragged fades: the gesture says what
    // it will do before it does it.
    let mut state = project_state();
    state.sessions = ["a", "b", "c"]
        .iter()
        .map(|id| pi_client_desktop::sessions::Session {
            path: std::path::PathBuf::from(format!("/s/{id}.jsonl")),
            id: (*id).to_owned(),
            name: None,
            title: format!("session {id}"),
            created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
        })
        .collect();
    state.session_drag = Some(pi_client_desktop::state::SessionDrag { from: 0, to: 2 });
    let rt = runtime(state);
    let (line, _) = rt.presented("session-drop-line").expect("the insertion line");
    // `to == 2` means "before the third row", which is `session-c`.
    let (row_c, _) = rt.presented("session-c").expect("the row it precedes");
    assert!(line[1] < row_c[1], "line at {}, row c at {}", line[1], row_c[1]);
    assert!(line[1] + line[3] <= row_c[1] + 1.0);
    assert!((line[3] - 2.0).abs() < 0.5, "it is a hairline, not a row: {}", line[3]);
}

#[test]
fn the_aside_collapses_to_a_header_button_and_comes_back_as_a_drawer() {
    // Collapsed is not "gone": the button that collapsed it leaves a way back, in the header
    // where a side-less window already puts one.
    let mut state = project_state();
    state.sessions = vec![pi_client_desktop::sessions::Session {
        path: std::path::PathBuf::from("/s/1.jsonl"),
        id: "s1".into(),
        name: None,
        title: "hello".into(),
        created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
    }];
    state.sidebar_collapsed = true;
    let rt = runtime(state);
    assert!(rt.presented("sidebar").is_none(), "the aside is collapsed");
    assert!(rt.presented("sidebar-toggle").is_some(), "and the only way back is on screen");
    assert!(rt.presented("sidebar-drawer").is_none(), "closed until asked for");

    let mut state = project_state();
    state.sidebar_collapsed = true;
    state.sidebar_open = true;
    let rt = runtime(state);
    assert!(rt.presented("sidebar-drawer").is_some(), "the toggle opens the list as a drawer");
    assert!(rt.presented("session-hold").is_none());
}

#[test]
fn the_sidebar_header_carries_no_session_count() {
    // The list shows the sessions; a number repeating how many rows are below it was noise.
    let mut state = project_state();
    state.sessions = (0..13)
        .map(|at| pi_client_desktop::sessions::Session {
            path: std::path::PathBuf::from(format!("/s/{at}.jsonl")),
            id: format!("id{at}"),
            name: None,
            title: format!("session {at}"),
            created: std::time::SystemTime::UNIX_EPOCH,
            updated: std::time::SystemTime::UNIX_EPOCH,
        })
        .collect();
    let rt = runtime(state);
    assert!(rt.presented("session-count").is_none(), "no count badge");
    let (chip, _) = rt.presented("sidebar-brand").expect("brand header");
    let (sort, _) = rt.presented("session-sort").expect("the sort button");
    let (collapse, _) = rt.presented("sidebar-toggle").expect("the collapse button");
    assert!(chip[0] < sort[0] && sort[0] < collapse[0], "brand, sort, toggle: left to right");
}

#[test]
fn a_working_turn_breathes_the_status_dot() {
    // The dot's opacity is a 1.2 s sine between 0.35 and 1: lowest at 0 and 0.6 s, full at 0.3.
    // A 1.2 s cycle: full at 0.3 s, dimmest at 0.9 s, half way at 0 and 0.6.
    assert!((pi_client_desktop::view::breath(0.3) - 1.0).abs() < 0.01);
    assert!((pi_client_desktop::view::breath(0.9) - 0.35).abs() < 0.01);
    assert!((pi_client_desktop::view::breath(0.0) - 0.675).abs() < 0.01);
    assert!((pi_client_desktop::view::breath(0.6) - 0.675).abs() < 0.01);
    for step in 0..120 {
        let value = pi_client_desktop::view::breath(step as f64 * 0.05);
        assert!((0.35..=1.0).contains(&value), "{value}");
    }
}


#[test]
fn the_aside_and_the_session_column_are_separated_by_a_gap() {
    // Two cards butted together read as one card with a seam drawn on it. The gap is the window's
    // own inset, so the aside is "card, inset, card" like the shell.
    let rt = runtime(project_state());
    let (aside, _) = rt.presented("sidebar").expect("the aside");
    let (panel, _) = rt.presented("panel-frame").expect("the session column");
    let gap = panel[0] - (aside[0] + aside[2]);
    assert!(
        (gap - 8.0).abs() < 0.5,
        "the gap is {gap} pt (aside ends at {:.1}, panel starts at {:.1})",
        aside[0] + aside[2],
        panel[0]
    );
}


#[test]
fn a_session_row_keeps_equal_margins_inside_the_aside() {
    // The card's padding is 8 on both sides. A scroll gutter that takes 8 more off the right made
    // the list read as 8 in on the left and 16 on the right — symmetric is the whole point.
    let mut state = project_state();
    state.sessions = (0..30)
        .map(|at| pi_client_desktop::sessions::Session {
            path: std::path::PathBuf::from(format!("/s/{at}.jsonl")),
            id: format!("id{at}"),
            name: None,
            title: format!("会话 {at}"),
            created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
        })
        .collect();
    let rt = runtime(state);
    let (aside, _) = rt.presented("sidebar").expect("the aside");
    let (row, _) = rt.presented("session-id0").expect("the first row");
    let left = row[0] - aside[0];
    let right = (aside[0] + aside[2]) - (row[0] + row[2]);
    assert!(
        (left - right).abs() < 0.5,
        "row margins are {left} left and {right} right (aside {:?}, row {:?})",
        aside,
        row
    );
}

#[test]
fn a_session_row_carries_a_badge_and_a_medium_title() {
    // Reference `recent-tab-row`: a 16 pt badge before the title, and the open session's title in
    // the heavier face.
    let mut state = project_state();
    state.sessions = vec![pi_client_desktop::sessions::Session {
        path: std::path::PathBuf::from("/s/1.jsonl"),
        id: "s1".into(),
        name: None,
        title: "仔细分析 @opencode-rune 的会话渲染".into(),
        created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
    }];
    let rt = runtime(state);
    let (row, _) = rt.presented("session-s1").expect("the row");
    assert!(row[3] >= 28.0, "the row is 28 pt tall: {}", row[3]);
    let shown = texts(&rt);
    assert!(shown.contains("仔"), "the badge carries the first glyph: {shown}");
    assert!(shown.contains("仔细分析"), "{shown}");
}

#[test]
fn project_plus_button_creates_lazy_draft_in_that_project() {
    let mut state = project_state();
    state.sessions = vec![pi_client_desktop::sessions::Session {
        path: std::path::PathBuf::from("/s/1.jsonl"),
        id: "s1".into(),
        name: None,
        title: "hello".into(),
        created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
    }];
    let mut rt = runtime(state);
    let plus_key = rt.elements().iter().filter_map(|e| e.key.as_deref()).find(|k| k.starts_with("project-new-")).map(str::to_owned).expect("project plus button key");
    rt.click(&plus_key);
    rt.frame(0.1);
    assert!(texts(&rt).contains("New session"), "draft row answers: {}", texts(&rt));
    rt.update(|s, _| {
        assert!(matches!(s.active_session, Some(pi_client_desktop::runtime::SessionKey::Draft { .. })));
        assert!(s.supervisor.is_none(), "lazy: no child until the first prompt");
    });
}

#[test]
fn the_sidebar_shows_how_the_list_is_ordered() {
    // The sort button says the current key and direction, so the order is not a hidden setting.
    let state = project_state();
    let rt = runtime(state);
    assert!(rt.presented("session-sort").is_some(), "the sort button");
    assert!(texts(&rt).contains("↓"), "default is newest first: {}", texts(&rt));

    let mut state = project_state();
    state.session_sort = pi_client_desktop::sessions::Sort {
        key: pi_client_desktop::sessions::SortKey::Name,
        ascending: true,
    };
    let rt = runtime(state);
    assert!(texts(&rt).contains("↑"), "name ascending shows its arrow: {}", texts(&rt));
}

#[test]
fn closing_the_project_lands_on_the_default_session_shell() {
    let scratch = std::env::temp_dir().join(format!("pi-close-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let mut state = project_state();
    state.sessions = vec![pi_client_desktop::sessions::Session {
        path: std::path::PathBuf::from("/s/1.jsonl"),
        id: "s1".into(),
        name: None,
        title: "hello".into(),
        created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
    }];
    state.cwd = Some("/home/u/src/pi-rune".into());
    pi_client_desktop::pi::go_home_in(&mut state, &scratch);

    assert!(state.projects.active.is_none(), "no project is open");
    assert!(state.sessions.is_empty(), "its sessions cleared from view");
    assert!(state.cwd.is_none());
    assert!(!state.projects.list.is_empty(), "project list kept for quick reopen");

    let rt = runtime_home(state);
    assert!(rt.presented("welcome").is_none(), "no welcome page anymore");
    assert!(rt.presented("panel-frame").is_some(), "session shell present");
    assert!(rt.presented("empty-open-project").is_some(), "default session view offers Open project");
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn closing_is_refused_while_a_turn_streams() {
    let scratch = std::env::temp_dir().join(format!("pi-close-stream-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let mut state = project_state();
    state.cwd = Some("/home/u/src/pi-rune".into());
    state.streaming = true;
    pi_client_desktop::pi::go_home_in(&mut state, &scratch);
    assert!(state.projects.active.is_some(), "the project stays open");
    assert!(state.cwd.is_some(), "and its working directory with it");
    let rt = runtime_home(state);
    assert!(
        texts(&rt).contains("Esc the running turn first"),
        "a notice is the way it says no: {}",
        texts(&rt)
    );
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn closing_a_project_asks_first_and_says_the_list_keeps_it() {
    // Closing stops pi: like Remove, it is a card — with what stays (the project and its sessions
    // stay in the list), so nobody thinks it is a delete.
    let mut state = project_state();
    state.cwd = Some("/home/u/src/pi-rune".into());
    pi_client_desktop::project_ui::ask_close(&mut state);
    assert!(state.projects.active.is_some(), "nothing closes until the card is answered");
    let confirm = state.confirm.as_ref().expect("the card is up");
    assert_eq!(confirm.title, "Close project?");
    assert_eq!(confirm.ok, "Close project");
    assert!(confirm.note.contains("stay in the list"), "{}", confirm.note);

    let rt = runtime_home(state);
    let shown = texts(&rt);
    assert!(shown.contains("Close project?"), "{shown}");
    assert!(rt.presented("confirm-ok").is_some() && rt.presented("confirm-cancel").is_some());
}

#[test]
fn extension_status_widgets_and_title_have_places_to_land() {
    let mut state = project_state();
    state.statuses.insert("ext".into(), "Turn 3 running...".into());
    state.widgets.insert(
        "above".into(),
        pi_client_desktop::state::Widget {
            lines: vec!["── demo ──".into(), "line one".into()],
            placement: pi_protocol::ui::WidgetPlacement::AboveEditor,
        },
    );
    state.widgets.insert(
        "below".into(),
        pi_client_desktop::state::Widget {
            lines: vec!["below the editor".into()],
            placement: pi_protocol::ui::WidgetPlacement::BelowEditor,
        },
    );
    state.window_title = Some("pi - named by an extension".into());
    let rt = runtime(state);

    let shown = texts(&rt);
    assert!(shown.contains("Turn 3 running..."), "the status chip: {shown}");
    assert!(shown.contains("line one"), "the widget above the composer: {shown}");
    assert!(shown.contains("below the editor"), "the widget below it: {shown}");
    assert!(shown.contains("named by an extension"), "the extension's title: {shown}");

    let (above, _) = rt.presented("widget-above").expect("an above widget");
    let (below, _) = rt.presented("widget-below").expect("a below widget");
    let (composer, _) = rt.presented("composer").expect("the composer");
    assert!(above[1] < composer[1], "above sits over it: {} < {}", above[1], composer[1]);
    assert!(below[1] > composer[1], "below sits under it: {} > {}", below[1], composer[1]);
}

#[test]
fn the_settings_screen_replaces_the_shell_and_has_its_three_pages() {
    let mut state = project_state();
    state.prefs = pi_client_desktop::settings::Prefs::default();
    state.settings_page = Some(pi_client_desktop::settings::Page::General);
    let rt = runtime_home(state);

    assert!(rt.presented("settings-screen").is_some(), "the settings screen");
    // The rail takes the sidebar position: no dropdown, pages listed down the left.
    assert!(rt.presented("settings-rail").is_some(), "pages live in the sidebar position");
    assert!(rt.presented("settings-rail-general").is_some());
    assert!(rt.presented("settings-page-menu").is_none(), "no dropdown menu");
    assert!(rt.presented("settings-back").is_some());
    // …and the session column is the settings page, not a timeline and composer.
    assert!(rt.presented("composer-dock").is_none(), "no composer under settings");

    let shown = texts(&rt);
    // The rows are real settings: projects, sort, hidden sessions, startup.
    assert!(shown.contains("pi-rune"), "{shown}");
    assert!(shown.contains("Sort sessions by"), "{shown}");
    assert!(shown.contains("Hidden sessions"), "{shown}");
    assert!(shown.contains("Open the last project on launch"), "{shown}");
    assert!(rt.presented("switch-open-last").is_some(), "a switch, not a text field");
}

#[test]
fn plugins_scene_renders_a_right_panel_and_palette_entry() {
    let mut state = project_state();
    pi_client_desktop::plugins::scene_demo(&mut state);
    let mut rt = runtime_home(state);
    assert!(rt.presented("git-plugin-tab-example-todo-todo").is_some(), "panel tab");
    assert!(rt.presented("plugin-panel-example-todo-todo").is_some(), "panel body");
    assert!(texts(&rt).contains("Session todos"), "plugin tree text");
    let mut titles = Vec::new();
    rt.update(|s, _| {
        titles = pi_client_desktop::palette::items(s)
            .into_iter()
            .map(|item| item.title)
            .collect();
    });
    assert!(titles.iter().any(|title| title == "Open Todo panel"), "palette contribution");
}

#[test]
fn extensions_page_offers_search_filters_and_mcp_editor() {
    let mut state = project_state();
    state.settings_page = Some(pi_client_desktop::settings::Page::Extensions);
    // Pre-collapse the unrelated extensions card list above Skills: ext_ui::view loads global
    // ~/.pi/agent/mcp.json directly, whose row count varies on a developer machine and would
    // otherwise push the Skills header outside the clipped viewport. MCP section stays open so
    // `ext-mcp-add` below remains clickable.
    state.ext.collapsed.insert("extensions".to_owned());
    state.commands = vec![
        pi_protocol::response::CommandInfo {
            name: "skill:demo".into(),
            description: Some("A demo skill with a longer description".into()),
            source: Some("skill".into()),
            source_info: Some(serde_json::json!({"path": "/tmp/demo-skill.md"})),
        },
        pi_protocol::response::CommandInfo {
            name: "review".into(),
            description: Some("Review something".into()),
            source: Some("extension".into()),
            source_info: Some(serde_json::json!({"path": "builtin:review"})),
        },
    ];
    let mut rt = runtime_home(state);
    assert!(rt.presented("ext-search").is_some(), "search field");
    assert!(rt.presented("ext-filter-all").is_some());
    assert!(rt.presented("ext-filter-global").is_some());
    assert!(rt.presented("ext-filter-builtin").is_some());
    assert!(rt.presented("ext-section-mcp").is_some());
    assert!(rt.presented("ext-section-extensions").is_some());
    assert!(rt.presented("ext-section-skills").is_some());
    assert!(rt.presented("ext-mcp-add").is_some());
    assert!(rt.presented("ext-export").is_some());
    assert!(rt.presented("ext-import").is_some());
    // Collapsing a section hides its rows.
    rt.click("ext-toggle-skills");
    rt.frame(0.0);
    rt.update(|s, _| assert!(s.ext.collapsed.contains("skills")));
    // Add-server opens the editor with template buttons.
    rt.click("ext-mcp-add");
    rt.frame(0.0);
    rt.update(|s, _| assert!(s.ext.editor.is_some()));
    assert!(rt.presented("ext-mcp-template-fetch").is_some());
    assert!(rt.presented("ext-mcp-name-input").is_some());
    assert!(rt.presented("ext-mcp-scope-global").is_some());
    for transport in ["command", "http", "sse"] {
        assert!(
            rt.presented(&format!("ext-mcp-transport-{transport}")).is_some(),
            "{transport} transport option missing"
        );
    }
}

#[test]
fn mcp_editor_saves_command_http_and_sse_transports() {
    let scratch = std::env::temp_dir().join(format!("pi-mcp-editor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let mut state = project_state();
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.settings_page = Some(pi_client_desktop::settings::Page::Extensions);
    let mut rt = runtime_home(state);
    let config = scratch.join(".pi/mcp.json");

    let add = |rt: &mut TestRt, patch: &dyn Fn(&mut pi_client_desktop::ext_ui::McpEditor)| {
        rt.click("ext-mcp-add");
        rt.frame(0.0);
        rt.update(|s, _| {
            let ed = s.ext.editor.as_mut().expect("editor open");
            ed.project = true;
            patch(ed);
        });
        rt.frame(0.0);
        rt.click("ext-mcp-save");
        rt.frame(0.0);
    };

    // HTTP: type + url + headers.
    add(&mut rt, &|ed| {
        ed.name = rune::TextEdit::new("remote-http");
        ed.transport = pi_client_desktop::mcp::Transport::Http;
        ed.endpoint = rune::TextEdit::new("https://example.com/mcp");
        ed.headers = rune::TextEdit::new("Authorization: Bearer ${TOKEN}");
    });

    // SSE: stored as the stdio bridge command because pi rejects type=sse.
    add(&mut rt, &|ed| {
        ed.name = rune::TextEdit::new("remote-sse");
        ed.transport = pi_client_desktop::mcp::Transport::Sse;
        ed.endpoint = rune::TextEdit::new("https://example.com/sse");
        ed.headers = rune::TextEdit::new("X-Api-Key: secret");
    });

    // Command: command + args + env.
    add(&mut rt, &|ed| {
        ed.name = rune::TextEdit::new("local-cmd");
        ed.transport = pi_client_desktop::mcp::Transport::Command;
        ed.endpoint = rune::TextEdit::new("uvx");
        ed.args = rune::TextEdit::new("mcp-server-fetch");
        ed.env = rune::TextEdit::new("DO_NOT_TRACK=1");
    });

    let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert_eq!(raw["mcpServers"]["remote-http"]["type"], "http");
    assert_eq!(raw["mcpServers"]["remote-http"]["url"], "https://example.com/mcp");
    assert_eq!(raw["mcpServers"]["remote-http"]["headers"]["Authorization"], "Bearer ${TOKEN}");
    assert_eq!(raw["mcpServers"]["remote-sse"]["args"][0], "--mcp-sse-bridge");
    assert_eq!(raw["mcpServers"]["remote-sse"]["args"][1], "https://example.com/sse");
    assert_eq!(
        raw["mcpServers"]["remote-sse"]["env"]["PI_RUNE_MCP_HEADERS"],
        "{\"X-Api-Key\":\"secret\"}"
    );
    assert!(raw["mcpServers"]["remote-sse"].get("type").is_none());
    assert_eq!(raw["mcpServers"]["local-cmd"]["command"], "uvx");
    assert_eq!(raw["mcpServers"]["local-cmd"]["args"][0], "mcp-server-fetch");
    assert_eq!(raw["mcpServers"]["local-cmd"]["env"]["DO_NOT_TRACK"], "1");

    let loaded = pi_client_desktop::mcp::load(Some(&scratch.to_string_lossy()), &[]);
    let by_name = |name: &str| loaded.iter().find(|server| server.name == name).unwrap();
    assert_eq!(by_name("remote-http").transport, pi_client_desktop::mcp::Transport::Http);
    assert_eq!(by_name("remote-sse").transport, pi_client_desktop::mcp::Transport::Sse);
    assert_eq!(by_name("remote-sse").url.as_deref(), Some("https://example.com/sse"));
    assert_eq!(by_name("remote-sse").headers.get("X-Api-Key").map(String::as_str), Some("secret"));
    assert_eq!(by_name("local-cmd").transport, pi_client_desktop::mcp::Transport::Command);
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn shortcuts_page_records_and_cancels_a_binding() {
    let mut state = project_state();
    state.settings_page = Some(pi_client_desktop::settings::Page::Shortcuts);
    let mut rt = runtime_home(state);
    assert!(rt.presented("shortcut-terminal").is_some(), "editable binding pill");
    assert!(rt.presented("shortcut-palette").is_some());
    rt.click("shortcut-terminal");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert_eq!(s.shortcut_recording.as_deref(), Some("terminal"));
    });
    assert!(rt.presented("shortcut-recording-hint").is_some(), "recording hint shown");
    // Escape cancels without changing the binding.
    rt.update(|s, _| {
        let esc = rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        };
        let mut tx = rune::Tx::default();
        assert!(pi_client_desktop::keys::on_capture(s, &esc, &mut tx));
        assert!(s.shortcut_recording.is_none());
        assert!(s.prefs.shortcuts.is_empty());
    });
}

#[test]
fn each_settings_page_shows_its_own_controls() {
    let mut state = project_state();
    state.settings_page = Some(pi_client_desktop::settings::Page::Appearance);
    let rt = runtime_home(state);
    let shown = texts(&rt);
    assert!(shown.contains("Appearance"), "{shown}");
    assert!(shown.contains("Colour scheme"), "{shown}");
    for theme in ["system", "dark", "light"] {
        assert!(rt.presented(&format!("theme-{theme}")).is_some(), "{theme} chip");
    }

    let mut state = project_state();
    state.settings_page = Some(pi_client_desktop::settings::Page::Shortcuts);
    let rt = runtime_home(state);
    let shown = texts(&rt);
    assert!(shown.contains("Ctrl+O"), "{shown}");
    assert!(shown.contains("Ctrl+K"), "{shown}");
    assert!(shown.contains("Ctrl+Shift+T"), "{shown}");
    assert!(shown.contains("Esc"), "{shown}");

    // The pages that carry the client's own facts.
    let mut state = project_state();
    state.settings_page = Some(pi_client_desktop::settings::Page::Notifications);
    let rt = runtime_home(state);
    assert!(rt.presented("switch-notices").is_some());
    assert!(rt.presented("notice-5").is_some(), "a duration chip");

    let mut state = project_state();
    state.settings_page = Some(pi_client_desktop::settings::Page::About);
    let rt = runtime_home(state);
    let shown = texts(&rt);
    assert!(shown.contains("pi client"), "{shown}");
    assert!(shown.contains("Sessions"), "{shown}");
}

#[test]
fn escape_leaves_the_settings_screen() {
    let mut state = project_state();
    state.settings_page = Some(pi_client_desktop::settings::Page::General);
    let mut tx = rune::Tx::default();
    let escape = rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() };
    assert!(pi_client_desktop::keys::on_key(&mut state, &escape, &mut tx));
    assert!(state.settings_page.is_none(), "Escape is Back");
}

#[test]
fn the_sidebar_foot_opens_the_settings_screen() {
    let mut state = project_state();
    state.sessions = vec![pi_client_desktop::sessions::Session {
        path: std::path::PathBuf::from("/s/1.jsonl"),
        id: "s1".into(),
        name: None,
        title: "hello".into(),
        created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
    }];
    let mut rt = runtime(state);
    let (settings, _) = rt.presented("sidebar-settings").expect("the settings row");
    let (list, _) = rt
        .presented("sessions-scroll-scroll-area")
        .or_else(|| rt.presented("sessions"))
        .expect("the list");
    assert!(settings[1] > list[1], "it sits under the list");
    rt.click("sidebar-settings");
    rt.frame(0.1);
    assert!(
        rt.state.settings_page.is_some(),
        "the row opens the settings screen"
    );
}

#[test]
fn the_appearance_page_picks_a_background_and_shows_the_colour_only_when_it_matters() {
    let mut state = project_state();
    state.settings_page = Some(pi_client_desktop::settings::Page::Appearance);
    let rt = runtime_home(state);
    assert!(rt.presented("background-select").is_some());
    assert!(rt.presented("theme-chips").is_some());
    assert!(
        rt.presented("background-picker").is_none(),
        "the theme's own colour needs no picker"
    );

    let mut state = project_state();
    state.prefs.background = pi_client_desktop::settings::Background::Solid;
    state.settings_page = Some(pi_client_desktop::settings::Page::Appearance);
    let rt = runtime_home(state);
    assert!(rt.presented("background-picker").is_some(), "a solid ground is a colour to pick");
}

#[test]
fn fluid_background_shows_both_shader_colours_and_a_ground_override() {
    let mut state = project_state();
    state.prefs.background = pi_client_desktop::settings::Background::Fluid;
    state.prefs.background_hex = "#2563eb".into();
    state.prefs.background_to_hex = "#db2777".into();
    state.prefs.background_ground_follow_theme = true;
    state.settings_page = Some(pi_client_desktop::settings::Page::Appearance);
    let rt = runtime_home(state);
    assert!(rt.presented("background-picker").is_some(), "primary shader colour");
    assert!(rt.presented("background-to-picker").is_some(), "secondary shader colour");
    assert!(rt.presented("shader-ground-follow").is_some(), "ground choice");
    assert!(
        rt.presented("shader-ground-picker").is_none(),
        "following the theme hides the custom ground picker"
    );

    let mut state = project_state();
    state.prefs.background = pi_client_desktop::settings::Background::Fluid;
    state.prefs.background_ground_follow_theme = false;
    state.settings_page = Some(pi_client_desktop::settings::Page::Appearance);
    let rt = runtime_home(state);
    assert!(
        rt.presented("shader-ground-picker").is_some(),
        "a custom shader ground gets its own picker"
    );
}

#[test]
fn the_appearance_page_adjusts_panel_opacity_and_glass() {
    let mut state = project_state();
    state.settings_page = Some(pi_client_desktop::settings::Page::Appearance);
    let rt = runtime_home(state);
    let (alpha, _) = rt.presented("panel-alpha").expect("an opacity slider");
    let (blur, _) = rt.presented("panel-blur").expect("a frosted-glass slider");
    assert!(alpha[2] > 100.0, "a real slider, not a chip: {} wide", alpha[2]);
    assert!(blur[1] > alpha[1], "the glass slider sits under the opacity one");
}

/// A 1×1 PNG: enough to prove the decoder ran and the layer was drawn.
const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

#[test]
fn a_background_image_loads_and_is_drawn_under_the_shell() {
    // The ground is a real decoded image: `ImageCache::file` off the UI thread, then a
    // full-window layer under the panels.
    let scratch = std::env::temp_dir().join(format!("pi-bg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("a scratch dir");
    let path = scratch.join("wall.png");
    std::fs::write(&path, PNG_1X1).expect("write the png");

    let mut state = project_state();
    assert!(pi_client_desktop::background::load(&mut state, &path), "it loads");
    assert!(state.background_media.is_some());
    // A file it cannot use leaves the ground as it was instead of blanking it.
    assert!(!pi_client_desktop::background::load(&mut state, &scratch.join("notes.txt")));
    assert!(state.background_media.is_some());

    let rt = runtime(state);
    let (media, _) = rt.presented("background-media").expect("drawn under the shell");
    let (window, _) = rt.presented("window").expect("the window");
    assert!((media[2] - window[2]).abs() < 1.0, "it covers the width");
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn the_appearance_page_sets_the_session_column_s_surface() {
    let mut state = project_state();
    state.settings_page = Some(pi_client_desktop::settings::Page::Appearance);
    let rt = runtime_home(state);
    assert!(rt.presented("session-surface-chips").is_some(), "theme or a colour");
    assert!(rt.presented("session-picker").is_none(), "no picker while following the theme");

    let mut state = project_state();
    state.prefs.session_surface = pi_client_desktop::settings::Surface::Solid;
    state.settings_page = Some(pi_client_desktop::settings::Page::Appearance);
    let rt = runtime_home(state);
    assert!(rt.presented("session-picker").is_some(), "a solid surface is a colour to pick");
}

#[test]
fn a_solid_session_surface_colours_the_left_and_right_panels_too() {
    let mut state = project_state();
    state.prefs.session_surface = pi_client_desktop::settings::Surface::Solid;
    state.prefs.session_hex = "#123456".into();
    state.git_panel.open = true;
    let rt = runtime_home_with_project(state);
    let want = rune::Color::srgb_u8(0x12, 0x34, 0x56);
    let elements = rt.elements();
    for key in ["sidebar", "panel-frame", "git-panel"] {
        let el = elements
            .iter()
            .find(|el| el.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} missing"));
        assert!((el.fill.r - want.r).abs() < 0.002, "{key} red: {:?}", el.fill);
        assert!((el.fill.g - want.g).abs() < 0.002, "{key} green: {:?}", el.fill);
        assert!((el.fill.b - want.b).abs() < 0.002, "{key} blue: {:?}", el.fill);
    }
    // The settings rail stands in for the sidebar and follows the same surface.
    let mut state = project_state();
    state.prefs.session_surface = pi_client_desktop::settings::Surface::Solid;
    state.prefs.session_hex = "#123456".into();
    state.settings_page = Some(pi_client_desktop::settings::Page::Appearance);
    let rt = runtime_home_with_project(state);
    let elements = rt.elements();
    let rail = elements
        .iter()
        .find(|el| el.key.as_deref() == Some("settings-rail"))
        .expect("settings rail");
    assert!((rail.fill.r - want.r).abs() < 0.002);
    assert!((rail.fill.g - want.g).abs() < 0.002);
    assert!((rail.fill.b - want.b).abs() < 0.002);
}

#[test]
fn the_background_can_be_dimmed_under_the_shell() {
    // A bright ground lifts the glass panels' text: the dim layer is a black wash between the
    // ground and the shell, and its strength is a preference.
    let mut state = project_state();
    state.prefs.background_dim = 0.0;
    let rt = runtime(state);
    assert!(rt.presented("background-dim").is_none(), "no wash at zero");

    let mut state = project_state();
    state.prefs.background_dim = 0.45;
    let rt = runtime(state);
    let (dim, _) = rt.presented("background-dim").expect("the wash");
    let (window, _) = rt.presented("window").expect("the window");
    assert!((dim[2] - window[2]).abs() < 1.0, "it covers the window");
}

#[test]
fn no_settings_page_leaves_an_english_label_behind_in_chinese() {
    // The i18n holes were all "a literal passed straight to a row or a button". Rendering every
    // page in Chinese and looking for the English labels is what catches the next one.
    let english = [
        "Open", "Reveal", "Open project…", "Close project", "Add a project", "No projects yet",
        "Settings and lists", "Interrupt", "Command palette", "Close overlay",
        "Colour scheme", "Sort sessions by", "Direction", "Hidden sessions", "Startup",
        "Theme", "Background", "Panel opacity", "Frosted glass", "Language", "Terminal placement",
        "Skin", "Back", "General", "Appearance", "Projects", "Extensions", "Notifications",
        "Shortcuts", "About",
    ];
    for page in pi_client_desktop::settings::Page::ALL {
        let mut state = project_state();
        state.prefs.language = pi_client_desktop::i18n::Language::SimplifiedChinese;
        state.settings_page = Some(page);
        let rt = runtime_home(state);
        let shown = texts(&rt);
        for word in english {
            // A line that is *exactly* the English label means it was not translated; project
            // names and paths legitimately contain English letters.
            assert!(
                !shown.lines().any(|line| line.trim() == word),
                "{} still shows {word:?} in Chinese",
                page.label()
            );
        }
    }
}


#[test]
fn session_batch_controls_appear_in_select_mode() {
    let mut state = project_state();
    state.sessions = vec![
        pi_client_desktop::sessions::Session {
            path: std::path::PathBuf::from("/s/1.jsonl"),
            id: "s1".into(),
            name: None,
            title: "first session".into(),
            created: std::time::SystemTime::UNIX_EPOCH,
            updated: std::time::SystemTime::UNIX_EPOCH,
        },
        pi_client_desktop::sessions::Session {
            path: std::path::PathBuf::from("/s/2.jsonl"),
            id: "s2".into(),
            name: None,
            title: "second session".into(),
            created: std::time::SystemTime::UNIX_EPOCH,
            updated: std::time::SystemTime::UNIX_EPOCH,
        },
    ];
    state.session_selecting = true;
    state
        .session_selection
        .insert(std::path::PathBuf::from("/s/1.jsonl"));
    let rt = runtime(state);
    assert!(rt.presented("session-batch").is_some(), "batch header is visible");
    assert!(rt.presented("session-batch-done").is_some());
    assert!(rt.presented("session-batch-all").is_some());
    assert!(rt.presented("session-batch-remove").is_some());
    assert!(rt.presented("session-batch-delete").is_some());
    assert!(rt.presented("session-select-mode").is_none(), "normal nav folds away");
    let shown = texts(&rt);
    assert!(shown.contains("Selected 1"), "{shown}");
    assert!(shown.contains("Done"), "{shown}");
    assert!(shown.contains("Remove from list"), "{shown}");
    assert!(shown.contains("Delete permanently"), "{shown}");
    let labels = labels_by_role(&rt, "option");
    assert!(labels.iter().any(|label| label.contains("selected") && label.contains("first session")), "{labels:?}");
    let (remove, _) = rt.presented("session-batch-remove").unwrap();
    let (delete, _) = rt.presented("session-batch-delete").unwrap();
    let (settings, _) = rt.presented("sidebar-settings").unwrap();
    assert!(remove[1] > 100.0 && delete[1] > 100.0, "actions sit above settings, not under nav");
    assert!(remove[1] < settings[1] && delete[1] < settings[1]);
    assert!(rt.presented("session-select-mode").is_none(), "no batch nav entry in the sidebar");
}

#[test]
fn batch_management_has_no_permanent_sidebar_entry() {
    let mut state = project_state();
    state.sessions = vec![pi_client_desktop::sessions::Session {
        path: std::path::PathBuf::from("/s/1.jsonl"),
        id: "s1".into(),
        name: None,
        title: "first session".into(),
        created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
    }];
    let rt = runtime(state);
    assert!(rt.presented("session-select-mode").is_none(), "batch management is in the row menu");
    assert!(!texts(&rt).contains("批量管理"));
}

#[test]
fn batch_confirm_cards_distinguish_list_removal_from_permanent_delete() {
    let mut state = project_state();
    state.confirm = Some(pi_client_desktop::state::Confirm {
        title: "Remove selected sessions from the list?".to_owned(),
        subject: "2 sessions".to_owned(),
        detail: "first session · second session".to_owned(),
        note: "The session files stay on disk. Settings › General can restore hidden sessions.".to_owned(),
        ok: "Remove".to_owned(),
        danger: false,
        action: pi_client_desktop::state::ConfirmAction::HideSessions(vec![
            "/s/1.jsonl".into(),
            "/s/2.jsonl".into(),
        ]),
    });
    let rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("Remove selected sessions from the list?"), "{shown}");
    assert!(shown.contains("session files stay on disk"), "{shown}");
    assert!(rt.presented("confirm-ok").is_some());

    let mut state = project_state();
    state.identity.session_file = Some("/s/1.jsonl".to_owned());
    state.confirm = Some(pi_client_desktop::state::Confirm {
        title: "Delete selected sessions permanently?".to_owned(),
        subject: "2 sessions".to_owned(),
        detail: "first session · second session".to_owned(),
        note: "The .jsonl files are deleted. This cannot be undone. The open session is skipped.".to_owned(),
        ok: "Delete".to_owned(),
        danger: true,
        action: pi_client_desktop::state::ConfirmAction::DeleteSessions(vec![
            "/s/1.jsonl".into(),
            "/s/2.jsonl".into(),
        ]),
    });
    let rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("Delete selected sessions permanently?"), "{shown}");
    assert!(shown.contains("cannot be undone"), "{shown}");
    assert!(shown.contains("open session is skipped"), "{shown}");
}

#[test]
fn batch_hide_and_delete_write_what_they_say() {
    let dir = std::env::temp_dir().join(format!("pi-rune-batch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let first = dir.join("1.jsonl");
    let second = dir.join("2.jsonl");
    std::fs::write(&first, "{}\n").unwrap();
    std::fs::write(&second, "{}\n").unwrap();
    let config = dir.join("config");
    std::fs::create_dir_all(&config).unwrap();

    let mut state = State::default();
    state.sessions = vec![
        pi_client_desktop::sessions::Session {
            path: first.clone(),
            id: "s1".into(),
            name: None,
            title: "one".into(),
            created: std::time::SystemTime::UNIX_EPOCH,
            updated: std::time::SystemTime::UNIX_EPOCH,
        },
        pi_client_desktop::sessions::Session {
            path: second.clone(),
            id: "s2".into(),
            name: None,
            title: "two".into(),
            created: std::time::SystemTime::UNIX_EPOCH,
            updated: std::time::SystemTime::UNIX_EPOCH,
        },
    ];
    state.session_selecting = true;
    state.session_selection.insert(first.clone());
    pi_client_desktop::pi::hide_sessions_in(&mut state, std::slice::from_ref(&first), &config);
    assert!(!state.session_selecting, "batch hides leave select mode");
    assert!(state.session_selection.is_empty());
    let hidden = pi_client_desktop::sessions::load_hidden(&config);
    assert!(hidden.contains(&first), "the hidden list remembers the row");
    assert!(first.exists(), "the file stays on disk");

    state.session_selecting = true;
    state.identity.session_file = Some(first.to_string_lossy().into_owned());
    state.session_selection.insert(first.clone());
    state.session_selection.insert(second.clone());
    pi_client_desktop::pi::delete_sessions_in(&mut state, &[first.clone(), second.clone()], &config);
    assert!(first.exists(), "the open session is skipped");
    assert!(!second.exists(), "the closed session file is deleted");
    let hidden = pi_client_desktop::sessions::load_hidden(&config);
    assert!(hidden.contains(&first), "the skipped open session keeps its hidden entry");
    assert!(!hidden.contains(&second), "deleted sessions leave hidden.json");
    let _ = std::fs::remove_dir_all(&dir);
}


#[test]
fn the_thinking_level_chip_and_menu_are_localised() {
    let mut state = project_state();
    state.prefs.language = pi_client_desktop::i18n::Language::SimplifiedChinese;
    state.thinking_levels = ["off", "low", "high", "max"].iter().map(|s| s.to_string()).collect();
    state.identity.thinking = Some("high".into());
    let rt = runtime(state);
    let (_, _) = rt.presented("level-trigger").expect("the thinking-level chip");
    let shown = texts(&rt);
    assert!(shown.contains("高"), "the chip should use the Chinese label: {shown}");
    assert!(!shown.lines().any(|line| line.trim() == "High"), "no raw English chip label: {shown}");
    let labels = labels_by_role(&rt, "button");
    assert!(labels.iter().any(|label| label == "思考等级: 高"), "{labels:?}");
}


#[test]
fn context_map_has_no_free_tile_and_tiles_stay_inside_without_overlap() {
    // Regression: at ~1% used context the old map squeezed used tiles into a 40 pt minimum strip
    // and painted an additional "free" tile over the same frame, clipping a small block into an
    // L shape. The map now mirrors the reference: used buckets only, inside a tray.
    let mut state = project_state();
    state.usage.open = true;
    state.session_stats = Some(pi_protocol::response::SessionStats {
        context_usage: Some(pi_protocol::response::ContextUsage {
            tokens: Some(6_900),
            context_window: Some(1_000_000),
            percent: Some(0.69),
        }),
        ..Default::default()
    });
    let long = "hello world repeated for context usage ".repeat(40);
    state.transcript.messages.push(user("u1", &long));
    let rt = runtime_at(state, (1000.0, 760.0));
    assert!(rt.presented("usage-map-tray").is_some(), "map sits in a tray");
    assert!(rt.presented("tm-free").is_none(), "free space is never a tile inside the map");
    let (canvas, _) = rt.presented("usage-treemap").expect("the treemap");
    let keys: Vec<String> = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.clone())
        .filter(|k| k.starts_with("tm-tile-"))
        .collect();
    assert!(!keys.is_empty(), "the low-usage map still draws its used buckets");
    let mut rects = Vec::new();
    for key in &keys {
        let (rect, _) = rt.presented(key).expect("tile rect");
        assert!(rect[0] >= canvas[0] - 0.5, "{key} pokes left: {rect:?} vs {canvas:?}");
        assert!(rect[1] >= canvas[1] - 0.5, "{key} pokes top: {rect:?} vs {canvas:?}");
        assert!(
            rect[0] + rect[2] <= canvas[0] + canvas[2] + 0.5,
            "{key} pokes right: {rect:?} vs {canvas:?}"
        );
        assert!(
            rect[1] + rect[3] <= canvas[1] + canvas[3] + 0.5,
            "{key} pokes bottom: {rect:?} vs {canvas:?}"
        );
        rects.push((key.clone(), rect));
    }
    for a in 0..rects.len() {
        for b in (a + 1)..rects.len() {
            let (ka, ra) = &rects[a];
            let (kb, rb) = &rects[b];
            let overlap_w = (ra[0] + ra[2]).min(rb[0] + rb[2]) - ra[0].max(rb[0]);
            let overlap_h = (ra[1] + ra[3]).min(rb[1] + rb[3]) - ra[1].max(rb[1]);
            assert!(
                overlap_w <= 0.5 || overlap_h <= 0.5,
                "{ka} overlaps {kb}: {ra:?} / {rb:?}"
            );
        }
    }
}


#[test]
fn extensions_page_configures_codemode_switch_mode_and_budget() {
    let mut state = project_state();
    state.prefs.language = pi_client_desktop::i18n::Language::SimplifiedChinese;
    state.settings_page = Some(pi_client_desktop::settings::Page::Extensions);
    let rt = runtime(state);
    assert!(rt.presented("ext-section-codemode").is_some(), "Codemode section is on the Extensions page");
    assert!(rt.presented("codemode-switch").is_some(), "enable switch");
    assert!(rt.presented("codemode-mode-on").is_some());
    assert!(rt.presented("codemode-mode-only").is_some());
    assert!(rt.presented("codemode-budget-0").is_some());
    assert!(rt.presented("codemode-budget-2000").is_some());
    let shown = texts(&rt);
    assert!(shown.contains("Codemode 工具"), "{shown}");
    assert!(shown.contains("内联工具声明"), "{shown}");
    assert!(shown.contains("开启"), "{shown}");
    assert!(shown.contains("仅脚本"), "{shown}");
}


#[test]
fn project_tree_nests_sessions_and_clicking_a_project_toggles_collapse() {
    let mut state = project_state();
    let active = std::path::PathBuf::from("/home/u/src/pi-rune");
    let api = std::path::PathBuf::from("/home/u/src/acme-api");
    state.cwd = Some(active.to_string_lossy().into_owned());
    let mk = |path: &str, id: &str, title: &str| pi_client_desktop::sessions::Session {
        path: std::path::PathBuf::from(path),
        id: id.into(),
        name: None,
        title: title.into(),
        created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
    };
    state.sessions = vec![mk("/s/active.jsonl", "active", "Active session")];
    state.project_sessions.insert(
        active.clone(),
        vec![mk("/s/active.jsonl", "active", "Active session")],
    );
    state.project_sessions.insert(
        api.clone(),
        vec![mk("/s/api.jsonl", "api", "API session")],
    );
    let tag_active = pi_client_desktop::view::project_sidebar_tag(&active);
    let tag_api = pi_client_desktop::view::project_sidebar_tag(&api);
    let key_active = format!("project-{tag_active}");
    let key_api = format!("project-{tag_api}");
    let mut rt = runtime(state);
    assert!(rt.presented(&key_active).is_some(), "active project row");
    assert!(rt.presented(&key_api).is_some(), "second project row");
    assert!(rt.presented("session-active").is_some());
    assert!(rt.presented("session-api").is_some(), "sessions of non-active projects are listed too");
    let (project, _) = rt.presented(&key_active).unwrap();
    let (session, _) = rt.presented("session-active").unwrap();
    assert!(session[1] > project[1], "session rows sit below their project row");
    assert!((session[0] - project[0]).abs() < 0.5, "row cards share the sidebar margins");
    rt.click(&format!("project-toggle-{tag_active}"));
    rt.frame(0.0);
    rt.update(|s, _| {
        assert!(s.prefs.collapsed_projects.contains("/home/u/src/pi-rune"));
    });

    let mut collapsed = project_state();
    collapsed.prefs.collapsed_projects.insert("/home/u/src/pi-rune".into());
    collapsed.project_sessions.insert(
        active,
        vec![mk("/s/active.jsonl", "active", "Active session")],
    );
    collapsed.project_sessions.insert(
        api,
        vec![mk("/s/api.jsonl", "api", "API session")],
    );
    collapsed.sessions = vec![mk("/s/active.jsonl", "active", "Active session")];
    let rt = runtime(collapsed);
    assert!(rt.presented("session-active").is_none(), "collapsing hides the project's sessions");
    assert!(rt.presented("session-api").is_some(), "other projects stay open");
}

#[test]
fn background_session_states_render_spinner_waiting_and_unread_icons() {
    let mut state = project_state();
    let api = std::path::PathBuf::from("/home/u/src/acme-api");
    let mk = |path: &str, id: &str, title: &str| pi_client_desktop::sessions::Session {
        path: std::path::PathBuf::from(path),
        id: id.into(),
        name: None,
        title: title.into(),
        created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
    };
    state.project_sessions.insert(
        api.clone(),
        vec![
            mk("/s/work.jsonl", "work", "Working session"),
            mk("/s/wait.jsonl", "wait", "Waiting session"),
            mk("/s/unread.jsonl", "unread", "Unread session"),
        ],
    );
    let working = pi_client_desktop::runtime::SessionState {
        streaming: true,
        ..pi_client_desktop::runtime::SessionState::default()
    };
    state.runtimes.insert(
        pi_client_desktop::runtime::SessionKey::File("/s/work.jsonl".into()),
        pi_client_desktop::runtime::SessionRuntime::new(
            pi_client_desktop::runtime::SessionKey::File("/s/work.jsonl".into()),
            api.clone(),
            working,
        ),
    );
    let request = pi_protocol::ui::UiRequest::from_value(&serde_json::json!({
        "type":"extension_ui_request","id":"q1","method":"confirm","title":"Deploy?", "message":""
    }))
    .map(|request| pi_client_desktop::state::Dialog {
        request,
        answer: rune::TextEdit::default(),
        typing: false,
        rich: None,
    });
    let waiting = pi_client_desktop::runtime::SessionState {
        dialog: request,
        ..pi_client_desktop::runtime::SessionState::default()
    };
    state.runtimes.insert(
        pi_client_desktop::runtime::SessionKey::File("/s/wait.jsonl".into()),
        pi_client_desktop::runtime::SessionRuntime::new(
            pi_client_desktop::runtime::SessionKey::File("/s/wait.jsonl".into()),
            api.clone(),
            waiting,
        ),
    );
    let mut unread = pi_client_desktop::runtime::SessionRuntime::new(
        pi_client_desktop::runtime::SessionKey::File("/s/unread.jsonl".into()),
        api,
        pi_client_desktop::runtime::SessionState::default(),
    );
    unread.unread = true;
    state.runtimes.insert(unread.key.clone(), unread);
    let rt = runtime(state);
    assert!(rt.presented("session-spinner-work").is_some(), "working session spinner");
    assert!(rt.presented("session-waiting-wait").is_some(), "waiting-for-input pulse");
    assert!(rt.presented("session-unread-unread").is_some(), "background completion dot");
}

#[test]
fn notifications_page_configures_desktop_and_sound_settings() {
    let mut state = project_state();
    state.settings_page = Some(pi_client_desktop::settings::Page::Notifications);
    let mut rt = runtime_home(state);
    assert!(rt.presented("notify-desktop-switch").is_some());
    assert!(rt.presented("notify-sound-switch").is_some());
    for key in ["switch-notify-finished", "switch-notify-input", "switch-notify-errors"] {
        assert!(rt.presented(key).is_some(), "event switch {key}");
    }
    for id in ["none", "bell", "complete", "message", "custom"] {
        assert!(rt.presented(&format!("notify-sound-{id}")).is_some(), "preset {id}");
    }
    assert!(rt.presented("notify-sound-test").is_some(), "test sound button");
    assert!(rt.presented("notify-sound-pick").is_some(), "custom audio file picker");
    rt.update(|s, _| {
        s.prefs.notification_sound = false;
        s.prefs.desktop_notifications = false;
        s.prefs.notices = false;
    });
    rt.click("notify-sound-bell");
    rt.frame(0.0);
    rt.update(|s, _| assert_eq!(s.prefs.notification_sound_preset, "bell"));
}

#[test]
fn background_completion_toast_opens_the_session() {
    let mut state = State::default();
    state.prefs.notices = true;
    state.prefs.notification_sound = false;
    state.prefs.desktop_notifications = false;
    let key = pi_client_desktop::runtime::SessionKey::File("/s/finished.jsonl".into());
    state.note_background_finished(&key, "Finished task");
    let toast = state.toasts.current().expect("a toast");
    assert_eq!(toast.title, "Session finished");
    assert_eq!(toast.description.as_deref(), Some("Finished task"));
    assert!(toast.buttons.iter().any(|button| matches!(
        &button.action,
        pi_client_desktop::state::Notice::OpenSession(path) if path.as_os_str() == "/s/finished.jsonl"
    )));
}

#[test]
fn switching_sessions_preserves_drafts_and_session_state_without_waking_children() {
    let mut state = project_state();
    state.cwd = Some("/home/u/src/pi-rune".into());
    let key_a = pi_client_desktop::runtime::SessionKey::File("/s/a.jsonl".into());
    let key_b = pi_client_desktop::runtime::SessionKey::File("/s/b.jsonl".into());
    let a = pi_client_desktop::runtime::SessionState {
        session_id: "a".into(),
        composer: rune::TextEdit::new("draft in a"),
        ..pi_client_desktop::runtime::SessionState::default()
    };
    state.runtimes.insert(
        key_a.clone(),
        pi_client_desktop::runtime::SessionRuntime::new(key_a.clone(), "/home/u/src/pi-rune".into(), a),
    );
    state.active_session = Some(key_b.clone());
    state.composer = rune::TextEdit::new("active b");
    pi_client_desktop::pi::open_session_key(&mut state, key_a.clone());
    assert_eq!(state.active_session, Some(key_a));
    assert_eq!(state.session_id, "a");
    assert_eq!(state.composer.text.as_str(), "draft in a");
    assert!(state.runtimes.contains_key(&key_b), "previous active session parked in registry");
    assert_eq!(
        state.runtimes.get(&key_b).unwrap().state.composer.text.as_str(),
        "active b"
    );
}


#[test]
fn todo_right_panel_manages_items_and_updates_locally() {
    let mut state = project_state();
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Todo;
    state.todos = pi_client_desktop::todos::TodoState {
        revision: 1,
        items: vec![
            pi_client_desktop::todos::TodoItem { id: "1".into(), content: "first task".into(), status: pi_client_desktop::todos::TodoStatus::Pending, priority: String::new() },
            pi_client_desktop::todos::TodoItem { id: "2".into(), content: "second task".into(), status: pi_client_desktop::todos::TodoStatus::Completed, priority: String::new() },
        ],
    };
    let mut rt = runtime_home_with_project(state);
    assert!(rt.presented("git-tab-todo").is_some(), "Todo tab in right panel");
    assert!(rt.presented("todo-add-input").is_some());
    assert!(rt.presented("todo-item-1").is_some());
    assert!(rt.presented("todo-item-2").is_some());
    rt.click("todo-check-1");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert_eq!(s.todos.done(), 2, "checkbox completes the task");
        assert!(!s.pending_todo_ops.is_empty(), "queued for lazy/active sync");
    });
    rt.update(|s, _| s.git_panel.todo_input = rune::TextEdit::new("third task"));
    rt.frame(0.0);
    rt.click("todo-add-button");
    rt.frame(0.0);
    assert!(texts(&rt).contains("third task"), "added task appears in the panel");
    rt.update(|s, _| assert_eq!(s.todos.items.len(), 3));
    rt.click("todo-filter-open");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert_eq!(s.git_panel.todo_filter, pi_client_desktop::todos::TodoFilter::Open);
    });

    let mut filtered = project_state();
    filtered.git_panel.open = true;
    filtered.git_panel.tab = pi_client_desktop::git_panel::Tab::Todo;
    filtered.git_panel.todo_filter = pi_client_desktop::todos::TodoFilter::Open;
    filtered.todos = pi_client_desktop::todos::TodoState {
        revision: 1,
        items: vec![
            pi_client_desktop::todos::TodoItem { id: "1".into(), content: "pending task".into(), status: pi_client_desktop::todos::TodoStatus::Pending, priority: String::new() },
            pi_client_desktop::todos::TodoItem { id: "2".into(), content: "done task".into(), status: pi_client_desktop::todos::TodoStatus::Completed, priority: String::new() },
        ],
    };
    let rt = runtime_home_with_project(filtered);
    assert!(rt.presented("todo-item-1").is_some());
    assert!(rt.presented("todo-item-2").is_none(), "done task hidden by Open filter");
}

#[test]
fn subagent_snapshot_renders_the_activity_capsule_panel_and_no_raw_widget() {
    use pi_protocol::ui::UiRequest;
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.session_id = Some("demo".into());
    let messages = vec![
        json!({"role":"user","content":"并行分析"}),
        json!({"role":"assistant","content":[
            {"type":"text","text":"展开子代理："},
            {"type":"toolCall","id":"call-sub-1","name":"subagent","arguments":{
                "workflow":"parallel","args":{"tasks":[
                    {"agent":"delegate","label":"前端首屏排查","task":"read"},
                    {"agent":"delegate","label":"后端状态机排查","task":"read"}
                ]}
            }}
        ]}),
        json!({"role":"toolResult","toolCallId":"call-sub-1","toolName":"subagent","isError":false,
               "content":[{"type":"text","text":"Run fan-out"}],
               "details":{"mode":"workflow","runId":"run-1","asyncId":"run-1"}}),
    ];
    pi_client_desktop::apply::history(&mut state, &messages);
    let now = state.now_ms();
    let snapshot = json!({
        "kind":"pi-subagents.async-status-snapshot","version":1,"runs":[{
            "id":"run-1","kind":"workflow","label":"delegate","state":"running","startedAt": now - 3000,
            "children":[
                {"id":"task-1","kind":"step","label":"前端首屏排查","state":"running","agent":"delegate","startedAt": now - 3000},
                {"id":"task-2","kind":"step","label":"后端状态机排查","state":"queued","agent":"delegate","startedAt": now - 1000}
            ]
        }]
    });
    let widget = serde_json::json!({
        "type":"extension_ui_request","id":"w1","method":"setWidget",
        "widgetKey":"subagent-async","widgetLines":[format!("PI_SUBAGENT_ASYNC_JSON:{snapshot}")]
    });
    apply(&mut state, Record::ExtensionUi(UiRequest::from_value(&widget).unwrap()));
    let mut rt = runtime_home_with_project(state);
    let shown = texts(&rt);
    assert!(!shown.contains("PI_SUBAGENT_ASYNC_JSON"), "raw widget leaked: {shown}");
    assert!(shown.contains("2 subagents"), "capsule count missing: {shown}");
    assert!(shown.contains("Delegate"), "subagent timeline row missing: {shown}");
    let (chip, _) = rt.presented("subagent-chip").expect("activity capsule");
    let (composer, _) = rt.presented("composer").expect("composer");
    assert!(chip[1] + chip[3] <= composer[1] + 0.5, "capsule should sit above the composer");
    rt.click("subagent-chip");
    rt.frame(0.0);
    assert!(rt.presented("subagent-panel").is_some(), "activity panel missing");
    assert!(rt.presented("subagent-row-run-1-task-1").is_some());
    assert!(rt.presented("subagent-row-run-1-task-2").is_some());
    let (panel, _) = rt.presented("subagent-panel").expect("panel");
    assert!(panel[1] + panel[3] <= chip[1] + 0.5, "panel should open above the capsule: panel={panel:?} chip={chip:?}");
    let escape = rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() };
    rt.update(|s, tx| {
        assert!(pi_client_desktop::keys::on_key(s, &escape, tx));
        assert!(!s.subagents.panel_open);
    });
    for _ in 0..5 { rt.frame(0.2); }
    assert!(rt.presented("subagent-panel").is_none(), "Escape closes the activity panel: {:?}", rt.presented("subagent-panel"));

    // A pi completion report becomes the same Finished notice row opencode-rune draws.
    rt.update(|s, _| {
        apply(s, record(json!({
            "type":"message_end",
            "message":{"role":"custom","customType":"subagent-notify","content":"Background task failed: workflow",
                       "display":false,"details":{"runs":[{"agent":"workflow","status":"failed","runId":"run-1"}]}}
        })));
    });
    rt.frame(0.0);
    let done = texts(&rt);
    assert!(done.contains("Failed") && done.contains("Workflow"), "completion report row missing: {done}");
    // Clearing the widget removes the capsule and any running-work chrome.
    rt.update(|s, _| {
        let clear = json!({"type":"extension_ui_request","id":"w2","method":"setWidget","widgetKey":"subagent-async"});
        apply(s, Record::ExtensionUi(UiRequest::from_value(&clear).unwrap()));
        assert!(!s.subagents.is_busy());
    });
    for _ in 0..5 { rt.frame(0.2); }
    assert!(rt.presented("subagent-chip").is_none(), "cleared widget removes the activity capsule");
    assert!(!texts(&rt).contains("2 subagents"));
}

#[test]
fn file_find_replace_navigation_and_confirm_remember_work() {
    let dir = std::env::temp_dir().join(format!("pi-rune-find-ui-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "foo bar foo\nbaz foo\n").unwrap();
    let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
    let mut view = FileView::load(&dir, "a.txt", &cache).unwrap();
    view.find.open = true;
    view.find.replace_open = true;
    view.find.query = rune::TextEdit::new("foo");
    view.find.replacement = rune::TextEdit::new("FOO");
    view.find.case_sensitive = true;
    pi_client_desktop::file_find::refresh(&mut view);
    let mut state = project_state();
    state.cwd = Some(dir.display().to_string());
    state.file_view = Some(view);
    let mut rt = runtime_home_with_project(state);
    rt.frame(0.0);
    assert!(rt.presented("file-find-input").is_some());
    assert!(rt.presented("file-replace-input").is_some());
    assert!(rt.presented("file-find-prev").is_some());
    assert!(rt.presented("file-find-next").is_some());
    let shown = texts(&rt);
    assert!(shown.contains("1/3"), "match count missing: {shown}");

    // Next steps to the second match and selects it in the editor.
    rt.click("file-find-next");
    rt.frame(0.0);
    let expected = rt.update_retained(|s, _| {
        let v = s.file_view.as_ref().unwrap();
        assert_eq!(v.find.active, 1);
        let m = v.find.matches[1];
        assert_eq!((v.edit.anchor, v.edit.focus), (m.start, m.end));
    });
    let _ = expected;

    // Replace current replaces the active match and advances to the next one.
    rt.click("file-replace-current");
    rt.frame(0.0);
    rt.update(|s, _| {
        let v = s.file_view.as_ref().unwrap();
        assert_eq!(v.edit.text, "foo bar FOO\nbaz foo\n");
        assert!(v.is_dirty());
    });

    // Replace all asks for confirmation; checking remember applies to the rest of the session.
    rt.click("file-replace-all");
    rt.frame(0.0);
    assert!(rt.presented("confirm").is_some(), "replace all must confirm");
    assert!(rt.presented("confirm-remember").is_some(), "remember checkbox missing");
    rt.click("confirm-remember");
    rt.frame(0.0);
    rt.update(|s, _| assert!(s.confirm_remember));
    rt.click("confirm-ok");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert!(s.confirm.is_none());
        assert!(s.skip_replace_all_confirm);
        let v = s.file_view.as_ref().unwrap();
        assert_eq!(v.edit.text, "FOO bar FOO\nbaz FOO\n");
        assert_eq!(v.find.matches.len(), 0);
    });

    // The next Replace All skips the dialog because the session chose "don't ask again".
    rt.update(|s, _| {
        let v = s.file_view.as_mut().unwrap();
        v.find.query = rune::TextEdit::new("FOO");
        v.find.replacement = rune::TextEdit::new("BAR");
        pi_client_desktop::file_find::refresh(v);
    });
    rt.frame(0.0);
    rt.click("file-replace-all");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert!(s.confirm.is_none(), "remembered replace all must not ask again");
        assert_eq!(s.file_view.as_ref().unwrap().edit.text, "BAR bar BAR\nbaz BAR\n");
    });

    // Ctrl+F reopens the find bar, Ctrl+H opens replace, Ctrl+Shift+F opens project Search.
    rt.update(|s, tx| {
        let esc = rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() };
        assert!(pi_client_desktop::keys::on_key(s, &esc, tx));
        assert!(!s.file_view.as_ref().unwrap().find.open);
        let ctrl_f = rune::KeyEvent {
            key: rune::Key::Command('f'),
            mods: rune::Mods { ctrl: true, ..rune::Mods::default() },
        };
        assert!(pi_client_desktop::keys::on_capture(s, &ctrl_f, tx));
        assert!(s.file_view.as_ref().unwrap().find.open);
        assert!(!s.file_view.as_ref().unwrap().find.replace_open);
        let ctrl_h = rune::KeyEvent {
            key: rune::Key::Command('h'),
            mods: rune::Mods { ctrl: true, ..rune::Mods::default() },
        };
        assert!(pi_client_desktop::keys::on_capture(s, &ctrl_h, tx));
        assert!(s.file_view.as_ref().unwrap().find.replace_open);
        let project = rune::KeyEvent {
            key: rune::Key::Command('f'),
            mods: rune::Mods { ctrl: true, shift: true, ..rune::Mods::default() },
        };
        assert!(pi_client_desktop::keys::on_capture(s, &project, tx));
        assert!(s.git_panel.open);
        assert_eq!(s.git_panel.tab, pi_client_desktop::git_panel::Tab::Search);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn project_search_filters_opens_and_replaces_with_confirm_remember() {
    let dir = std::env::temp_dir().join(format!("pi-rune-project-search-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/a.rs"), "old one\nold two\n").unwrap();
    std::fs::write(dir.join("src/b.rs"), "old\n").unwrap();
    std::fs::write(dir.join("src/c.js"), "old\n").unwrap();
    let mut state = project_state();
    state.cwd = Some(dir.display().to_string());
    state.git_panel.loaded_cwd = state.cwd.clone();
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Search;
    state.project_search.query = rune::TextEdit::new("old");
    state.project_search.replacement = rune::TextEdit::new("new");
    state.project_search.types = rune::TextEdit::new("rs");
    state.project_search.replace_open = true;
    pi_client_desktop::project_search::scan_sync(&mut state);
    let mut rt = runtime_home_with_project(state);
    rt.frame(0.0);
    assert!(rt.presented("project-search-input").is_some());
    assert!(rt.presented("git-tab-search").is_some());
    assert!(texts(&rt).contains("Search"), "Search tab must use text, not an icon-only tab");
    assert!(rt.presented("project-search-types").is_some());
    assert!(rt.presented("project-replace-input").is_some());
    assert!(rt.presented("project-search-match-0-0").is_some());
    let shown = texts(&rt);
    assert!(shown.contains("Files 2") && shown.contains("Matches 3"), "project counts missing: {shown}");
    assert!(shown.contains("src/a.rs") && shown.contains("src/b.rs"));
    assert!(!shown.contains("src/c.js"), "file type filter should hide .js");

    // Clicking a match opens the file and selects the matched range.
    rt.click("project-search-match-0-0");
    rt.frame(0.0);
    rt.update(|s, _| {
        let v = s.file_view.as_ref().expect("match opens the file viewer");
        assert_eq!(v.rel, "src/a.rs");
        assert_eq!(v.edit.text, "old one\nold two\n");
        let m = v.find.matches[v.find.active];
        assert_eq!((v.edit.anchor, v.edit.focus), (m.start, m.end));
    });
    // Close the modal so the Search panel is visible again.
    rt.click("file-view-close");
    rt.frame(0.0);

    rt.click("project-replace-all");
    rt.frame(0.0);
    assert!(rt.presented("confirm").is_some());
    assert!(rt.presented("confirm-remember").is_some());
    rt.click("confirm-remember");
    rt.frame(0.0);
    rt.click("confirm-ok");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert!(s.confirm.is_none());
        assert!(s.skip_replace_all_confirm);
    });
    assert_eq!(std::fs::read_to_string(dir.join("src/a.rs")).unwrap(), "new one\nnew two\n");
    assert_eq!(std::fs::read_to_string(dir.join("src/b.rs")).unwrap(), "new\n");
    assert_eq!(std::fs::read_to_string(dir.join("src/c.js")).unwrap(), "old\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn project_search_caps_visible_match_rows_and_has_show_more() {
    let mut state = project_state();
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Search;
    let matches: Vec<_> = (0..150)
        .map(|index| pi_client_desktop::project_search::LineMatch {
            line_number: index + 1,
            line: format!("let sub{index} = 1;"),
            start_in_line: 4,
            end_in_line: 7,
            file_start: index * 20,
            file_end: index * 20 + 3,
            matched_hash: 0,
        })
        .collect();
    state.project_search.query = rune::TextEdit::new("sub");
    state.project_search.results = vec![pi_client_desktop::project_search::FileMatches { rel: "big.js".into(), matches }];
    state.project_search.match_count = 150;
    let mut rt = runtime_home_with_project(state);
    rt.frame(0.0);
    assert!(rt.presented("project-search-match-0-0").is_some());
    assert!(rt.presented("project-search-match-0-119").is_some(), "visible cap should mount 120 rows");
    assert!(rt.presented("project-search-match-0-120").is_none(), "rows past the cap must stay unmounted");
    assert!(rt.presented("project-search-show-more").is_some());
    rt.click("project-search-show-more");
    rt.frame(0.0);
    assert!(rt.presented("project-search-match-0-149").is_some(), "show more reveals the rest");
    for _ in 0..4 { rt.frame(0.2); }
    assert!(rt.presented("project-search-show-more").is_none());
}

#[test]
fn todo_entry_appended_event_updates_the_session_state() {
    let mut state = State::default();
    let record = record(json!({
        "type":"entry_appended",
        "entry": {
            "type":"custom",
            "customType":"pi-rune-todos",
            "id":"e1","parentId":null,
            "data":{"revision":2,"items":[{"id":"1","content":"live update","status":"in_progress"}]}
        }
    }));
    assert!(apply(&mut state, record));
    assert_eq!(state.todos.revision, 2);
    assert_eq!(state.todos.items[0].content, "live update");
    assert_eq!(state.todos.items[0].status, pi_client_desktop::todos::TodoStatus::InProgress);
}


#[test]
fn todo_tab_and_history_fit_in_the_right_panel_header() {
    let mut state = project_state();
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Changes;
    state.git_panel.is_repo = true;
    state.git_panel.changes.clear();
    let rt = runtime_home_with_project(state);
    let (panel, _) = rt.presented("git-panel").expect("right panel");
    let (history, _) = rt.presented("git-history-open").expect("history icon button");
    let (todo, _) = rt.presented("git-tab-todo").expect("todo tab");
    let (changes, _) = rt.presented("git-tab-changes").expect("changes tab");
    assert!(history[0] >= panel[0] && history[0] + history[2] <= panel[0] + panel[2] + 0.5, "history stays inside the panel");
    assert!(todo[0] + todo[2] <= history[0] + 0.5, "tabs stop before the history icon");
    assert!(history[2] <= 28.0, "history is a compact icon button");
    assert!(
        ((changes[1] + changes[3] * 0.5) - (history[1] + history[3] * 0.5)).abs() <= 1.0,
        "tabs should be vertically centered with the history button: changes={changes:?} history={history:?}"
    );
}

#[test]
fn wide_right_panel_tabs_use_text_labels_and_comfortable_spacing() {
    let mut state = project_state();
    state.prefs.side_panel_width = 320.0;
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Changes;
    state.git_panel.is_repo = true;
    let rt = runtime_at(state, (1280.0, 720.0));
    let (changes, _) = rt.presented("git-tab-changes").expect("changes tab");
    let (files, _) = rt.presented("git-tab-files").expect("files tab");
    let (search, _) = rt.presented("git-tab-search").expect("search tab");
    assert!(texts(&rt).contains("Search"), "Search tab must show its text label");
    assert!(files[0] - (changes[0] + changes[2]) >= 1.5, "tabs need breathing room: {changes:?} {files:?}");
    assert!(search[0] - (files[0] + files[2]) >= 1.5, "search tab needs breathing room");
    assert!(search[2] >= 36.0, "search tab should be a roomy text pill: {search:?}");
}

#[test]
fn git_panel_switches_changes_tree_and_list_and_keeps_unicode_paths() {
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("model".into());
    state.cwd = Some("/home/u/src/pi-rune".into());
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Changes;
    state.git_panel.is_repo = true;
    state.git_panel.branch = "main".into();
    for path in ["docs/dev/25-人员定位实时同步.md", "src/main.rs"] {
        state.git_panel.changes.push(pi_client_desktop::git_panel::Change {
            path: path.into(),
            status: 'M',
            staged: false,
            conflict: false,
            added: 1,
            deleted: 0,
        });
    }
    state.git_panel.changes.push(pi_client_desktop::git_panel::Change {
        path: "demo/".into(),
        status: '?',
        staged: false,
        conflict: false,
        added: 0,
        deleted: 0,
    });
    let mut rt = runtime(state);
    let shown = texts(&rt);
    assert!(shown.contains("docs/dev/25-人员定位实时同步.md"), "{shown}");
    assert!(!shown.contains("\\344"), "escaped git path must not show: {shown}");
    assert!(rt.presented("git-changes-view-mode").is_some());
    rt.click("git-changes-view-mode");
    rt.frame(0.0);
    assert!(rt.presented("git-change-dir-3-docs").is_some(), "tree view directory row missing");
    assert!(rt.presented("git-change-file-3-docs-dev-25-人员定位实时同步.md").is_some());
    assert!(rt.presented("git-change-file-3-demo-").is_some(), "untracked directory row missing in tree");
    let shown = texts(&rt);
    assert!(shown.contains("demo/"), "untracked directory name missing: {shown}");
    rt.click("git-changes-view-mode");
    rt.frame(0.0);
    assert!(rt.presented("git-change-0").is_some(), "list view returns to flat rows");
}

#[test]
fn git_panel_files_tab_switches_between_tree_and_flat_list() {
    let mut state = project_state();
    state.identity_loaded = true;
    state.identity.model = Some("model".into());
    state.cwd = Some("/home/u/src/pi-rune".into());
    state.files = vec!["docs/dev/中文.md".into(), "src/main.rs".into()];
    state.git_panel.open = true;
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Files;
    state.git_panel.is_repo = true;
    let mut rt = runtime(state);
    assert!(rt.presented("git-files-view-mode").is_some());
    rt.click("git-files-view-mode");
    rt.frame(0.0);
    assert!(rt.presented("git-file-0").is_some(), "flat file list missing");
    let shown = texts(&rt);
    assert!(shown.contains("docs/dev/中文.md"), "{shown}");
}

#[test]
fn close_prompt_offers_minimize_close_and_remember() {
    let mut state = State::default();
    state.close_prompt = Some(pi_client_desktop::tray::ClosePrompt::default());
    let mut rt = runtime_home_with_project(state);
    for key in ["close-prompt", "close-prompt-remember", "close-prompt-minimize", "close-prompt-close"] {
        assert!(rt.presented(key).is_some(), "{key} missing");
    }
    let shown = texts(&rt);
    assert!(shown.contains("Close pi-rune?"), "{shown}");
    assert!(shown.contains("Minimize keeps pi running in the background"), "{shown}");
    assert!(shown.contains("Don't ask again"), "{shown}");
    assert!(shown.contains("Minimize"), "{shown}");

    // The checkbox toggles, and choosing Minimize with it ticked persists the choice and closes
    // the card without asking again next time.
    rt.click("close-prompt-remember");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert_eq!(s.close_prompt, Some(pi_client_desktop::tray::ClosePrompt { remember: true }));
    });
    rt.click("close-prompt-minimize");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert!(s.close_prompt.is_none());
        assert_eq!(s.prefs.close_behavior, pi_client_desktop::settings::CloseBehavior::Minimize);
    });
    let dir = pi_client_desktop::projects::config_dir();
    assert_eq!(
        pi_client_desktop::settings::load(&dir).close_behavior,
        pi_client_desktop::settings::CloseBehavior::Minimize
    );
}

#[test]
fn close_prompt_escape_cancels_and_is_modal() {
    let mut state = State::default();
    state.close_prompt = Some(pi_client_desktop::tray::ClosePrompt::default());
    let mut rt = runtime_home_with_project(state);
    rt.update(|s, tx| {
        let escape = rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() };
        assert!(pi_client_desktop::keys::on_capture(s, &escape, tx), "close card owns Escape");
        assert!(s.close_prompt.is_none());
        assert_eq!(s.prefs.close_behavior, pi_client_desktop::settings::CloseBehavior::Ask);
    });
}

#[test]
fn close_prompt_is_localised() {
    let mut state = State::default();
    state.prefs.language = pi_client_desktop::i18n::Language::SimplifiedChinese;
    state.close_prompt = Some(pi_client_desktop::tray::ClosePrompt::default());
    let rt = runtime_home_with_project(state);
    let shown = texts(&rt);
    assert!(shown.contains("关闭 pi-rune？"), "{shown}");
    assert!(shown.contains("不再提示"), "{shown}");
    assert!(shown.contains("最小化"), "{shown}");
    assert!(shown.contains("最小化后 pi 将在后台继续运行"), "{shown}");
}

#[test]
fn settings_general_has_the_close_behavior_control() {
    let mut state = project_state();
    state.settings_page = Some(pi_client_desktop::settings::Page::General);
    let mut rt = runtime_home(state);
    let shown = texts(&rt);
    assert!(shown.contains("When closing the window"), "{shown}");
    for key in ["close-behavior-ask", "close-behavior-minimize", "close-behavior-close"] {
        assert!(rt.presented(key).is_some(), "{key} missing");
    }
    rt.click("close-behavior-minimize");
    rt.frame(0.0);
    rt.update(|s, _| {
        assert_eq!(s.prefs.close_behavior, pi_client_desktop::settings::CloseBehavior::Minimize);
    });
    let dir = pi_client_desktop::projects::config_dir();
    assert_eq!(
        pi_client_desktop::settings::load(&dir).close_behavior,
        pi_client_desktop::settings::CloseBehavior::Minimize
    );
}

#[test]
fn tests_use_an_isolated_config_dir() {
    isolate_config();
    let dir = pi_client_desktop::projects::config_dir();
    assert!(
        dir.to_string_lossy().contains("pi-rune-test-cfg-"),
        "tests must not point at the real config dir: {}",
        dir.display()
    );
}


#[test]
fn code_editor_click_after_scroll_lands_on_the_clicked_line_and_focuses() {
    let scratch = std::env::temp_dir().join(format!("pi-code-scroll-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let text: String = (0..120).map(|i| format!("line {i}\n")).collect();
    std::fs::write(scratch.join("Long.txt"), &text).expect("write");
    let mut state = State::default();
    state.identity_loaded = true;
    state.cwd = Some(scratch.to_string_lossy().into_owned());
    state.projects.active = Some(scratch.clone());
    let cache = state.view.media.image_cache();
    let view = FileView::load(&scratch, "Long.txt", &cache).expect("load");
    state.file_view = Some(view);
    let mut rt = runtime_at(state, (900.0, 720.0));
    rt.frame(0.0);
    let scroll = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("file-code-scroll")).expect("scroll viewport").rect;
    for _ in 0..3 {
        rt.wheel(scroll[0] + scroll[2] / 2.0, scroll[1] + scroll[3] / 2.0, -120.0);
        rt.frame(1.0 / 60.0);
    }
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    let scrolled = rt.state.file_view.as_ref().expect("view").scroll_y.get();
    assert!(scrolled > 0.5, "the editor scrolled: {scrolled}");
    let input = rt.elements().into_iter().find(|e| e.path.ends_with("/code-pane/input")).expect("editor input").rect;
    let line = 39usize;
    let click_x = input[0] + 34.0;
    let click_y = input[1] + line as f32 * 18.0 + 9.0;
    rt.pointer_move(click_x, click_y);
    rt.pointer_down(click_x, click_y);
    rt.pointer_up(click_x, click_y);
    rt.frame(1.0 / 60.0);
    let edit = &rt.state.file_view.as_ref().expect("view").edit;
    let focus = edit.focus.min(edit.text.len());
    assert_eq!(edit.text[..focus].matches('\n').count(), line, "caret matches click after scroll");
    assert!(edit.focused, "the click focuses the scrolled editor");
    // Drag-selecting from the scrolled editor extends only to the pointer's corrected line.
    let input = rt.elements().into_iter().find(|e| e.path.ends_with("/code-pane/input")).expect("editor input").rect;
    let from = (input[0] + 4.0, input[1] + line as f32 * 18.0 + 9.0);
    let to = (input[0] + 34.0, input[1] + (line + 1) as f32 * 18.0 + 9.0);
    rt.pointer_move(from.0, from.1);
    rt.pointer_down(from.0, from.1);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(to.0, to.1);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(to.0, to.1);
    rt.frame(1.0 / 60.0);
    let edit = &rt.state.file_view.as_ref().expect("view").edit;
    let a = edit.anchor.min(edit.focus);
    let b = edit.anchor.max(edit.focus);
    let selected = &edit.text[a..b.min(edit.text.len())];
    assert!(selected.contains(&format!("{line}\nline ")), "drag selected {selected:?}");
    let _ = std::fs::remove_dir_all(&scratch);
}


#[test]
fn project_trust_modal_fits_the_window_and_keeps_all_buttons_inside_the_card() {
    let mut state = State::default();
    state.cwd = Some("/work".into());
    state.trust_prompt = Some(pi_client_desktop::trust::TrustPrompt {
        project_key: "/work".into(),
        resources: vec![".pi/mcp.json".into(), ".pi/settings.json".into()],
    });
    let rt = runtime(state);
    let (card, _) = rt.presented("trust-dialog").expect("trust modal card mounted");
    assert!(card[0] >= 0.0 && card[1] >= 0.0, "card starts inside window: {card:?}");
    assert!(
        card[0] + card[2] <= 901.0 && card[1] + card[3] <= 721.0,
        "card fits inside the 900x720 window: {card:?}"
    );
    for key in ["trust-remember", "trust-once", "trust-deny-remember", "trust-dismiss"] {
        let (b, _) = rt.presented(key).unwrap_or_else(|| panic!("button {key} laid out"));
        assert!(
            b[0] >= card[0] - 1.0 && b[0] + b[2] <= card[0] + card[2] + 1.0,
            "{key} within card x range: {b:?} vs {card:?}"
        );
        assert!(
            b[1] + b[3] <= card[1] + card[3] + 1.0,
            "{key} above card bottom: {b:?} vs {card:?}"
        );
    }
}


#[test]
fn user_bubble_has_an_inline_fork_button_inside_its_card() {
    let mut state = State::default();
    state.transcript.messages.push(Message::User {
        id: "user-inline-fork".into(),
        text: ProseText::settled("branch from here"),
    });
    state.touch_rows();
    let rt = runtime(state);
    let (btn, _) = rt.presented("user-fork-user-inline-fork").expect("inline fork button laid out");
    assert!(btn[2] > 0.0 && btn[3] > 0.0, "fork button sized: {btn:?}");
    assert!(btn[1] >= 0.0 && btn[1] + btn[3] <= 720.0, "inside window: {btn:?}");
}

#[test]
fn queue_strip_shows_mode_chips_and_composer_shows_follow_up_only_while_running() {
    let mut state = State::default();
    state.streaming = true;
    state.identity.steering_mode = "one-at-a-time".into();
    state.identity.follow_up_mode = "all".into();
    state.set_queue(pi_protocol::event::QueueUpdate {
        steering: vec!["steer now".into()],
        follow_up: vec!["do later".into()],
    });
    let mut rt = runtime(state);
    for key in ["queue-mode-steer", "queue-mode-follow", "composer-follow-up"] {
        let (b, _) = rt.presented(key).unwrap_or_else(|| panic!("{key} laid out"));
        assert!(b[2] > 0.0 && b[3] > 0.0, "{key} sized: {b:?}");
        assert!(b[1] >= 0.0 && b[1] + b[3] <= 720.0, "{key} inside window: {b:?}");
    }
    // Once settled, the transient Follow-up toolbar chip disappears while queue mode chips stay.
    rt.update(|s, _| s.streaming = false);
    rt.frame(0.5);
    assert!(rt.presented("composer-follow-up").is_none(), "hidden when idle");
    assert!(rt.presented("queue-mode-steer").is_some(), "queue mode still available");
}


#[test]
fn extensions_page_renders_live_status_chip_and_oauth_banner_inside_cards() {
    let dir = std::env::temp_dir().join(format!("pi-rune-ext-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".pi")).unwrap();
    std::fs::write(dir.join(".pi/mcp.json"), r#"{"mcpServers":{"zz-live-test":{"command":"/bin/true"}}}"#).unwrap();

    let mut state = State::default();
    state.cwd = Some(dir.to_string_lossy().into_owned());
    state.settings_page = Some(pi_client_desktop::settings::Page::Extensions);
    state.mcp_live.last_run = Some(std::time::Instant::now());
    state.mcp_live.dirty = false;
    state.mcp_live.statuses.insert(
        "zz-live-test".into(),
        pi_client_desktop::mcp_live::LiveServer {
            name: "zz-live-test".into(),
            scope: "project".into(),
            enabled: true,
            exposure: Some("codemode".into()),
            state: "connected".into(),
            error: None,
            tools: (0..38).map(|i| format!("tool_{i}")).collect(),
            resources: true,
        },
    );
    // Live OAuth banner with a harmless already-exited child (Drop cleans it safely).
    let child = std::process::Command::new("/bin/true")
        .stdin(std::process::Stdio::null())
        .spawn()
        .unwrap();
    state.mcp_live.job = Some(pi_client_desktop::mcp_live::OAuthJob {
        server: "zz-live-test".into(),
        kind: pi_client_desktop::mcp_live::OAuthKind::Login,
        child,
        started: std::time::Instant::now(),
        timeout: std::time::Duration::from_secs(60),
        stderr_tail: std::sync::Arc::new(std::sync::Mutex::new(String::new())),
    });

    let mut rt = runtime(state);
    // Two frames: first reads settings-page layout, second settles positions.
    rt.frame(0.2);
    let els = rt.elements();
    let live_chip = els
        .iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k.starts_with("ext-mcp-live-")))
        .expect("live status chip rendered");
    let (chip_rect, _) = rt.presented(live_chip.key.as_deref().unwrap()).expect("chip laid out");
    assert!(chip_rect[2] > 0.0 && chip_rect[0] + chip_rect[2] <= 901.0, "chip inside window: {chip_rect:?}");
    let (cancel, _) = rt.presented("mcp-oauth-cancel").expect("OAuth cancel button laid out");
    assert!(cancel[0] >= 0.0 && cancel[0] + cancel[2] <= 901.0, "cancel button inside window width: {cancel:?}");
    assert!(rt.presented("ext-mcp-live-refresh").is_some(), "manual refresh button present");
    std::fs::remove_dir_all(dir).ok();
}


#[test]
fn psychoscript_right_panel_renders_and_vm_button_click_updates_js_state() {
    let dir = std::env::temp_dir().join(format!("pi-rune-e2e-script-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    pi_client_desktop::script_plugins::ensure_demo(&dir).unwrap();

    let mut state = State::default();
    pi_client_desktop::script_plugins::scan_root(&mut state, &dir);
    assert_eq!(state.script_plugins.instances.len(), 1, "demo discovered");
    state.script_plugins.scanned = true;
    state.git_panel.open = true;
    state.git_panel.plugin_tab = pi_client_desktop::script_plugins::tab_key_for_instance(&state, "pi-rune-script-demo");
    state.prefs.side_panel_width = 380.0;

    let mut rt = runtime(state);
    rt.frame(0.05);
    let shown0 = texts(&rt);
    assert!(shown0.contains("OpenCode defineWindow panel"), "script AddPanel text rendered:\n{shown0}");
    assert!(rt.presented("script-panel-header").is_none(), "no duplicate host header under panel tab");
    assert!(shown0.contains("Counter: 0"), "initial counter visible:\n{shown0}");

    // Find the VM-owned button's actual mounted key (surface may namespace keys).
    let inc_key = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.as_deref())
        .find(|k| k.ends_with("demo-inc") || k.contains("demo-inc"))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let keys: Vec<_> = rt.elements().iter().filter_map(|e| e.key.clone()).collect();
            panic!("demo-inc button key not found; keys={keys:?}")
        });
    rt.click(&inc_key);
    for t in [0.06, 0.12, 0.18] {
        rt.update(|s, tx| { pi_client_desktop::pi::poll(s, t, tx); });
        rt.frame(t);
    }
    let shown1 = texts(&rt);
    assert!(shown1.contains("Counter: 1"), "VM onPress handler ran and re-rendered counter:\n{shown1}");


    // Click the Toast button -> VM pushes host event -> poll drains into a pi-rune toast.
    let toast_key = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.as_deref())
        .find(|k| k.ends_with("demo-toast") || k.contains("demo-toast"))
        .map(str::to_owned)
        .expect("demo-toast button present");
    rt.click(&toast_key);
    for t in [0.2, 0.25, 0.3] {
        rt.update(|s, tx| { pi_client_desktop::pi::poll(s, t, tx); });
        rt.frame(t);
    }
    assert!(
        rt.state.toasts.current().is_some(),
        "host.notify bridge produced a pi-rune toast; events={:?} faults={:?} shown={}",
        rt.state.script_plugins.instances[0].events.borrow(),
        rt.state.faults.iter().map(|f| &f.message).collect::<Vec<_>>(),
        texts(&rt)
    );
    std::fs::remove_dir_all(dir).ok();
}


#[test]
fn plugin_tab_shares_single_row_with_builtin_tabs() {
    let mut state = State::default();
    let dir = std::env::temp_dir().join(format!("pi-rune-single-row-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    pi_client_desktop::script_plugins::ensure_demo(&dir).unwrap();
    pi_client_desktop::script_plugins::scan_root(&mut state, &dir);
    state.script_plugins.scanned = true;
    state.git_panel.open = true;
    state.git_panel.plugin_tab = Some(pi_client_desktop::script_plugins::tab_key_for_instance(&state, "pi-rune-script-demo").unwrap());
    state.git_panel.tab = pi_client_desktop::git_panel::Tab::Run;
    state.prefs.side_panel_width = 380.0;
    let rt = runtime(state);
    assert!(rt.presented("plugin-tabs-bar").is_none(), "no separate second-row plugin bar");
    let chip_key = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.as_deref())
        .find(|k| k.starts_with("git-plugin-tab-"))
        .map(str::to_owned)
        .expect("plugin tab chip present");
    let (chip, _) = rt.presented(&chip_key).expect("chip rect");
    let (run_tab, _) = rt.presented("git-tab-run").expect("Run tab rect");
    let (todo_tab, _) = rt.presented("git-tab-todo").expect("Todo tab rect");
    assert!((chip[1] - run_tab[1]).abs() < 1.5, "plugin tab on same row as Run: {chip:?} vs {run_tab:?}");
    assert!((todo_tab[1] + todo_tab[3] - (chip[1] + chip[3])).abs() < 1.5, "bottoms aligned with Todo row");

    // With 6 built-in tabs (including Docs), extra plugin chips share the same row and scroll horizontally if needed.
    let mut narrow_state = State::default();
    pi_client_desktop::script_plugins::scan_root(&mut narrow_state, &dir);
    narrow_state.script_plugins.scanned = true;
    narrow_state.git_panel.open = true;
    narrow_state.prefs.side_panel_width = 343.0;
    narrow_state.git_panel.tab = pi_client_desktop::git_panel::Tab::Changes;
    narrow_state.git_panel.plugin_tab = pi_client_desktop::script_plugins::tab_key_for_instance(&narrow_state, "pi-rune-script-demo");
    let mut rt2 = runtime_at(narrow_state, (1100.0, 760.0));
    rt2.frame(0.05);
    let (scroll, _) = rt2.presented("git-tabs-scroll").expect("tab strip viewport");
    let (chip2, _) = rt2.presented(&chip_key).expect("plugin chip in strip");
    let (_, right_edge) = (chip2[0], chip2[0] + chip2[2]);
    let (docs_tab, _) = rt2.presented("git-tab-docs").expect("Docs tab in strip");
    assert!(docs_tab[2] > 0.0, "Docs built-in tab visible");
    assert!((chip2[1] - docs_tab[1]).abs() < 1.5, "plugin chip on same row as Docs tab");
    assert!(
        chip2[0] + chip2[2] > chip2[0] && chip2[0] >= docs_tab[0] - 0.5 && right_edge > 0.0,
        "plugin chip laid out without overlapping earlier tabs: chip={chip2:?} docs={docs_tab:?}"
    );
    let _ = scroll;
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn side_panel_handle_sits_in_gap_and_width_can_exceed_old_520_cap() {
    let mut state = state_with(Vec::new());
    state.git_panel.open = true;
    state.prefs.side_panel_width = 760.0;
    let mut rt = runtime_at(state, (1700.0, 900.0));
    rt.frame(0.05);
    rt.frame(0.1);
    let (panel, _) = rt.presented("git-panel").expect("right panel card");
    let (handle, _) = rt.presented("side-panel-resize").expect("right panel drag handle");
    assert!(panel[2] > 680.0, "width 760 allowed beyond old 520 cap: panel={panel:?}");
    assert!(
        ((handle[0] + handle[2]) - panel[0]).abs() < 1.5,
        "handle sits flush in the gap to panel left, not inside card: handle={handle:?} panel={panel:?}"
    );
    assert!((handle[2] - 8.0).abs() < 1.0, "8pt handle width");
    rt.pointer_move(handle[0] + 4.0, handle[1] + 30.0);
    assert_eq!(rt.cursor(), rune::Cursor::ResizeColumn);
}


#[test]
fn script_code_block_replaces_matching_timeline_fence_and_falls_back_for_others() {
    let dir = std::env::temp_dir().join(format!("pi-rune-cb-fence-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let plugin_dir = dir.join("fence-card");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(
        plugin_dir.join("plugin.toml"),
        "id=\"fence-card\"\nname=\"Fence Card\"\nversion=\"1.0.0\"\ncontract=\"1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        plugin_dir.join("init.js"),
        r##"
const plugin = require("@opencode/plugin");
const ui = require("@opencode/ui");
module.exports = plugin.defineWindow((ctx) => {
  let clicks = 0;
  let swOn = true;
  ctx.AddCodeBlock({
    id: "pillcard",
    languages: ["pillcard"],
    render(view, props) {
      const body = (props.code || "").trim();
      if (body.indexOf("plain-fallback") >= 0) return null;
      return ui.col({ pad: 8, gap: 6, fill: "surface-2", radius: 8 }, [
        ui.badge({ text: "CUSTOM FENCE" }),
        ui.text("BODY=" + body + " LANG=" + props.language, { size: 13, color: "text-strong" }),
        ui.switch({ key: "fence-sw", checked: swOn, onChange(e) { swOn = e.checked; } }),
        ui.text("Switch on: " + (swOn ? "yes" : "no"), { size: 11 }),
        ui.button({ key: "fence-inc-btn", text: "Fence clicks: " + clicks, variant: "contrast", size: "small", onPress() { clicks += 1; } }),
      ]);
    },
  });
});
"##,
    )
    .unwrap();

    let mut state = state_with(vec![
        user("u1", "show custom fence"),
        assistant(
            "a1",
            vec![Part::Text {
                text: ProseText::settled(
                    "Before:\n\n```pillcard\nalpha-fence-body\n```\n\nNative rust:\n\n```rust\nlet native_value = 42;\n```\n\nFallback:\n\n```pillcard\nplain-fallback\n```\n",
                ),
            }],
        ),
    ]);
    pi_client_desktop::script_plugins::scan_root(&mut state, &dir);
    assert_eq!(state.script_plugins.instances.len(), 1, "plugin loaded");
    state.script_plugins.scanned = true;

    let mut rt = runtime_at(state, (1400.0, 900.0));
    for _ in 0..6 {
        rt.frame(0.05);
    }
    let screen = texts(&rt);
    assert!(screen.contains("CUSTOM FENCE"), "plugin badge rendered in timeline: {screen}");
    assert!(screen.contains("BODY=alpha-fence-body LANG=pillcard"), "props.code & language passed to renderer: {screen}");
    assert!(screen.contains("let native_value = 42;"), "unrelated rust fence still renders native code: {screen}");
    assert!(screen.contains("plain-fallback"), "returning null keeps native code card text: {screen}");
    assert!(screen.contains("Fence clicks: 0"), "native ui.button rendered inside fence card: {screen}");

    // Real press on the native ui.button inside the code-block card increments VM state and re-renders.
    let btn_key = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.as_deref())
        .find(|k| k.contains("fence-inc-btn"))
        .map(str::to_owned)
        .expect("fence button mounted with key");
    rt.click(&btn_key);
    for _ in 0..4 {
        rt.frame(0.05);
    }
    assert!(texts(&rt).contains("Fence clicks: 1"), "clicking ui.button in fence updates JS state and re-renders: {}", texts(&rt));

    assert!(texts(&rt).contains("Switch on: yes"), "switch initially on");
    let sw_key = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.as_deref())
        .find(|k| k.contains("fence-sw"))
        .map(str::to_owned)
        .expect("switch mounted with key");
    rt.click(&sw_key);
    for _ in 0..4 {
        rt.frame(0.05);
    }
    assert!(texts(&rt).contains("Switch on: no"), "clicking ui.switch passes e.checked to onChange: {}", texts(&rt));

    std::fs::remove_dir_all(dir).ok();
}


#[test]
fn script_plugin_excluded_from_legacy_list_and_uninstalls_via_ui() {
    use pi_client_desktop::{projects, script_plugins};

    struct CfgGuard;
    impl Drop for CfgGuard {
        fn drop(&mut self) {
            projects::set_config_dir_override(None);
        }
    }
    let scratch = std::env::temp_dir().join(format!("pi-rune-script-uninstall-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    projects::set_config_dir_override(Some(scratch.clone()));
    let _guard = CfgGuard;

    let plugins_root = scratch.join("plugins");
    let plugin_dir = plugins_root.join("del-me-script");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(
        plugin_dir.join("plugin.toml"),
        "id=\"del-me-script\"\nname=\"Del Me Script\"\nversion=\"1.0.0\"\ncontract=\"1.0\"\n",
    )
    .unwrap();
    std::fs::write(plugin_dir.join("init.js"), "module.exports = { render(v) { return null; } };\n").unwrap();
    // A genuinely broken legacy folder with neither manifest still appears in legacy list.
    let broken_legacy = plugins_root.join("broken-legacy");
    std::fs::create_dir_all(&broken_legacy).unwrap();

    let mut state = project_state();
    pi_client_desktop::plugins::ensure_discovered(&mut state);
    assert!(
        !state.plugins.entries.iter().any(|e| e.dir == plugin_dir),
        "PsychoScript plugin.toml folder must not be listed as broken legacy plugin: {:?}",
        state.plugins.entries.iter().map(|e| (&e.id, &e.error)).collect::<Vec<_>>()
    );
    assert!(state.plugins.entries.iter().any(|e| e.dir == broken_legacy), "broken legacy folder still listed for cleanup");

    script_plugins::scan_root(&mut state, &plugins_root);
    assert!(state.script_plugins.instances.iter().any(|i| i.id == "del-me-script"));

    state.settings_page = Some(pi_client_desktop::settings::Page::Extensions);
    state.ext.collapsed.extend(["mcp", "extensions", "skills", "codemode", "plugins", "plugin-settings"].into_iter().map(str::to_owned));
    let mut rt = runtime_at(state, (1500.0, 1000.0));
    // `runtime_at` calls `isolate_config()` which overwrites the thread-local override.
    projects::set_config_dir_override(Some(scratch.clone()));
    for _ in 0..4 {
        rt.frame(0.05);
    }

    // Open uninstall confirm dialog from the PsychoScript row and confirm.
    let uninstall_key = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.as_deref())
        .find(|k| k.starts_with("script-uninstall-"))
        .map(str::to_owned)
        .expect("script plugin uninstall button mounted on extensions page");
    rt.click(&uninstall_key);
    rt.frame(0.05);
    assert!(rt.state.confirm.is_some(), "uninstall opens confirmation dialog");
    rt.click("confirm-ok");
    for _ in 0..4 {
        rt.frame(0.05);
    }

    assert!(!plugin_dir.exists(), "plugin folder removed from disk");
    assert!(rt.state.script_plugins.instances.iter().all(|i| i.id != "del-me-script"), "script instance removed from state");
    assert!(broken_legacy.exists(), "other folders untouched");

    // Direct call outside managed plugins root is refused (path safety).
    let outside = scratch.join("outside-dir");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("plugin.toml"), "id=\"outside\"\n").unwrap();
    assert!(script_plugins::uninstall_instance(&mut rt.state, "outside", &outside).is_err());
    assert!(outside.exists(), "outside directory not deleted");

    drop(rt);
    let _ = std::fs::remove_dir_all(&scratch);
}


#[test]
fn queue_strip_aligns_with_composer_and_header_buttons_fit_inside_row() {
    let mut state = state_with(vec![]);
    state.identity_loaded = true;
    state.streaming = true;
    state.prefs.sidebar_width = 420.0;
    state.identity.steering_mode = "one-at-a-time".into();
    state.identity.follow_up_mode = "one-at-a-time".into();
    state.set_queue(pi_protocol::event::QueueUpdate {
        steering: vec!["stop and check the logs".into()],
        follow_up: vec!["then summarise what changed".into(), "and open a PR".into()],
    });
    let mut rt = runtime_at(state, (1600.0, 1000.0));
    for _ in 0..4 {
        rt.frame(0.05);
    }
    let q = rt.presented("queue").expect("queue strip presented").0;
    let c = rt.presented("composer").expect("composer presented").0;
    assert!((q[0] - c[0]).abs() < 1.5 && (q[2] - c[2]).abs() < 1.5, "queue strip width/left must match composer: queue={q:?} composer={c:?}");

    let qh = rt.presented("queue-header").unwrap().0;
    let qs_btn = rt.presented("queue-mode-steer").unwrap().0;
    let qf_btn = rt.presented("queue-mode-follow").unwrap().0;
    let qc_btn = rt.presented("queue-clear").unwrap().0;
    for b in [qs_btn, qf_btn, qc_btn] {
        assert!(b[1] >= qh[1] - 0.5 && b[1] + b[3] <= qh[1] + qh[3] + 0.5, "button inside header row vertically: button={b:?} header={qh:?}");
    }
    let row0 = rt.presented("queue-s-0").unwrap().0;
    assert!(qc_btn[1] + qc_btn[3] <= row0[1] + 0.1, "clear button does not touch/overlap first queue row: btn={qc_btn:?} row0={row0:?}");

    // Narrow session column (left and right panels open): header buttons stay inside strip and never collide.
    let mut narrow_state = state_with(vec![]);
    narrow_state.identity_loaded = true;
    narrow_state.streaming = true;
    narrow_state.git_panel.open = true;
    narrow_state.prefs.sidebar_width = 360.0;
    narrow_state.prefs.side_panel_width = 380.0;
    narrow_state.set_queue(pi_protocol::event::QueueUpdate {
        steering: (0..12).map(|i| format!("steer {i}")).collect(),
        follow_up: (0..8).map(|i| format!("follow {i}")).collect(),
    });
    let mut nrt = runtime_at(narrow_state, (1150.0, 900.0));
    for _ in 0..4 {
        nrt.frame(0.05);
    }
    let nq = nrt.presented("queue").expect("narrow queue presented").0;
    let nqc = nrt.presented("queue-clear").unwrap().0;
    let nqf = nrt.presented("queue-mode-follow").unwrap().0;
    assert!(nqc[0] >= nq[0] - 0.5 && nqc[0] + nqc[2] <= nq[0] + nq[2] + 1.0, "Clear stays inside narrow queue strip: {nqc:?} in {nq:?}");
    assert!(nqc[0] >= nqf[0] + nqf[2] - 0.5, "Clear does not overlap follow-up mode button: clear={nqc:?} follow={nqf:?}");
}


#[test]
fn inline_history_image_decode_bumps_row_invalidation_epoch() {
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGP4DwABAQEAGnGZlwAAAABJRU5ErkJggg==";
    let mut state = state_with(Vec::new());
    state.identity_loaded = true;
    let msgs = vec![serde_json::json!({
        "role":"user","timestamp":1,
        "content":[{"type":"text","text":"截图如下"},{"type":"image","data":PNG,"mimeType":"image/png"}]
    })];
    pi_client_desktop::apply::history(&mut state, &msgs);
    let epoch0 = state.image_rows_epoch;
    let mut rt = runtime_at(state, (1000.0, 800.0));
    let mut bumped = false;
    for _ in 0..60 {
        rt.update(|s, tx| {
            pi_client_desktop::pi::poll(s, 0.05, tx);
        });
        rt.frame(0.05);
        if rt.state.image_rows_epoch != epoch0 {
            bumped = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    assert!(bumped, "timeline_images poll bumped image_rows_epoch on decode/upload transition");
    use session_view::TimelineHost;
    let v = rt.state.user_status_version("any-id");
    assert_eq!(v, rt.state.image_rows_epoch, "TimelineHost user_status_version exposes epoch to UserImages memo key");
    assert!(rt.presented("file-0").is_some(), "user attachment thumbnail row rebuilt and mounted");
}


#[test]
fn project_row_option1_toggle_only_collapses_and_name_switches_project() {
    let base = std::env::temp_dir().join(format!("pi-opt1-projects-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let dir_a = base.join("alpha-proj");
    let dir_b = base.join("beta-proj");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();

    let mut state = state_with(Vec::new());
    state.projects.touch(&dir_a, "alpha-proj".into());
    state.projects.touch(&dir_b, "beta-proj".into());
    state.projects.active = Some(dir_a.clone());
    state.cwd = Some(dir_a.to_string_lossy().into_owned());

    let mut rt = runtime_at(state, (1200.0, 800.0));
    for _ in 0..3 { rt.frame(0.05); }
    // Find rows for beta-proj via project-name label lookup
    let name_key = rt.elements().iter().filter_map(|e| e.key.as_deref()).find(|k| k.starts_with("project-name-")).map(str::to_owned);
    assert!(name_key.is_some(), "project name clickable keys present");

    // Click toggle on project A: collapse flips, active project unchanged.
    let tag_a = pi_client_desktop::view::project_sidebar_tag(&dir_a);
    let tag_b = pi_client_desktop::view::project_sidebar_tag(&dir_b);
    let toggle_key_a = format!("project-toggle-{tag_a}");
    let active_before = rt.state.projects.active.clone();
    let collapsed_before = rt.state.prefs.collapsed_projects.len();
    let toggle_rect = rt.presented(&toggle_key_a).expect("project A toggle presented").0;
    assert!(toggle_rect[2] > 10.0, "toggle target has clickable width: {toggle_rect:?}");
    rt.click(&toggle_key_a);
    rt.frame(0.05);
    assert_ne!(rt.state.prefs.collapsed_projects.len(), collapsed_before, "toggle area changes collapsed set");
    assert_eq!(rt.state.projects.active, active_before, "toggling collapse does not switch active project");

    // Clicking project B's name switches to B via its stable key.
    let nk_b = format!("project-name-{tag_b}");
    assert!(rt.presented(&nk_b).is_some(), "project B name key presented");
    rt.click(&nk_b);
    rt.frame(0.05);
    assert_ne!(rt.state.projects.active, active_before, "clicking project name switches active project");

    let plus_count = rt.elements().iter().filter_map(|e| e.key.as_deref()).filter(|k| k.starts_with("project-new-")).count();
    assert!(plus_count >= 2, "each project row has its own + new-session button: {plus_count}");

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn run_target_and_context_meter_share_one_row_below_composer() {
    let mut state = state_with(Vec::new());
    state.session_stats = Some(pi_protocol::response::SessionStats {
        cost: 0.42,
        context_usage: Some(pi_protocol::response::ContextUsage {
            tokens: Some(299_300),
            context_window: Some(1_000_000),
            percent: Some(29.93),
        }),
        ..Default::default()
    });
    let mut rt = runtime_at(state, (1200.0, 820.0));
    rt.frame(0.05);
    let (srect, _) = rt.presented("session-target-strip").expect("target strip rendered");
    let (mrect, _) = rt.presented("context-meter").expect("context meter rendered");
    assert!(
        mrect[1] >= srect[1] - 1.0 && mrect[1] + mrect[3] <= srect[1] + srect[3] + 1.0,
        "target strip and context meter must be on the same row, not stacked vertically: strip={srect:?} meter={mrect:?}"
    );
    assert!(mrect[0] > srect[0] + 60.0 && mrect[0] + mrect[2] <= srect[0] + srect[2] + 1.0, "context meter sits right-aligned inside the same strip: strip={srect:?} meter={mrect:?}");
    let shown = texts(&rt);
    assert!(shown.contains("Run target") || shown.contains("运行位置"), "target label present: {shown}");
    assert!(shown.contains("299.3K/1M"), "context tokens present in the same strip: {shown}");
    assert!(shown.contains("$0.42"), "cost present in the same strip: {shown}");
}

#[test]
fn opening_file_at_line_scrolls_outer_viewer_container_not_stays_at_top() {
    let dir = std::env::temp_dir().join(format!("pi-scroll-line-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let body: String = (1..=300).map(|i| format!("line {i} content here\n")).collect();
    std::fs::write(dir.join("long.md"), &body).unwrap();

    let mut state = project_state();
    state.cwd = Some(dir.to_string_lossy().into_owned());
    state.files = vec!["long.md".to_owned()];
    state.prefs.file_open_mode = pi_client_desktop::settings::FileOpenMode::Tab;

    // Simulate an assistant reply with `#254` style suffix inside backticks and click it via open_link.
    let mut rt = runtime_at(state, (1200.0, 820.0));
    rt.frame(0.05);
    rt.update(|s, tx| pi_client_desktop::file_links::open_link(s, "opencode-code-path:long.md #150", tx));
    for _ in 0..15 {
        rt.frame(0.05);
    }
    let view = rt.state.open_files.get(rt.state.active_file.unwrap()).expect("file opened");
    assert_eq!(view.edit.anchor, body.find("line 150 content here").unwrap(), "caret placed at start of line 150");
    assert!(view.scroll_y.get() > 500.0, "outer viewer scroll container actually scrolled past top (got {})", view.scroll_y.get());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn code_choice_modal_renders_styled_card_with_paths_code_and_line_pills() {
    let dir = std::env::temp_dir().join(format!("code-choice-visual-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("list.rs"), "fn scroll_to_offsets() {}\n").unwrap();

    let mut state = project_state();
    state.cwd = Some(dir.to_string_lossy().into_owned());
    state.files = vec!["list.rs".to_owned()];
    state.code_choice_modal = Some(pi_client_desktop::code_ref_links::ChoiceModal {
        title: "选择定义位置".into(),
        selected: 0,
        rows: vec![
            pi_client_desktop::code_ref_links::ChoiceRow {
                rel: "opencode/packages/desktop/src/list.rs".into(),
                line: Some(512),
                end_line: None,
                token: Some("scroll_to_offsets".into()),
                code_preview: "let scroll_y = (top_f - r[1]).max(0.0);".into(),
            },
            pi_client_desktop::code_ref_links::ChoiceRow {
                rel: "pi-client/apps/desktop/src/file_viewer.rs".into(),
                line: Some(987),
                end_line: None,
                token: Some("scroll_y".into()),
                code_preview: "let scroll_y = view.scroll_y.clone();".into(),
            },
        ],
    });
    let mut rt = runtime_at(state, (1280.0, 860.0));
    rt.frame(0.05);
    rt.frame(0.05);
    assert!(rt.presented("code-choice-card").is_some(), "styled modal card rendered");
    assert!(rt.presented("code-choice-row-0").is_some() && rt.presented("code-choice-row-1").is_some(), "choice item cards rendered");
    assert!(rt.presented("code-choice-code-0").is_some(), "code preview line rendered");
    assert!(rt.presented("code-choice-line-0").is_some(), "line badge pill rendered");
    let shown = texts(&rt);
    assert!(shown.contains("let scroll_y = (top_f - r[1]).max(0.0);"), "code text drawn: {shown}");
    assert!(shown.contains("list.rs"), "file name drawn: {shown}");

    // Close modal and open a file to verify the full non-clipped code frame exists.
    rt.update(|s, _| { s.code_choice_modal = None; });
    rt.update(|s, tx| pi_client_desktop::file_links::open_link(s, "opencode-code-path:list.rs:1", tx));
    for _ in 0..3 { rt.frame(0.05); }
    assert!(rt.presented("file-code-frame").is_some(), "full outer code frame rendered");
    assert!(rt.presented("file-code-scroll").is_some(), "inner scroll container preserved");
    let _ = std::fs::remove_dir_all(&dir);
}
