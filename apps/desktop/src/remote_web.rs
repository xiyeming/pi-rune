//! Built-in remote access Web server (`--serve` CLI and Settings › Security › Remote access).
//!
//! A zero-new-dependency HTTP + SSE server over `std::net`: each remote session runs its own
//! `pi --mode rpc` supervisor (with the bundled guard/todos extensions, just like the desktop
//! child) and streams protocol records + `extension_ui_request` permission dialogs to phone
//! browsers. Replies (`prompt`, `abort`, `UiResponse`) are sent over HTTP POST to the same child.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::hash::{BuildHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use crate::state::State;
use pi_protocol::command::Command;
use pi_protocol::record::Record;
use pi_protocol::ui::{UiBody, UiMethod, UiRequest, UiResponse};
use serde_json::{Value, json};

pub const DEFAULT_PORT: u16 = 4179;
const HTML_PAGE: &str = include_str!("remote_web_page.html");

pub struct ServeOptions {
    pub bind: String,
    pub port: u16,
    pub token: String,
    pub default_cwd: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningInfo {
    pub bind: String,
    pub port: u16,
    pub urls: Vec<String>,
    pub token: String,
}

#[derive(Clone, Debug, Default)]
pub struct GuiStatus {
    pub running: bool,
    pub urls: Vec<String>,
    pub token: String,
    pub error: Option<String>,
}


impl RunningInfo {
    pub fn pairing_url(&self) -> String {
        let base = self.urls.first().cloned().unwrap_or_else(|| format!("http://127.0.0.1:{}", self.port));
        format!("{base}/#token={}", self.token)
    }
}

impl GuiStatus {
    pub fn pairing_url(&self) -> String {
        let base = self.urls.iter().find(|u| !u.contains("127.0.0.1")).cloned().or_else(|| self.urls.first().cloned()).unwrap_or_default();
        if base.is_empty() { return String::new(); }
        format!("{base}/#token={}", self.token)
    }
}

fn load_or_create_secret_at(path: &std::path::Path) -> String {
    if let Ok(existing) = std::fs::read_to_string(path) {
        let t = existing.trim();
        if t.len() >= 32 && t.chars().all(|c| c.is_ascii_hexdigit()) {
            return t.to_ascii_lowercase();
        }
    }
    let mut bytes = [0u8; 32];
    if getrandom::getrandom(&mut bytes).is_err() {
        // Fallback: two CSPRNG-style random tokens hashed into bytes
        let seed = format!("{}{}", random_token(), random_token());
        return format!("{:0>64}", seed.repeat(2).chars().take(64).collect::<String>());
    }
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Create with 0600 on Unix from the start (avoid a window with world-readable permissions).
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt;
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path) {
            let _ = f.write_all(hex.as_bytes());
        }
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = std::fs::write(path, hex.as_bytes());
    }
    hex
}

fn cached_server_secret() -> &'static str {
    static CELL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CELL.get_or_init(|| load_or_create_secret_at(&crate::projects::config_dir().join("remote_server_secret"))).as_str()
}

pub fn compute_badge(secret: &str) -> String {
    const EMOJIS: [&str; 40] = [
        "🦊", "🐼", "🦉", "🐳", "🦋", "🐢", "🦁", "🐸", "🦄", "🐙",
        "🐝", "🦀", "🐠", "🐬", "🦜", "🦚", "🌊", "🔥", "🌈", "⭐",
        "🍀", "🍎", "🍋", "🍇", "🍓", "🥝", "🍒", "🥑", "🍄", "🌵",
        "🎯", "🎨", "🎲", "🎸", "🎺", "🚀", "✈️", "⛵", "🚲", "🛸",
    ];
    let mut out = String::new();
    for salt in [11u64, 37, 91] {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in secret.as_bytes().iter().copied().chain(salt.to_le_bytes()) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        out.push_str(EMOJIS[(h % EMOJIS.len() as u64) as usize]);
    }
    let mut h2: u64 = 0xcbf29ce484222325;
    for b in secret.as_bytes().iter().rev() {
        h2 ^= *b as u64;
        h2 = h2.wrapping_mul(0x100000001b3);
    }
    out.push_str(&format!(" · {:04X}", (h2 & 0xFFFF) as u16));
    out
}

/// Human-verifiable anti-phishing badge derived from a machine-local secret that NEVER leaves this computer.
pub fn anti_phish_badge() -> String {
    compute_badge(cached_server_secret())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteLinkState {
    Off,
    /// Transitional "preparing" state: cloudflared installing, tunnel process up without domain yet,
    /// or remote service enabled but HTTP listener not bound yet.
    Preparing,
    LanReady,
    PublicReady,
}

pub fn classify_remote_link(
    server_running: bool,
    pref_enabled: bool,
    tun_running: bool,
    tun_installing: bool,
    public_base_ready: bool,
) -> RemoteLinkState {
    if tun_installing || (tun_running && !public_base_ready) || (pref_enabled && !server_running) {
        return RemoteLinkState::Preparing;
    }
    if tun_running && public_base_ready {
        return RemoteLinkState::PublicReady;
    }
    if server_running {
        return RemoteLinkState::LanReady;
    }
    RemoteLinkState::Off
}

pub fn remote_link_state(state: &State) -> RemoteLinkState {
    let web = status();
    let tun = crate::cf_tunnel::status();
    classify_remote_link(
        web.running,
        state.prefs.remote_enabled,
        tun.running,
        tun.installing,
        tun.public_base.is_some(),
    )
}

pub fn remote_preparing(_state: &State) -> bool {
    #[cfg(test)]
    if !TEST_REMOTE_PREP_TICK.load(Ordering::Relaxed) {
        return false;
    }
    // Continuous animation only while a real async tunnel phase (binary download or domain
    // allocation/public HTTPS verification) is in progress — a failed local bind must not spin CPU.
    let tun = crate::cf_tunnel::status();
    tun.installing || (tun.running && tun.public_base.is_none())
}

thread_local! {
    static LAST_POLL_LINK_KIND: std::cell::Cell<Option<RemoteLinkState>> = const { std::cell::Cell::new(None) };
}

pub fn link_transition_needs_commit(prev: Option<RemoteLinkState>, cur: RemoteLinkState, prep: bool) -> bool {
    prev.map(|p| p != cur).unwrap_or(false) || prep
}

/// Returns true when GUI `pi::poll` must report `changed=true` for the remote header icon:
/// on every preparing animation frame AND on the exact transition frame into a settled state
/// (otherwise Rune's POLL commit skips rebuilding the view and the last yellow frame stays stuck).
pub fn poll_remote_link_commit(state: &State) -> bool {
    #[cfg(test)]
    if !TEST_REMOTE_PREP_TICK.load(Ordering::Relaxed) {
        return false;
    }
    let cur = remote_link_state(state);
    let prep = remote_preparing(state);
    LAST_POLL_LINK_KIND.with(|cell| {
        let prev = cell.get();
        cell.set(Some(cur));
        link_transition_needs_commit(prev, cur, prep)
    })
}

#[cfg(test)]
static TEST_REMOTE_PREP_TICK: AtomicBool = AtomicBool::new(false);

pub fn random_token() -> String {
    // CSPRNG-backed 128-bit token via OS RNG (getrandom). Never derive tokens from clock/pid hashes.
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_ok() {
        return bytes.iter().map(|b| format!("{b:02x}")).collect();
    }
    // Fallback only if the OS RNG fails unexpectedly (still randomized SipHash keys + time + seq).
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let mut out = String::new();
    for i in 0..2u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0).hash(&mut h);
        std::process::id().hash(&mut h);
        SEQ.fetch_add(1, Ordering::Relaxed).hash(&mut h);
        i.hash(&mut h);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

struct BusState {
    history: VecDeque<Value>,
    subs: Vec<mpsc::Sender<Value>>,
}

struct WebSession {
    id: String,
    cwd: PathBuf,
    title: String,
    custom_title: Mutex<Option<String>>,
    session_file: Mutex<Option<PathBuf>>,
    busy: AtomicBool,
    sup: Arc<Mutex<pi_supervisor::Supervisor>>,
    bus: Arc<Mutex<BusState>>,
    stop: Arc<AtomicBool>,
    pending_dialogs: Arc<Mutex<HashSet<String>>>,
    msg_cache: Arc<Mutex<MsgSnap>>,
    http_tail_inflight: Arc<AtomicBool>,
    available_models: Arc<Mutex<Vec<Value>>>,
    current_model: Arc<Mutex<Option<Value>>>,
    set_model_res: Arc<Mutex<SetModelRes>>,
}

#[derive(Default)]
struct SetModelRes {
    seq: u64,
    ok: bool,
    err: Option<String>,
    model: Option<Value>,
}


struct MsgSnap {
    seq: u64,
    at: Instant,
    items: Vec<Value>,
}

impl Default for MsgSnap {
    fn default() -> Self {
        Self { seq: 0, at: Instant::now(), items: Vec::new() }
    }
}



impl Drop for WebSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(mut sup) = self.sup.lock() {
            sup.shutdown();
        }
    }
}

#[derive(Clone)]
struct WorkspaceFile {
    path: String,
    name: String,
    dir: String,
    is_image: bool,
}

struct Shared {
    token: Mutex<String>,
    default_cwd: PathBuf,
    sessions: Mutex<HashMap<String, Arc<WebSession>>>,
    order: Mutex<Vec<String>>,
    next_id: AtomicU64,
    desktop_hint: Mutex<Option<(String, String)>>,
    files_cache: Mutex<HashMap<PathBuf, (Instant, Vec<WorkspaceFile>)>>,
    local_ips: Vec<String>,
    login_guard: Mutex<HashMap<std::net::IpAddr, LoginFails>>,
}

struct LoginFails {
    count: u32,
    window_start: Instant,
    locked_until: Option<Instant>,
}

fn push_frame(bus: &Arc<Mutex<BusState>>, frame: Value) {
    if let Ok(mut b) = bus.lock() {
        b.history.push_back(frame.clone());
        while b.history.len() > 400 {
            b.history.pop_front();
        }
        b.subs.retain(|tx| tx.send(frame.clone()).is_ok());
    }
}

fn validate_resume_session_path(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() || raw.len() > 2048 || raw.contains('\n') || raw.contains('\0') || !raw.ends_with(".jsonl") {
        return Err("无效的会话文件路径（仅支持 .jsonl）".into());
    }
    let canon = fs::canonicalize(PathBuf::from(raw)).map_err(|_| "会话文件不存在".to_owned())?;
    if !canon.is_file() {
        return Err("会话路径不是文件".into());
    }
    let root = fs::canonicalize(pi_session_root()).unwrap_or_else(|_| pi_session_root());
    if canon.starts_with(&root) {
        return Ok(canon);
    }
    #[cfg(test)]
    if let Ok(tmp) = fs::canonicalize(std::env::temp_dir())
        && canon.starts_with(tmp) {
            return Ok(canon);
        }
    Err("会话文件不在 Pi 会话目录内（出于安全限制拒绝打开外部路径）".into())
}

fn find_session_by_file(shared: &Shared, canon: &Path) -> Option<Arc<WebSession>> {
    let map = shared.sessions.lock().ok()?;
    map.values().find(|s| {
        s.session_file.lock().ok().and_then(|g| g.clone()).map(|p| fs::canonicalize(&p).unwrap_or(p) == canon).unwrap_or(false)
    }).cloned()
}

fn session_title_of(s: &WebSession) -> String {
    s.custom_title.lock().ok().and_then(|g| g.clone()).unwrap_or_else(|| s.title.clone())
}

fn session_spawn(shared: &Arc<Shared>, cwd: PathBuf, resume: Option<String>) -> Result<Arc<WebSession>, String> {
    let resume_canon: Option<PathBuf> = match resume {
        Some(raw) => {
            let canon = validate_resume_session_path(&raw)?;
            // Deduplicate: never spawn two independent pi processes on the same .jsonl file.
            if let Some(existing) = find_session_by_file(shared, &canon) {
                return Ok(existing);
            }
            Some(canon)
        }
        None => None,
    };
    let cwd = match &resume_canon {
        Some(_) if cwd.is_dir() => cwd,
        Some(canon) => {
            // Prefer cwd recorded in session header if caller cwd is missing.
            let dir = session_header_cwd(canon).unwrap_or_else(|| cwd.clone());
            if dir.is_dir() { dir } else { cwd }
        }
        None => cwd,
    };
    if !cwd.is_dir() {
        return Err(format!("工作目录不存在：{}", cwd.display()));
    }
    let prefs = crate::settings::load(&crate::projects::config_dir());
    let guard = crate::guard::launch(&prefs);
    let mut args = vec!["--mode".to_owned(), "rpc".to_owned()];
    args.extend(guard.args);
    if let Some(file) = &resume_canon {
        args.push("--session".into());
        args.push(file.to_string_lossy().into_owned());
    }
    let launch = crate::sandbox::wrap(&prefs, PathBuf::from("pi"), args, guard.env, Some(&cwd));
    let mut sup = pi_supervisor::Supervisor::spawn(
        pi_supervisor::Config {
            program: launch.program,
            args: launch.args,
            cwd: Some(cwd.clone()),
            env: launch.env,
        },
        || {},
    );
    sup.send("state", &Command::GetState);
    sup.send("messages", &Command::GetMessages);
    sup.send("models", &Command::GetAvailableModels);
    sup.send("commands", &Command::GetCommands);

    let n = shared.next_id.fetch_add(1, Ordering::Relaxed);
    let id = format!("ws-{n}");
    let folder_title = cwd
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "会话".into());
    let title = resume_canon.as_ref().map(|f| {
        let mt = fs::metadata(f).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        let meta = session_file_meta(f, mt);
        let t = meta.get("title").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        if t.is_empty() || t == "未命名会话" { folder_title.clone() } else { t }
    }).unwrap_or(folder_title);
    let session = Arc::new(WebSession {
        id: id.clone(),
        cwd,
        title,
        custom_title: Mutex::new(None),
        session_file: Mutex::new(resume_canon.clone()),
        busy: AtomicBool::new(false),
        sup: Arc::new(Mutex::new(sup)),
        bus: Arc::new(Mutex::new(BusState { history: VecDeque::new(), subs: Vec::new() })),
        stop: Arc::new(AtomicBool::new(false)),
        pending_dialogs: Arc::new(Mutex::new(HashSet::new())),
        msg_cache: Arc::new(Mutex::new(MsgSnap::default())),
        http_tail_inflight: Arc::new(AtomicBool::new(false)),
        available_models: Arc::new(Mutex::new(Vec::new())),
        current_model: Arc::new(Mutex::new(None)),
        set_model_res: Arc::new(Mutex::new(SetModelRes::default())),
    });
    shared.sessions.lock().map_err(|_| "会话锁异常".to_owned())?.insert(id.clone(), Arc::clone(&session));
    shared.order.lock().map_err(|_| "会话顺序锁异常".to_owned())?.push(id);
    spawn_pump(&session);
    Ok(session)
}

fn track_session_meta(weak: &std::sync::Weak<WebSession>, v: &Value) {
    let Some(sess) = weak.upgrade() else { return };
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    match ty {
        "agent_start" => sess.busy.store(true, Ordering::Relaxed),
        "agent_settled" | "agent_end" => sess.busy.store(false, Ordering::Relaxed),
        "response" => {
            let cmd = v.get("command").and_then(Value::as_str).unwrap_or("");
            if cmd == "get_available_models"
                && let Some(arr) = v.get("data").and_then(|d| d.get("models")).and_then(Value::as_array)
                    && let Ok(mut g) = sess.available_models.lock() {
                        *g = arr.clone();
                    }
            if cmd == "set_model" {
                let ok = v.get("success").and_then(Value::as_bool).unwrap_or(false);
                let mdl = if ok { v.get("data").filter(|d| d.is_object()).cloned() } else { None };
                if let Some(m) = &mdl
                    && let Ok(mut cm) = sess.current_model.lock() {
                        *cm = Some(m.clone());
                    }
                if let Ok(mut r) = sess.set_model_res.lock() {
                    r.seq += 1;
                    r.ok = ok;
                    r.err = v.get("error").and_then(Value::as_str).map(str::to_owned);
                    r.model = mdl;
                }
            }
            if cmd == "get_messages"
                && let Some(arr) = v.get("data").and_then(|d| d.get("messages")).and_then(Value::as_array)
                    && let Ok(mut c) = sess.msg_cache.lock() {
                        c.seq += 1;
                        c.at = Instant::now();
                        c.items = arr.clone();
                    }
            if cmd == "get_state"
                && let Some(data) = v.get("data") {
                    if let Some(sf) = data.get("sessionFile").and_then(Value::as_str).filter(|s| s.ends_with(".jsonl"))
                        && let Ok(mut g) = sess.session_file.lock() {
                            *g = Some(fs::canonicalize(sf).unwrap_or_else(|_| PathBuf::from(sf)));
                        }
                    if let Some(sn) = data.get("sessionName").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                        && let Ok(mut t) = sess.custom_title.lock() {
                            *t = Some(sn.chars().take(60).collect());
                        }
                    if let Some(streaming) = data.get("isStreaming").and_then(Value::as_bool) {
                        sess.busy.store(streaming, Ordering::Relaxed);
                    }
                    if let Some(m) = data.get("model").filter(|m| m.is_object())
                        && let Ok(mut cm) = sess.current_model.lock() {
                            *cm = Some(m.clone());
                        }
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
        .name("pi-remote-web-pump".into())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if weak.upgrade().is_none() {
                    break;
                }
                let records = {
                    if let Ok(mut sup) = sup_ref.lock() {
                        let _ = sup.poll(Instant::now());
                        sup.drain()
                    } else {
                        Vec::new()
                    }
                };
                for rec in records {
                    if let Record::ExtensionUi(req) = &rec
                        && req.method.is_dialog()
                            && let Ok(mut p) = pending.lock() {
                                p.insert(req.id.clone());
                    }
                    if let Some(v) = record_to_json(&rec) {
                        track_session_meta(&weak, &v);
                        push_frame(&bus, v);
                    }
                }
                std::thread::sleep(Duration::from_millis(35));
            }
            if let Ok(mut sup) = sup_ref.lock() {
                sup.shutdown();
            }
        })
        .ok();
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
            UiBody::Status { .. }
            | UiBody::Widget { .. }
            | UiBody::Title { .. }
            | UiBody::EditorText { .. } => {}
        }
    }
    value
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

struct RunningServer {
    stop: Arc<AtomicBool>,
    info: RunningInfo,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

static SERVER: OnceLock<Mutex<Option<RunningServer>>> = OnceLock::new();
static LAST_ERROR: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn global() -> &'static Mutex<Option<RunningServer>> {
    SERVER.get_or_init(|| Mutex::new(None))
}

fn last_error_slot() -> &'static Mutex<Option<String>> {
    LAST_ERROR.get_or_init(|| Mutex::new(None))
}

fn ipv4_is_unusable_for_phone(s: &str) -> bool {
    let Ok(ip) = s.parse::<std::net::Ipv4Addr>() else { return true };
    let o = ip.octets();
    if o[0] == 127 || o[0] == 0 { return true; }
    if o[0] == 169 && o[1] == 254 { return true; }
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) { return true; }
    false
}

/// Pure ranking: prefer Wi-Fi/Ethernet 192.168.*, then 10.*, then 172.16-31.*, skipping proxy
/// TUN and link-local addresses.
pub fn pick_best_lan_ip(candidates: &[String]) -> Option<String> {
    let mut scored: Vec<(u8, String)> = Vec::new();
    for raw in candidates {
        let s = raw.trim().split('/').next().unwrap_or(raw.trim()).to_owned();
        if ipv4_is_unusable_for_phone(&s) {
            continue;
        }
        let Ok(IpAddr::V4(v4)) = s.parse::<IpAddr>() else { continue };
        let oct = v4.octets();
        let rank = match (oct[0], oct[1]) {
            (192, 168) => 0,
            (10, _) => 1,
            (172, 16..=31) => 2,
            _ => 3,
        };
        if !scored.iter().any(|(_, existing)| existing == &s) {
            scored.push((rank, s));
        }
    }
    scored.sort_by_key(|(rank, _)| *rank);
    scored.into_iter().map(|(_, ip)| ip).next()
}

/// Local IPv4 for phones on the same LAN — explicitly avoids proxy TUN (198.18.x.x) routes.
fn local_ipv4_candidates() -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = std::process::Command::new("ip").args(["-o", "-4", "addr", "show"]).output() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let mut it = line.split_whitespace();
                while let Some(tok) = it.next() {
                    if tok == "inet"
                        && let Some(cidr) = it.next() {
                            candidates.push(cidr.split('/').next().unwrap_or(cidr).to_owned());
                        }
                }
            }
        }
        if let Ok(out) = std::process::Command::new("hostname").arg("-I").output() {
            for tok in String::from_utf8_lossy(&out.stdout).split_whitespace() {
                candidates.push(tok.to_owned());
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("ifconfig").output() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("inet ") {
                    if let Some(ip) = rest.split_whitespace().next() {
                        candidates.push(ip.to_owned());
                    }
                }
            }
        }
    }
    #[cfg(windows)]
    {
        if let Ok(out) = std::process::Command::new("ipconfig").output() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if line.contains("IPv4") {
                    if let Some((_, right)) = line.split_once(':') {
                        candidates.push(right.trim().to_owned());
                    }
                }
            }
        }
    }
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
        && sock.connect("10.255.255.255:80").is_ok()
            && let Ok(a) = sock.local_addr() {
                candidates.push(a.ip().to_string());
            }
    candidates
}

fn collect_local_ipv4s() -> Vec<String> {
    local_ipv4_candidates()
}

pub fn lan_ipv4() -> Option<String> {
    pick_best_lan_ip(&local_ipv4_candidates())
}

/// Toast with one-click copy buttons: primary copies the full pairing link (`#token=` auto-login),
/// secondary copies just the bare token. Clicking either also dismisses the toast.
fn toast_remote_started(state: &mut State, title: &str, primary_url: &str, lan_url: &str) {
    if !state.prefs.notices {
        return;
    }
    let token = state.prefs.remote_token.clone();
    let link = if primary_url.is_empty() { format!("{lan_url}/#token={token}") } else { primary_url.to_owned() };
    let title = crate::i18n::t(title).into_owned();
    let desc = format!("{}：{lan_url}\n{}：{token}", crate::i18n::t("Address"), crate::i18n::t("Access token"));
    let mut entry = opencode_ui::toast::Entry::new(title, Some(desc), false);
    entry.action = None;
    entry.buttons = vec![
        opencode_ui::toast::ToastButton::primary(crate::i18n::t("Copy pairing link").into_owned(), crate::state::Notice::CopyLink(link))
            .with_key("toast-copy-link"),
        opencode_ui::toast::ToastButton::secondary(crate::i18n::t("Copy token").into_owned(), crate::state::Notice::CopyToken(token))
            .with_key("toast-copy-token"),
    ];
    opencode_ui::toast::show(state, entry, Some(30.0));
    state.touch_chrome();
}


fn urls_for(bind: &str, port: u16) -> Vec<String> {
    let mut out = Vec::new();
    let loop_only = match bind.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => bind == "localhost",
    };
    if !loop_only
        && let Some(lan) = lan_ipv4() {
            out.push(format!("http://{lan}:{port}"));
        }
    let host = if bind == "0.0.0.0" || bind == "::" { "127.0.0.1" } else { bind };
    let local = format!("http://{host}:{port}");
    if !out.contains(&local) {
        out.push(local);
    }
    out
}

pub fn is_loopback_bind(bind: &str) -> bool {
    match bind.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => bind == "localhost",
    }
}

pub fn start_server(opts: ServeOptions) -> Result<RunningInfo, String> {
    stop_server();
    if !is_loopback_bind(&opts.bind) && opts.token.trim().is_empty() {
        return Err("非本机（非 127.0.0.1）监听必须设置访问令牌 token".into());
    }
    let listener = TcpListener::bind((opts.bind.as_str(), opts.port))
        .map_err(|e| format!("监听 {}:{} 失败: {e}", opts.bind, opts.port))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let bound = listener.local_addr().map_err(|e| e.to_string())?;
    let port = bound.port();
    let info = RunningInfo {
        bind: opts.bind.clone(),
        port,
        urls: urls_for(&opts.bind, port),
        token: opts.token.clone(),
    };
    let default_cwd = if opts.default_cwd.is_dir() {
        opts.default_cwd.clone()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    };
    let shared = Arc::new(Shared {
        token: Mutex::new(opts.token.clone()),
        default_cwd,
        sessions: Mutex::new(HashMap::new()),
        order: Mutex::new(Vec::new()),
        next_id: AtomicU64::new(1),
        desktop_hint: Mutex::new(None),
        files_cache: Mutex::new(HashMap::new()),
        local_ips: collect_local_ipv4s(),
        login_guard: Mutex::new(HashMap::new()),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let shared_thread = Arc::clone(&shared);
    let handle = std::thread::Builder::new()
        .name("pi-remote-web-http".into())
        .spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        let sh = Arc::clone(&shared_thread);
                        let st = Arc::clone(&stop_thread);
                        std::thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
                            handle_conn(stream, sh, st, peer.ip());
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(40));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(150)),
                }
            }
        })
        .map_err(|e| format!("启动 HTTP 线程失败: {e}"))?;

    *global().lock().unwrap_or_else(|e| e.into_inner()) = Some(RunningServer {
        stop,
        info: info.clone(),
        shared,
        thread: Some(handle),
    });
    if let Ok(mut slot) = last_error_slot().lock() {
        *slot = None;
    }
    Ok(info)
}

pub fn stop_server() {
    // Wake live SSE loops immediately so server_stop is observed without waiting for keepalive timeout.
    broadcast_live(json!({ "type": "web_server_stopping" }));
    LIVE_BRIDGE_ACTIVE.store(false, Ordering::Relaxed);
    LIVE_HAS_SUPERVISOR.store(false, Ordering::Relaxed);
    let running = global().lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Ok(mut h) = live_hub().lock() {
        h.subs.clear();
    }
    LIVE_COUNT.store(0, Ordering::Relaxed);
    if let Some(mut r) = running {
        r.stop.store(true, Ordering::Relaxed);
        // Drop all sessions so children get orderly stdin close + kill.
        if let Ok(mut map) = r.shared.sessions.lock() {
            map.clear();
        }
        if let Some(h) = r.thread.take() {
            let _ = h.join();
        }
    }
}

pub fn status() -> GuiStatus {
    let guard = global().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = guard.as_ref() {
        GuiStatus {
            running: true,
            urls: r.info.urls.clone(),
            token: r.info.token.clone(),
            error: None,
        }
    } else {
        GuiStatus {
            running: false,
            urls: Vec::new(),
            token: String::new(),
            error: last_error_slot().lock().ok().and_then(|e| e.clone()),
        }
    }
}

fn ensure_prefs_token(state: &mut crate::state::State) {
    if state.prefs.remote_token.trim().is_empty() {
        state.prefs.remote_token = random_token();
    }
}

fn current_gui_opts(state: &crate::state::State) -> ServeOptions {
    let cwd = state
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    ServeOptions {
        bind: state.prefs.remote_bind.clone(),
        port: state.prefs.remote_port,
        token: state.prefs.remote_token.clone(),
        default_cwd: cwd,
    }
}

/// Reconciles the embedded server with `prefs` (called from settings toggles).
pub fn set_gui_enabled(state: &mut crate::state::State, enabled: bool) {
    apply_gui_enabled(state, enabled, true);
}

fn apply_gui_enabled(state: &mut crate::state::State, enabled: bool, notify: bool) {
    ensure_prefs_token(state);
    state.prefs.remote_enabled = enabled;
    crate::settings::save_prefs(state);
    if enabled {
        let opts = current_gui_opts(state);
        match start_server(opts) {
            Ok(info) => {
                if notify {
                    let lan = info.urls.iter().find(|u| !u.contains("127.0.0.1")).cloned().unwrap_or_else(|| info.urls.first().cloned().unwrap_or_else(|| format!("http://127.0.0.1:{}", info.port)));
                    let link = format!("{lan}/#token={}", info.token);
                    toast_remote_started(state, "Remote connection enabled", &link, &lan);
                }
            }
            Err(e) => {
                state.prefs.remote_enabled = false;
                crate::settings::save_prefs(state);
                if let Ok(mut slot) = last_error_slot().lock() {
                    *slot = Some(e.clone());
                }
                state.note_fault(e, None);
            }
        }
    } else {
        stop_server();
        if notify {
            state.note_said("Remote connection disabled", "Web service and remote sessions stopped");
        }
    }
    state.touch_chrome();
}

pub fn update_bind(state: &mut crate::state::State, bind: &str) {
    state.prefs.remote_bind = bind.to_owned();
    crate::settings::save_prefs(state);
    if state.prefs.remote_enabled {
        set_gui_enabled(state, true);
    } else {
        state.touch_chrome();
    }
}

pub fn update_port(state: &mut crate::state::State, port: u16) {
    state.prefs.remote_port = port;
    crate::settings::save_prefs(state);
    if state.prefs.remote_enabled {
        set_gui_enabled(state, true);
    } else {
        state.touch_chrome();
    }
}

pub fn regenerate_token(state: &mut crate::state::State) {
    state.prefs.remote_token = random_token();
    crate::settings::save_prefs(state);
    let was_running = state.prefs.remote_enabled;
    if was_running {
        set_gui_enabled(state, true);
    } else {
        state.note_said("已重新生成令牌", "下次开启远程访问时生效");
    }
    state.touch_chrome();
}

thread_local! {
    static AUTO_BOOT_DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Called from `pi::poll`: auto-starts the embedded server once at app launch if enabled in prefs.
pub fn auto_boot_once(state: &mut crate::state::State) {
    let already = AUTO_BOOT_DONE.with(|c| {
        let v = c.get();
        c.set(true);
        v
    });
    if already || !state.prefs.remote_enabled {
        return;
    }
    ensure_prefs_token(state);
    let opts = current_gui_opts(state);
    if let Err(e) = start_server(opts) {
        if let Ok(mut slot) = last_error_slot().lock() {
            *slot = Some(e.clone());
        }
        state.note_fault(format!("远程访问启动失败：{e}"), None);
    }
}

pub fn toggle_from_palette(state: &mut crate::state::State) {
    let next = !state.prefs.remote_enabled;
    // set_gui_enabled already shows the single start card with copy buttons on enable, and the
    // single close notice on disable; do not stack a second toast for the same action.
    set_gui_enabled(state, next);
}


/// One-click real-time toggle from the conversation header: turns remote access on (opening LAN
/// bind so a phone on Wi-Fi can connect immediately) or off (also stopping any public tunnel).
pub fn toggle_chat_connection(state: &mut State) {
    let currently_on = status().running || state.prefs.remote_enabled;
    if currently_on {
        crate::cf_tunnel::stop_tunnel();
        apply_gui_enabled(state, false, false);
        state.note_said("Remote connection disabled", "LAN / public access and tunnels stopped");
    } else {
        // Explicit user click from conversation: make it reachable from phone on LAN.
        if is_loopback_bind(&state.prefs.remote_bind) {
            state.prefs.remote_bind = "0.0.0.0".to_owned();
        }
        apply_gui_enabled(state, true, false);
        let st = status();
        if st.running {
            let lan = st.urls.iter().find(|u| !u.contains("127.0.0.1")).cloned().unwrap_or_else(|| st.urls.first().cloned().unwrap_or_default());
            let link = format!("{lan}/#token={}", state.prefs.remote_token);
            toast_remote_started(state, "Remote connection enabled", &link, &lan);
        }
    }
    state.touch_chrome();
}

pub fn start_quick_public_tunnel(state: &mut State) -> Result<(), String> {
    if !status().running {
        ensure_prefs_token(state);
        state.prefs.remote_enabled = true;
        crate::settings::save_prefs(state);
        let opts = current_gui_opts(state);
        match start_server(opts) {
            Ok(_) => {}
            Err(e) => {
                state.prefs.remote_enabled = false;
                return Err(e);
            }
        }
    }
    let st = status();
    let port = st.urls.first().and_then(|u| u.rsplit(':').next()).and_then(|p| p.parse::<u16>().ok()).unwrap_or(state.prefs.remote_port);
    crate::cf_tunnel::start_quick(port)
}

/// Handles `/remote [on|off|public|stop]` typed in the composer.
pub fn apply_chat_subcommand(state: &mut State, sub: &str) {
    match sub.trim() {
        "" => toggle_chat_connection(state),
        "on" => {
            if !status().running {
                toggle_chat_connection(state);
            } else {
                state.note_said("远程连接已在运行", status().urls.first().cloned().unwrap_or_default());
            }
        }
        "off" => {
            crate::cf_tunnel::stop_tunnel();
            set_gui_enabled(state, false);
        }
        "public" | "tunnel" => {
            match start_quick_public_tunnel(state) {
                Ok(()) => state.note_said("正在启动公网临时隧道", "约 5~15 秒后可用；Ctrl+K 选「复制远程配对链接」获取完整链接"),
                Err(e) => state.note_fault(e, None),
            }
            state.touch_chrome();
        }
        "stop" | "tunnel-stop" => {
            crate::cf_tunnel::stop_tunnel();
            state.note_said("已停止公网隧道", "局域网远程服务（若开启）仍保留，输入 /remote off 可全部关闭");
            state.touch_chrome();
        }
        _ => {
            state.note_said("远程命令用法", "/remote（开关） · /remote on · /remote off · /remote public（公网） · /remote stop（停公网）");
            state.touch_chrome();
        }
    }
}

pub fn best_pairing_url(state: &State) -> Option<String> {
    if let Some(ext) = crate::cf_tunnel::external_pairing_url(&state.prefs.remote_token) {
        return Some(ext);
    }
    let st = status();
    if st.running { Some(st.pairing_url()) } else { None }
}

pub fn run_cli(dir: Option<PathBuf>, bind: Option<String>, port: Option<u16>, token: Option<String>) -> ! {
    let prefs = crate::settings::load(&crate::projects::config_dir());
    let bind = bind.unwrap_or(prefs.remote_bind);
    let port = port.unwrap_or(prefs.remote_port);
    let token = token.filter(|t| !t.trim().is_empty()).unwrap_or(prefs.remote_token);
    let token = if token.trim().is_empty() { random_token() } else { token };
    let cwd = dir.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    match start_server(ServeOptions { bind: bind.clone(), port, token: token.clone(), default_cwd: cwd }) {
        Ok(info) => {
            println!("pi-rune 远程 Web 服务已启动（按 Ctrl+C 停止）");
            for u in &info.urls {
                println!("  地址: {u}");
            }
            println!("  访问令牌: {token}");
            if is_loopback_bind(&bind) {
                println!("  当前仅本机可访问；手机同一 Wi-Fi 访问请加 --bind 0.0.0.0");
            }
            loop {
                std::thread::park_timeout(Duration::from_secs(60));
            }
        }
        Err(e) => {
            eprintln!("pi-client --serve 启动失败: {e}");
            std::process::exit(1);
        }
    }
}

// ---------------- HTTP layer ----------------

struct HttpRequest {
    method: String,
    path: String,
    query: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

fn parse_http(stream: &mut TcpStream) -> Option<HttpRequest> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 8192];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?;
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), q.to_owned()),
        None => (target.to_owned(), String::new()),
    };
    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let len = headers.get("content-length").and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    if len > 16 * 1024 * 1024 {
        return None;
    }
    let mut body = buf[header_end..].to_vec();
    while body.len() < len {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(len);
    Some(HttpRequest { method, path, query, headers, body })
}

fn bare_host(hostport: &str) -> String {
    let trimmed = hostport.trim().to_ascii_lowercase();
    let no_scheme = trimmed.strip_prefix("https://").or_else(|| trimmed.strip_prefix("http://")).unwrap_or(&trimmed);
    let no_path = no_scheme.split('/').next().unwrap_or("");
    if let Some(rest) = no_path.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("").to_owned();
    }
    if no_path.matches(':').count() == 1 {
        return no_path.split_once(':').map(|(h, _)| h.to_owned()).unwrap_or_else(|| no_path.to_owned());
    }
    no_path.to_owned()
}
fn extra_allowed_domains() -> Vec<String> {
    let mut out = Vec::new();
    if let Some(base) = crate::cf_tunnel::status().public_base {
        out.push(bare_host(&base));
    }
    if let Ok(envs) = std::env::var("PI_RUNE_REMOTE_HOSTS") {
        for item in envs.split(',') {
            let t = item.trim();
            if !t.is_empty() {
                out.push(bare_host(t));
            }
        }
    }
    let prefs = crate::settings::load(&crate::projects::config_dir());
    if !prefs.remote_cf_domain.trim().is_empty() {
        out.push(bare_host(&prefs.remote_cf_domain));
    }
    out
}

pub fn host_is_allowed(host_header: &str, local_ips: &[String], extra_domains: &[String]) -> bool {
    let h = bare_host(host_header);
    if h.is_empty() || h.chars().any(char::is_whitespace) {
        return false;
    }
    if h == "127.0.0.1" || h == "localhost" || h == "::1" {
        return true;
    }
    if h.ends_with(".trycloudflare.com") && h.len() > ".trycloudflare.com".len() {
        return true;
    }
    if h.ends_with(".ts.net") && h.len() > ".ts.net".len() {
        return true;
    }
    local_ips.iter().any(|ip| bare_host(ip) == h) || extra_domains.iter().any(|d| bare_host(d) == h)
}

pub fn origin_is_allowed(method: &str, origin_header: Option<&str>, host_header: &str, local_ips: &[String], extra_domains: &[String]) -> bool {
    if method != "POST" {
        return true;
    }
    let Some(origin) = origin_header.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    if origin == "null" {
        return false;
    }
    let Some(after) = origin.strip_prefix("https://").or_else(|| origin.strip_prefix("http://")) else {
        return false;
    };
    let auth = after.split('/').next().unwrap_or("").to_ascii_lowercase();
    if auth.is_empty() {
        return false;
    }
    auth == host_header.trim().to_ascii_lowercase() || host_is_allowed(&auth, local_ips, extra_domains)
}

fn parse_web_command_body(body: &[u8]) -> Result<(Command, String), (u16, String)> {
    let v = serde_json::from_slice::<Value>(body).unwrap_or(Value::Null);
    let cmd_val = match v.get("command") {
        Some(c) if c.is_object() => c.clone(),
        _ => v.clone(),
    };
    match serde_json::from_value::<Command>(cmd_val) {
        Ok(cmd) if !remote_command_allowed(&cmd) => Err((403, "该命令类型不允许从远程 Web 接口直接下发".to_owned())),
        Ok(cmd) => {
            let tag = v.get("tag").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| "web".into());
            Ok((cmd, tag))
        }
        Err(e) => Err((400, format!("bad command: {e}"))),
    }
}

/// Only interactive/read RPC commands are accepted over remote HTTP. Direct shell execution
/// (`Bash`), arbitrary file write (`ExportHtml`), session replacement/fork etc. are refused.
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
            | Command::GetCommands
    )
}

fn login_lock_remaining(shared: &Shared, ip: std::net::IpAddr) -> Option<u64> {
    let g = shared.login_guard.lock().ok()?;
    let f = g.get(&ip)?;
    let until = f.locked_until?;
    if until > Instant::now() {
        Some(until.saturating_duration_since(Instant::now()).as_secs().max(1))
    } else {
        None
    }
}

fn login_record_failure(shared: &Shared, ip: std::net::IpAddr) -> bool {
    if let Ok(mut g) = shared.login_guard.lock() {
        if g.len() > 512 {
            g.retain(|_, f| f.window_start.elapsed() < Duration::from_secs(120));
        }
        let now = Instant::now();
        let entry = g.entry(ip).or_insert(LoginFails { count: 0, window_start: now, locked_until: None });
        if now.duration_since(entry.window_start) > Duration::from_secs(60) {
            entry.count = 0;
            entry.window_start = now;
            entry.locked_until = None;
        }
        entry.count += 1;
        if entry.count >= 6 {
            entry.locked_until = Some(now + Duration::from_secs(60));
            return true;
        }
    }
    false
}

fn login_clear(shared: &Shared, ip: std::net::IpAddr) {
    if let Ok(mut g) = shared.login_guard.lock() {
        g.remove(&ip);
    }
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key {
                return Some(v);
            }
    }
    None
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn authorized(req: &HttpRequest, expected: &str) -> bool {
    // URL query `?token=` is intentionally NOT accepted: tokens must never land in proxy/tunnel URLs or logs.
    if expected.is_empty() {
        return false;
    }
    let exp = expected.as_bytes();
    if let Some(h) = req.headers.get("authorization")
        && let Some(tok) = h.strip_prefix("Bearer ")
            && constant_time_eq(tok.trim().as_bytes(), exp) {
                return true;
            }
    if let Some(c) = req.headers.get("cookie") {
        for part in c.split(';') {
            if let Some((k, v)) = part.trim().split_once('=')
                && k == "pw_token" && constant_time_eq(v.as_bytes(), exp) {
                    return true;
                }
        }
    }
    false
}


fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

fn write_response(
    stream: &mut TcpStream,
    code: u16,
    content_type: &str,
    body: &[u8],
    extra: &[(String, String)],
) {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\n",
        code,
        reason(code),
        content_type,
        body.len()
    );
    if content_type.starts_with("application/json") {
        head.push_str("Content-Security-Policy: default-src 'none'\r\n");
    }
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}


fn write_json(stream: &mut TcpStream, code: u16, value: Value) {
    write_response(stream, code, "application/json; charset=utf-8", value.to_string().as_bytes(), &[]);
}

fn handle_conn(mut stream: TcpStream, shared: Arc<Shared>, server_stop: Arc<AtomicBool>, peer_ip: std::net::IpAddr) {
    let Some(req) = parse_http(&mut stream) else { return };

    let extras = extra_allowed_domains();
    if !host_is_allowed(req.headers.get("host").map(String::as_str).unwrap_or(""), &shared.local_ips, &extras) {
        write_json(&mut stream, 403, json!({ "error": "forbidden host header" }));
        return;
    }
    if !origin_is_allowed(&req.method, req.headers.get("origin").map(String::as_str), req.headers.get("host").map(String::as_str).unwrap_or(""), &shared.local_ips, &extras) {
        write_json(&mut stream, 403, json!({ "error": "forbidden cross-site origin" }));
        return;
    }

    const CSP_HTML: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; font-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";
    if req.path == "/app.css" {
        write_response(&mut stream, 200, "text/css; charset=utf-8", include_str!("remote_web_page.css").as_bytes(), &[]);
        return;
    }
    if req.path == "/app.js" {
        write_response(&mut stream, 200, "application/javascript; charset=utf-8", include_str!("remote_web_page.js").as_bytes(), &[]);
        return;
    }
    if req.path == "/api/health" {
        write_json(&mut stream, 200, json!({ "ok": true, "name": "pi-rune-remote", "version": env!("CARGO_PKG_VERSION") }));
        return;
    }
    if req.path == "/favicon.ico" {
        write_response(&mut stream, 204, "image/x-icon", b"", &[]);
        return;
    }
    if (req.path == "/" || req.path == "/index.html") && req.method == "GET" {
        write_response(&mut stream, 200, "text/html; charset=utf-8", HTML_PAGE.as_bytes(), &[("Content-Security-Policy".to_owned(), CSP_HTML.to_owned())]);
        return;
    }
    if req.path == "/api/login" && req.method == "POST" {
        if let Some(rem) = login_lock_remaining(&shared, peer_ip) {
            write_response(&mut stream, 429, "application/json; charset=utf-8", json!({ "error": "too many attempts" }).to_string().as_bytes(), &[("Retry-After".to_owned(), rem.to_string())]);
            return;
        }
        let expected = shared.token.lock().ok().map(|t| t.clone()).unwrap_or_default();
        let ok = serde_json::from_slice::<Value>(&req.body)
            .ok()
            .and_then(|v| v.get("token").and_then(Value::as_str).map(str::to_owned))
            .map(|tok| constant_time_eq(tok.as_bytes(), expected.as_bytes()))
            .unwrap_or(false);
        if ok {
            login_clear(&shared, peer_ip);
            let secure = req.headers.get("x-forwarded-proto").map(|v| v.eq_ignore_ascii_case("https")).unwrap_or(false);
            let mut cookie = format!("pw_token={expected}; Path=/; HttpOnly; SameSite=Strict");
            if secure {
                cookie.push_str("; Secure");
            }
            write_response(&mut stream, 200, "application/json", json!({ "ok": true }).to_string().as_bytes(), &[("Set-Cookie".to_owned(), cookie)]);
        } else {
            let locked = login_record_failure(&shared, peer_ip);
            std::thread::sleep(Duration::from_millis(120));
            if locked {
                write_json(&mut stream, 429, json!({ "error": "too many attempts" }));
            } else {
                write_json(&mut stream, 401, json!({ "error": "invalid token" }));
            }
        }
        return;
    }

    let token_now = shared.token.lock().ok().map(|t| t.clone()).unwrap_or_default();
    if !authorized(&req, &token_now) {
        write_json(&mut stream, 401, json!({ "error": "unauthorized" }));
        return;
    }

    if req.path == "/api/overview" && req.method == "GET" {
        let hint_pair = shared.desktop_hint.lock().ok().and_then(|h| h.clone());
        let hint_file = hint_pair.as_ref().map(|(f, _)| f.clone());
        let mut sessions = session_summaries(&shared);
        if live_bridge_active() {
            let hint_cwd = shared.desktop_hint.lock().ok().and_then(|h| h.as_ref().map(|(_, c)| c.clone())).unwrap_or_else(|| shared.default_cwd.to_string_lossy().into_owned());
            sessions.insert(0, json!({ "id": LIVE_SESSION_ID, "cwd": hint_cwd, "title": "桌面当前会话（实时同步）", "live": true, "sessionFile": hint_file }));
        }
        let default_cwd = shared.default_cwd.to_string_lossy().into_owned();
        let desktop = hint_pair.as_ref().map(|(file, cwd)| json!({ "sessionFile": file, "cwd": cwd }));
        let recent_limit = query_param(&req.query, "recent").and_then(|s| s.parse::<usize>().ok()).unwrap_or(80).min(300);
        write_json(
            &mut stream,
            200,
            json!({
                "defaultCwd": default_cwd,
                "sessions": sessions,
                "recentFiles": recent_session_files_cached(recent_limit),
                "activeDesktop": desktop,
                "badge": anti_phish_badge(),
            }),
        );
        return;
    }

    if req.path == "/api/desktop/sync-session" && req.method == "POST" {
        let body = serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
        let raw_path = body.get("sessionPath").and_then(Value::as_str).unwrap_or("");
        let canon = match validate_resume_session_path(raw_path) {
            Ok(c) => c,
            Err(e) => { write_json(&mut stream, 400, json!({ "error": e })); return; }
        };
        let gui_ready = LIVE_BRIDGE_ACTIVE.load(Ordering::Relaxed)
            && live_waker_cell().lock().map(|g| g.is_some()).unwrap_or(false);
        if !gui_ready {
            write_json(&mut stream, 503, json!({ "error": "桌面实时桥未运行（仅在桌面客户端内支持合并到桌面会话）" }));
            return;
        }
        LIVE_DESK_TICK_UNTIL.store(epoch_ms() + 5000, Ordering::Relaxed);
        if !send_live_cmd(LiveCmd::OpenDesktopSession(canon.clone())) {
            write_json(&mut stream, 503, json!({ "error": "无法通知桌面线程切换会话" }));
            return;
        }
        // Wait until desktop's active session hint reflects the target file (up to 3.5s).
        let t0 = Instant::now();
        let mut matched_cwd = shared.default_cwd.to_string_lossy().into_owned();
        while t0.elapsed() < Duration::from_millis(3500) {
            std::thread::sleep(Duration::from_millis(50));
            let hint = shared.desktop_hint.lock().ok().and_then(|h| h.clone());
            if let Some((hf, hc)) = hint
                && fs::canonicalize(&hf).ok().as_ref() == Some(&canon) {
                    matched_cwd = hc;
                    let title = fs::metadata(&canon).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                    let t = session_file_meta(&canon, title).get("title").and_then(Value::as_str).unwrap_or("桌面当前会话").to_owned();
                    write_json(&mut stream, 200, json!({
                        "ok": true, "sessionId": LIVE_SESSION_ID, "live": true,
                        "sessionFile": canon.to_string_lossy(), "cwd": matched_cwd,
                        "title": t, "desktopSwitched": true,
                    }));
                    return;
                }
        }
        // Still report live target (desktop may be finishing child spawn); Web live bridge follows.
        write_json(&mut stream, 200, json!({
            "ok": true, "sessionId": LIVE_SESSION_ID, "live": true,
            "sessionFile": canon.to_string_lossy(), "cwd": matched_cwd,
            "title": "桌面当前会话（实时同步）", "desktopSwitched": true,
        }));
        return;
    }

    if req.path == "/api/sessions" && req.method == "POST" {
        let body = serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
        let cwd = body
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| shared.default_cwd.clone());
        let resume = body.get("sessionPath").and_then(Value::as_str).map(str::to_owned);
        // If requested file is the session currently open in desktop GUI, attach to live bridge instead of a 2nd child process.
        if let Some(raw) = &resume
            && live_bridge_active()
                && let Ok(canon) = fs::canonicalize(raw)
                    && let Some(hfile) = shared.desktop_hint.lock().ok().and_then(|h| h.as_ref().map(|(f, _)| f.clone()))
                        && fs::canonicalize(&hfile).ok().as_ref() == Some(&canon) {
                            let hcwd = shared.desktop_hint.lock().ok().and_then(|h| h.as_ref().map(|(_, c)| c.clone())).unwrap_or_else(|| cwd.to_string_lossy().into_owned());
                            write_json(&mut stream, 200, json!({ "sessionId": LIVE_SESSION_ID, "cwd": hcwd, "title": "桌面当前会话（实时同步）", "live": true, "sessionFile": canon.to_string_lossy() }));
                            return;
                        }
        let already = match resume {
            Some(ref r) => validate_resume_session_path(r).ok().and_then(|c| find_session_by_file(&shared, &c)),
            None => None,
        };
        match session_spawn(&shared, cwd, resume) {
            Ok(s) => {
                let sf = s.session_file.lock().ok().and_then(|g| g.as_ref().map(|p| p.to_string_lossy().into_owned()));
                write_json(&mut stream, 200, json!({
                    "sessionId": s.id,
                    "cwd": s.cwd.to_string_lossy(),
                    "title": session_title_of(&s),
                    "sessionFile": sf,
                    "busy": s.busy.load(Ordering::Relaxed),
                    "pending": s.pending_dialogs.lock().map(|p| p.len()).unwrap_or(0),
                    "reused": already.is_some(),
                    "live": false,
                }));
            }
            Err(e) => write_json(&mut stream, 400, json!({ "error": e })),
        }
        return;
    }

    if req.path == "/api/files" && req.method == "GET" {
        let cwd_param = query_param(&req.query, "cwd").map(url_decode).unwrap_or_else(|| shared.default_cwd.to_string_lossy().into_owned());
        let q = query_param(&req.query, "q").map(url_decode).unwrap_or_default();
        let root = PathBuf::from(&cwd_param);
        if !root.is_dir() || cwd_param.len() > 2048 {
            write_json(&mut stream, 400, json!({ "error": "invalid cwd" }));
        } else {
            let items = search_workspace_files(&shared, &root, &q, 30);
            write_json(&mut stream, 200, json!({ "files": items }));
        }
        return;
    }

    if let Some(rest) = req.path.strip_prefix("/api/sessions/") {
        let mut segs = rest.split('/');
        let id = segs.next().unwrap_or("");
        let action = segs.next().unwrap_or("");
        if id == LIVE_SESSION_ID {
            if !live_bridge_active() {
                write_json(&mut stream, 503, json!({ "error": "desktop live bridge only runs inside desktop GUI" }));
                return;
            }
            handle_live_route(&req, stream, action, &server_stop);
            return;
        }
        let session = shared
            .sessions
            .lock()
            .ok()
            .and_then(|m| m.get(id).cloned());
        let Some(session) = session else {
            write_json(&mut stream, 404, json!({ "error": "session not found" }));
            return;
        };
        match (action, req.method.as_str()) {
            ("command", "POST") => {
                match parse_web_command_body(&req.body) {
                    Ok((cmd, tag)) => {
                        let sent = session.sup.lock().ok().and_then(|mut s| s.send(&tag, &cmd));
                        match sent {
                            Some(rid) => write_json(&mut stream, 200, json!({ "id": rid })),
                            None => write_json(&mut stream, 500, json!({ "error": "child is not writable" })),
                        }
                    }
                    Err((code, msg)) => write_json(&mut stream, code, json!({ "error": msg })),
                }
            }
            ("models", "GET") => {
                let mc = Arc::clone(&session.available_models);
                let fl = Arc::new(AtomicBool::new(false));
                let cm = Arc::clone(&session.current_model);
                let sup_ref = Arc::clone(&session.sup);
                // Use shared per-session inflight via http_tail_inflight (single concurrent model RPC per session)
                let _ = fl;
                write_json(&mut stream, 200, http_models_json(&mc, &session.http_tail_inflight, &cm, move || {
                    if let Ok(mut s) = sup_ref.lock() { s.send("models", &Command::GetAvailableModels); }
                }));
            }
            ("set-model", "POST") => {
                let body = serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
                let provider = body.get("provider").and_then(Value::as_str).unwrap_or("").to_owned();
                let model_id = body.get("modelId").and_then(Value::as_str).unwrap_or("").to_owned();
                let rc = Arc::clone(&session.set_model_res);
                let sup_ref = Arc::clone(&session.sup);
                let (code, v) = http_set_model(&rc, provider.clone(), model_id.clone(), move || {
                    sup_ref.lock().ok().and_then(|mut s| s.send("set-model", &Command::SetModel { provider, model_id })).is_some()
                });
                write_json(&mut stream, code, v);
            }
            ("messages", "GET") => {
                let limit_q = query_param(&req.query, "limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(40);
                if query_param(&req.query, "rpc") == Some("1") {
                    let mc = Arc::clone(&session.msg_cache);
                    let fl = Arc::clone(&session.http_tail_inflight);
                    let sup_ref = Arc::clone(&session.sup);
                    let sess_busy_arc = Arc::clone(&session);
                    let cm_cache = Arc::clone(&session.current_model);
                    write_json(&mut stream, 200, http_tail_json(&mc, &fl, limit_q.clamp(1, 60), move || {
                        if let Ok(mut s) = sup_ref.lock() { s.send("http_tail", &Command::GetMessages); }
                    }, move || sess_busy_arc.busy.load(Ordering::Relaxed), move || cm_cache.lock().ok().and_then(|g| g.clone())));
                    return;
                }
                let before = query_param(&req.query, "before").and_then(|s| s.parse::<u64>().ok());
                let limit = query_param(&req.query, "limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(40);
                let path = session.session_file.lock().ok().and_then(|g| g.clone());
                let out = match path {
                    Some(p) => read_jsonl_messages_page(&p, before, limit).unwrap_or_else(|e| json!({
                        "messages": [], "startOffset": before.unwrap_or(0), "endOffset": before.unwrap_or(0), "hasMore": false, "empty": true, "reason": e
                    })),
                    None => json!({ "messages": [], "startOffset": 0, "endOffset": 0, "hasMore": false, "empty": true }),
                };
                write_json(&mut stream, 200, out);
            }
            ("reply", "POST") => {
                let body = serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
                let Some(req_id) = body.get("id").and_then(Value::as_str) else {
                    write_json(&mut stream, 400, json!({ "error": "missing id" }));
                    return;
                };
                let cancelled = body.get("cancelled").and_then(Value::as_bool).unwrap_or(false);
                if cancelled {
                    if let Ok(mut sup) = session.sup.lock() {
                        sup.reply_ui(req_id, UiResponse::Cancelled);
                    }
                } else if let Some(c) = body.get("confirmed").and_then(Value::as_bool) {
                    if let Ok(mut sup) = session.sup.lock() {
                        sup.reply_ui(req_id, UiResponse::Confirmed(c));
                    }
                } else {
                    let v = body.get("value").and_then(Value::as_str).unwrap_or("");
                    if let Ok(mut sup) = session.sup.lock() {
                        sup.reply_ui(req_id, UiResponse::Value(v));
                    }
                }
                if let Ok(mut p) = session.pending_dialogs.lock() {
                    p.remove(req_id);
                }
                push_frame(&session.bus, json!({ "type": "web_ui_resolved", "id": req_id }));
                write_json(&mut stream, 200, json!({ "ok": true }));
            }
            ("close", "POST") => {
                if let Ok(mut m) = shared.sessions.lock() {
                    m.remove(id);
                }
                if let Ok(mut ord) = shared.order.lock() {
                    ord.retain(|x| x != id);
                }
                session.stop.store(true, Ordering::Relaxed);
                if let Ok(mut sup) = session.sup.lock() {
                    sup.shutdown();
                }
                write_json(&mut stream, 200, json!({ "ok": true }));
            }
            ("events", "GET") => {
                handle_sse(stream, &session, &server_stop);
            }
            _ => write_json(&mut stream, 404, json!({ "error": "not found" })),
        }
        return;
    }

    write_json(&mut stream, 404, json!({ "error": "not found" }));
}


// ---------------- Live desktop-session bridge (shared pi child, zero second process) ----------------

pub const LIVE_SESSION_ID: &str = "desktop-live";

#[derive(Clone, Debug)]
pub enum LiveReply {
    Value(String),
    Confirmed(bool),
    Cancelled,
}

#[derive(Debug)]
pub enum LiveCmd {
    Command(Command),
    ReplyUi { id: String, reply: LiveReply },
    OpenDesktopSession(PathBuf),
    Sync,
}

struct LiveHub {
    cmd_tx: mpsc::Sender<LiveCmd>,
    cmd_rx: mpsc::Receiver<LiveCmd>,
    subs: Vec<mpsc::Sender<Value>>,
}

static LIVE_HUB: OnceLock<Mutex<LiveHub>> = OnceLock::new();
static LIVE_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static LIVE_BRIDGE_ACTIVE: AtomicBool = AtomicBool::new(false);
static LIVE_HAS_SUPERVISOR: AtomicBool = AtomicBool::new(false);
static LIVE_WAKER: std::sync::OnceLock<Mutex<Option<rune::Waker>>> = std::sync::OnceLock::new();

fn live_waker_cell() -> &'static Mutex<Option<rune::Waker>> {
    LIVE_WAKER.get_or_init(|| Mutex::new(None))
}

fn live_hub() -> &'static Mutex<LiveHub> {
    LIVE_HUB.get_or_init(|| {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        Mutex::new(LiveHub { cmd_tx, cmd_rx, subs: Vec::new() })
    })
}

pub fn live_bridge_active() -> bool {
    LIVE_BRIDGE_ACTIVE.load(Ordering::Relaxed) && LIVE_HAS_SUPERVISOR.load(Ordering::Relaxed)
}

/// True while any phone SSE subscriber is attached to desktop-live (keeps GUI poll timer alive).
static LIVE_DESK_TICK_UNTIL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LIVE_BUSY: AtomicBool = AtomicBool::new(false);

fn epoch_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn live_bridge_needs_tick() -> bool {
    LIVE_COUNT.load(Ordering::Relaxed) > 0 || epoch_ms() < LIVE_DESK_TICK_UNTIL.load(Ordering::Relaxed)
}

pub fn send_live_cmd(cmd: LiveCmd) -> bool {
    let ok = live_hub().lock().ok().map(|h| h.cmd_tx.send(cmd).is_ok()).unwrap_or(false);
    if ok
        && let Ok(g) = live_waker_cell().lock()
            && let Some(w) = g.as_ref() {
                w();
            }
    ok
}

pub fn broadcast_live(val: Value) {
    if LIVE_COUNT.load(Ordering::Relaxed) == 0 {
        return;
    }
    if let Ok(mut h) = live_hub().lock() {
        h.subs.retain(|tx| tx.send(val.clone()).is_ok());
        LIVE_COUNT.store(h.subs.len(), Ordering::Relaxed);
    }
}

fn live_msg_cache() -> &'static Mutex<MsgSnap> {
    static CELL: std::sync::OnceLock<Mutex<MsgSnap>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| Mutex::new(MsgSnap::default()))
}
static LIVE_HTTP_INFLIGHT: AtomicBool = AtomicBool::new(false);

fn live_busy_signal(v: &Value) -> Option<bool> {
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "agent_start" | "turn_start" => Some(true),
        "agent_end" | "agent_settled" => Some(false),
        "response" if v.get("command").and_then(Value::as_str) == Some("get_state") => {
            v.get("data").and_then(|d| d.get("isStreaming")).and_then(Value::as_bool)
        }
        _ => None,
    }
}

pub fn broadcast_live_record(rec: &Record) {
    let Some(v) = record_to_json(rec) else { return };
    if let Some(b) = live_busy_signal(&v) {
        LIVE_BUSY.store(b, Ordering::Relaxed);
    }
    track_live_model_state(&v);
    if v.get("type").and_then(Value::as_str) == Some("response")
        && v.get("command").and_then(Value::as_str) == Some("get_messages")
            && let Some(arr) = v.get("data").and_then(|d| d.get("messages")).and_then(Value::as_array)
                && let Ok(mut c) = live_msg_cache().lock() {
                    c.seq += 1;
                    c.at = Instant::now();
                    c.items = arr.clone();
                }
    if LIVE_COUNT.load(Ordering::Relaxed) == 0 {
        return;
    }
    broadcast_live(v);
}

pub fn notify_ui_resolved(id: &str) {
    if LIVE_COUNT.load(Ordering::Relaxed) == 0 {
        return;
    }
    broadcast_live(json!({ "type": "web_ui_resolved", "id": id }));
}

fn subscribe_live() -> mpsc::Receiver<Value> {
    let (tx, rx) = mpsc::channel();
    if let Ok(mut h) = live_hub().lock() {
        h.subs.push(tx);
        LIVE_COUNT.store(h.subs.len(), Ordering::Relaxed);
    }
    rx
}

fn handle_live_sse(mut stream: TcpStream, server_stop: &Arc<AtomicBool>) {
    let rx = subscribe_live();
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\nX-Accel-Buffering: no\r\n\r\n";
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let _ = stream.flush();
    send_live_cmd(LiveCmd::Sync);
    loop {
        if server_stop.load(Ordering::Relaxed) {
            break;
        }
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(v) => {
                let frame = format!("data: {}\n\n", v);
                if stream.write_all(frame.as_bytes()).is_err() || stream.flush().is_err() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if stream.write_all(b": ping\n\n").is_err() || stream.flush().is_err() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(rx);
}

/// Runs inside GUI `pi::poll`: drains web commands for the desktop's active session and
/// dispatches them to the desktop's own supervisor (and open dialog).
pub fn pump_live_bridge(state: &mut State) -> bool {
    LIVE_BRIDGE_ACTIVE.store(true, Ordering::Relaxed);
    LIVE_HAS_SUPERVISOR.store(state.supervisor.is_some(), Ordering::Relaxed);
    if let Ok(mut g) = live_waker_cell().lock() {
        *g = state.pi_waker.clone();
    }
    let cmds: Vec<LiveCmd> = match live_hub().lock() {
        Ok(h) => h.cmd_rx.try_iter().collect(),
        Err(_) => Vec::new(),
    };
    if cmds.is_empty() {
        return false;
    }
    let mut changed = false;
    for c in cmds {
        match c {
            LiveCmd::Sync => {
                if let Some(sup) = state.supervisor.as_mut() {
                    // Dedicated tags ("livemsg", "livestate", "webcmd") don't touch desktop history_pending/transcript.
                    sup.send("livemsg", &Command::GetMessages);
                    sup.send("livestate", &Command::GetState);
                    sup.send("webcmd", &Command::GetCommands);
                    changed = true;
                }
                if let Some(d) = state.dialog.as_ref() {
                    let v = ui_request_json(&d.request);
                    broadcast_live(v);
                }
            }
            LiveCmd::Command(cmd) => {
                if state.supervisor.is_none() {
                    // Only an explicit user prompt may lazily start desktop's child. Read-only
                    // queries never spawn a desktop session behind the user's back.
                    if let Command::Prompt { message, .. } = cmd {
                        changed |= crate::pi::send_prompt_text(state, message);
                    }
                    continue;
                }
                if let Some(sup) = state.supervisor.as_mut()
                    && sup.send("web_live", &cmd).is_some() {
                        changed = true;
                    }
            }
            LiveCmd::ReplyUi { id, reply } => {
                if let Some(sup) = state.supervisor.as_mut() {
                    match &reply {
                        LiveReply::Value(s) => sup.reply_ui(&id, UiResponse::Value(s)),
                        LiveReply::Confirmed(b) => sup.reply_ui(&id, UiResponse::Confirmed(*b)),
                        LiveReply::Cancelled => sup.reply_ui(&id, UiResponse::Cancelled),
                    }
                    changed = true;
                }
                if crate::dialog::dismiss_by_id(state, &id) {
                    changed = true;
                }
                notify_ui_resolved(&id);
            }
            LiveCmd::OpenDesktopSession(path) => {
                // Native desktop session activation: parks background runtimes and loads this file
                // into desktop's OWN pi process so desktop UI and live bridge share one session state.
                crate::pi::open_session_path(state, &path);
                if let Some(sup) = state.supervisor.as_mut() {
                    sup.send("livemsg", &Command::GetMessages);
                    sup.send("livestate", &Command::GetState);
                }
                sync_desktop_hint(state);
                changed = true;
            }
        }
    }
    changed
}

fn handle_live_route(req: &HttpRequest, mut stream: TcpStream, action: &str, server_stop: &Arc<AtomicBool>) {
    match (action, req.method.as_str()) {
        ("events", "GET") => handle_live_sse(stream, server_stop),
        ("command", "POST") => {
            match parse_web_command_body(&req.body) {
                Ok((cmd, _tag)) => {
                    let ok = send_live_cmd(LiveCmd::Command(cmd));
                    if ok { write_json(&mut stream, 200, json!({ "ok": true, "live": true })); }
                    else { write_json(&mut stream, 500, json!({ "error": "desktop bridge unavailable" })); }
                }
                Err((code, msg)) => write_json(&mut stream, code, json!({ "error": msg })),
            }
        }
        ("models", "GET") => {
            write_json(&mut stream, 200, http_models_json(live_models_cache(), &LIVE_MODELS_INFLIGHT, live_model_cur(), || {
                send_live_cmd(LiveCmd::Command(Command::GetAvailableModels));
            }));
        }
        ("set-model", "POST") => {
            let body = serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
            let provider = body.get("provider").and_then(Value::as_str).unwrap_or("").to_owned();
            let model_id = body.get("modelId").and_then(Value::as_str).unwrap_or("").to_owned();
            let rc = Arc::clone(live_set_model_res());
            let (code, v) = http_set_model(&rc, provider.clone(), model_id.clone(), move || {
                send_live_cmd(LiveCmd::Command(Command::SetModel { provider, model_id }))
            });
            write_json(&mut stream, code, v);
        }
        ("messages", "GET") => {
            let limit_q = query_param(&req.query, "limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(40);
            if query_param(&req.query, "rpc") == Some("1") {
                write_json(&mut stream, 200, http_tail_json(live_msg_cache(), &LIVE_HTTP_INFLIGHT, limit_q.clamp(1, 60), || {
                    send_live_cmd(LiveCmd::Command(Command::GetMessages));
                }, || LIVE_BUSY.load(Ordering::Relaxed), || live_model_cur().lock().ok().and_then(|g| g.clone())));
                return;
            }
            let before = query_param(&req.query, "before").and_then(|s| s.parse::<u64>().ok());
            let limit = query_param(&req.query, "limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(40);
            let path = global().lock().ok().and_then(|g| {
                let r = g.as_ref()?;
                let h = r.shared.desktop_hint.lock().ok()?;
                h.as_ref().map(|x| PathBuf::from(&x.0))
            });
            let out = match path {
                Some(p) => read_jsonl_messages_page(&p, before, limit).unwrap_or_else(|_| json!({
                    "messages": [], "startOffset": before.unwrap_or(0), "endOffset": before.unwrap_or(0), "hasMore": false, "empty": true
                })),
                None => json!({ "messages": [], "startOffset": 0, "endOffset": 0, "hasMore": false, "empty": true }),
            };
            write_json(&mut stream, 200, out);
        }
        ("reply", "POST") => {
            let body = serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
            let Some(id) = body.get("id").and_then(Value::as_str).map(str::to_owned) else {
                write_json(&mut stream, 400, json!({ "error": "missing id" }));
                return;
            };
            let cancelled = body.get("cancelled").and_then(Value::as_bool).unwrap_or(false);
            let reply = if cancelled {
                LiveReply::Cancelled
            } else if let Some(c) = body.get("confirmed").and_then(Value::as_bool) {
                LiveReply::Confirmed(c)
            } else {
                LiveReply::Value(body.get("value").and_then(Value::as_str).unwrap_or("").to_owned())
            };
            let ok = send_live_cmd(LiveCmd::ReplyUi { id: id.clone(), reply });
            broadcast_live(json!({ "type": "web_ui_resolved", "id": id }));
            if ok { write_json(&mut stream, 200, json!({ "ok": true })); }
            else { write_json(&mut stream, 500, json!({ "error": "desktop bridge unavailable" })); }
        }
        _ => write_json(&mut stream, 404, json!({ "error": "not found" })),
    }
}

fn handle_sse(mut stream: TcpStream, session: &Arc<WebSession>, server_stop: &Arc<AtomicBool>) {
    let (tx, rx) = mpsc::channel();
    if let Ok(mut b) = session.bus.lock() {
        for item in &b.history {
            let _ = tx.send(item.clone());
        }
        b.subs.push(tx);
    }
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\nX-Accel-Buffering: no\r\n\r\n";
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let _ = stream.flush();
    // Ask for fresh authoritative messages so client always ends with an exact snapshot.
    if let Ok(mut sup) = session.sup.lock() {
        sup.send("messages", &Command::GetMessages);
    }
    loop {
        if server_stop.load(Ordering::Relaxed) || session.stop.load(Ordering::Relaxed) {
            break;
        }
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(v) => {
                let frame = format!("data: {}\n\n", v);
                if stream.write_all(frame.as_bytes()).is_err() || stream.flush().is_err() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if stream.write_all(b": ping\n\n").is_err() || stream.flush().is_err() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn session_summaries(shared: &Shared) -> Vec<Value> {
    let map = match shared.sessions.lock() {
        Ok(m) => m,
        Err(_) => return Vec::new(),
    };
    let order = shared.order.lock().map(|o| o.clone()).unwrap_or_default();
    order
        .iter()
        .filter_map(|id| map.get(id))
        .map(|s| {
            let sf = s.session_file.lock().ok().and_then(|g| g.as_ref().map(|p| p.to_string_lossy().into_owned()));
            let pending = s.pending_dialogs.lock().map(|p| p.len()).unwrap_or(0);
            json!({
                "id": s.id,
                "cwd": s.cwd.to_string_lossy(),
                "title": session_title_of(s),
                "sessionFile": sf,
                "busy": s.busy.load(Ordering::Relaxed),
                "pending": pending,
            })
        })
        .collect()
}

fn pi_session_root() -> PathBuf {
    if let Some(d) = std::env::var_os("PI_CODING_AGENT_SESSION_DIR") {
        return PathBuf::from(d);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".pi").join("agent").join("sessions")
}


pub fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

thread_local! {
    static LAST_DESKTOP_HINT: std::cell::RefCell<Option<(String, String)>> = const { std::cell::RefCell::new(None) };
}

/// Syncs the desktop GUI's active session file/cwd into the running Web server so the phone
/// page can auto-open the conversation the user is currently viewing on desktop.
pub fn sync_desktop_hint(state: &State) {
    let cur = match (&state.identity.session_file, &state.cwd) {
        (Some(f), Some(c)) if !f.is_empty() => Some((f.clone(), c.clone())),
        _ => None,
    };
    let changed = LAST_DESKTOP_HINT.with(|last| {
        if *last.borrow() != cur {
            *last.borrow_mut() = cur.clone();
            true
        } else {
            false
        }
    });
    if !changed {
        return;
    }
    if let Ok(g) = global().lock()
        && let Some(r) = g.as_ref()
            && let Ok(mut h) = r.shared.desktop_hint.lock() {
                *h = cur;
            }
}

const FILE_SKIP_DIRS: &[&str] = &[
    ".git", "node_modules", "target", "dist", ".next", ".nuxt", "build", ".cache", ".venv", "venv", "__pycache__", ".turbo",
];

fn workspace_files(shared: &Shared, root: &Path) -> Vec<WorkspaceFile> {
    if let Ok(cache) = shared.files_cache.lock()
        && let Some((at, list)) = cache.get(root)
            && at.elapsed() < Duration::from_secs(8) {
                return list.clone();
            }
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .require_git(false)
        .max_depth(Some(14))
        .threads(1)
        .filter_entry(|entry| {
            if entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false)
                && let Some(name) = entry.file_name().to_str()
                    && (name.starts_with(".git") || FILE_SKIP_DIRS.contains(&name)) {
                        return false;
                    }
            true
        });
    let mut out = Vec::new();
    for entry in builder.build().filter_map(Result::ok) {
        if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else { continue };
        let path = rel.to_string_lossy().replace('\\', "/");
        let name = entry.file_name().to_string_lossy().into_owned();
        let ext = entry.path().extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif");
        let dir = path.rsplit_once('/').map(|(d, _)| d.to_owned()).unwrap_or_default();
        out.push(WorkspaceFile { path, name, dir, is_image });
        if out.len() >= 25_000 {
            break;
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    if let Ok(mut cache) = shared.files_cache.lock() {
        if cache.len() > 8 {
            cache.clear();
        }
        cache.insert(root.to_path_buf(), (Instant::now(), out.clone()));
    }
    out
}

fn search_workspace_files(shared: &Shared, root: &Path, query: &str, limit: usize) -> Vec<Value> {
    let all = workspace_files(shared, root);
    let q = query.trim().to_ascii_lowercase();
    let terms: Vec<&str> = q.split_whitespace().filter(|t| !t.is_empty()).collect();
    let mut scored: Vec<(u8, &WorkspaceFile)> = Vec::new();
    for f in &all {
        if terms.is_empty() {
            scored.push((4, f));
            continue;
        }
        let name_l = f.name.to_lowercase();
        let path_l = f.path.to_lowercase();
        if !terms.iter().all(|t| path_l.contains(t)) {
            continue;
        }
        let rank = if name_l == q {
            0
        } else if name_l.starts_with(&q) {
            1
        } else if name_l.contains(&q) {
            2
        } else {
            3
        };
        scored.push((rank, f));
    }
    scored.sort_by(|(ra, a), (rb, b)| ra.cmp(rb).then_with(|| a.path.len().cmp(&b.path.len())).then_with(|| a.path.cmp(&b.path)));
    scored
        .into_iter()
        .take(limit.min(50))
        .map(|(_, f)| json!({ "path": f.path, "name": f.name, "dir": f.dir, "isImage": f.is_image }))
        .collect()
}


fn live_models_cache() -> &'static Arc<Mutex<Vec<Value>>> {
    static C: std::sync::OnceLock<Arc<Mutex<Vec<Value>>>> = std::sync::OnceLock::new();
    C.get_or_init(|| Arc::new(Mutex::new(Vec::new())))
}
fn live_model_cur() -> &'static Arc<Mutex<Option<Value>>> {
    static C: std::sync::OnceLock<Arc<Mutex<Option<Value>>>> = std::sync::OnceLock::new();
    C.get_or_init(|| Arc::new(Mutex::new(None)))
}
fn live_set_model_res() -> &'static Arc<Mutex<SetModelRes>> {
    static C: std::sync::OnceLock<Arc<Mutex<SetModelRes>>> = std::sync::OnceLock::new();
    C.get_or_init(|| Arc::new(Mutex::new(SetModelRes::default())))
}
static LIVE_MODELS_INFLIGHT: AtomicBool = AtomicBool::new(false);

fn track_live_model_state(v: &Value) {
    if v.get("type").and_then(Value::as_str) != Some("response") { return; }
    let cmd = v.get("command").and_then(Value::as_str).unwrap_or("");
    match cmd {
        "get_available_models" => {
            if let Some(arr) = v.get("data").and_then(|d| d.get("models")).and_then(Value::as_array)
                && let Ok(mut g) = live_models_cache().lock() {
                    *g = arr.clone();
                }
        }
        "get_state" => {
            if let Some(m) = v.get("data").and_then(|d| d.get("model")).filter(|m| m.is_object())
                && let Ok(mut g) = live_model_cur().lock() {
                    *g = Some(m.clone());
                }
        }
        "set_model" => {
            let ok = v.get("success").and_then(Value::as_bool).unwrap_or(false);
            let mdl = if ok { v.get("data").filter(|d| d.is_object()).cloned() } else { None };
            if let Some(m) = &mdl
                && let Ok(mut g) = live_model_cur().lock() { *g = Some(m.clone()); }
            if let Ok(mut r) = live_set_model_res().lock() {
                r.seq += 1;
                r.ok = ok;
                r.err = v.get("error").and_then(Value::as_str).map(str::to_owned);
                r.model = mdl;
            }
        }
        _ => {}
    }
}

/// Synchronous HTTP models list backed by server-side RPC cache (returns JSON directly in HTTP body).
fn http_models_json(
    cache: &Arc<Mutex<Vec<Value>>>,
    inflight: &AtomicBool,
    cur_model: &Arc<Mutex<Option<Value>>>,
    kick: impl FnOnce(),
) -> Value {
    let has_items = cache.lock().map(|g| !g.is_empty()).unwrap_or(false);
    if !has_items
        && inflight.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            struct ResetOnDrop<'a>(&'a AtomicBool);
            impl Drop for ResetOnDrop<'_> {
                fn drop(&mut self) { self.0.store(false, Ordering::SeqCst); }
            }
            let _guard = ResetOnDrop(inflight);
            kick();
            for _ in 0..55 {
                if cache.lock().map(|g| !g.is_empty()).unwrap_or(false) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    let models = cache.lock().map(|g| g.clone()).unwrap_or_default();
    let cm = cur_model.lock().ok().and_then(|g| g.clone()).unwrap_or(Value::Null);
    json!({ "models": models, "currentModel": cm })
}

/// Synchronous HTTP model switch: writes SetModel to session child and waits for real RPC result.
fn http_set_model(
    res_cache: &Arc<Mutex<SetModelRes>>,
    provider: String,
    model_id: String,
    kick: impl FnOnce() -> bool,
) -> (u16, Value) {
    if provider.trim().is_empty() || model_id.trim().is_empty() || model_id.len() > 512 || provider.contains('\n') || model_id.contains('\n') {
        return (400, json!({ "error": "provider 与 modelId 不能为空" }));
    }
    let seq0 = res_cache.lock().map(|r| r.seq).unwrap_or(0);
    if !kick() {
        return (503, json!({ "error": "无法向当前会话发送模型切换指令（子进程不可写）" }));
    }
    for _ in 0..60 {
        let ready = res_cache.lock().map(|r| r.seq > seq0).unwrap_or(false);
        if ready
            && let Ok(r) = res_cache.lock() {
                if r.ok {
                    let model = r.model.clone().unwrap_or_else(|| json!({ "id": model_id, "name": model_id, "provider": provider }));
                    return (200, json!({ "ok": true, "model": model }));
                }
                let msg = r.err.clone().unwrap_or_else(|| "模型切换被拒绝".to_owned());
                return (400, json!({ "error": msg }));
            }
        std::thread::sleep(Duration::from_millis(40));
    }
    (504, json!({ "error": "切换模型等待响应超时（后台模型可能已切换，稍后点「刷新」核对）" }))
}

fn http_tail_json(cache: &Mutex<MsgSnap>, inflight: &AtomicBool, limit: usize, kick: impl FnOnce(), busy_fn: impl Fn() -> bool, model_fn: impl Fn() -> Option<Value>) -> Value {
    let limit = limit.clamp(1, 80);
    let (seq0, fresh_enough) = match cache.lock() {
        Ok(c) => (c.seq, !c.items.is_empty() && c.at.elapsed() < Duration::from_millis(1100)),
        Err(_) => (0, false),
    };
    if !fresh_enough
        && inflight.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            struct ResetOnDrop<'a>(&'a AtomicBool);
            impl Drop for ResetOnDrop<'_> {
                fn drop(&mut self) { self.0.store(false, Ordering::SeqCst); }
            }
            let _guard = ResetOnDrop(inflight);
            kick();
            for _ in 0..55 {
                if cache.lock().map(|c| c.seq > seq0).unwrap_or(false) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    let busy_now = busy_fn();
    match cache.lock() {
        Ok(c) => {
            let total = c.items.len();
            let skip = total.saturating_sub(limit);
            let slice: Vec<Value> = c.items[skip..].to_vec();
            json!({ "messages": slice, "rpcGen": c.seq, "total": total, "busy": busy_now, "model": model_fn() })
        }
        Err(_) => json!({ "messages": [], "rpcGen": 0, "total": 0, "busy": busy_now, "model": model_fn() }),
    }
}
/// Reads at most `limit` Pi message objects (`type:"message"` entries' `message` field) from the
/// END of a `.jsonl` session file ending before byte offset `before` (default EOF), via backward
/// window reads (never reads whole file). Returns `startOffset` of the first returned message line
/// as the cursor for the next older page. O(page) IO regardless of session file size.
pub fn read_jsonl_messages_page(path: &Path, before: Option<u64>, limit: usize) -> Result<Value, String> {
    use std::io::{Read, Seek, SeekFrom};
    let limit = limit.clamp(1, 150);
    let mut f = fs::File::open(path).map_err(|e| format!("打开会话文件失败: {e}"))?;
    let file_len = f.metadata().map_err(|e| e.to_string())?.len();
    let end = before.unwrap_or(file_len).min(file_len);
    if end == 0 {
        return Ok(json!({ "messages": [], "startOffset": 0, "endOffset": 0, "hasMore": false }));
    }
    const MAX_WINDOW: u64 = 32 * 1024 * 1024;
    let mut want = 512 * 1024u64;
    loop {
        let wstart = end.saturating_sub(want);
        let read_len = (end - wstart) as usize;
        let mut buf = vec![0u8; read_len];
        f.seek(SeekFrom::Start(wstart)).map_err(|e| e.to_string())?;
        f.read_exact(&mut buf).map_err(|e| e.to_string())?;

        let mut msg_lines: Vec<(u64, Value)> = Vec::new();
        let mut pos = 0usize;
        if wstart > 0 {
            // Skip partial line fragment before the first newline.
            match buf.iter().position(|b| *b == b'\n') {
                Some(nl) => pos = nl + 1,
                None => pos = buf.len(),
            }
        }
        while pos < buf.len() {
            let rel_end = buf[pos..].iter().position(|b| *b == b'\n').map(|k| pos + k).unwrap_or(buf.len());
            let line = &buf[pos..rel_end];
            let line_off = wstart + pos as u64;
            pos = rel_end + 1;
            if line.is_empty() || line.len() > 4 * 1024 * 1024 { continue; }
            if !line.windows(7).any(|w| w == b"message") { continue; }
            if let Ok(v) = serde_json::from_slice::<Value>(line)
                && v.get("type").and_then(Value::as_str) == Some("message")
                    && let Some(m) = v.get("message").filter(|m| m.is_object()) {
                        msg_lines.push((line_off, m.clone()));
                    }
        }

        if msg_lines.len() > limit || wstart == 0 || end - wstart >= MAX_WINDOW {
            let total_found = msg_lines.len();
            let take = total_found.min(limit);
            let skip = total_found - take;
            let chosen = &msg_lines[skip..];
            let start_offset = chosen.first().map(|x| x.0).unwrap_or(end);
            let messages: Vec<Value> = chosen.iter().map(|x| x.1.clone()).collect();
            let has_more = total_found > take || wstart > 0;
            return Ok(json!({
                "messages": messages,
                "startOffset": start_offset,
                "endOffset": end,
                "hasMore": has_more,
            }));
        }
        want = (want * 2).min(end);
    }
}

fn session_header_cwd(path: &Path) -> Option<PathBuf> {
    use std::io::BufRead;
    let f = fs::File::open(path).ok()?;
    let first = std::io::BufReader::new(f).lines().next()?.ok()?;
    let v: Value = serde_json::from_str(&first).ok()?;
    v.get("cwd").and_then(Value::as_str).map(PathBuf::from)
}

fn session_file_meta(path: &Path, mtime: std::time::SystemTime) -> Value {
    use std::io::BufRead;
    let mut cwd = String::new();
    let mut sid = String::new();
    let mut preview = String::new();
    let mut custom_name = String::new();
    if let Ok(f) = fs::File::open(path) {
        let reader = std::io::BufReader::new(f);
        for (idx, line) in reader.lines().take(80).map_while(Result::ok).enumerate() {
            if line.len() > 262144 { continue; }
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if idx == 0 || v.get("type").and_then(Value::as_str) == Some("session") {
                if cwd.is_empty() {
                    cwd = v.get("cwd").and_then(Value::as_str).unwrap_or("").to_owned();
                }
                if sid.is_empty() {
                    sid = v.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                }
                continue;
            }
            let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
            if (ty == "session_info" || ty == "session_name") && !v.get("name").and_then(Value::as_str).unwrap_or("").is_empty() {
                custom_name = v.get("name").and_then(Value::as_str).unwrap_or("").chars().take(60).collect();
            }
            if preview.is_empty()
                && ty == "message"
                && v.get("message").and_then(|m| m.get("role")).and_then(Value::as_str) == Some("user") {
                    let c = v.get("message").and_then(|m| m.get("content"));
                    let txt = match c {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Array(arr)) => arr.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join(" "),
                        _ => String::new(),
                    };
                    preview = txt.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
                }
            if !preview.is_empty() && !custom_name.is_empty() { break; }
        }
    }
    let mtime_ms = mtime.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let title = if !custom_name.is_empty() { custom_name.clone() } else if !preview.is_empty() { preview.clone() } else { "未命名会话".to_owned() };
    let project = PathBuf::from(&cwd).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| cwd.clone());
    json!({
        "path": path.to_string_lossy(),
        "cwd": cwd,
        "name": name,
        "sid": sid,
        "title": title,
        "preview": preview,
        "mtime": mtime_ms,
        "project": project,
    })
}

fn recent_session_files_cached(limit: usize) -> Vec<Value> {
    let limit = limit.min(300);
    // Cache is stored in thread-local? No, shared across threads via static OnceLock<Mutex<...>> (5s TTL).
    type RecentCache = std::sync::OnceLock<Mutex<Option<(Instant, Vec<Value>)>>>;
    static CACHE: RecentCache = RecentCache::new();
    let cell = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(g) = cell.lock()
        && let Some((at, items)) = &*g
            && at.elapsed() < Duration::from_secs(5) {
                return items.iter().take(limit).cloned().collect();
            }
    let fresh = scan_recent_session_files(300);
    if let Ok(mut g) = cell.lock() {
        *g = Some((Instant::now(), fresh.clone()));
    }
    fresh.into_iter().take(limit).collect()
}

fn scan_recent_session_files(limit: usize) -> Vec<Value> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<(std::time::SystemTime, PathBuf)>) {
        if depth > 3 { return; }
        let Ok(rd) = fs::read_dir(dir) else { return };
        for entry in rd.filter_map(Result::ok) {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, depth + 1, out);
            } else if p.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                let mt = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                out.push((mt, p));
            }
        }
    }
    let root = pi_session_root();
    let mut all = Vec::new();
    walk(&root, 0, &mut all);
    all.sort_by_key(|x| std::cmp::Reverse(x.0));
    all.into_iter().take(limit).map(|(mt, p)| session_file_meta(&p, mt)).collect()
}

#[cfg(test)]
pub(crate) fn global_server_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static SHARED_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SHARED_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn started_toast_has_copy_buttons_with_pairing_link_and_token() {
        let mut state = State::default();
        state.prefs.notices = true;
        state.prefs.remote_token = "tok-abcdef".into();
        toast_remote_started(&mut state, "远程连接已开启", "http://192.168.1.5:4179/#token=tok-abcdef", "http://192.168.1.5:4179");
        let cur = state.toasts.current().expect("toast shown");
        assert_eq!(cur.buttons.len(), 2);
        assert!(matches!(cur.buttons[0].action, crate::state::Notice::CopyLink(ref u) if u == "http://192.168.1.5:4179/#token=tok-abcdef"));
        assert!(matches!(cur.buttons[1].action, crate::state::Notice::CopyToken(ref t) if t == "tok-abcdef"));
    }

    #[test]
    fn lan_ip_picker_skips_proxy_tun_and_docker_prefers_real_wifi() {
        let list = vec![
            "198.18.0.1".to_owned(),
            "172.17.0.1".to_owned(),
            "192.168.101.55".to_owned(),
            "127.0.0.1".to_owned(),
            "169.254.3.4".to_owned(),
        ];
        assert_eq!(pick_best_lan_ip(&list).as_deref(), Some("192.168.101.55"));
        assert_eq!(pick_best_lan_ip(&["198.18.0.1".to_owned()]), None);
        assert_eq!(pick_best_lan_ip(&["198.19.2.1".to_owned(), "10.0.0.8".to_owned()]).as_deref(), Some("10.0.0.8"));
        if let Some(ip) = lan_ipv4() {
            assert!(!ip.starts_with("198.18.") && !ip.starts_with("198.19."), "live lan_ipv4 must not be proxy TUN: {ip}");
        }
    }

    #[test]
    fn chat_toggle_and_slash_subcommands_connect_and_disconnect_live() {
        let _lock = test_lock();
        crate::cf_tunnel::stop_tunnel();
        let tmp = std::env::temp_dir().join(format!("pi-chat-remote-cfg-{}", std::process::id()));
        fs::remove_dir_all(&tmp).ok();
        fs::create_dir_all(&tmp).unwrap();
        crate::projects::set_config_dir_override(Some(tmp.clone()));
        let mut state = crate::state::State::default();
        state.prefs.remote_bind = "127.0.0.1".into();
        state.prefs.remote_port = 0;

        apply_chat_subcommand(&mut state, "on");
        assert!(status().running, "/remote on starts server");
        assert_eq!(state.prefs.remote_bind, "0.0.0.0", "chat one-click makes phone LAN reachable");
        assert!(!state.prefs.remote_token.is_empty());
        assert!(best_pairing_url(&state).is_some());

        apply_chat_subcommand(&mut state, "off");
        assert!(!status().running, "/remote off stops server");

        apply_chat_subcommand(&mut state, "");
        assert!(status().running, "bare /remote toggles back on");
        toggle_chat_connection(&mut state);
        assert!(!status().running, "toggle off again");

        crate::projects::set_config_dir_override(None);
        fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn gui_toggle_starts_stops_and_persists_with_temp_config() {
        let _lock = test_lock();
        let tmp = std::env::temp_dir().join(format!("pi-remote-cfg-{}", std::process::id()));
        fs::remove_dir_all(&tmp).ok();
        fs::create_dir_all(&tmp).unwrap();
        crate::projects::set_config_dir_override(Some(tmp.clone()));
        let mut state = crate::state::State::default();
        state.prefs.remote_bind = "127.0.0.1".into();
        state.prefs.remote_port = 0;
        set_gui_enabled(&mut state, true);
        assert!(state.prefs.remote_enabled);
        assert!(!state.prefs.remote_token.is_empty(), "token auto-generated on enable");
        assert!(status().running, "server started by UI toggle");
        assert!(tmp.join("settings.json").is_file(), "prefs persisted into temp config dir: {:?}", fs::read_dir(&tmp).map(|it| it.count()));

        set_gui_enabled(&mut state, false);
        assert!(!status().running, "server stopped by UI toggle");
        assert!(!state.prefs.remote_enabled);
        crate::projects::set_config_dir_override(None);
        fs::remove_dir_all(&tmp).ok();
    }

    fn test_lock() -> std::sync::MutexGuard<'static, ()> {
        global_server_test_lock()
    }

    fn http_call(addr: std::net::SocketAddr, method: &str, path: &str, extra: &str, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect local server");
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}",
            addr,
            body.len()
        );
        stream.write_all(req.as_bytes()).unwrap();
        let mut out = Vec::new();
        stream.read_to_end(&mut out).unwrap();
        let text = String::from_utf8_lossy(&out).into_owned();
        let status = text.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
        (status, text)
    }

    #[test]
    fn session_spawn_dedupes_existing_open_session_file_without_spawning_second() {
        let _g = global_server_test_lock();
        stop_server();
        // Start minimal in-process server (127.0.0.1 ephemeral) purely to get a fresh Shared registry.
        let info = start_server(ServeOptions {
            bind: "127.0.0.1".into(),
            port: 0,
            token: "tok-dedupe-test".into(),
            default_cwd: std::env::temp_dir(),
        }).unwrap();
        let addr: std::net::SocketAddr = format!("127.0.0.1:{}", info.port).parse().unwrap();
        // Build a WebSession with scripted `sh` child (no real pi spawned).
        let script = "while IFS= read -r line; do printf '{\"type\":\"response\",\"command\":\"get_state\",\"success\":true,\"data\":{}}\\n'; done";
        let sup = pi_supervisor::Supervisor::spawn(
            pi_supervisor::Config { program: PathBuf::from("sh"), args: vec!["-c".into(), script.into()], cwd: Some(std::env::temp_dir()), env: Vec::new() },
            || {},
        );
        let tmp = std::env::temp_dir().join(format!("pirune-dedupe-{}.jsonl", random_token()));
        fs::write(&tmp, "{\"type\":\"session\",\"id\":\"d1\"}\n").unwrap();
        let canon = fs::canonicalize(&tmp).unwrap();
        let sess = Arc::new(WebSession {
            id: "ws-existing-1".into(),
            cwd: std::env::temp_dir(),
            title: "已打开的项目".into(),
            custom_title: Mutex::new(None),
            session_file: Mutex::new(Some(canon.clone())),
            busy: AtomicBool::new(false),
            sup: Arc::new(Mutex::new(sup)),
            bus: Arc::new(Mutex::new(BusState { history: VecDeque::new(), subs: Vec::new() })),
            stop: Arc::new(AtomicBool::new(false)),
            pending_dialogs: Arc::new(Mutex::new(HashSet::new())),
            msg_cache: Arc::new(Mutex::new(MsgSnap::default())),
            http_tail_inflight: Arc::new(AtomicBool::new(false)),
            available_models: Arc::new(Mutex::new(Vec::new())),
            current_model: Arc::new(Mutex::new(None)),
            set_model_res: Arc::new(Mutex::new(SetModelRes::default())),
        });
        {
            let g = global().lock().unwrap_or_else(|e| e.into_inner());
            let shared = Arc::clone(&g.as_ref().unwrap().shared);
            shared.sessions.lock().unwrap().insert("ws-existing-1".into(), Arc::clone(&sess));
            let before_count = shared.sessions.lock().unwrap().len();
            let got = session_spawn(&shared, std::env::temp_dir(), Some(canon.to_string_lossy().into_owned())).expect("dedupe returns existing");
            assert_eq!(got.id, "ws-existing-1", "same .jsonl returns already-open web session");
            assert_eq!(shared.sessions.lock().unwrap().len(), before_count, "no second session added to registry");
        }
        let (st, _) = http_call(addr, "GET", "/api/health", "", "");
        assert_eq!(st, 200);
        stop_server();
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn remote_link_classifier_separates_preparing_from_ready() {
        use RemoteLinkState::*;
        // Server enabled flag on but listener not running -> Preparing (was green before).
        assert_eq!(classify_remote_link(false, true, false, false, false), Preparing);
        // Tunnel child running but domain URL not allocated yet -> Preparing (was blue before!).
        assert_eq!(classify_remote_link(true, true, true, false, false), Preparing);
        // cloudflared binary downloading/installing -> Preparing.
        assert_eq!(classify_remote_link(true, true, false, true, false), Preparing);
        // Domain allocated -> PublicReady (blue).
        assert_eq!(classify_remote_link(true, true, true, false, true), PublicReady);
        // Web server listening, no tunnel -> LanReady (green).
        assert_eq!(classify_remote_link(true, true, false, false, false), LanReady);
        // Fully off -> Off (gray).
        assert_eq!(classify_remote_link(false, false, false, false, false), Off);
    }

    #[test]
    fn remote_poll_commit_fires_on_transition_to_ready_and_stops_after() {
        use RemoteLinkState::*;
        assert!(link_transition_needs_commit(Some(Off), Preparing, true));
        assert!(!link_transition_needs_commit(None, Off, false), "initial Off observation alone does not dirty other tests");
        assert!(link_transition_needs_commit(Some(Preparing), Preparing, true));
        // THE BUG CASE: preparing just finished (prep=false now) but kind changed -> must commit ready frame!
        assert!(link_transition_needs_commit(Some(Preparing), PublicReady, false));
        assert!(link_transition_needs_commit(Some(Preparing), LanReady, false));
        // Steady settled state afterwards -> false so frames go back to sleep (zero idle CPU).
        assert!(!link_transition_needs_commit(Some(PublicReady), PublicReady, false));
        assert!(!link_transition_needs_commit(Some(LanReady), LanReady, false));
    }

    #[test]
    fn http_model_list_and_set_model_roundtrip_and_error_without_sse() {
        let _g = global_server_test_lock();
        stop_server();
        let info = start_server(ServeOptions {
            bind: "127.0.0.1".into(), port: 0, token: "m-tok".into(), default_cwd: std::env::temp_dir(),
        }).unwrap();
        let addr: std::net::SocketAddr = format!("127.0.0.1:{}", info.port).parse().unwrap();
        let script = r#"while IFS= read -r line; do
case "$line" in
  *get_available_models*) printf '{"type":"response","command":"get_available_models","success":true,"data":{"models":[{"id":"m-one","name":"Model One","provider":"p1","contextWindow":200000},{"id":"m-two","name":"Model Two","provider":"p2"}]}}\n' ;;
  *bad-model*) printf '{"type":"response","command":"set_model","success":false,"error":"Model not found: bad-model"}\n' ;;
  *set_model*) printf '{"type":"response","command":"set_model","success":true,"data":{"id":"m-one","name":"Model One","provider":"p1"}}\n' ;;
  *get_state*) printf '{"type":"response","command":"get_state","success":true,"data":{"model":{"id":"m-one","name":"Model One","provider":"p1"},"isStreaming":false}}\n' ;;
  *get_messages*) printf '{"type":"response","command":"get_messages","success":true,"data":{"messages":[]}}\n' ;;
esac
done"#;
        let sup = pi_supervisor::Supervisor::spawn(
            pi_supervisor::Config { program: PathBuf::from("sh"), args: vec!["-c".into(), script.into()], cwd: Some(std::env::temp_dir()), env: Vec::new() },
            || {},
        );
        let sess = Arc::new(WebSession {
            id: "m-ws".into(),
            cwd: std::env::temp_dir(),
            title: "m-test".into(),
            custom_title: Mutex::new(None),
            session_file: Mutex::new(None),
            busy: AtomicBool::new(false),
            sup: Arc::new(Mutex::new(sup)),
            bus: Arc::new(Mutex::new(BusState { history: VecDeque::new(), subs: Vec::new() })),
            stop: Arc::new(AtomicBool::new(false)),
            pending_dialogs: Arc::new(Mutex::new(HashSet::new())),
            msg_cache: Arc::new(Mutex::new(MsgSnap::default())),
            http_tail_inflight: Arc::new(AtomicBool::new(false)),
            available_models: Arc::new(Mutex::new(Vec::new())),
            current_model: Arc::new(Mutex::new(None)),
            set_model_res: Arc::new(Mutex::new(SetModelRes::default())),
        });
        {
            let g = global().lock().unwrap_or_else(|e| e.into_inner());
            g.as_ref().unwrap().shared.sessions.lock().unwrap().insert("m-ws".into(), Arc::clone(&sess));
        }
        spawn_pump(&sess);

        // 1. Models list over pure HTTP (no SSE).
        let (st, raw) = http_call(addr, "GET", "/api/sessions/m-ws/models", "Cookie: pw_token=m-tok\r\n", "");
        assert_eq!(st, 200, "raw={raw}");
        let b = raw.split_once("\r\n\r\n").map(|x| x.1).unwrap_or(&raw);
        let v: Value = serde_json::from_str(b).unwrap();
        assert_eq!(v["models"].as_array().map(Vec::len), Some(2));

        // 2. Successful model switch returns HTTP 200 with Model object synchronously.
        let (s_ok, raw_ok) = http_call(addr, "POST", "/api/sessions/m-ws/set-model", "Cookie: pw_token=m-tok\r\n", r#"{"provider":"p1","modelId":"m-one"}"#);
        assert_eq!(s_ok, 200, "raw={raw_ok}");
        let bo = raw_ok.split_once("\r\n\r\n").map(|x| x.1).unwrap_or(&raw_ok);
        let vo: Value = serde_json::from_str(bo).unwrap();
        assert_eq!(vo["ok"], true);
        assert_eq!(vo["model"]["id"], "m-one");

        // 3. Rejected model returns HTTP 400 with exact Pi error string.
        let (s_err, raw_err) = http_call(addr, "POST", "/api/sessions/m-ws/set-model", "Cookie: pw_token=m-tok\r\n", r#"{"provider":"p1","modelId":"bad-model"}"#);
        assert_eq!(s_err, 400, "raw={raw_err}");
        let be = raw_err.split_once("\r\n\r\n").map(|x| x.1).unwrap_or(&raw_err);
        assert!(be.contains("Model not found: bad-model"), "exact error surfaced: {be}");
        stop_server();
    }

    #[test]
    fn live_busy_signal_and_desktop_sync_endpoint_guards() {
        assert_eq!(live_busy_signal(&json!({"type":"agent_start"})), Some(true));
        assert_eq!(live_busy_signal(&json!({"type":"turn_start"})), Some(true));
        assert_eq!(live_busy_signal(&json!({"type":"agent_settled"})), Some(false));
        assert_eq!(live_busy_signal(&json!({"type":"agent_end"})), Some(false));
        assert_eq!(live_busy_signal(&json!({"type":"response","command":"get_state","data":{"isStreaming":true}})), Some(true));
        assert_eq!(live_busy_signal(&json!({"type":"response","command":"get_state","data":{"isStreaming":false}})), Some(false));
        assert_eq!(live_busy_signal(&json!({"type":"message_update"})), None);

        let _g = global_server_test_lock();
        stop_server();
        let info = start_server(ServeOptions {
            bind: "127.0.0.1".into(), port: 0, token: "sync-tok".into(), default_cwd: std::env::temp_dir(),
        }).unwrap();
        let addr: std::net::SocketAddr = format!("127.0.0.1:{}", info.port).parse().unwrap();
        let (s_bad, _) = http_call(addr, "POST", "/api/desktop/sync-session", "Cookie: pw_token=sync-tok\r\n", r#"{"sessionPath":"/nonexistent/evil.jsonl"}"#);
        assert_eq!(s_bad, 400, "invalid path rejected 400 before bridge check");
        let tmpf = std::env::temp_dir().join(format!("sync-valid-{}.jsonl", random_token()));
        fs::write(&tmpf, "{\"type\":\"session\",\"id\":\"x\"}\n").unwrap();
        let body = json!({ "sessionPath": tmpf.to_string_lossy() }).to_string();
        let (s_503, _) = http_call(addr, "POST", "/api/desktop/sync-session", "Cookie: pw_token=sync-tok\r\n", &body);
        assert_eq!(s_503, 503, "without GUI live bridge endpoint refuses 503 cleanly");
        let _ = fs::remove_file(&tmpf);
        stop_server();
    }

    #[test]
    fn http_rpc_tail_endpoint_returns_fresh_messages_without_sse() {
        let _g = global_server_test_lock();
        stop_server();
        start_server(ServeOptions {
            bind: "127.0.0.1".into(),
            port: 0,
            token: "tail-tok".into(),
            default_cwd: std::env::temp_dir(),
        }).unwrap();
        let info = status();
        let addr: std::net::SocketAddr = format!("127.0.0.1:{}", info.urls[0].rsplit(':').next().unwrap().parse::<u16>().unwrap()).parse().unwrap();
        // Scripted child answers every get_messages with a counter-bearing message (proves fresh gen each call).
        let script = r#"n=0; while IFS= read -r line; do n=$((n+1)); printf '{"type":"response","command":"get_messages","success":true,"data":{"messages":[{"role":"user","content":"msg-%s"}]}}\n' "$n"; done"#;
        let sup = pi_supervisor::Supervisor::spawn(
            pi_supervisor::Config { program: PathBuf::from("sh"), args: vec!["-c".into(), script.into()], cwd: Some(std::env::temp_dir()), env: Vec::new() },
            || {},
        );
        let sess = Arc::new(WebSession {
            id: "tail-ws".into(),
            cwd: std::env::temp_dir(),
            title: "tail".into(),
            custom_title: Mutex::new(None),
            session_file: Mutex::new(None),
            busy: AtomicBool::new(false),
            sup: Arc::new(Mutex::new(sup)),
            bus: Arc::new(Mutex::new(BusState { history: VecDeque::new(), subs: Vec::new() })),
            stop: Arc::new(AtomicBool::new(false)),
            pending_dialogs: Arc::new(Mutex::new(HashSet::new())),
            msg_cache: Arc::new(Mutex::new(MsgSnap::default())),
            http_tail_inflight: Arc::new(AtomicBool::new(false)),
            available_models: Arc::new(Mutex::new(Vec::new())),
            current_model: Arc::new(Mutex::new(None)),
            set_model_res: Arc::new(Mutex::new(SetModelRes::default())),
        });
        {
            let g = global().lock().unwrap_or_else(|e| e.into_inner());
            g.as_ref().unwrap().shared.sessions.lock().unwrap().insert("tail-ws".into(), Arc::clone(&sess));
        }
        spawn_pump(&sess);

        // Pure HTTP GET ?rpc=1 — NO SSE connection opened at all!
        let (st, raw1) = http_call(addr, "GET", "/api/sessions/tail-ws/messages?rpc=1&limit=30", "Cookie: pw_token=tail-tok\r\n", "");
        assert_eq!(st, 200, "raw={raw1}");
        let body1 = raw1.split_once("\r\n\r\n").map(|x| x.1).unwrap_or(&raw1);
        let v1: Value = serde_json::from_str(body1).unwrap();
        let m1 = v1["messages"][0]["content"].as_str().unwrap().to_owned();
        assert!(m1.starts_with("msg-"), "got message over plain HTTP: {m1}");
        // Force cache to age beyond 1.1s by sleeping 1.2s then call again -> triggers fresh RPC & returns newer msg.
        std::thread::sleep(Duration::from_millis(1200));
        let (st2, raw2) = http_call(addr, "GET", "/api/sessions/tail-ws/messages?rpc=1&limit=30", "Cookie: pw_token=tail-tok\r\n", "");
        assert_eq!(st2, 200);
        let body2 = raw2.split_once("\r\n\r\n").map(|x| x.1).unwrap_or(&raw2);
        let v2: Value = serde_json::from_str(body2).unwrap();
        let m2 = v2["messages"].as_array().and_then(|a| a.last()).and_then(|m| m["content"].as_str()).unwrap_or("");
        assert_ne!(m2, m1, "second aged fetch got a NEWER RPC message over HTTP without SSE ({m1} -> {m2})");
        assert!(v2["rpcGen"].as_u64().unwrap_or(0) > v1["rpcGen"].as_u64().unwrap_or(0));
        stop_server();
    }

    #[test]
    fn jsonl_cursor_pagination_pages_exactly_without_gaps_or_duplicates() {
        let dir = std::env::temp_dir().join(format!("pirune-pg-test-{}", random_token()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("long.jsonl");
        let mut out = String::from("{\"type\":\"session\",\"id\":\"long1\"}\n");
        for i in 0..120 {
            if i % 7 == 0 {
                out.push_str("{\"type\":\"model_change\",\"id\":\"mc\"}\n");
            }
            out.push_str(&format!("{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":\"m{}-{}\"}}}}\n", i, "x".repeat(400)));
        }
        fs::write(&p, out).unwrap();

        // Page size 40 -> 3 pages fetched newest-first: [m80..m119], [m40..m79], [m0..m39].
        let mut pages_texts = Vec::new();
        let mut before = None;
        for (page_idx, &expected_has) in [true, true, false].iter().enumerate() {
            let v = read_jsonl_messages_page(&p, before, 40).unwrap();
            let arr = v["messages"].as_array().unwrap();
            assert_eq!(arr.len(), 40, "page {page_idx} len");
            assert_eq!(v["hasMore"].as_bool().unwrap(), expected_has, "page {page_idx} hasMore");
            pages_texts.push(arr.iter().map(|m| {
                let s = m["content"].as_str().unwrap();
                s[..s.find("-x").unwrap()].to_owned()
            }).collect::<Vec<_>>());
            before = Some(v["startOffset"].as_u64().unwrap());
        }
        let mut chronological = pages_texts[2].clone();
        chronological.extend(pages_texts[1].clone());
        chronological.extend(pages_texts[0].clone());
        let expected: Vec<String> = (0..120).map(|i| format!("m{i}")).collect();
        assert_eq!(chronological, expected, "concatenating oldest pages first yields exact m0..m119 with zero gaps/duplicates");

        // Uneven limit 50 -> 50 + 50 + 20 pages.
        let p1 = read_jsonl_messages_page(&p, None, 50).unwrap();
        let p2 = read_jsonl_messages_page(&p, Some(p1["startOffset"].as_u64().unwrap()), 50).unwrap();
        let p3 = read_jsonl_messages_page(&p, Some(p2["startOffset"].as_u64().unwrap()), 50).unwrap();
        assert_eq!(p1["messages"].as_array().unwrap().len(), 50);
        assert_eq!(p2["messages"].as_array().unwrap().len(), 50);
        assert_eq!(p3["messages"].as_array().unwrap().len(), 20);
        assert!(!p3["hasMore"].as_bool().unwrap());
        assert!(p3["messages"][0]["content"].as_str().unwrap().starts_with("m0-"), "first message is m0");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_parser_shared_allowlist_rejects_dangerous_for_all_routes() {
        let ok = parse_web_command_body(br#"{"command":{"type":"prompt","message":"hi"},"tag":"webmsg"}"#);
        assert!(ok.is_ok());
        assert_eq!(ok.unwrap().1, "webmsg");
        for bad in [
            br#"{"command":{"type":"bash","command":"id"}}"#.to_vec(),
            br#"{"type":"bash","command":"touch /tmp/x"}"#.to_vec(),
            br#"{"command":{"type":"export_html","output":"/tmp/e.html"}}"#.to_vec(),
            br#"{"command":{"type":"switch_session","sessionPath":"/tmp/s.jsonl"}}"#.to_vec(),
        ] {
            let err = parse_web_command_body(&bad).expect_err("must reject dangerous RPC");
            assert_eq!(err.0, 403, "refusal status is 403");
        }
    }

    #[test]
    fn session_file_meta_extracts_name_preview_cwd_and_mtime() {
        let dir = std::env::temp_dir().join(format!("pirune-meta-test-{}", random_token()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("test.jsonl");
        let content = concat!(
            "{\"type\":\"session\",\"version\":3,\"id\":\"sess-abc-123\",\"timestamp\":\"2026-12-13T00:00:00Z\",\"cwd\":\"/home/dev/myproj\"}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"帮我修复登录 页面 bug\"}]}}\n",
            "{\"type\":\"session_info\",\"name\":\"我的自定义会话名\"}\n"
        );
        fs::write(&p, content).unwrap();
        let v = session_file_meta(&p, std::time::SystemTime::now());
        assert_eq!(v["cwd"], "/home/dev/myproj");
        assert_eq!(v["sid"], "sess-abc-123");
        assert_eq!(v["title"], "我的自定义会话名", "custom session name wins over first prompt");
        assert_eq!(v["preview"], "帮我修复登录 页面 bug");
        assert_eq!(v["project"], "myproj");
        assert!(v["mtime"].as_u64().unwrap_or(0) > 0);
        assert_eq!(session_header_cwd(&p), Some(PathBuf::from("/home/dev/myproj")));
        // Out-of-root resume path rejected (repo target dir is neither session root nor temp_dir).
        let repo_dir = std::env::current_dir().unwrap().join("target");
        fs::create_dir_all(&repo_dir).unwrap();
        let outside = repo_dir.join(format!("pirune-outside-{}.jsonl", random_token()));
        fs::write(&outside, "{\"type\":\"session\",\"id\":\"x\"}\n").unwrap();
        assert!(validate_resume_session_path(&outside.to_string_lossy()).is_err(), "external .jsonl outside session root rejected");
        assert!(validate_resume_session_path(&p.to_string_lossy()).is_ok(), "temp fixture allowed under cfg(test)");
        let _ = fs::remove_file(&outside);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn csprng_tokens_and_anti_phish_badge_secret_are_sound() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..128 {
            let tok = random_token();
            assert_eq!(tok.len(), 32);
            assert!(tok.chars().all(|c| c.is_ascii_hexdigit()));
            assert!(seen.insert(tok), "tokens must be unique");
        }
        let dir = std::env::temp_dir().join(format!("pirune-badge-test-{}", random_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("remote_server_secret");
        let s1 = load_or_create_secret_at(&p);
        assert_eq!(s1.len(), 64);
        // Reload from disk returns exact same secret (persistent across restarts).
        let s2 = load_or_create_secret_at(&p);
        assert_eq!(s1, s2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "secret file must be private 0600");
        }
        let b1 = compute_badge(&s1);
        assert!(b1.contains(" · ") && b1.chars().count() >= 6);
        assert_ne!(b1, compute_badge("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"), "different secret -> different badge");
        assert!(!b1.contains(&s1[..8]), "badge never exposes raw secret");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bare_host_handles_urls_and_tailscale_and_cpolar_whitelist() {
        assert_eq!(bare_host("https://pi.example.com/"), "pi.example.com");
        assert_eq!(bare_host("http://abc.cpolar.cn:80/path"), "abc.cpolar.cn");
        assert_eq!(bare_host("192.168.101.55:4179"), "192.168.101.55");
        assert_eq!(bare_host("[::1]:4179"), "::1");
        let local = vec!["100.101.102.103".to_owned()];
        let extra = vec![bare_host("https://abc.cpolar.cn")];
        assert!(host_is_allowed("my-pc.demo-tail.ts.net", &local, &extra), "Tailscale MagicDNS *.ts.net allowed");
        assert!(!host_is_allowed("not-ts.net", &local, &extra), "suffix lookalike not allowed");
        assert!(host_is_allowed("abc.cpolar.cn", &local, &extra), "saved cpolar HTTPS domain allowed after bare_host fix");
        assert!(host_is_allowed("100.101.102.103:4179", &local, &extra), "Tailscale 100.x IP in local NIC IPs allowed");
    }

    #[test]
    fn security_host_origin_command_allowlist_rules() {
        let local = vec!["192.168.101.55".to_owned()];
        let extra = vec!["pi.example.com".to_owned()];
        assert!(host_is_allowed("192.168.101.55:4179", &local, &extra));
        assert!(host_is_allowed("127.0.0.1:4179", &local, &extra));
        assert!(host_is_allowed("pi.example.com", &local, &extra));
        assert!(host_is_allowed("random-words.trycloudflare.com", &local, &extra));
        assert!(!host_is_allowed("evil.com", &local, &extra));
        assert!(!host_is_allowed("evil.com:4179", &local, &extra));
        assert!(origin_is_allowed("POST", Some("http://192.168.101.55:4179"), "192.168.101.55:4179", &local, &extra));
        assert!(!origin_is_allowed("POST", Some("https://evil.com"), "192.168.101.55:4179", &local, &extra));
        assert!(!origin_is_allowed("POST", Some("null"), "192.168.101.55:4179", &local, &extra));
        assert!(remote_command_allowed(&Command::Prompt { message: "hi".into(), images: None, streaming_behavior: None }));
        assert!(remote_command_allowed(&Command::Abort));
        let bash: Command = serde_json::from_value(json!({"type":"bash","command":"id"})).unwrap();
        assert!(!remote_command_allowed(&bash), "direct Bash RPC refused over web HTTP");
        let exp: Command = serde_json::from_value(json!({"type":"export_html","outputPath":"/tmp/evil.html"})).unwrap();
        assert!(!remote_command_allowed(&exp), "arbitrary-path export_html refused over web HTTP");
    }

    #[test]
    fn login_rate_limit_and_csp_secure_cookie_and_query_token_disabled() {
        let _g = global_server_test_lock();
        let info = start_server(ServeOptions {
            bind: "127.0.0.1".into(),
            port: 0,
            token: "right-password-token".into(),
            default_cwd: std::env::temp_dir(),
        }).unwrap();
        let addr: std::net::SocketAddr = format!("127.0.0.1:{}", info.port).parse().unwrap();
        for i in 1..=5 {
            let (s, _) = http_call(addr, "POST", "/api/login", "", r#"{"token":"wrong"}"#);
            assert_eq!(s, 401, "attempt {i} returns 401");
        }
        let (s6, _) = http_call(addr, "POST", "/api/login", "", r#"{"token":"wrong"}"#);
        assert_eq!(s6, 429, "6th wrong attempt triggers 429 lockout");
        let (s_lock, _) = http_call(addr, "POST", "/api/login", "", r#"{"token":"right-password-token"}"#);
        assert_eq!(s_lock, 429, "even correct token refused while locked");

        stop_server();
        let info2 = start_server(ServeOptions {
            bind: "127.0.0.1".into(),
            port: 0,
            token: "right-password-token".into(),
            default_cwd: std::env::temp_dir(),
        }).unwrap();
        let addr2: std::net::SocketAddr = format!("127.0.0.1:{}", info2.port).parse().unwrap();
        let (s_ok, body) = http_call(addr2, "POST", "/api/login", "X-Forwarded-Proto: https\r\n", r#"{"token":"right-password-token"}"#);
        assert_eq!(s_ok, 200);
        assert!(body.contains("HttpOnly") && body.contains("Secure"), "Secure cookie over forwarded HTTPS: {body}");
        let (s_q, _) = http_call(addr2, "GET", "/api/overview?token=right-password-token", "", "");
        assert_eq!(s_q, 401, "?token= query auth disabled");
        let (s_h, html) = http_call(addr2, "GET", "/", "", "");
        assert_eq!(s_h, 200);
        assert!(html.contains("script-src 'self'") && html.contains("/app.js"), "strict CSP + external script");
        assert!(html.contains("X-Frame-Options: DENY"), "anti-clickjacking header: {html}");
        let (s_js, _) = http_call(addr2, "GET", "/app.js", "", "");
        assert_eq!(s_js, 200);
        let badge = anti_phish_badge();
        assert!(!html.contains(&badge) && !html.contains("server_secret"), "unauth HTML never contains badge or secret");
        let (s_hl, hl_body) = http_call(addr2, "GET", "/api/health", "", "");
        assert_eq!(s_hl, 200);
        assert!(!hl_body.contains(&badge), "health endpoint never leaks badge");
        let (s_ov, ov_body) = http_call(addr2, "GET", "/api/overview", "Cookie: pw_token=right-password-token\r\n", "");
        assert_eq!(s_ov, 200);
        assert!(ov_body.contains(&badge), "authenticated overview includes anti-phish badge");
        // Evil Host header rejected (overrides Host line in http_call extra block).
        let (s_host, _) = http_call(addr2, "GET", "/api/health", "Host: evil.com\r\n", "");
        assert_eq!(s_host, 403, "evil Host header rejected");
        stop_server();
    }

    #[test]
    fn url_decode_and_image_command_serde_accept_expected_shapes() {
        assert_eq!(url_decode("src%2Fmy%20file%2F%E4%B8%AD%E6%96%87.rs"), "src/my file/中文.rs");
        let cmd: Command = serde_json::from_value(json!({
            "type": "prompt",
            "message": "看这张图",
            "images": [{ "type": "image", "data": "aGVsbG8=", "mimeType": "image/png" }]
        }))
        .expect("ImageContent with type/data/mimeType accepted");
        assert!(matches!(cmd, Command::Prompt { images: Some(ref imgs), .. } if imgs.len() == 1));
    }

    #[test]
    fn workspace_file_search_finds_paths_and_filters_dirs() {
        let tmp = std::env::temp_dir().join(format!("pi-web-files-test-{}", std::process::id()));
        fs::remove_dir_all(&tmp).ok();
        fs::create_dir_all(tmp.join("src/utils")).unwrap();
        fs::create_dir_all(tmp.join("node_modules/junk")).unwrap();
        fs::write(tmp.join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(tmp.join("src/utils/helper.rs"), "pub fn h() {}").unwrap();
        fs::write(tmp.join("node_modules/junk/index.js"), "skip me").unwrap();
        let shared = Shared {
            token: Mutex::new("t".into()),
            default_cwd: tmp.clone(),
            sessions: Mutex::new(HashMap::new()),
            order: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
            desktop_hint: Mutex::new(None),
            files_cache: Mutex::new(HashMap::new()),
            local_ips: Vec::new(),
            login_guard: Mutex::new(HashMap::new()),
            };
        let found = search_workspace_files(&shared, &tmp, "main", 30);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["path"], "src/main.rs");
        assert!(search_workspace_files(&shared, &tmp, "junk", 30).is_empty(), "node_modules skipped");
        fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn non_loopback_requires_token_and_urls_format() {
        // `start_server` calls `stop_server()` first even when token validation fails: hold the
        // shared server lock so parallel tests never have their server torn down underneath them.
        let _g = global_server_test_lock();
        let res = start_server(ServeOptions {
            bind: "0.0.0.0".into(),
            port: 0,
            token: "   ".into(),
            default_cwd: std::env::temp_dir(),
        });
        assert!(res.is_err());
        let urls = urls_for("0.0.0.0", 4179);
        assert!(urls.iter().any(|u| u == "http://127.0.0.1:4179"));
    }

    #[test]
    fn http_server_auth_login_overview_and_stop() {
        let _guard = test_lock();
        let tmp = std::env::temp_dir();
        let info = start_server(ServeOptions {
            bind: "127.0.0.1".into(),
            port: 0,
            token: "secret-tok-123".into(),
            default_cwd: tmp.clone(),
        })
        .expect("bind ephemeral local server");
        let addr: std::net::SocketAddr = format!("127.0.0.1:{}", info.port).parse().unwrap();

        let (s, _) = http_call(addr, "GET", "/api/health", "", "");
        assert_eq!(s, 200);
        let (s, _) = http_call(addr, "GET", "/api/overview", "", "");
        assert_eq!(s, 401, "overview must require auth");
        let (s, _) = http_call(addr, "POST", "/api/login", "", r#"{"token":"wrong"}"#);
        assert_eq!(s, 401);
        let (s, body) = http_call(addr, "POST", "/api/login", "", r#"{"token":"secret-tok-123"}"#);
        assert_eq!(s, 200);
        assert!(body.contains("pw_token=secret-tok-123"), "sets cookie: {body}");
        let (s, body) = http_call(addr, "GET", "/api/overview", "Cookie: pw_token=secret-tok-123\r\n", "");
        assert_eq!(s, 200);
        assert!(body.contains("defaultCwd"), "{body}");
        let (s, body) = http_call(addr, "GET", "/", "", "");
        assert_eq!(s, 200);
        assert!(body.contains("pi-rune"));
        stop_server();
        assert!(!status().running);
        // Port released cleanly: a fresh server can bind the exact same port right away.
        let info2 = start_server(ServeOptions {
            bind: "127.0.0.1".into(),
            port: info.port,
            token: "tok-again".into(),
            default_cwd: std::env::temp_dir(),
        }).expect("rebind released port");
        stop_server();
        assert_eq!(info2.port, info.port);
    }

    #[cfg(unix)]
    #[test]
    fn scripted_session_pump_and_reply_flow() {
        let _guard = test_lock();
        let info = start_server(ServeOptions {
            bind: "127.0.0.1".into(),
            port: 0,
            token: "tok2".into(),
            default_cwd: std::env::temp_dir(),
        })
        .unwrap();
        let addr: std::net::SocketAddr = format!("127.0.0.1:{}", info.port).parse().unwrap();

        // Insert a scripted supervisor session (no real pi needed).
        let script = r#"while IFS= read -r line; do printf '{"type":"response","command":"prompt","success":true}\n'; done"#;
        let sup = pi_supervisor::Supervisor::spawn(
            pi_supervisor::Config {
                program: PathBuf::from("sh"),
                args: vec!["-c".into(), script.into()],
                cwd: Some(std::env::temp_dir()),
                env: Vec::new(),
            },
            || {},
        );
        let session = Arc::new(WebSession {
            id: "test-ws".into(),
            cwd: std::env::temp_dir(),
            title: "test".into(),
            sup: Arc::new(Mutex::new(sup)),
            bus: Arc::new(Mutex::new(BusState { history: VecDeque::new(), subs: Vec::new() })),
            custom_title: Mutex::new(None),
            session_file: Mutex::new(None),
            busy: AtomicBool::new(false),
            stop: Arc::new(AtomicBool::new(false)),
            pending_dialogs: Arc::new(Mutex::new(HashSet::new())),
            msg_cache: Arc::new(Mutex::new(MsgSnap::default())),
            http_tail_inflight: Arc::new(AtomicBool::new(false)),
            available_models: Arc::new(Mutex::new(Vec::new())),
            current_model: Arc::new(Mutex::new(None)),
            set_model_res: Arc::new(Mutex::new(SetModelRes::default())),
        });
        {
            let guard = global().lock().unwrap_or_else(|e| e.into_inner());
            let running = guard.as_ref().expect("server running");
            running.shared.sessions.lock().unwrap_or_else(|e| e.into_inner()).insert("test-ws".into(), Arc::clone(&session));
        }
        spawn_pump(&session);

        let (s, body) = http_call(
            addr,
            "POST",
            "/api/sessions/test-ws/command",
            "Authorization: Bearer tok2\r\n",
            r#"{"command":{"type":"get_state"}}"#,
        );
        assert_eq!(s, 200, "{body}");

        let mut ok = false;
        for _ in 0..40 {
            let has = session.bus.lock().ok().map(|b| b.history.iter().any(|v| v.get("type") == Some(&json!("response")))).unwrap_or(false);
            if has { ok = true; break; }
            std::thread::sleep(Duration::from_millis(40));
        }
        assert!(ok, "pump should capture scripted child response into bus");
        stop_server();
    }


    #[test]
    fn desktop_live_bridge_syncs_two_ways_and_shares_permission_dialogs() {
        let _g = global_server_test_lock();
        let info = start_server(ServeOptions {
            bind: "127.0.0.1".into(),
            port: 0,
            token: "lv-tok".into(),
            default_cwd: std::env::temp_dir(),
        })
        .unwrap();
        let addr: std::net::SocketAddr = format!("127.0.0.1:{}", info.port).parse().unwrap();

        // Scripted pi child: echoes raw commands (so prompt lines come back as records), answers
        // get_messages with fixed history, and echoes extension_ui_response frames.
        let script = r#"while IFS= read -r line; do
case "$line" in
  *'"get_messages"'*) printf '%s\n' '{"type":"response","command":"get_messages","success":true,"data":{"messages":[{"role":"user","content":"LIVE-HISTORY-FROM-DESKTOP","timestamp":1}]}}' ;;
  *) printf '%s\n' "$line" ;;
esac
done"#;
        let sup = pi_supervisor::Supervisor::spawn(
            pi_supervisor::Config {
                program: std::path::PathBuf::from("sh"),
                args: vec!["-c".into(), script.into()],
                cwd: Some(std::env::temp_dir()),
                env: Vec::new(),
            },
            || {},
        );
        let mut state = State::default();
        state.supervisor = Some(sup.into());

        // Put an open permission dialog on the desktop side.
        let req = UiRequest::from_value(&json!({
            "type": "extension_ui_request", "id": "perm-live-1", "method": "select",
            "title": "允许执行命令？", "options": ["允许", "拒绝"]
        })).unwrap();
        state.dialog = Some(crate::state::Dialog {
            request: req,
            answer: rune::TextEdit::new(""),
            typing: false,
            rich: None,
        });
        pump_live_bridge(&mut state); // sets LIVE_BRIDGE_ACTIVE = true

        // Overview lists desktop-live session as live.
        let (st, body) = http_call(addr, "GET", "/api/overview", "Authorization: Bearer lv-tok\r\n", "");
        assert_eq!(st, 200);
        assert!(body.contains("desktop-live") && body.contains("\"live\":true"), "overview has live desktop session: {body}");

        // SSE reader collecting frames into shared Vec.
        let frames: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let frames_reader = Arc::clone(&frames);
        let reader_stop = Arc::new(AtomicBool::new(false));
        let rs = Arc::clone(&reader_stop);
        let handle = std::thread::spawn(move || {
            use std::io::BufRead;
            let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(20))).ok();
            let req_str = format!("GET /api/sessions/desktop-live/events HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer lv-tok\r\nConnection: keep-alive\r\n\r\n");
            s.write_all(req_str.as_bytes()).unwrap();
            let mut reader = std::io::BufReader::new(s);
            // Read headers until blank line.
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 { return; }
                if line == "\r\n" || line == "\n" { break; }
            }
            while !rs.load(Ordering::Relaxed) {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 { break; }
                if let Some(data) = line.trim_end().strip_prefix("data: ")
                    && let Ok(v) = serde_json::from_str::<Value>(data)
                        && let Ok(mut f) = frames_reader.lock() { f.push(v); }
            }
        });

        let pump_once = |state: &mut State| {
            pump_live_bridge(state);
            if let Some(sup) = state.supervisor.as_mut() {
                let _ = sup.poll(Instant::now());
                let recs = sup.drain();
                for r in recs { broadcast_live_record(&r); }
            }
        };
        let wait_frame = |frames: &Arc<Mutex<Vec<Value>>>, pred: &dyn Fn(&Value) -> bool, state: &mut State, ms: u64| -> bool {
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                pump_once(state);
                if frames.lock().map(|f| f.iter().any(pred)).unwrap_or(false) { return true; }
                std::thread::sleep(Duration::from_millis(25));
            }
            false
        };

        // 1) Desktop history pushed to Web via SSE Sync
        let got_hist = wait_frame(&frames, &|v| v.to_string().contains("LIVE-HISTORY-FROM-DESKTOP"), &mut state, 3000);
        // 2) Desktop pending permission dialog pushed to Web via SSE
        let got_perm = wait_frame(&frames, &|v| v.get("id") == Some(&json!("perm-live-1")) && v.get("type") == Some(&json!("extension_ui_request")), &mut state, 2000);

        // 3) Web answers permission ("拒绝") -> child gets extension_ui_response, desktop dialog closes
        let (st, _) = http_call(addr, "POST", "/api/sessions/desktop-live/reply", "Authorization: Bearer lv-tok\r\nContent-Type: application/json\r\n", r#"{"id":"perm-live-1","value":"拒绝"}"#);
        let reply_st = st;
        let child_got_resp = wait_frame(&frames, &|v| v.get("type") == Some(&json!("extension_ui_response")) && v.get("id") == Some(&json!("perm-live-1")), &mut state, 3000);
        let got_resolved = wait_frame(&frames, &|v| v.get("type") == Some(&json!("web_ui_resolved")) && v.get("id") == Some(&json!("perm-live-1")), &mut state, 2000);

        // 4) Web sends prompt command -> forwarded into desktop's supervisor (child echoed it back)
        let (st2, _) = http_call(addr, "POST", "/api/sessions/desktop-live/command", "Authorization: Bearer lv-tok\r\nContent-Type: application/json\r\n", r#"{"command":{"type":"prompt","message":"FROM-WEB-LIVE-PROMPT"}}"#);
        let cmd_st = st2;
        let got_prompt = wait_frame(&frames, &|v| v.get("message") == Some(&json!("FROM-WEB-LIVE-PROMPT")), &mut state, 3000);

        stop_server();
        reader_stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        assert!(got_hist, "desktop history arrived over live SSE");
        assert!(got_perm, "desktop open dialog arrived over live SSE");
        assert_eq!(reply_st, 200);
        assert!(state.dialog.is_none(), "web reply closed desktop dialog too");
        assert!(child_got_resp, "web UiResponse written into desktop supervisor child");
        assert!(got_resolved, "web_ui_resolved broadcast received");
        assert_eq!(cmd_st, 200);
        assert!(got_prompt, "web prompt forwarded into desktop supervisor child and streamed back");
    }
}
