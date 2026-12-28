//! Remote session backend connecting the native desktop window to a `pi-rune-server` HTTP/SSE
//! endpoint instead of a local `pi` child process.
//!
//! Design:
//! * `RemoteSupervisor` exposes the same non-blocking interface surface as `Supervisor` behind
//!   `AgentSupervisor` (`state.supervisor`), so the pure reducer, timeline, composer, dialogs and
//!   session parking work unchanged.
//! * One HTTP worker thread sends `/command` POSTs sequentially (never blocking the UI thread)
//!   with the desktop `tag` preserved, and maps server-assigned child RPC ids back to the local
//!   ids returned from `send()`. Responses arriving on SSE before the HTTP response body return
//!   are buffered in a bounded early queue and released on mapping.
//! * One SSE thread subscribes to `/events?live=1&full=1` (lossless native frames, no web history
//!   replay) and, only after HTTP 200 headers (server subscription is already registered), queues
//!   the initial hydration batch (`state`/`messages`/`models`/`commands`/`levels`). Per-read
//!   timeouts allow checking stop/session-switch flags within ≤2 s without losing partial lines.
//! * `NewSession` and `SwitchSession` are honoured by creating/resuming a session on the server via
//!   `POST /api/sessions`, reconnecting SSE to the new `sessionId` and only then emitting the local
//!   synthetic RPC response. Commands refused by the server's RPC allowlist (raw `Bash`, `ExportHtml`,
//!   `Fork`, …) surface as ordinary failed `Response` records so the UI shows a fault and restores
//!   any rejected prompt draft.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use pi_protocol::Command;
use pi_protocol::record::{Record, Response};
use pi_protocol::ui::{UiRequest, UiResponse};
use pi_supervisor::{Note, Status, Supervisor};
use rune::Waker;
use serde_json::{Value, json};

const MAX_INBOX: usize = 8_192;
const MAX_NOTES: usize = 64;
const MAX_ID_MAP: usize = 512;
const MAX_EARLY_RESPONSES: usize = 64;
const MAX_STDERR_LINES: usize = 200;
const API_TIMEOUT: Duration = Duration::from_secs(25);
const SWITCH_ATTACH_TIMEOUT: Duration = Duration::from_secs(15);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn build_agent(base: &str, global_timeout: Option<Duration>) -> ureq::Agent {
    let mut config = net_trust::with_external_buffers(net_trust::agent_config_for(base));
    if let Some(t) = global_timeout {
        config = config.timeout_global(Some(t));
    }
    net_trust::build_agent(config.build())
}

fn bearer(token: &str) -> String {
    format!("Bearer {}", token.trim())
}

fn clean_base(url: &str) -> Result<String, String> {
    let trimmed = url.trim().trim_end_matches('/');
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(format!("remote server URL must start with http:// or https://: {url:?}"));
    }
    Ok(trimmed.to_owned())
}

fn post_json(
    agent: &ureq::Agent,
    base: &str,
    token: &str,
    path: &str,
    body: &Value,
) -> Result<Value, String> {
    let url = format!("{base}{path}");
    let mut req = agent
        .post(&url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("Authorization", &bearer(token));
    // Cookie-authenticated POSTs check Origin; Bearer-authenticated API calls do not require it.
    let _ = &mut req;
    let result = req.send(body.to_string());
    match result {
        Ok(mut resp) => {
            let status = resp.status().as_u16();
            let text = resp.body_mut().read_to_string().unwrap_or_default();
            let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if !(200..300).contains(&status) {
                let msg = parsed
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| text.trim())
                    .chars()
                    .take(240)
                    .collect::<String>();
                return Err(format!("HTTP {status}: {msg}"));
            }
            Ok(parsed)
        }
        Err(err) => Err(format!("{err}").chars().take(240).collect()),
    }
}

fn get_json(agent: &ureq::Agent, base: &str, token: &str, path: &str) -> Result<Value, String> {
    let url = format!("{base}{path}");
    match agent
        .get(&url)
        .header("Accept", "application/json")
        .header("Authorization", &bearer(token))
        .call()
    {
        Ok(mut resp) => {
            let status = resp.status().as_u16();
            let text = resp.body_mut().read_to_string().unwrap_or_default();
            let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if !(200..300).contains(&status) {
                let msg = parsed
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| text.trim())
                    .chars()
                    .take(240)
                    .collect::<String>();
                return Err(format!("HTTP {status}: {msg}"));
            }
            Ok(parsed)
        }
        Err(err) => Err(format!("{err}").chars().take(240).collect()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteServerProfile {
    pub base_url: String,
    pub token: String,
    /// Remote workspace root (`--workspace` allowlisted on server). Empty = server `defaultCwd`.
    pub workspace: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteLiveSession {
    pub session_id: String,
    pub title: String,
    pub cwd: String,
    pub session_file: Option<String>,
    pub busy: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRecentSession {
    pub path: String,
    pub cwd: String,
    pub title: String,
    pub mtime_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteOverview {
    pub default_cwd: String,
    pub workspaces: Vec<String>,
    pub live: Vec<RemoteLiveSession>,
    pub recent: Vec<RemoteRecentSession>,
}

/// Fetches remote overview (live sessions + recent `.jsonl` history + workspace roots).
/// Blocking: call from a background thread (Settings card does).
pub fn fetch_overview(profile: &RemoteServerProfile, timeout: Duration) -> Result<RemoteOverview, String> {
    let base = clean_base(&profile.base_url)?;
    let agent = build_agent(&base, Some(timeout));
    let v = get_json(&agent, &base, &profile.token, "/api/overview?recent=50")?;
    let workspaces = v
        .get("workspaces")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let live = v
        .get("sessions")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let session_id = s.get("id").and_then(Value::as_str)?.to_owned();
                    Some(RemoteLiveSession {
                        session_id,
                        title: s.get("title").and_then(Value::as_str).unwrap_or("").to_owned(),
                        cwd: s.get("cwd").and_then(Value::as_str).unwrap_or("").to_owned(),
                        session_file: s.get("sessionFile").and_then(Value::as_str).map(str::to_owned),
                        busy: s.get("busy").and_then(Value::as_bool).unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let recent = v
        .get("recentFiles")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    let path = r.get("path").and_then(Value::as_str)?.to_owned();
                    Some(RemoteRecentSession {
                        path,
                        cwd: r.get("cwd").and_then(Value::as_str).unwrap_or("").to_owned(),
                        title: r.get("title").and_then(Value::as_str).unwrap_or("").to_owned(),
                        mtime_ms: r.get("mtime").and_then(Value::as_u64).unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(RemoteOverview {
        default_cwd: v.get("defaultCwd").and_then(Value::as_str).unwrap_or("").to_owned(),
        workspaces,
        live,
        recent,
    })
}


fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Searches workspace files on the remote server (`GET /api/files?cwd=…&q=…`) -> relative paths.
pub fn fetch_remote_files(
    profile: &RemoteServerProfile,
    cwd: &str,
    query: &str,
    timeout: Duration,
) -> Result<Vec<String>, String> {
    let base = clean_base(&profile.base_url)?;
    let agent = build_agent(&base, Some(timeout));
    let path = format!("/api/files?cwd={}&q={}", url_encode(cwd), url_encode(query));
    let v = get_json(&agent, &base, &profile.token, &path)?;
    Ok(v.get("files")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|f| f.get("path").and_then(Value::as_str).map(str::to_owned)).collect())
        .unwrap_or_default())
}

/// Reads a file on the remote server via `/api/file-content` (up to 512 KiB).
/// Batch symbol definition lookup on a remote `pi-rune-server` (`GET /api/symbol-defs?names=…&cwd=…`).
pub fn fetch_symbol_defs_batch(
    profile: &RemoteServerProfile,
    names: &[String],
    cwd: &str,
    timeout: Duration,
) -> Result<std::collections::BTreeMap<String, Vec<pi_protocol::symbol_defs::SymbolDef>>, String> {
    let base = clean_base(&profile.base_url)?;
    let agent = build_agent(&base, Some(timeout));
    let joined = names.join(",");
    let qp = format!("/api/symbol-defs?names={}&cwd={}", url_encode(&joined), url_encode(cwd));
    let v = get_json(&agent, &base, &profile.token, &qp)?;
    let empty = serde_json::json!({});
    let raw = v.get("symbols").unwrap_or(&empty);
    serde_json::from_value(raw.clone()).map_err(|e| e.to_string())
}

pub fn fetch_file_content(
    profile: &RemoteServerProfile,
    path: &str,
    cwd: &str,
    timeout: Duration,
) -> Result<crate::file_viewer::RemoteFileData, String> {
    let base = clean_base(&profile.base_url)?;
    let agent = build_agent(&base, Some(timeout));
    let qp = format!("/api/file-content?path={}&cwd={}", url_encode(path), url_encode(cwd));
    let v = get_json(&agent, &base, &profile.token, &qp)?;
    let content = v.get("content").and_then(Value::as_str).unwrap_or("").to_owned();
    let canonical = v.get("path").and_then(Value::as_str).unwrap_or(path).to_owned();
    Ok(crate::file_viewer::RemoteFileData {
        path: canonical,
        content,
        binary: v.get("binary").and_then(Value::as_bool).unwrap_or(false),
        truncated: v.get("truncated").and_then(Value::as_bool).unwrap_or(false),
    })
}

struct RemoteShared {
    waker: Waker,
    inbox: Mutex<VecDeque<Record>>,
    notes: Mutex<Vec<Note>>,
    stderr: Mutex<Vec<String>>,
    id_map: Mutex<HashMap<String, String>>,
    id_map_order: Mutex<VecDeque<String>>,
    early: Mutex<VecDeque<Response>>,
    session_id: Mutex<Option<String>>,
    remote_cwd: Mutex<Option<String>>,
    attached_session: Mutex<Option<String>>,
    attach_cv: Condvar,
    status: Mutex<Status>,
    stop: AtomicBool,
    dropped: AtomicU64,
    resolved_dialogs: Mutex<Vec<String>>,
}

impl RemoteShared {
    fn push_note(&self, note: Note) {
        let mut notes = lock(&self.notes);
        notes.push(note);
        while notes.len() > MAX_NOTES {
            notes.remove(0);
        }
    }

    fn push_stderr(&self, line: String) {
        let mut tail = lock(&self.stderr);
        tail.push(line);
        while tail.len() > MAX_STDERR_LINES {
            tail.remove(0);
        }
    }

    fn push_inbox(&self, rec: Record) {
        let mut inbox = lock(&self.inbox);
        if inbox.len() >= MAX_INBOX {
            inbox.pop_front();
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        inbox.push_back(rec);
        (self.waker)();
    }

    fn remember_mapping(&self, server_id: &str, local_id: &str) {
        {
            let mut map = lock(&self.id_map);
            map.insert(server_id.to_owned(), local_id.to_owned());
        }
        {
            let mut order = lock(&self.id_map_order);
            order.push_back(server_id.to_owned());
            while order.len() > MAX_ID_MAP {
                if let Some(old) = order.pop_front() {
                    lock(&self.id_map).remove(&old);
                }
            }
        }
        // If the response arrived on SSE before POST /command returned, release it now.
        let early_hit = {
            let mut early = lock(&self.early);
            let pos = early.iter().position(|r| r.id.as_deref() == Some(server_id));
            pos.and_then(|i| early.remove(i))
        };
        if let Some(mut resp) = early_hit {
            resp.id = Some(local_id.to_owned());
            self.push_inbox(Record::Response(resp));
        }
    }

    fn handle_wire_json(&self, v: &Value) {
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        if ty == "web_ui_resolved" {
            if let Some(id) = v.get("id").and_then(Value::as_str) {
                lock(&self.resolved_dialogs).push(id.to_owned());
                (self.waker)();
            }
            return;
        }
        if ty == "response" {
            if let Ok(mut resp) = serde_json::from_value::<Response>(v.clone()) {
                let mapped = resp.id.as_deref().and_then(|sid| lock(&self.id_map).get(sid).cloned());
                if let Some((sid, local)) = resp.id.clone().zip(mapped) {
                    // Clean up mapping after delivery (responses arrive once per command id).
                    lock(&self.id_map).remove(&sid);
                    lock(&self.id_map_order).retain(|k| k != &sid);
                    resp.id = Some(local);
                    self.push_inbox(Record::Response(resp));
                } else if resp.id.is_some() {
                    let mut early = lock(&self.early);
                    if early.len() >= MAX_EARLY_RESPONSES
                        && let Some(_evict) = early.pop_front().and_then(|old: Response| old.id) {
                        }
                    early.push_back(resp);
                }
            }
            return;
        }
        let line = v.to_string();
        match pi_protocol::record::decode(&line) {
            Ok(Record::ExtensionUi(req)) => {
                if UiRequest::from_value(v).is_some() || !req.method.is_dialog() {
                    self.push_inbox(Record::ExtensionUi(req));
                }
            }
            Ok(Record::Unknown(_)) => {}
            Ok(other) => self.push_inbox(other),
            Err(_) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

enum HttpJob {
    Rpc { local_id: String, tag: String, cmd: Command },
    NewSession { local_id: String, tag: String },
    SwitchSession { local_id: String, tag: String, session_path: String },
    UiReply { body: Value },
}

fn spawn_session_on_server(
    agent: &ureq::Agent,
    base: &str,
    token: &str,
    workspace: &str,
    session_path: Option<&str>,
) -> Result<(String, Option<String>), String> {
    let mut body = json!({});
    if !workspace.trim().is_empty() {
        body["cwd"] = Value::String(workspace.trim().to_owned());
    }
    if let Some(p) = session_path {
        body["sessionPath"] = Value::String(p.to_owned());
    }
    let v = post_json(agent, base, token, "/api/sessions", &body)?;
    let sid = v.get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "server /api/sessions response had no sessionId".to_owned())?;
    let cwd = v.get("cwd").and_then(Value::as_str).map(str::to_owned);
    Ok((sid, cwd))
}

fn fail_local_command(shared: &RemoteShared, local_id: &str, command_name: &str, err: &str) {
    shared.push_note(Note::WriteFailed { error: err.to_owned() });
    shared.push_stderr(format!("remote command {command_name} failed: {err}"));
    shared.push_inbox(Record::Response(Response {
        id: Some(local_id.to_owned()),
        command: command_name.to_owned(),
        success: false,
        data: None,
        error: Some(err.to_owned()),
    }));
}

fn switch_and_wait_sse(
    shared: &Arc<RemoteShared>,
    new_sid: &str,
    local_id: &str,
    tag: &str,
    command_name: &str,
    waker: &Waker,
) {
    *lock(&shared.session_id) = Some(new_sid.to_owned());
    // SSE thread observes session_id change, reconnects with ?live=1&full=1 and marks attached.
    let deadline = Instant::now() + SWITCH_ATTACH_TIMEOUT;
    let mut guard = lock(&shared.attached_session);
    loop {
        if guard.as_deref() == Some(new_sid) {
            drop(guard);
            shared.push_inbox(Record::Response(Response {
                id: Some(local_id.to_owned()),
                command: command_name.to_owned(),
                success: true,
                data: Some(json!({ "cancelled": false })),
                error: None,
            }));
            waker();
            return;
        }
        let now = Instant::now();
        if now >= deadline || shared.stop.load(Ordering::Relaxed) {
            break;
        }
        let wait = deadline.saturating_duration_since(now).min(Duration::from_millis(250));
        let (next, _) = shared
            .attach_cv
            .wait_timeout(guard, wait)
            .unwrap_or_else(|e| e.into_inner());
        guard = next;
    }
    fail_local_command(shared, local_id, command_name, &format!("timed out attaching SSE to remote session {tag}"));
    waker();
}

/// Enqueue hydration RPC jobs after SSE subscription is confirmed on the server.
fn enqueue_hydration(cmd_tx: &mpsc::SyncSender<HttpJob>, shared: &RemoteShared) {
    let queries: [(&str, Command); 5] = [
        ("state", Command::GetState),
        ("messages", Command::GetMessages),
        ("models", Command::GetAvailableModels),
        ("commands", Command::GetCommands),
        ("levels", Command::GetAvailableThinkingLevels),
    ];
    for (tag, cmd) in queries {
        let seq = shared_seq_next(shared);
        let job = HttpJob::Rpc { local_id: format!("{tag}-{seq}"), tag: tag.to_owned(), cmd };
        if cmd_tx.try_send(job).is_err() {
            break;
        }
    }
}

static SEQ_FALLBACK: AtomicU64 = AtomicU64::new(1);

fn shared_seq_next(_shared: &RemoteShared) -> u64 {
    SEQ_FALLBACK.fetch_add(1, Ordering::Relaxed)
}

fn push_unique_id(shared: &RemoteShared, tag: &str) -> String {
    // Ids carry a process-unique counter so two runtimes never collide inside early queues.
    let seq = SEQ_FALLBACK.fetch_add(1, Ordering::Relaxed);
    let _ = shared;
    format!("{tag}-{seq}")
}

/// Non-blocking remote backend with the same public surface `pi::poll` and callers expect of
/// `pi_supervisor::Supervisor`.
pub struct RemoteSupervisor {
    status: Status,
    shared: Arc<RemoteShared>,
    tx: mpsc::SyncSender<HttpJob>,
}

/// Which server-side session a `RemoteSupervisor` attaches to on startup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteConnectTarget {
    /// Attach directly to an already-live server session id (from `/api/overview` `sessions`).
    pub session_id: Option<String>,
    /// Resume/create from a server-side `.jsonl` path via `POST /api/sessions`.
    pub session_path: Option<String>,
}

impl RemoteSupervisor {
    pub fn spawn(
        profile: RemoteServerProfile,
        target: RemoteConnectTarget,
        waker: Waker,
    ) -> Result<Self, String> {
        let base = clean_base(&profile.base_url)?;
        let (tx, rx) = mpsc::sync_channel::<HttpJob>(256);
        let shared = Arc::new(RemoteShared {
            waker: waker.clone(),
            inbox: Mutex::new(VecDeque::new()),
            notes: Mutex::new(Vec::new()),
            stderr: Mutex::new(Vec::new()),
            id_map: Mutex::new(HashMap::new()),
            id_map_order: Mutex::new(VecDeque::new()),
            early: Mutex::new(VecDeque::new()),
            session_id: Mutex::new(None),
            remote_cwd: Mutex::new(None),
            attached_session: Mutex::new(None),
            attach_cv: Condvar::new(),
            status: Mutex::new(Status::Starting),
            stop: AtomicBool::new(false),
            dropped: AtomicU64::new(0),
            resolved_dialogs: Mutex::new(Vec::new()),
        });

        let sse_agent = {
            let mut config = net_trust::with_external_buffers(net_trust::agent_config_for(&base));
            config = config
                .timeout_connect(Some(Duration::from_secs(10)))
                .timeout_recv_response(Some(Duration::from_secs(15)))
                .timeout_per_read(Some(Duration::from_secs(2)));
            net_trust::build_agent(config.build())
        };
        let api_agent = build_agent(&base, Some(API_TIMEOUT));

        // HTTP worker: sequential requests keep /command handling deterministic.
        let http_shared = Arc::clone(&shared);
        let http_tx = tx.clone();
        let http_waker = waker.clone();
        let http_profile = profile.clone();
        let http_base = base.clone();
        let http_spawned = std::thread::Builder::new()
            .name("pi-remote-http".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                // Handshake creates or reuses the first server session before draining RPC jobs.
                let initial_res: Result<(String, Option<String>), String> = match target.session_id.filter(|id| !id.trim().is_empty()) {
                    Some(id) => Ok((id, None)),
                    None => spawn_session_on_server(
                        &api_agent,
                        &http_base,
                        &http_profile.token,
                        &http_profile.workspace,
                        target.session_path.as_deref(),
                    ),
                };
                match initial_res {
                    Ok((sid, cwd)) => {
                        http_shared.push_stderr(format!("attached to pi-rune-server session {sid}"));
                        *lock(&http_shared.session_id) = Some(sid);
                        if let Some(c) = cwd { *lock(&http_shared.remote_cwd) = Some(c); }
                    }
                    Err(err) => {
                        *lock(&http_shared.status) = Status::Exited { code: None };
                        http_shared.push_note(Note::SpawnFailed { error: format!("pi-rune-server: {err}") });
                        http_shared.push_stderr(format!("remote session create failed: {err}"));
                        http_waker();
                        // Keep draining so shutdown / explicit aborts still get dropped cleanly.
                    }
                }
                while let Ok(job) = rx.recv() {
                    if http_shared.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    match job {
                        HttpJob::Rpc { local_id, tag, cmd } => {
                            let sid_opt = lock(&http_shared.session_id).clone();
                            let Some(sid) = sid_opt else {
                                fail_local_command(&http_shared, &local_id, cmd.name(), "remote session is not connected");
                                http_waker();
                                continue;
                            };
                            let body = json!({ "command": cmd.record(None), "tag": tag });
                            match post_json(&api_agent, &http_base, &http_profile.token, &format!("/api/sessions/{sid}/command"), &body) {
                                Ok(v) => {
                                    if let Some(server_id) = v.get("id").and_then(Value::as_str) {
                                        http_shared.remember_mapping(server_id, &local_id);
                                    } else {
                                        fail_local_command(&http_shared, &local_id, cmd.name(), "server /command response missing id");
                                    }
                                }
                                Err(err) => {
                                    fail_local_command(&http_shared, &local_id, cmd.name(), &err);
                                }
                            }
                            http_waker();
                        }
                        HttpJob::NewSession { local_id, tag } => {
                            match spawn_session_on_server(&api_agent, &http_base, &http_profile.token, &http_profile.workspace, None) {
                                Ok((new_sid, cwd)) => {
                                    if let Some(c) = cwd { *lock(&http_shared.remote_cwd) = Some(c); }
                                    switch_and_wait_sse(&http_shared, &new_sid, &local_id, &tag, "new_session", &http_waker);
                                }
                                Err(err) => {
                                    fail_local_command(&http_shared, &local_id, "new_session", &err);
                                    http_waker();
                                }
                            }
                        }
                        HttpJob::SwitchSession { local_id, tag, session_path } => {
                            match spawn_session_on_server(&api_agent, &http_base, &http_profile.token, &http_profile.workspace, Some(&session_path)) {
                                Ok((new_sid, cwd)) => {
                                    if let Some(c) = cwd { *lock(&http_shared.remote_cwd) = Some(c); }
                                    switch_and_wait_sse(&http_shared, &new_sid, &local_id, &tag, "switch_session", &http_waker);
                                }
                                Err(err) => {
                                    fail_local_command(&http_shared, &local_id, "switch_session", &err);
                                    http_waker();
                                }
                            }
                        }
                        HttpJob::UiReply { body } => {
                            let sid_opt = lock(&http_shared.session_id).clone();
                            if let Some(sid) = sid_opt
                                && let Err(err) = post_json(&api_agent, &http_base, &http_profile.token, &format!("/api/sessions/{sid}/reply"), &body) {
                                    http_shared.push_note(Note::WriteFailed { error: format!("UI reply failed: {err}") });
                                    http_shared.push_stderr(format!("remote UI reply failed: {err}"));
                                } 
                            http_waker();
                        }
                    }
                }
            });

        if http_spawned.is_err() {
            return Err("cannot spawn remote HTTP worker thread".to_owned());
        }

        // SSE reader: reconnects when session_id changes, after disconnects, or on ping/timeout ticks.
        let sse_shared = Arc::clone(&shared);
        let sse_base = base.clone();
        let sse_token = profile.token.clone();
        let sse_spawned = std::thread::Builder::new()
            .name("pi-remote-sse".into())
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                let mut current_sid: Option<String> = None;
                let mut first_attach = true;
                while !sse_shared.stop.load(Ordering::Relaxed) {
                    let target = lock(&sse_shared.session_id).clone();
                    let Some(sid) = target else {
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    };
                    if current_sid.as_deref() != Some(sid.as_str()) {
                        current_sid = None;
                        lock(&sse_shared.attached_session).take();
                    }
                    let url = format!("{sse_base}/api/sessions/{sid}/events?live=1&full=1");
                    let req = sse_agent
                        .get(&url)
                        .header("Accept", "text/event-stream")
                        .header("Authorization", &bearer(&sse_token))
                        .header("Cache-Control", "no-cache");
                    let sent = req.call();
                    let mut resp = match sent {
                        Ok(r) if r.status().as_u16() == 200 => r,
                        Ok(r) => {
                            sse_shared.push_stderr(format!("remote SSE status {}", r.status().as_u16()));
                            interruptible_sleep(&sse_shared, &sid, Duration::from_secs(2));
                            continue;
                        }
                        Err(err) => {
                            let msg = format!("remote SSE connect: {err}");
                            // Rate-limit repeated stderr entries on a dead server.
                            let last_same = lock(&sse_shared.stderr).last().is_some_and(|l| l == &msg);
                            if !last_same {
                                sse_shared.push_stderr(msg);
                            }
                            interruptible_sleep(&sse_shared, &sid, Duration::from_secs(2));
                            continue;
                        }
                    };
                    {
                        let mut attached = lock(&sse_shared.attached_session);
                        attached.replace(sid.clone());
                        sse_shared.attach_cv.notify_all();
                    }
                    if first_attach {
                        *lock(&sse_shared.status) = Status::Running;
                        first_attach = false;
                    }
                    // Subscriber is registered on server now (200 headers written after subscribe).
                    enqueue_hydration(&http_tx, &sse_shared);
                    sse_shared.push_stderr(format!("SSE connected to remote session {sid}"));
                    sse_shared.attach_cv.notify_all();

                    let reader = resp.body_mut().as_reader();
                    let mut buf_reader = BufReader::new(reader);
                    let mut line_bytes = Vec::with_capacity(512);
                    let mut data_buf = String::new();
                    let mut reconnect = false;
                    while !reconnect && !sse_shared.stop.load(Ordering::Relaxed) {
                        line_bytes.clear();
                        match buf_reader.read_until(b'\n', &mut line_bytes) {
                            Ok(0) => reconnect = true,
                            Ok(_) => {
                                let line = String::from_utf8_lossy(&line_bytes);
                                let trimmed = line.trim_end_matches(['\r', '\n']);
                                if trimmed.is_empty() {
                                    if !data_buf.is_empty() {
                                        // Deep-parse with compaction so even an older pi-server that forwards a
                                        // nested get_tree (thousands of levels) never overflows this reader stack or
                                        // drops the record to the default 128-level limit.
                                        if let Ok(value) = pi_protocol::record::parse_deep_json_value(&data_buf) {
                                            sse_shared.handle_wire_json(&value);
                                        }
                                        data_buf.clear();
                                    }
                                } else if trimmed.starts_with(':') {
                                    // heartbeat comment; loop condition already checks stop/epoch
                                } else if let Some(rest) = trimmed.strip_prefix("data:") {
                                    if !data_buf.is_empty() {
                                        data_buf.push('\n');
                                    }
                                    data_buf.push_str(rest.strip_prefix(' ').unwrap_or(rest));
                                }
                                if lock(&sse_shared.session_id).as_deref() != Some(sid.as_str()) {
                                    reconnect = true;
                                }
                            }
                            Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
                                if lock(&sse_shared.session_id).as_deref() != Some(sid.as_str()) {
                                    reconnect = true;
                                }
                            }
                            Err(e) => {
                                let msg = format!("remote SSE read ended: {e}");
                                let last_same = lock(&sse_shared.stderr).last().is_some_and(|l| l == &msg);
                                if !last_same {
                                    sse_shared.push_stderr(msg);
                                }
                                reconnect = true;
                            }
                        }
                    }
                    drop(buf_reader);
                    drop(resp);
                    if !reconnect {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                sse_shared.attach_cv.notify_all();
            });

        if sse_spawned.is_err() {
            shared.stop.store(true, Ordering::Relaxed);
            return Err("cannot spawn remote SSE thread".to_owned());
        }

        Ok(Self { status: Status::Starting, shared, tx })
    }

    pub fn send(&mut self, tag: &str, command: &Command) -> Option<String> {
        if self.status == Status::Stopped {
            return None;
        }
        let local_id = push_unique_id(&self.shared, tag);
        let job = match command {
            Command::NewSession { .. } => HttpJob::NewSession { local_id: local_id.clone(), tag: tag.to_owned() },
            Command::SwitchSession { session_path } => HttpJob::SwitchSession {
                local_id: local_id.clone(),
                tag: tag.to_owned(),
                session_path: session_path.clone(),
            },
            other => HttpJob::Rpc { local_id: local_id.clone(), tag: tag.to_owned(), cmd: other.clone() },
        };
        match self.tx.try_send(job) {
            Ok(()) => Some(local_id),
            Err(_) => {
                self.shared.push_note(Note::WriteFailed { error: "remote HTTP command queue is full".into() });
                None
            }
        }
    }

    pub fn reply_ui(&mut self, id: &str, response: UiResponse<'_>) {
        let body = response.record(id);
        let _ = self.tx.try_send(HttpJob::UiReply { body });
    }

    pub fn poll(&mut self, _now: Instant) -> bool {
        self.status = lock(&self.shared.status).clone();
        if !lock(&self.shared.inbox).is_empty() {
            (self.shared.waker)();
        }
        false
    }

    pub fn drain(&self) -> Vec<Record> {
        let mut inbox = lock(&self.shared.inbox);
        let n = inbox.len().min(256);
        inbox.drain(..n).collect()
    }

    pub fn drain_notes(&self) -> Vec<Note> {
        let mut notes = lock(&self.shared.notes);
        std::mem::take(&mut *notes)
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn restart_at(&self) -> Option<Instant> {
        None
    }

    pub fn stderr_tail(&self) -> Vec<String> {
        lock(&self.shared.stderr).clone()
    }

    pub fn with_stderr_tail<R>(&self, f: impl FnOnce(&[String]) -> R) -> R {
        f(&lock(&self.shared.stderr))
    }

    pub fn shutdown(&mut self) {
        self.status = Status::Stopped;
        *lock(&self.shared.status) = Status::Stopped;
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.attach_cv.notify_all();
    }

    pub fn dropped_records(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    pub fn remote_cwd(&self) -> Option<String> {
        lock(&self.shared.remote_cwd).clone()
    }

    pub fn take_resolved_dialogs(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.shared.resolved_dialogs))
    }
}

impl Drop for RemoteSupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn interruptible_sleep(shared: &RemoteShared, sid: &str, total: Duration) {
    let deadline = Instant::now() + total;
    while Instant::now() < deadline && !shared.stop.load(Ordering::Relaxed) {
        if lock(&shared.session_id).as_deref() != Some(sid) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Unified supervisor slot on `State`/`SessionState` so local and remote sessions park/switch alike.
pub enum AgentSupervisor {
    Local(Supervisor),
    Remote(RemoteSupervisor),
}

impl From<Supervisor> for AgentSupervisor {
    fn from(s: Supervisor) -> Self {
        Self::Local(s)
    }
}

impl AgentSupervisor {
    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(_))
    }

    pub fn remote_cwd(&self) -> Option<String> {
        match self { Self::Remote(s) => s.remote_cwd(), Self::Local(_) => None }
    }

    pub fn take_resolved_dialogs(&self) -> Vec<String> {
        match self { Self::Remote(s) => s.take_resolved_dialogs(), Self::Local(_) => Vec::new() }
    }

    pub fn send(&mut self, tag: &str, command: &Command) -> Option<String> {
        match self {
            Self::Local(s) => s.send(tag, command),
            Self::Remote(s) => s.send(tag, command),
        }
    }

    pub fn reply_ui(&mut self, id: &str, response: UiResponse<'_>) {
        match self {
            Self::Local(s) => s.reply_ui(id, response),
            Self::Remote(s) => s.reply_ui(id, response),
        }
    }

    pub fn poll(&mut self, now: Instant) -> bool {
        match self {
            Self::Local(s) => s.poll(now),
            Self::Remote(s) => s.poll(now),
        }
    }

    pub fn drain(&self) -> Vec<Record> {
        match self {
            Self::Local(s) => s.drain(),
            Self::Remote(s) => s.drain(),
        }
    }

    pub fn drain_notes(&self) -> Vec<Note> {
        match self {
            Self::Local(s) => s.drain_notes(),
            Self::Remote(s) => s.drain_notes(),
        }
    }

    pub fn status(&self) -> &Status {
        match self {
            Self::Local(s) => s.status(),
            Self::Remote(s) => s.status(),
        }
    }

    pub fn restart_at(&self) -> Option<Instant> {
        match self {
            Self::Local(s) => s.restart_at(),
            Self::Remote(s) => s.restart_at(),
        }
    }

    pub fn stderr_tail(&self) -> Vec<String> {
        match self {
            Self::Local(s) => s.stderr_tail(),
            Self::Remote(s) => s.stderr_tail(),
        }
    }

    pub fn with_stderr_tail<R>(&self, f: impl FnOnce(&[String]) -> R) -> R {
        match self {
            Self::Local(s) => s.with_stderr_tail(f),
            Self::Remote(s) => s.with_stderr_tail(f),
        }
    }

    pub fn shutdown(&mut self) {
        match self {
            Self::Local(s) => s.shutdown(),
            Self::Remote(s) => s.shutdown(),
        }
    }

    pub fn dropped_records(&self) -> u64 {
        match self {
            Self::Local(s) => s.queue().dropped(),
            Self::Remote(s) => s.dropped_records(),
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    struct MockServer {
        addr: std::net::SocketAddr,
        stop: Arc<AtomicBool>,
        commands: Arc<Mutex<Vec<(String, Value)>>>,
        replies: Arc<Mutex<Vec<Value>>>,
        session_seq: Arc<AtomicUsize>,
    }

    fn write_http_json(stream: &mut TcpStream, status: &str, body: &Value) {
        let bytes = body.to_string();
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(bytes.as_bytes()).unwrap();
        stream.flush().unwrap();
    }

    fn start_mock_server() -> MockServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let commands = Arc::new(Mutex::new(Vec::new()));
        let replies = Arc::new(Mutex::new(Vec::new()));
        let sse_queues: Arc<Mutex<HashMap<String, Vec<String>>>> = Arc::new(Mutex::new(HashMap::new()));
        let session_seq = Arc::new(AtomicUsize::new(0));
        let rpc_seq = Arc::new(AtomicUsize::new(0));

        let s_stop = stop.clone();
        let s_cmd = commands.clone();
        let s_rep = replies.clone();
        let s_sse = sse_queues.clone();
        let s_seq = session_seq.clone();
        std::thread::Builder::new().name("mock-rune-server".into()).spawn(move || {
            while !s_stop.load(Ordering::Relaxed) {
                let Ok((stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let cmd = s_cmd.clone();
                let rep = s_rep.clone();
                let sse = s_sse.clone();
                let seq = s_seq.clone();
                let rpc = rpc_seq.clone();
                std::thread::spawn(move || {
                    let mut stream = stream;
                    stream.set_nonblocking(false).ok();
                    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut first = String::new();
                    if reader.read_line(&mut first).is_err() { return; }
                    let parts: Vec<&str> = first.split_whitespace().collect();
                    let method = parts.first().copied().unwrap_or("");
                    let path = parts.get(1).copied().unwrap_or("").to_owned();
                    let mut content_len = 0usize;
                    loop {
                        let mut l = String::new();
                        if reader.read_line(&mut l).is_err() { return; }
                        if l == "\r\n" || l == "\n" || l.is_empty() { break; }
                        if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; content_len];
                    if content_len > 0 && reader.read_exact(&mut body).is_err() { return; }
                    let val: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);

                    if method == "GET" && path.contains("/events") {
                        let sid = path.trim_start_matches("/api/sessions/").split('/').next().unwrap_or("").to_owned();
                        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: keep-alive\r\n\r\n";
                        if stream.write_all(head.as_bytes()).is_err() { return; }
                        // Initial native non-dialog status + an unrelated internal response (must not reach app).
                        {
                            let mut q = sse.lock().unwrap();
                            let entry = q.entry(sid.clone()).or_default();
                            entry.push("data: {\"type\":\"extension_ui_request\",\"id\":\"st1\",\"method\":\"setStatus\",\"statusKey\":\"rk\",\"statusText\":\"hello\"}\n\n".into());
                            entry.push("data: {\"type\":\"response\",\"id\":\"http_tail-99\",\"command\":\"get_messages\",\"success\":true,\"data\":{\"messages\":[]}}\n\n".into());
                        }
                        loop {
                            let frames: Vec<String> = {
                                let mut q = sse.lock().unwrap();
                                std::mem::take(q.entry(sid.clone()).or_default())
                            };
                            for f in frames {
                                if stream.write_all(f.as_bytes()).is_err() { return; }
                            }
                            if stream.flush().is_err() { return; }
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }

                    if method == "POST" && path == "/api/sessions" {
                        let n = seq.fetch_add(1, Ordering::Relaxed) + 1;
                        write_http_json(&mut stream, "200 OK", &json!({ "sessionId": format!("sess-{n}"), "reused": false }));
                    } else if method == "POST" && path.ends_with("/command") {
                        cmd.lock().unwrap().push((path.clone(), val.clone()));
                        let tag = val.get("tag").and_then(Value::as_str).unwrap_or("web").to_owned();
                        let ctype = val.get("command").and_then(|c| c.get("type")).and_then(Value::as_str).unwrap_or("").to_owned();
                        let srv_id = format!("{tag}-srv-{}", rpc.fetch_add(1, Ordering::Relaxed));
                        let sid = path.trim_start_matches("/api/sessions/").split('/').next().unwrap_or("").to_owned();
                        // Push SSE response BEFORE returning HTTP {"id": ...} to exercise early queue mapping.
                        sse.lock().unwrap().entry(sid).or_default().push(format!(
                            "data: {}\n\n",
                            json!({ "type": "response", "id": srv_id, "command": ctype, "success": true, "data": {} })
                        ));
                        write_http_json(&mut stream, "200 OK", &json!({ "id": srv_id }));
                    } else if method == "POST" && path.ends_with("/reply") {
                        rep.lock().unwrap().push(val);
                        write_http_json(&mut stream, "200 OK", &json!({ "ok": true }));
                    } else {
                        write_http_json(&mut stream, "404 Not Found", &json!({ "error": "not found" }));
                    }
                });
            }
        }).ok();
        MockServer { addr, stop, commands, replies, session_seq }
    }

    impl Drop for MockServer {
        fn drop(&mut self) { self.stop.store(true, Ordering::Relaxed); }
    }

    #[test]
    fn remote_supervisor_streams_events_maps_ids_and_switches_sessions_end_to_end() {
        let mock = start_mock_server();
        let profile = RemoteServerProfile {
            base_url: format!("http://{}", mock.addr),
            token: "test-token".into(),
            workspace: "/srv/ws".into(),
        };
        let waker: Waker = Arc::new(|| {});
        let mut sup = RemoteSupervisor::spawn(profile, RemoteConnectTarget::default(), waker).unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen_responses: Vec<Response> = Vec::new();
        let mut saw_status_ui = false;
        while Instant::now() < deadline && (!saw_status_ui || !seen_responses.iter().any(|r| r.command == "get_state")) {
            sup.poll(Instant::now());
            for rec in sup.drain() {
                match rec {
                    Record::Response(r) => seen_responses.push(r),
                    Record::ExtensionUi(u)
                        if u.id == "st1" => { saw_status_ui = true; }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(saw_status_ui, "non-dialog setStatus request forwarded losslessly over full SSE");
        let state_resp = seen_responses.iter().find(|r| r.command == "get_state").expect("hydration get_state response received");
        assert_eq!(state_resp.id.as_deref().and_then(|id| id.split_once('-')).map(|p| p.0), Some("state"), "local id tag preserved");
        assert!(seen_responses.iter().all(|r| r.id.as_deref().is_none_or(|id| !id.starts_with("http_tail-"))), "server-internal responses filtered out");

        // Explicit user prompt correlates to exact local id even with early SSE delivery.
        let local_id = sup.send("prompt", &Command::Prompt { message: "hi".into(), images: None, streaming_behavior: None }).unwrap();
        let mut got_local = false;
        let dl2 = Instant::now() + Duration::from_secs(5);
        while Instant::now() < dl2 && !got_local {
            sup.poll(Instant::now());
            for rec in sup.drain() {
                if let Record::Response(r) = rec
                    && r.id.as_deref() == Some(local_id.as_str()) { got_local = true; }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(got_local, "prompt response id mapped back to local id {local_id}");

        // UI reply POSTs to /reply.
        sup.reply_ui("req-42", UiResponse::Confirmed(true));
        let dl3 = Instant::now() + Duration::from_secs(5);
        while Instant::now() < dl3 && mock.replies.lock().unwrap().is_empty() {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(mock.replies.lock().unwrap().first().and_then(|v| v.get("confirmed")).and_then(Value::as_bool), Some(true));

        // NewSession switches to sess-2, waits for SSE attach, then emits synthetic new_session response.
        let new_local = sup.send("new", &Command::NewSession { parent_session: None }).unwrap();
        assert_eq!(mock.session_seq.load(Ordering::Relaxed), 1);
        let mut got_new = false;
        let dl4 = Instant::now() + Duration::from_secs(10);
        while Instant::now() < dl4 && !got_new {
            sup.poll(Instant::now());
            for rec in sup.drain() {
                if let Record::Response(r) = rec
                    && r.id.as_deref() == Some(new_local.as_str()) && r.command == "new_session" && r.success {
                        got_new = true;
                    }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(got_new, "new session switch emits local correlated success response");
        assert!(mock.session_seq.load(Ordering::Relaxed) >= 2);

        // Post-switch commands go to the new session id on the server.
        let post_state = sup.send("state", &Command::GetState).unwrap();
        let dl5 = Instant::now() + Duration::from_secs(5);
        while Instant::now() < dl5 {
            sup.poll(Instant::now());
            for rec in sup.drain() {
                if let Record::Response(r) = rec
                    && r.id.as_deref() == Some(post_state.as_str()) { break; }
            }
            if mock.commands.lock().unwrap().iter().any(|(p, _)| p == "/api/sessions/sess-2/command") {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(mock.commands.lock().unwrap().iter().any(|(p, _)| p == "/api/sessions/sess-2/command"), "post-switch commands hit sess-2");

        sup.shutdown();
        assert_eq!(sup.status(), &Status::Stopped);
    }

    #[test]
    fn fetch_symbol_defs_batch_encodes_query_and_parses_symbols() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut auth = String::new();
            let mut clen = 0usize;
            loop {
                let mut l = String::new();
                reader.read_line(&mut l).unwrap();
                if l == "\r\n" || l.is_empty() { break; }
                let low = l.to_ascii_lowercase();
                if low.starts_with("authorization:") { auth = l.trim().to_owned(); }
                if let Some(v) = low.strip_prefix("content-length:") { clen = v.trim().parse().unwrap_or(0); }
            }
            let mut body = vec![0u8; clen];
            if clen > 0 { reader.read_exact(&mut body).unwrap(); }
            assert!(first.starts_with("GET /api/symbol-defs?names="), "path: {first}");
            assert!(auth.contains("tok-sym"), "bearer header sent: {auth}");
            let payload = r#"{"symbols":{"foo_bar":[{"path":"app/x.py","line":3,"column":4,"text":"def foo_bar():"}],"empty_sym":[]}}"#;
            let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len());
            stream.write_all(resp.as_bytes()).unwrap();
        });
        let profile = RemoteServerProfile { base_url: format!("http://{addr}"), token: "tok-sym".into(), workspace: "/srv".into() };
        let names = vec!["foo_bar".to_owned(), "empty_sym".to_owned()];
        let map = fetch_symbol_defs_batch(&profile, &names, "/srv/sub", Duration::from_secs(5)).unwrap();
        handle.join().unwrap();
        assert_eq!(map.get("foo_bar").map(Vec::len), Some(1));
        assert_eq!(map["foo_bar"][0].path, "app/x.py");
        assert_eq!(map["foo_bar"][0].line, 3);
        assert_eq!(map.get("empty_sym").map(Vec::len), Some(0));
    }
}
