use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use pi_protocol::command::Command;
use pi_protocol::record::Record;
use pi_protocol::ui::{UiBody, UiMethod, UiRequest};
use pi_supervisor::Supervisor;
use serde_json::{Value, json};

use crate::config::{PolicyKind, ServerConfig};
use crate::jsonl::session_file_meta;

pub fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[derive(Default)]
pub struct MsgSnap {
    pub seq: u64,
    pub at: Option<Instant>,
    pub items: Vec<Value>,
}

#[derive(Default)]
pub struct SetModelRes {
    pub seq: u64,
    pub ok: bool,
    pub err: Option<String>,
    pub model: Option<Value>,
}

pub struct BusState {
    pub history: VecDeque<Value>,
    pub subs: Vec<mpsc::Sender<Value>>,
    /// Lossless native-pi subscribers (`?full=1`): get every Event/Response/ExtensionUi (including
    /// setStatus/setWidget) without web replay history, for native desktop remote backends.
    pub full_subs: Vec<mpsc::Sender<Value>>,
}

pub struct WebSession {
    pub id: String,
    pub cwd: PathBuf,
    pub title: String,
    pub custom_title: Mutex<Option<String>>,
    pub session_file: Mutex<Option<PathBuf>>,
    pub busy: AtomicBool,
    pub last_active_ms: AtomicU64,
    pub sup: Arc<Mutex<Supervisor>>,
    pub bus: Arc<Mutex<BusState>>,
    pub stop: Arc<AtomicBool>,
    pub pending_dialogs: Arc<Mutex<HashSet<String>>>,
    pub msg_cache: Arc<Mutex<MsgSnap>>,
    pub http_tail_inflight: AtomicBool,
    pub available_models: Arc<Mutex<Vec<Value>>>,
    pub models_inflight: AtomicBool,
    pub current_model: Arc<Mutex<Option<Value>>>,
    pub set_model_res: Arc<Mutex<SetModelRes>>,
    pub sse_subs: AtomicU64,
}

impl Drop for WebSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(mut sup) = self.sup.lock() {
            sup.shutdown();
        }
    }
}

#[derive(Default)]
pub struct SessionRegistry {
    map: Mutex<BTreeMap<String, Arc<WebSession>>>,
    order: Mutex<Vec<String>>,
    next_id: AtomicU64,
}

impl SessionRegistry {
    pub fn get(&self, id: &str) -> Option<Arc<WebSession>> {
        self.map.lock().ok().and_then(|m| m.get(id).cloned())
    }

    pub fn insert(&self, s: Arc<WebSession>) {
        let sid = s.id.clone();
        if let Ok(mut m) = self.map.lock() {
            m.insert(sid.clone(), s);
        }
        if let Ok(mut o) = self.order.lock() {
            o.push(sid);
        }
    }

    pub fn count(&self) -> usize {
        self.map.lock().map(|m| m.len()).unwrap_or(0)
    }

    pub fn remove_and_stop(&self, id: &str) -> bool {
        let s = self.map.lock().ok().and_then(|mut m| m.remove(id));
        if let Ok(mut o) = self.order.lock() {
            o.retain(|x| x != id);
        }
        if let Some(s) = s {
            s.stop.store(true, Ordering::Relaxed);
            if let Ok(mut sup) = s.sup.lock() {
                sup.shutdown();
            }
            return true;
        }
        false
    }

    pub(crate) fn map_snapshot(&self) -> Vec<(String, bool, bool, u64)> {
        self.map.lock().map(|m| {
            m.values().map(|s| (
                s.id.clone(),
                s.busy.load(Ordering::Relaxed),
                s.pending_dialogs.lock().map(|p| !p.is_empty()).unwrap_or(true),
                s.last_active_ms.load(Ordering::Relaxed),
            )).collect()
        }).unwrap_or_default()
    }

    pub fn shutdown_all(&self) {
        let ids: Vec<String> = self.map.lock().map(|m| m.keys().cloned().collect()).unwrap_or_default();
        for id in ids {
            self.remove_and_stop(&id);
        }
    }

    pub fn summaries(&self) -> Vec<Value> {
        let map = self.map.lock().map(|m| m.clone()).unwrap_or_default();
        let order = self.order.lock().map(|o| o.clone()).unwrap_or_default();
        order.iter().filter_map(|id| map.get(id)).map(|s| session_summary_json(s)).collect()
    }

    pub fn live_child_count(&self) -> usize {
        let map = self.map.lock().map(|m| m.clone()).unwrap_or_default();
        map.values().filter(|s| !s.stop.load(Ordering::Relaxed)
            && s.sup.lock().map(|sup| sup.status().is_live()).unwrap_or(false)).count()
    }

    pub fn live_session_cwds(&self) -> Vec<PathBuf> {
        let map = self.map.lock().map(|m| m.clone()).unwrap_or_default();
        map.values().filter(|s| !s.stop.load(Ordering::Relaxed)
            && s.sup.lock().map(|sup| sup.status().is_live()).unwrap_or(false))
            .map(|s| s.cwd.clone()).collect()
    }
}

pub fn session_summary_json(s: &WebSession) -> Value {
    let sf = s.session_file.lock().ok().and_then(|g| g.as_ref().map(|p| p.to_string_lossy().into_owned()));
    let pending = s.pending_dialogs.lock().map(|p| p.len()).unwrap_or(0);
    json!({
        "id": s.id,
        "cwd": s.cwd.to_string_lossy(),
        "title": s.custom_title.lock().ok().and_then(|g| g.clone()).unwrap_or_else(|| s.title.clone()),
        "sessionFile": sf,
        "busy": s.busy.load(Ordering::Relaxed),
        "pending": pending,
        "live": false,
    })
}

pub fn canonical_in_workspaces(p: &Path, workspaces: &[PathBuf]) -> Option<PathBuf> {
    let c = fs::canonicalize(p).ok()?;
    if !c.is_dir() { return None; }
    if workspaces.iter().any(|root| c.starts_with(root)) { Some(c) } else { None }
}

pub fn validate_session_file(raw: &str, session_root: &Path) -> Result<PathBuf, (u16, String)> {
    if raw.is_empty() || raw.len() > 2048 || raw.contains('\n') || raw.contains('\0') || !raw.ends_with(".jsonl") {
        return Err((400, "无效的会话文件路径（仅支持 .jsonl）".into()));
    }
    let canon = fs::canonicalize(raw).map_err(|_| (400, "会话文件不存在".to_owned()))?;
    if !canon.is_file() {
        return Err((400, "会话路径不是文件".into()));
    }
    let root = fs::canonicalize(session_root).unwrap_or_else(|_| session_root.to_path_buf());
    if !canon.starts_with(&root) {
        return Err((403, "仅允许恢复本服务端 sessions 目录内的会话文件".into()));
    }
    Ok(canon)
}

pub fn spawn_session(
    cfg: &ServerConfig,
    registry: &SessionRegistry,
    cwd_raw: PathBuf,
    resume_raw: Option<String>,
) -> Result<(Arc<WebSession>, bool), (u16, String)> {
    spawn_session_in_workspaces(cfg, registry, cwd_raw, resume_raw, &cfg.workspaces)
}

/// Spawn with caller-supplied effective workspace roots (original `--workspace` plus runtime extras).
pub fn spawn_session_in_workspaces(
    cfg: &ServerConfig,
    registry: &SessionRegistry,
    cwd_raw: PathBuf,
    resume_raw: Option<String>,
    allowed_roots: &[PathBuf],
) -> Result<(Arc<WebSession>, bool), (u16, String)> {
    let cwd = canonical_in_workspaces(&cwd_raw, allowed_roots)
        .ok_or_else(|| (403, format!("工作目录不在允许的 workspace 根目录内（{}）", allowed_roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "))))?;

    let resume_canon = match &resume_raw {
        Some(raw) => Some(validate_session_file(raw, &cfg.session_root())?),
        None => None,
    };
    if let Some(canon) = &resume_canon {
        // Dedupe: one process per .jsonl.
        let existing = registry.map.lock().ok().and_then(|m| {
            m.values().find(|s| {
                s.session_file.lock().ok().and_then(|g| g.as_ref().map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.clone()))).as_ref() == Some(canon)
            }).cloned()
        });
        if let Some(s) = existing {
            return Ok((s, true));
        }
    }

    if registry.count() >= cfg.max_sessions {
        return Err((429, format!("已达最大并行会话子进程数 {}（可关闭闲置会话或用 --max-sessions 调大）", cfg.max_sessions)));
    }

    let mut args: Vec<String> = vec!["--mode".into(), "rpc".into()];
    args.push("--session-dir".into());
    args.push(cfg.session_root().to_string_lossy().into_owned());
    if !cfg.allow_project_extensions {
        // `--no-extensions` still loads explicit `-e` paths per official `pi --help`.
        args.push("--no-extensions".into());
    }
    let mut env: Vec<(String, String)> = vec![
        ("PI_CODING_AGENT_SESSION_DIR".into(), cfg.session_root().to_string_lossy().into_owned()),
        ("PI_RUNE_LANG".into(), "zh-CN".into()),
    ];
    if cfg.policy != PolicyKind::Auto {
        args.push("-e".into());
        args.push(cfg.guard_ext_path().to_string_lossy().into_owned());
        env.push(("PI_RUNE_GUARD_CONFIG".into(), cfg.guard_cfg_path().to_string_lossy().into_owned()));
    }
    if cfg.policy == PolicyKind::ReadOnly {
        // Only allow Pi's built-in `read` tool: model cannot run bash, write or edit at all.
        args.push("--tools".into());
        args.push("read".into());
    }
    if let Some(file) = &resume_canon {
        args.push("--session".into());
        args.push(file.to_string_lossy().into_owned());
    }

    let mut sup = Supervisor::spawn(
        pi_supervisor::Config {
            program: cfg.pi_bin.clone(),
            args,
            cwd: Some(cwd.clone()),
            env,
        },
        || {},
    );
    sup.send("state", &Command::GetState);
    sup.send("messages", &Command::GetMessages);
    sup.send("models", &Command::GetAvailableModels);

    let n = registry.next_id.fetch_add(1, Ordering::Relaxed);
    let id = format!("ws-{n}");
    let folder_title = cwd.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "会话".into());
    let title = resume_canon.as_ref().map(|f| {
        let mt = fs::metadata(f).and_then(|m| m.modified()).unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let t = session_file_meta(f, mt).get("title").and_then(Value::as_str).unwrap_or("").to_owned();
        if t.is_empty() || t == "未命名会话" { folder_title.clone() } else { t }
    }).unwrap_or(folder_title);

    let session = Arc::new(WebSession {
        id: id.clone(),
        cwd,
        title,
        custom_title: Mutex::new(None),
        session_file: Mutex::new(resume_canon),
        busy: AtomicBool::new(false),
        last_active_ms: AtomicU64::new(now_epoch_ms()),
        sup: Arc::new(Mutex::new(sup)),
        bus: Arc::new(Mutex::new(BusState { history: VecDeque::new(), subs: Vec::new(), full_subs: Vec::new() })),
        stop: Arc::new(AtomicBool::new(false)),
        pending_dialogs: Arc::new(Mutex::new(HashSet::new())),
        msg_cache: Arc::new(Mutex::new(MsgSnap::default())),
        http_tail_inflight: AtomicBool::new(false),
        available_models: Arc::new(Mutex::new(Vec::new())),
        models_inflight: AtomicBool::new(false),
        current_model: Arc::new(Mutex::new(None)),
        set_model_res: Arc::new(Mutex::new(SetModelRes::default())),
        sse_subs: AtomicU64::new(0),
    });
    registry.insert(Arc::clone(&session));
    spawn_pump(&session);
    Ok((session, false))
}

/// Serializes a `UiRequest` in pi's native `extension_ui_request` keys (lossless via `from_value`).
pub fn full_ui_request_json(req: &UiRequest) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("type".into(), Value::String("extension_ui_request".into()));
    obj.insert("id".into(), Value::String(req.id.clone()));
    obj.insert("method".into(), json!(req.method));
    if let Some(ms) = req.timeout_ms {
        obj.insert("timeout".into(), json!(ms));
    }
    match &req.body {
        UiBody::Select { title, options } => {
            obj.insert("title".into(), json!(title));
            obj.insert("options".into(), json!(options));
        }
        UiBody::Confirm { title, message } => {
            obj.insert("title".into(), json!(title));
            obj.insert("message".into(), json!(message));
        }
        UiBody::Input { title, placeholder } => {
            obj.insert("title".into(), json!(title));
            if let Some(p) = placeholder { obj.insert("placeholder".into(), json!(p)); }
        }
        UiBody::Editor { title, prefill } => {
            obj.insert("title".into(), json!(title));
            if let Some(p) = prefill { obj.insert("prefill".into(), json!(p)); }
        }
        UiBody::Notify { message, level } => {
            obj.insert("message".into(), json!(message));
            obj.insert("notifyType".into(), json!(format!("{level:?}").to_lowercase()));
        }
        UiBody::Status { key, text } => {
            obj.insert("statusKey".into(), json!(key));
            if let Some(t) = text { obj.insert("statusText".into(), json!(t)); }
        }
        UiBody::Widget { key, lines, placement } => {
            obj.insert("widgetKey".into(), json!(key));
            if let Some(ls) = lines { obj.insert("widgetLines".into(), json!(ls)); }
            obj.insert("widgetPlacement".into(), json!(match placement {
                pi_protocol::ui::WidgetPlacement::AboveEditor => "aboveEditor",
                pi_protocol::ui::WidgetPlacement::BelowEditor => "belowEditor",
            }));
        }
        UiBody::Title { title } => { obj.insert("title".into(), json!(title)); }
        UiBody::EditorText { text } => { obj.insert("text".into(), json!(text)); }
    }
    Value::Object(obj)
}

/// Sends a frame only to `full_subs` (native desktop backend subscribers); no web history replay.
pub fn push_full_frame(bus: &Arc<Mutex<BusState>>, v: Value) {
    if let Ok(mut b) = bus.lock() {
        b.full_subs.retain(|tx| tx.send(v.clone()).is_ok());
    }
}

fn full_record_json(rec: &Record) -> Value {
    match rec {
        Record::Event(e) => e.raw().clone(),
        Record::Unknown(v) => v.clone(),
        Record::Response(r) => json!({
            "type": "response",
            "id": r.id,
            "command": r.command,
            "success": r.success,
            "data": r.data,
            "error": r.error,
        }),
        Record::ExtensionUi(req) => full_ui_request_json(req),
    }
}

pub fn push_frame(bus: &Arc<Mutex<BusState>>, v: Value) {
    if let Ok(mut b) = bus.lock() {
        b.history.push_back(v.clone());
        while b.history.len() > 400 {
            b.history.pop_front();
        }
        b.subs.retain(|tx| tx.send(v.clone()).is_ok());
    }
}

fn track_meta(s: &WebSession, v: &Value) {
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "agent_start" | "turn_start" => {
            s.busy.store(true, Ordering::Relaxed);
            s.last_active_ms.store(now_epoch_ms(), Ordering::Relaxed);
        }
        "agent_settled" | "agent_end" => s.busy.store(false, Ordering::Relaxed),
        "message_end" => s.last_active_ms.store(now_epoch_ms(), Ordering::Relaxed),
        "response" => {
            let cmd = v.get("command").and_then(Value::as_str).unwrap_or("");
            match cmd {
                "get_messages" => {
                    if let Some(arr) = v.get("data").and_then(|d| d.get("messages")).and_then(Value::as_array)
                        && let Ok(mut c) = s.msg_cache.lock() {
                            c.seq += 1;
                            c.at = Some(Instant::now());
                            c.items = arr.clone();
                        }
                }
                "get_available_models" => {
                    if let Some(arr) = v.get("data").and_then(|d| d.get("models")).and_then(Value::as_array)
                        && let Ok(mut g) = s.available_models.lock() {
                            *g = arr.clone();
                        }
                }
                "get_state" => {
                    if let Some(data) = v.get("data") {
                        if let Some(sf) = data.get("sessionFile").and_then(Value::as_str).filter(|s| s.ends_with(".jsonl"))
                            && let Ok(mut g) = s.session_file.lock() {
                                *g = Some(fs::canonicalize(sf).unwrap_or_else(|_| PathBuf::from(sf)));
                            }
                        if let Some(sn) = data.get("sessionName").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                            && let Ok(mut t) = s.custom_title.lock() {
                                *t = Some(sn.chars().take(60).collect());
                            }
                        if let Some(streaming) = data.get("isStreaming").and_then(Value::as_bool) {
                            s.busy.store(streaming, Ordering::Relaxed);
                        }
                        if let Some(m) = data.get("model").filter(|m| m.is_object())
                            && let Ok(mut cm) = s.current_model.lock() {
                                *cm = Some(m.clone());
                            }
                    }
                }
                "set_model" => {
                    let ok = v.get("success").and_then(Value::as_bool).unwrap_or(false);
                    let mdl = if ok { v.get("data").filter(|d| d.is_object()).cloned() } else { None };
                    if let Some(m) = &mdl
                        && let Ok(mut cm) = s.current_model.lock() { *cm = Some(m.clone()); }
                    if let Ok(mut r) = s.set_model_res.lock() {
                        r.seq += 1;
                        r.ok = ok;
                        r.err = v.get("error").and_then(Value::as_str).map(str::to_owned);
                        r.model = mdl;
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn spawn_pump(session: &Arc<WebSession>) {
    let weak = Arc::downgrade(session);
    let sup_ref = Arc::clone(&session.sup);
    let bus = Arc::clone(&session.bus);
    let stop = Arc::clone(&session.stop);
    let pending = Arc::clone(&session.pending_dialogs);
    std::thread::Builder::new()
        .name("pi-srv-pump".into())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let Some(sess) = weak.upgrade() else { break };
                let records = if let Ok(mut sup) = sup_ref.lock() {
                    let _ = sup.poll(Instant::now());
                    sup.drain()
                } else { Vec::new() };
                for rec in records {
                    if let Record::ExtensionUi(req) = &rec
                        && req.method.is_dialog()
                            && let Ok(mut p) = pending.lock() {
                                p.insert(req.id.clone());
                            }
                    push_full_frame(&bus, full_record_json(&rec));
                    if let Some(v) = record_to_json(&rec) {
                        track_meta(&sess, &v);
                        push_frame(&bus, v);
                    }
                }
                drop(sess);
                std::thread::sleep(Duration::from_millis(35));
            }
            if let Ok(mut sup) = sup_ref.lock() {
                sup.shutdown();
            }
        })
        .ok();
}

pub fn record_to_json(rec: &Record) -> Option<Value> {
    match rec {
        Record::Event(e) => Some(e.raw().clone()),
        Record::Unknown(v) => Some(v.clone()),
        Record::Response(r) => Some(json!({
            "type": "response",
            "id": r.id,
            "command": r.command,
            "success": r.success,
            "data": r.data,
            "error": r.error,
        })),
        Record::ExtensionUi(req) => {
            if req.method == UiMethod::SetTitle || matches!(req.method, UiMethod::SetStatus | UiMethod::SetWidget | UiMethod::SetEditorText) {
                None
            } else {
                Some(ui_request_json(req))
            }
        }
    }
}

pub fn ui_request_json(req: &UiRequest) -> Value {
    let mut value = json!({
        "type": "extension_ui_request",
        "id": req.id,
        "method": req.method,
        "isDialog": req.method.is_dialog(),
    });
    if let Some(obj) = value.as_object_mut() {
        if let Some(ms) = req.timeout_ms {
            obj.insert("timeout".into(), json!(ms));
        }
        match &req.body {
            UiBody::Select { title, options } => {
                obj.insert("title".into(), json!(title));
                obj.insert("options".into(), json!(options));
            }
            UiBody::Confirm { title, message } => {
                obj.insert("title".into(), json!(title));
                obj.insert("message".into(), json!(message));
            }
            UiBody::Input { title, placeholder } => {
                obj.insert("title".into(), json!(title));
                obj.insert("placeholder".into(), json!(placeholder));
            }
            UiBody::Editor { title, prefill } => {
                obj.insert("title".into(), json!(title));
                obj.insert("prefill".into(), json!(prefill));
            }
            UiBody::Notify { message, level } => {
                obj.insert("message".into(), json!(message));
                obj.insert("notifyType".into(), json!(format!("{level:?}").to_lowercase()));
            }
            _ => {}
        }
    }
    value
}

/// Remote HTTP `/command` allowlist: direct `Bash`, arbitrary file write `ExportHtml`, session
/// replacement/fork commands are refused. Model shell execution goes via Prompt + guard approval.
pub fn remote_command_allowed(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::Prompt { .. }
            | Command::Steer { .. }
            | Command::FollowUp { .. }
            | Command::Abort
            | Command::ClearQueue
            | Command::GetState
            | Command::GetMessages
            | Command::SetModel { .. }
            | Command::GetAvailableModels
            | Command::SetThinkingLevel { .. }
            | Command::GetAvailableThinkingLevels
            | Command::SetSteeringMode { .. }
            | Command::SetFollowUpMode { .. }
            | Command::Compact { .. }
            | Command::AbortRetry
            | Command::GetSessionStats
            | Command::GetTree
            | Command::GetLastAssistantText
            | Command::GetEntries { .. }
            | Command::SetSessionName { .. }
            | Command::GetCommands
    )
}

pub fn parse_web_command_body(body: &[u8]) -> Result<(Command, String), (u16, String)> {
    let v: Value = serde_json::from_slice(body).map_err(|e| (400, format!("invalid JSON: {e}")))?;
    // Note: bare Bash RPC has its own string `"command"` field — only treat `command` as wrapper when object.
    let cmd_val = match v.get("command") {
        Some(c) if c.is_object() => c.clone(),
        _ => v.clone(),
    };
    match serde_json::from_value::<Command>(cmd_val) {
        Ok(cmd) if !remote_command_allowed(&cmd) => Err((403, "该命令类型不允许从远程 HTTP 接口直接下发".into())),
        Ok(cmd) => {
            let tag = v.get("tag").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| "web".into());
            Ok((cmd, tag))
        }
        Err(e) => Err((400, format!("bad command: {e}"))),
    }
}

pub fn http_tail_json(session: &WebSession, limit: usize) -> Value {
    let limit = limit.clamp(1, 60);
    let (seq0, fresh_enough) = match session.msg_cache.lock() {
        Ok(c) => (c.seq, !c.items.is_empty() && c.at.map(|t| t.elapsed() < Duration::from_millis(1100)).unwrap_or(false)),
        Err(_) => (0, false),
    };
    if !fresh_enough
        && session.http_tail_inflight.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            struct ResetFlag<'a>(&'a AtomicBool);
            impl Drop for ResetFlag<'_> {
                fn drop(&mut self) { self.0.store(false, Ordering::SeqCst); }
            }
            let _g = ResetFlag(&session.http_tail_inflight);
            let sup_ref = Arc::clone(&session.sup);
            if let Ok(mut s) = sup_ref.lock() {
                s.send("http_tail", &Command::GetMessages);
            }
            for _ in 0..55 {
                if session.msg_cache.lock().map(|c| c.seq > seq0).unwrap_or(false) { break; }
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    let busy = session.busy.load(Ordering::Relaxed);
    let model = session.current_model.lock().ok().and_then(|g| g.clone()).unwrap_or(Value::Null);
    match session.msg_cache.lock() {
        Ok(c) => {
            let total = c.items.len();
            let skip = total.saturating_sub(limit);
            json!({ "messages": c.items[skip..].to_vec(), "rpcGen": c.seq, "total": total, "busy": busy, "model": model })
        }
        Err(_) => json!({ "messages": [], "rpcGen": 0, "total": 0, "busy": busy, "model": model }),
    }
}

pub fn http_models_json(session: &WebSession) -> Value {
    let has = session.available_models.lock().map(|g| !g.is_empty()).unwrap_or(false);
    if !has
        && session.models_inflight.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            struct ResetFlag<'a>(&'a AtomicBool);
            impl Drop for ResetFlag<'_> {
                fn drop(&mut self) { self.0.store(false, Ordering::SeqCst); }
            }
            let _g = ResetFlag(&session.models_inflight);
            let sup_ref = Arc::clone(&session.sup);
            if let Ok(mut s) = sup_ref.lock() {
                s.send("http_models", &Command::GetAvailableModels);
            }
            for _ in 0..55 {
                if session.available_models.lock().map(|g| !g.is_empty()).unwrap_or(false) { break; }
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    let models = session.available_models.lock().map(|g| g.clone()).unwrap_or_default();
    let cm = session.current_model.lock().ok().and_then(|g| g.clone()).unwrap_or(Value::Null);
    json!({ "models": models, "currentModel": cm })
}

pub fn http_set_model(session: &WebSession, provider: String, model_id: String) -> (u16, Value) {
    if provider.trim().is_empty() || model_id.trim().is_empty() || provider.contains('\n') || model_id.contains('\n') || model_id.len() > 512 {
        return (400, json!({ "error": "provider 与 modelId 不能为空" }));
    }
    let seq0 = session.set_model_res.lock().map(|r| r.seq).unwrap_or(0);
    let sup_ref = Arc::clone(&session.sup);
    let sent = sup_ref.lock().ok().and_then(|mut s| s.send("set-model", &Command::SetModel { provider: provider.clone(), model_id: model_id.clone() })).is_some();
    if !sent {
        return (503, json!({ "error": "无法向会话子进程发送模型切换指令（子进程不可写）" }));
    }
    for _ in 0..60 {
        if session.set_model_res.lock().map(|r| r.seq > seq0).unwrap_or(false)
            && let Ok(r) = session.set_model_res.lock() {
                if r.ok {
                    let m = r.model.clone().unwrap_or_else(|| json!({ "id": model_id, "name": model_id, "provider": provider }));
                    return (200, json!({ "ok": true, "model": m }));
                }
                return (400, json!({ "error": r.err.clone().unwrap_or_else(|| "模型切换被拒绝".into()) }));
            }
        std::thread::sleep(Duration::from_millis(40));
    }
    (504, json!({ "error": "切换模型等待响应超时（后台可能已切换，可点刷新核对）" }))
}
