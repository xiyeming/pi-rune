//! Regression tests for model chip / model picker empty states and lazy-draft model switch ordering.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use opencode_pickers::{Effort, PickerHost, Selection};
use pi_protocol::record::Record;
use pi_protocol::Command;
use serde_json::{Value, json};

use crate::pi;
use crate::runtime::SessionKey;
use crate::servers::{ServerProfile, SessionTarget};
use crate::state::State;

fn models_pair() -> (Vec<opencode_kit::model::Model>, Vec<String>) {
    let models = vec![
        opencode_kit::model::Model::new("kimi", "k3.2-flash", opencode_kit::model::ModelGroupName::new("kimi"), "Kimi K3.2 Flash"),
        opencode_kit::model::Model::new("openai", "gpt-5", opencode_kit::model::ModelGroupName::new("openai"), "GPT-5"),
    ];
    (models, vec!["kimi".to_owned(), "openai".to_owned()])
}

fn install_local_models(state: &mut State) {
    let (models, order) = models_pair();
    let cat = &mut *state.pickers.catalog;
    cat.set_models(models.clone());
    cat.set_provider_order(order.clone());
    state.model_catalog_cache.insert("local".to_owned(), (models, order));
    state.last_model_by_scope.insert("local".into(), opencode_kit::model::ModelRef {
        id: "k3.2-flash".into(),
        provider: "kimi".into(),
        variant: String::new(),
    });
    state.current_model = Some(opencode_kit::model::ModelRef {
        id: "k3.2-flash".into(),
        provider: "kimi".into(),
        variant: String::new(),
    });
}

fn tmp_workspace(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pi-model-fix-{tag}-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[test]
fn opening_new_project_draft_and_new_session_never_wipes_models() {
    let proj = tmp_workspace("newproj");
    let mut s = State::default();
    install_local_models(&mut s);

    // Switch to a brand-new project with no sessions: open_session_key creates a lazy Draft.
    pi::open_session_key(&mut s, SessionKey::Draft { project: proj.clone(), id: 99 });
    assert_eq!(s.pickers.catalog.models.len(), 2, "catalog preserved on new project Draft");
    let sel = s.selection();
    assert!(!sel.model.id.is_empty(), "selection model id must not be empty on a new project Draft");
    assert_ne!(s.pickers().model_name(&sel.model), "Select model", "chip must show a model, not Select model");
    assert!(s.current_model.as_ref().is_some_and(|m| m.id == "k3.2-flash"));

    // Clicking New session again must keep the picker catalog intact too.
    pi::new_session_with_target(&mut s, Some(proj.clone()), SessionTarget::Local);
    assert_eq!(s.pickers.catalog.models.len(), 2, "new_session must not reset picker model list to empty");
    assert!(s.current_model.as_ref().is_some_and(|m| !m.id.is_empty()));
    assert_eq!(s.selection().model.id, "k3.2-flash");

    let _ = std::fs::remove_dir_all(&proj);
}

#[test]
fn switching_draft_target_swaps_model_and_catalog_between_local_and_remote() {
    let mut s = State::default();
    install_local_models(&mut s);
    let remote_models = vec![opencode_kit::model::Model::new("corp", "remote-r2", opencode_kit::model::ModelGroupName::new("corp"), "Remote R2")];
    let remote_order = vec!["corp".to_owned()];
    s.model_catalog_cache.insert("server:srv1".into(), (remote_models.clone(), remote_order.clone()));
    s.last_model_by_scope.insert("server:srv1".into(), opencode_kit::model::ModelRef {
        id: "remote-r2".into(),
        provider: "corp".into(),
        variant: String::new(),
    });
    s.server_profiles = vec![ServerProfile {
        id: "srv1".into(), name: "R1".into(), base_url: "http://127.0.0.1:9".into(), token: "t".into(), default_workspace: "/srv".into(),
    }];
    s.server_profiles_loaded = true;

    pi::new_session_with_target(&mut s, Some(PathBuf::from("/tmp")), SessionTarget::Local);
    assert_eq!(s.current_model.as_ref().map(|m| m.id.as_str()), Some("k3.2-flash"));

    assert!(pi::set_draft_target(&mut s, SessionTarget::Server { server_id: "srv1".into(), workspace: "/srv".into() }));
    assert_eq!(s.current_model.as_ref().map(|m| m.id.as_str()), Some("remote-r2"), "remote draft gets remote scope's model");
    assert_eq!(s.pickers.catalog.models.len(), 1);
    assert_eq!(s.pickers.catalog.models[0].id(), "remote-r2", "picker shows remote catalog, not local models");

    assert!(pi::set_draft_target(&mut s, SessionTarget::Local));
    assert_eq!(s.current_model.as_ref().map(|m| m.id.as_str()), Some("k3.2-flash"), "switching back to Local restores local model");
    assert_eq!(s.pickers.catalog.models.len(), 2);
}

#[test]
fn lazy_draft_picker_change_queues_model_and_flushes_before_get_state_and_prompt() {
    let mut s = State::default();
    install_local_models(&mut s);
    pi::new_session_with_target(&mut s, Some(PathBuf::from("/tmp")), SessionTarget::Local);
    assert!(s.supervisor.is_none());

    // Simulate picking GPT-5 in the model dialog before any child exists.
    let target = opencode_kit::model::ModelRef { id: "gpt-5".into(), provider: "openai".into(), variant: String::new() };
    let scope = s.session_id.clone();
    s.pickers.selections.insert(scope.clone(), Selection {
        model: target,
        agent: String::new(),
        effort: Effort::Chosen,
    });
    <State as PickerHost>::picker_changed(&mut s, &scope);
    assert_eq!(s.pending_model_pick, Some(("openai".to_owned(), "gpt-5".to_owned())));
    assert_eq!(s.current_model.as_ref().map(|m| m.id.as_str()), Some("gpt-5"), "optimistic chip shows picked model");
    assert!(s.supervisor.is_none(), "lazy draft still has no child");

    // Now spawn an instrumented local child and flush pending picks via the same helper spawn_child_target uses,
    // followed by GetState and Prompt exactly as submit does.
    let log = tmp_workspace("order").join("stdin.log");
    let _ = std::fs::remove_file(&log);
    let sh_script = format!("while IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done", log.display());
    let local_sup = pi_supervisor::Supervisor::spawn(
        pi_supervisor::Config {
            program: PathBuf::from("sh"),
            args: vec!["-c".into(), sh_script],
            cwd: Some(std::env::temp_dir()),
            env: Vec::new(),
        },
        || {},
    );
    let mut agent_sup = crate::remote_backend::AgentSupervisor::Local(local_sup);
    let pm = s.pending_model_pick.clone();
    let pt = s.pending_thinking_pick.clone();
    pi::flush_pending_picks_into(&mut agent_sup, pm, pt);
    agent_sup.send("state", &Command::GetState);
    agent_sup.send("prompt", &Command::Prompt { message: "hello".into(), images: None, streaming_behavior: None });

    let types: Vec<String> = {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut found = Vec::new();
        while Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(&log) {
                found = text.lines()
                    .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                    .filter_map(|v| v.get("type").and_then(Value::as_str).map(str::to_owned))
                    .collect();
                if found.iter().filter(|t| t.as_str() == "prompt").count() == 1 {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        found
    };
    let pos = |name: &str| types.iter().position(|t| t == name).unwrap_or_else(|| panic!("missing {name} in {types:?}"));
    assert!(pos("set_model") < pos("get_state"), "set_model must precede get_state: {types:?}");
    assert!(pos("get_state") < pos("prompt"), "get_state must precede prompt: {types:?}");

    let mut sup2 = agent_sup;
    sup2.shutdown();
    let _ = std::fs::remove_dir_all(log.parent().unwrap_or(Path::new("/tmp")));
}

#[test]
fn remote_supervisor_sends_queued_set_model_before_prompt_over_http() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let order_log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let (s_stop, s_log) = (stop.clone(), order_log.clone());
    std::thread::Builder::new().name("model-order-mock".into()).spawn(move || {
        while !s_stop.load(std::sync::atomic::Ordering::Relaxed) {
            let Ok((stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            let m_log = s_log.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                if reader.read_line(&mut first).is_err() { return; }
                let path = first.split_whitespace().nth(1).unwrap_or("").to_owned();
                let mut clen = 0usize;
                loop {
                    let mut l = String::new();
                    if reader.read_line(&mut l).is_err() { return; }
                    if l == "\r\n" || l == "\n" || l.is_empty() { break; }
                    if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") {
                        clen = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; clen];
                if clen > 0 && reader.read_exact(&mut body).is_err() { return; }
                let resp_body = if path == "/api/sessions" {
                    "{\"sessionId\":\"s1\",\"reused\":false,\"cwd\":\"/srv\"}".to_owned()
                } else if path.ends_with("/command") {
                    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let ctype = v.get("command").and_then(|c| c.get("type")).and_then(Value::as_str).unwrap_or("").to_owned();
                    if ctype != "get_available_models" && ctype != "get_messages" && ctype != "get_commands" && ctype != "get_available_thinking_levels" {
                        m_log.lock().unwrap().push(ctype);
                    }
                    "{\"id\":\"r-1\"}".to_owned()
                } else {
                    "{}".to_owned()
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", resp_body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(resp_body.as_bytes());
            });
        }
    }).ok();

    let profile = crate::remote_backend::RemoteServerProfile {
        base_url: format!("http://{addr}"), token: "tok".into(), workspace: "/srv".into(),
    };
    let waker: rune::Waker = Arc::new(|| {});
    let remote = crate::remote_backend::RemoteSupervisor::spawn(profile, crate::remote_backend::RemoteConnectTarget::default(), waker).unwrap();
    let mut sup = crate::remote_backend::AgentSupervisor::Remote(remote);
    pi::flush_pending_picks_into(&mut sup, Some(("openai".into(), "gpt-5".into())), Some("high".into()));
    sup.send("prompt", &Command::Prompt { message: "hi".into(), images: None, streaming_behavior: None });

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let log = order_log.lock().unwrap().clone();
        if log.iter().any(|t| t == "prompt") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let log = order_log.lock().unwrap().clone();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    sup.shutdown();
    let p_set = log.iter().position(|t| t == "set_model").unwrap_or(usize::MAX);
    let p_prompt = log.iter().position(|t| t == "prompt").unwrap_or(0);
    assert!(p_set < p_prompt, "remote /command set_model must arrive before prompt: {log:?}");
}

#[test]
fn get_state_does_not_blank_or_revert_model_against_pending_or_loaded_catalog() {
    let mut s = State::default();
    install_local_models(&mut s);
    s.supervisor = None;

    // 1) get_state with model: null while catalog has models loaded -> keep existing current_model.
    let rec_null = Record::Response(serde_json::from_value::<pi_protocol::record::Response>(json!({
        "type":"response", "id":"state-1", "command":"get_state", "success":true, "data":{"model":null,"isStreaming":false}
    })).unwrap());
    crate::apply::apply(&mut s, rec_null);
    assert_eq!(s.current_model.as_ref().map(|m| m.id.as_str()), Some("k3.2-flash"), "null get_state must not blank a known model when catalog non-empty");

    // 1b) When catalog itself is empty, null get_state is allowed to set current_model None (truthful empty).
    let mut empty_s = State::default();
    empty_s.current_model = Some(opencode_kit::model::ModelRef { id: "stale".into(), provider: "p".into(), variant: String::new() });
    let rec_null2 = Record::Response(serde_json::from_value::<pi_protocol::record::Response>(json!({
        "type":"response", "id":"state-2b", "command":"get_state", "success":true, "data":{"model":null,"isStreaming":false}
    })).unwrap());
    crate::apply::apply(&mut empty_s, rec_null2);
    assert!(empty_s.current_model.is_none() || empty_s.current_model.as_ref().is_some_and(|m| m.id != "stale"), "stale id cleared when backend has no models");


    // 2) Optimistic pending model A -> stale get_state returns model B -> chip stays A; set_model confirms -> pending cleared.
    let pick_a = opencode_kit::model::ModelRef { id: "gpt-5".into(), provider: "openai".into(), variant: String::new() };
    s.pending_model_pick = Some(("openai".into(), "gpt-5".into()));
    s.current_model = Some(pick_a.clone());
    let rec_stale = Record::Response(serde_json::from_value::<pi_protocol::record::Response>(json!({
        "type":"response", "id":"state-2", "command":"get_state", "success":true,
        "data":{"model":{"id":"k3.2-flash","provider":"kimi","name":"Kimi K3.2 Flash"},"isStreaming":false}
    })).unwrap());
    crate::apply::apply(&mut s, rec_stale);
    assert_eq!(s.current_model.as_ref().map(|m| m.id.as_str()), Some("gpt-5"), "stale get_state must not revert in-flight pick");
    assert_eq!(s.pending_model_pick, Some(("openai".to_owned(), "gpt-5".to_owned())));

    let rec_confirm = Record::Response(serde_json::from_value::<pi_protocol::record::Response>(json!({
        "type":"response", "id":"set_model-9", "command":"set_model", "success":true,
        "data":{"id":"gpt-5","provider":"openai","name":"GPT-5"}
    })).unwrap());
    crate::apply::apply(&mut s, rec_confirm);
    assert_eq!(s.pending_model_pick, None);
    assert_eq!(s.current_model.as_ref().map(|m| m.id.as_str()), Some("gpt-5"));
    assert_eq!(s.last_model_by_scope.get("local").map(|m| m.id.as_str()), Some("gpt-5"));

    // 3) Failed set_model clears pending instead of sticking forever.
    s.pending_model_pick = Some(("openai".into(), "bad".into()));
    let rec_fail = Record::Response(serde_json::from_value::<pi_protocol::record::Response>(json!({
        "type":"response", "id":"set_model-10", "command":"set_model", "success":false, "error":"no such model"
    })).unwrap());
    crate::apply::apply(&mut s, rec_fail);
    assert_eq!(s.pending_model_pick, None);
}

#[test]
fn unknown_stub_model_is_not_remembered_and_binds_real_model_when_models_arrive() {
    let dir = tmp_workspace("unknown-stub");
    let log = dir.join("stdin.log");
    let _ = std::fs::remove_file(&log);
    let sh_script = format!("while IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done", log.display());
    let local_sup = pi_supervisor::Supervisor::spawn(
        pi_supervisor::Config {
            program: PathBuf::from("sh"),
            args: vec!["-c".into(), sh_script],
            cwd: Some(dir.clone()),
            env: Vec::new(),
        },
        || {},
    );
    let mut s = State::default();
    s.session_origin = crate::servers::SessionOrigin::Local;
    s.supervisor = Some(crate::pi::AgentSupervisor::Local(local_sup));

    // 1) pi started before models.json existed: reports `unknown` stub model and 0 models.
    let st = Record::Response(serde_json::from_value::<pi_protocol::record::Response>(json!({
        "type":"response", "id":"state-1", "command":"get_state", "success":true,
        "data":{"model":{"id":"unknown","provider":"unknown","name":"unknown"},"isStreaming":false}
    })).unwrap());
    crate::apply::apply(&mut s, st);
    assert!(s.current_model.as_ref().is_none_or(|m| m.id != "unknown"), "stub model must not become current_model");
    assert!(s.models_auto_sync.pi_model_unknown, "unknown pi model flagged for binding");
    assert!(s.last_model_by_scope.values().all(|m| m.id != "unknown"), "stub model never remembered");

    let m_empty = Record::Response(serde_json::from_value::<pi_protocol::record::Response>(json!({
        "type":"response", "id":"models-1", "command":"get_available_models", "success":true,
        "data":{"models":[]}
    })).unwrap());
    crate::apply::apply(&mut s, m_empty);
    assert!(s.pickers.catalog.models.is_empty());

    // 2) Later reload discovers models -> catalog filled AND `set_model` sent to real child stdin.
    let m_full = Record::Response(serde_json::from_value::<pi_protocol::record::Response>(json!({
        "type":"response", "id":"models-2", "command":"get_available_models", "success":true,
        "data":{"models":[{"id":"kimi/k3.2-flash","provider":"magpie","name":"Kimi K3.2 Flash"}]}
    })).unwrap());
    crate::apply::apply(&mut s, m_full);
    assert_eq!(s.pickers.catalog.models.len(), 1);
    assert_eq!(s.current_model.as_ref().map(|m| (m.provider.as_str(), m.id.as_str())), Some(("magpie", "kimi/k3.2-flash")));
    assert_eq!(s.identity.model.as_deref(), Some("Kimi K3.2 Flash"));
    assert!(!s.models_auto_sync.pi_model_unknown);

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut found_set = None;
    while Instant::now() < deadline && found_set.is_none() {
        if let Ok(text) = std::fs::read_to_string(&log) {
            found_set = text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|v| {
                v.get("type").and_then(Value::as_str) == Some("set_model")
            });
        }
        if found_set.is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let set = found_set.expect("auto set_model command written to pi stdin after models appear");
    assert_eq!(set.get("provider").and_then(Value::as_str), Some("magpie"));
    assert_eq!(set.get("modelId").and_then(Value::as_str), Some("kimi/k3.2-flash"));

    if let Some(mut sup) = s.supervisor.take() { sup.shutdown(); }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn auto_reload_decision_debounces_config_and_bounds_empty_retries() {
    let t0 = Instant::now();
    // Not yet: config changed 300ms ago (still debouncing, and non-empty catalog).
    assert_eq!(
        pi::auto_reload_decision(false, None, 0, Some(t0), Some(2), Some(1), t0 + Duration::from_millis(300)),
        None
    );
    // After 1.2s of a stable new config signature, trigger ConfigChanged once per signature.
    assert_eq!(
        pi::auto_reload_decision(false, None, 0, Some(t0), Some(2), Some(1), t0 + Duration::from_millis(1300)),
        Some(pi::AutoReloadTrigger::ConfigChanged)
    );
    assert_eq!(
        pi::auto_reload_decision(false, None, 0, Some(t0), Some(2), Some(2), t0 + Duration::from_secs(10)),
        None,
        "same config signature must not loop reloads"
    );
    // Empty catalog backoff: 3s, 15s, 60s, then stops after 3 attempts.
    assert_eq!(pi::auto_reload_decision(true, Some(t0), 0, None, None, None, t0 + Duration::from_millis(2900)), None);
    assert_eq!(pi::auto_reload_decision(true, Some(t0), 0, None, None, None, t0 + Duration::from_millis(3100)), Some(pi::AutoReloadTrigger::EmptyBackoff));
    assert_eq!(pi::auto_reload_decision(true, Some(t0), 2, None, None, None, t0 + Duration::from_secs(30)), None);
    assert_eq!(pi::auto_reload_decision(true, Some(t0), 2, None, None, None, t0 + Duration::from_secs(61)), Some(pi::AutoReloadTrigger::EmptyBackoff));
    assert_eq!(pi::auto_reload_decision(true, Some(t0), 3, None, None, None, t0 + Duration::from_secs(300)), None);

    // Config signature on disk changes when models.json is written later.
    let dir = tmp_workspace("cfg-sig");
    let s1 = pi::agent_config_sig_in(&dir);
    std::fs::write(dir.join("models.json"), b"{\"providers\":{}}").unwrap();
    let s2 = pi::agent_config_sig_in(&dir);
    assert_ne!(s1, s2, "writing models.json changes config signature");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cold_open_existing_file_inherits_last_local_model_before_get_state() {
    let proj = tmp_workspace("cold");
    let file = proj.join("existing.jsonl");
    std::fs::write(&file, "{\"type\":\"session\",\"id\":\"abc\"}\n").unwrap();
    let mut s = State::default();
    install_local_models(&mut s);
    s.pi_waker = None; // keep cold open from spawning a child; only checking pre-hydration state.
    pi::open_session_key(&mut s, SessionKey::File(file.clone()));
    assert!(s.supervisor.is_none(), "pi_waker None skips spawn");
    assert_eq!(s.current_model.as_ref().map(|m| m.id.as_str()), Some("k3.2-flash"), "cold File open shows last local model instead of flashing Select model");
    assert_eq!(s.pickers.catalog.models.len(), 2);
    let _ = std::fs::remove_dir_all(&proj);
}
