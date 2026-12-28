use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use pi_protocol::command::Command;
use pi_protocol::ui::UiResponse;
use serde_json::{Value, json};

use crate::auth::{ClientIpResolver, LoginLimiter, authorized, constant_time_eq, presented_tokens};
use crate::config::{ServerConfig, compute_badge, ensure_private_dir, random_hex, write_private_file, WEB_CSS, WEB_HTML, WEB_JS};
use crate::control;
use crate::jsonl::{read_jsonl_messages_page, recent_session_files};
use crate::metrics::{self, Metrics};
use crate::session::{
    SessionRegistry, canonical_in_workspaces, http_models_json, http_set_model, http_tail_json, parse_web_command_body,
    push_frame, spawn_session_in_workspaces,
};
use crate::tokens::{Principal, Scope, TokenStore};

const MAX_HEADER_BYTES: usize = 32 * 1024;
const MAX_KEEPALIVE_REQS: usize = 64;

const CSP_HTML: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; font-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";

pub struct AppState {
    pub cfg: ServerConfig,
    pub token: Mutex<String>,
    pub badge: String,
    pub registry: SessionRegistry,
    pub login_guard: LoginLimiter,
    pub ip_resolver: ClientIpResolver,
    pub local_ips: Vec<String>,
    pub extra_hosts: Vec<String>,
    pub recent_cache: Mutex<Option<(Instant, Vec<Value>)>>,
    pub files_cache: Mutex<HashMap<PathBuf, (Instant, Vec<WFile>)>>,
    pub active_http: AtomicUsize,
    pub tokens: TokenStore,
    pub extra_workspaces: Arc<RwLock<Vec<PathBuf>>>,
    pub metrics: Metrics,
    pub stop: Arc<AtomicBool>,
}

impl AppState {
    /// Original `--workspace` roots plus runtime-added extra roots (originals are never removed).
    pub fn effective_workspaces(&self) -> Vec<PathBuf> {
        let extra = self.extra_workspaces.read().map(|g| g.clone()).unwrap_or_default();
        merge_roots(&self.cfg.workspaces, &extra)
    }

    pub fn authenticate(&self, headers: &BTreeMap<String, String>) -> Option<Principal> {
        let master = self.token.lock().map(|t| t.clone()).unwrap_or_default();
        if authorized(headers, &master) {
            return Some(Principal::master());
        }
        for candidate in presented_tokens(headers) {
            if let Some(rec) = self.tokens.authenticate_token(candidate) {
                return Some(Principal::from_record(&rec));
            }
        }
        None
    }
}

fn merge_roots(base: &[PathBuf], extra: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = base.to_vec();
    for p in extra {
        if !out.contains(p) {
            out.push(p.clone());
        }
    }
    out
}

/// `/metrics` authorization decision: loopback direct peer bypasses auth; remote peers need admin.
pub fn metrics_access_decision(peer_ip: IpAddr, has_credentials: bool, is_admin: bool) -> Result<(), u16> {
    if peer_ip.is_loopback() {
        return Ok(());
    }
    if is_admin {
        return Ok(());
    }
    if has_credentials { Err(403) } else { Err(401) }
}

#[derive(Clone)]
pub struct WFile {
    pub path: String,
    pub name: String,
    pub dir: String,
    pub is_image: bool,
}

pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    pub keep_alive: bool,
}

struct ConnReader {
    stream: TcpStream,
    buf: Vec<u8>,
    start: usize,
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

impl ConnReader {
    fn next_request(&mut self, max_body: usize) -> Result<Option<HttpRequest>, (u16, String)> {
        let head_end = loop {
            if let Some(pos) = find_subslice(&self.buf[self.start..], b"\r\n\r\n") {
                break self.start + pos + 4;
            }
            if self.buf.len() - self.start > MAX_HEADER_BYTES {
                return Err((431, "request headers too large".into()));
            }
            let mut tmp = [0u8; 8192];
            match self.stream.read(&mut tmp) {
                Ok(0) => {
                    if self.buf.len() == self.start {
                        return Ok(None); // clean EOF between requests
                    }
                    return Err((400, "unexpected EOF in headers".into()));
                }
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(e) => {
                    if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut {
                        return Ok(None); // idle keep-alive timeout -> close quietly
                    }
                    return Err((400, "header read error".into()));
                }
            }
        };

        let head = String::from_utf8_lossy(&self.buf[self.start..head_end]).into_owned();
        let mut lines = head.split("\r\n");
        let req_line = lines.next().ok_or_else(|| (400, "empty request line".into()))?;
        let parts: Vec<&str> = req_line.split_whitespace().collect();
        if parts.len() != 3 || !parts[2].starts_with("HTTP/1.") {
            return Err((400, "bad request line".into()));
        }
        let method = parts[0].to_owned();
        let target = parts[1];
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p.to_owned(), q.to_owned()),
            None => (target.to_owned(), String::new()),
        };

        let mut headers = BTreeMap::new();
        for line in lines {
            if line.is_empty() { continue; }
            let Some((k, v)) = line.split_once(':') else {
                return Err((400, "malformed header".into()));
            };
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_owned();
            if key == "content-length" && headers.contains_key("content-length") {
                // HTTP request smuggling defense: reject duplicate Content-Length outright.
                return Err((400, "duplicate Content-Length header".into()));
            }
            headers.insert(key, val);
        }
        if headers.contains_key("transfer-encoding") {
            // Strict Content-Length-only framing avoids CL.TE / TE.CL request smuggling.
            return Err((400, "Transfer-Encoding not accepted; send Content-Length".into()));
        }
        let len = match headers.get("content-length") {
            Some(v) => v.parse::<usize>().map_err(|_| (400, "bad Content-Length".to_owned()))?,
            None => 0,
        };
        if len > max_body {
            // Caller closes connection WITHOUT reading oversized body -> cannot poison next request.
            return Err((413, "payload too large".into()));
        }
        while self.buf.len() < head_end + len {
            let mut tmp = [0u8; 8192];
            match self.stream.read(&mut tmp) {
                Ok(0) => return Err((400, "unexpected EOF in body".into())),
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(_) => return Err((408, "body read timeout".into())),
            }
        }
        let body = self.buf[head_end..head_end + len].to_vec();
        self.start = head_end + len;
        if self.start >= 32768 {
            self.buf.drain(..self.start);
            self.start = 0;
        }

        let is_http11 = parts[2] == "HTTP/1.1";
        let conn_hdr = headers.get("connection").map(|s| s.to_ascii_lowercase()).unwrap_or_default();
        let keep_alive = if is_http11 { !conn_hdr.contains("close") } else { conn_hdr.contains("keep-alive") };
        Ok(Some(HttpRequest { method, path, query, headers, body, keep_alive }))
    }
}

pub fn bare_host(hostport: &str) -> String {
    let s = hostport.trim().to_ascii_lowercase();
    let s = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")).unwrap_or(&s);
    let s = s.split('/').next().unwrap_or("");
    if let Some(r) = s.strip_prefix('[') {
        return r.split(']').next().unwrap_or("").to_owned();
    }
    if s.matches(':').count() == 1 {
        return s.split_once(':').map(|(h, _)| h.to_owned()).unwrap_or_else(|| s.to_owned());
    }
    s.to_owned()
}

pub fn host_is_allowed(host_header: &str, local_ips: &[String], extra: &[String]) -> bool {
    let h = bare_host(host_header);
    if h.is_empty() || h.chars().any(char::is_whitespace) { return false; }
    if h == "127.0.0.1" || h == "localhost" || h == "::1" { return true; }
    if (h.ends_with(".trycloudflare.com") && h.len() > ".trycloudflare.com".len())
        || (h.ends_with(".ts.net") && h.len() > ".ts.net".len()) {
        return true;
    }
    local_ips.iter().any(|ip| bare_host(ip) == h) || extra.iter().any(|d| bare_host(d) == h)
}

pub fn origin_is_allowed(method: &str, origin: Option<&str>, host_header: &str, local_ips: &[String], extra: &[String]) -> bool {
    if method != "POST" { return true; }
    let Some(o) = origin.map(str::trim).filter(|s| !s.is_empty()) else { return true };
    if o == "null" { return false; }
    let Some(after) = o.strip_prefix("https://").or_else(|| o.strip_prefix("http://")) else { return false };
    let auth = after.split('/').next().unwrap_or("").to_ascii_lowercase();
    if auth.is_empty() { return false; }
    auth == host_header.trim().to_ascii_lowercase() || host_is_allowed(&auth, local_ips, extra)
}

pub fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if pair.is_empty() { continue; }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if url_decode(k) == key { return Some(url_decode(v)); }
    }
    None
}

pub fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub struct ServerHandle {
    pub local_addr: std::net::SocketAddr,
    state: Arc<AppState>,
    stop: Arc<AtomicBool>,
    accept_join: Option<thread::JoinHandle<()>>,
    reaper_join: Option<thread::JoinHandle<()>>,
    control_join: Option<thread::JoinHandle<()>>,
    control_socket: Option<PathBuf>,
    pub token: String,
    stopped: bool,
}

impl ServerHandle {
    pub fn port(&self) -> u16 {
        self.local_addr.port()
    }
    pub fn base_url(&self) -> String {
        format!("http://{}", self.local_addr)
    }
    pub fn stop(mut self) {
        self.shutdown_inner();
    }
    fn shutdown_inner(&mut self) {
        if self.stopped { return; }
        self.stopped = true;
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect_timeout(&self.local_addr, Duration::from_millis(300));
        if let Some(h) = self.accept_join.take() {
            let _ = h.join();
        }
        if let Some(h) = self.reaper_join.take() {
            let _ = h.join();
        }
        if let Some(h) = self.control_join.take() {
            let _ = h.join();
        }
        if let Some(p) = &self.control_socket {
            let _ = fs::remove_file(p);
        }
        self.state.registry.shutdown_all();
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

pub fn run_blocking(cfg: ServerConfig) -> Result<(), String> {
    let handle = start(cfg)?;
    let token_display = handle.token.clone();
    eprintln!("[pi-rune-server] 令牌来源：{}/server-token 或 --token/--token-file（首启默认自动生成，权限 0600）", handle.state.cfg.state_dir.display());
    eprintln!("[pi-rune-server] 局域网/回环配对链接：{}/#token={}", handle.base_url(), token_display);
    if let Some(pb) = &handle.state.cfg.public_base {
        eprintln!("[pi-rune-server] 公网配对链接：{}/#token={}", pb.trim_end_matches('/'), token_display);
    }
    eprintln!(
        "[pi-rune-server] listening on {} | policy={} | workspaces={} | state={}",
        handle.base_url(),
        handle.state.cfg.policy.as_str(),
        handle.state.cfg.workspaces.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(","),
        handle.state.cfg.state_dir.display()
    );
    while !handle.stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(1000));
    }
    handle.stop();
    Ok(())
}

pub fn start(cfg: ServerConfig) -> Result<ServerHandle, String> {
    ensure_private_dir(&cfg.state_dir)?;
    let listener = TcpListener::bind(format!("{}:{}", cfg.bind, cfg.port)).map_err(|e| format!("绑定 {}:{} 失败: {e}", cfg.bind, cfg.port))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let local_addr = listener.local_addr().map_err(|e| e.to_string())?;

    let secret_path = cfg.state_dir.join("server-secret");
    let secret = fs::read_to_string(&secret_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| s.len() >= 32)
        .unwrap_or_else(|| {
            let s = random_hex(32);
            let _ = write_private_file(&secret_path, s.as_bytes());
            s
        });
    let badge = compute_badge(&secret);

    let mut local_ips = vec![local_addr.ip().to_string()];
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
        && sock.connect("10.255.255.255:80").is_ok()
            && let Ok(a) = sock.local_addr() {
                local_ips.push(a.ip().to_string());
            }

    let mut extra_hosts: Vec<String> = cfg.extra_hosts.clone();
    if let Some(pb) = &cfg.public_base {
        let bh = bare_host(pb);
        if !bh.is_empty() { extra_hosts.push(bh); }
    }
    if let Ok(env_h) = std::env::var("PI_RUNE_REMOTE_HOSTS") {
        for item in env_h.split(',') {
            let t = item.trim();
            if !t.is_empty() { extra_hosts.push(t.to_owned()); }
        }
    }

    #[cfg(unix)]
    let (control_listener, control_socket_path) = control::bind_control_socket(&cfg.state_dir)?;

    let token_now = cfg.token.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let ip_resolver = ClientIpResolver { behind_proxy: cfg.behind_proxy, trusted_proxies: cfg.trusted_proxies.clone() };
    let idle_secs = cfg.idle_timeout_secs;
    let initial_extra = control::initial_extra_workspaces(&cfg.state_dir);
    let initial_effective = merge_roots(&cfg.workspaces, &initial_extra);
    let token_store = TokenStore::load(&cfg.state_dir, &initial_effective);
    let state = Arc::new(AppState {
        cfg,
        token: Mutex::new(token_now.clone()),
        badge,
        registry: SessionRegistry::default(),
        login_guard: LoginLimiter::default(),
        ip_resolver,
        local_ips,
        extra_hosts,
        recent_cache: Mutex::new(None),
        files_cache: Mutex::new(HashMap::new()),
        active_http: AtomicUsize::new(0),
        tokens: token_store,
        extra_workspaces: Arc::new(RwLock::new(initial_extra)),
        metrics: Metrics::default(),
        stop: Arc::clone(&stop),
    });

    #[cfg(unix)]
    let (control_join, control_socket) = {
        let st_ctl = Arc::clone(&state);
        let sock_cleanup = control_socket_path.clone();
        let join = thread::Builder::new().name("pi-srv-control".into()).spawn(move || {
            control::run_control_socket(control_listener, sock_cleanup, st_ctl);
        }).map_err(|e| e.to_string())?;
        (Some(join), Some(control_socket_path))
    };
    #[cfg(not(unix))]
    let (control_join, control_socket): (Option<thread::JoinHandle<()>>, Option<PathBuf>) = (None, None);

    let st_accept = Arc::clone(&state);
    let accept_join = thread::Builder::new()
        .name("pi-srv-accept".into())
        .spawn(move || {
            while !st_accept.stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        let max_conns = st_accept.cfg.max_http_conns;
                        let prev = st_accept.active_http.fetch_add(1, Ordering::SeqCst);
                        if prev >= max_conns || st_accept.stop.load(Ordering::Relaxed) {
                            st_accept.active_http.fetch_sub(1, Ordering::SeqCst);
                            let mut s = stream;
                            let _ = s.set_write_timeout(Some(Duration::from_millis(800)));
                            let body = b"{\"error\":\"too many connections\"}";
                            let _ = write!(s, "HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\nRetry-After: 2\r\n\r\n", body.len());
                            let _ = s.write_all(body);
                            continue;
                        }
                        let app = Arc::clone(&st_accept);
                        let spawned = thread::Builder::new().name("pi-srv-conn".into()).spawn(move || {
                            struct Guard(Arc<AppState>);
                            impl Drop for Guard {
                                fn drop(&mut self) { self.0.active_http.fetch_sub(1, Ordering::SeqCst); }
                            }
                            let _g = Guard(Arc::clone(&app));
                            handle_conn(stream, peer.ip(), app);
                        });
                        if spawned.is_err() {
                            st_accept.active_http.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => {
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;

    let reaper_join = if idle_secs > 0 {
        let st_r = Arc::clone(&state);
        thread::Builder::new().name("pi-srv-reaper".into()).spawn(move || {
            while !st_r.stop.load(Ordering::Relaxed) {
                for _ in 0..150 {
                    if st_r.stop.load(Ordering::Relaxed) { break; }
                    thread::sleep(Duration::from_millis(100));
                }
                let n = sweep_idle_sessions(&st_r);
                if n > 0 {
                    eprintln!("[pi-rune-server] idle session reaper reclaimed {n} child processes");
                }
            }
        }).ok()
    } else { None };

    Ok(ServerHandle {
        local_addr,
        state,
        stop,
        accept_join: Some(accept_join),
        reaper_join,
        control_join,
        control_socket,
        token: token_now,
        stopped: false,
    })
}

pub fn sweep_idle_sessions(state: &Arc<AppState>) -> usize {
    let timeout_ms = state.cfg.idle_timeout_secs.saturating_mul(1000);
    if timeout_ms == 0 { return 0; }
    let now = crate::session::now_epoch_ms();
    let map_ids: Vec<(String, bool, bool, u64)> = state
        .registry
        .map_snapshot();
    let mut reaped = 0;
    for (id, busy, has_pending, last_ms) in map_ids {
        if !busy && !has_pending && now.saturating_sub(last_ms) >= timeout_ms
            && state.registry.remove_and_stop(&id) {
                reaped += 1;
            }
    }
    reaped
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    }
}

#[allow(clippy::too_many_arguments)]
fn write_response(stream: &mut TcpStream, code: u16, content_type: &str, body: &[u8], keep_alive: bool, extra: &[(String, String)]) {
    let conn_val = if keep_alive { "keep-alive" } else { "close" };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\n",
        code, reason(code), content_type, body.len(), conn_val
    );
    if content_type.starts_with("application/json") {
        head.push_str("Content-Security-Policy: default-src 'none'\r\n");
    }
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    if stream.write_all(head.as_bytes()).is_err() { return; }
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn write_json(stream: &mut TcpStream, code: u16, keep_alive: bool, v: Value) {
    write_response(stream, code, "application/json; charset=utf-8", v.to_string().as_bytes(), keep_alive, &[]);
}

fn handle_conn(stream: TcpStream, peer_ip: IpAddr, state: Arc<AppState>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    let mut reader = ConnReader { stream, buf: Vec::with_capacity(8192), start: 0 };
    let max_body = state.cfg.max_body_bytes;
    let mut handled = 0usize;
    loop {
        if state.stop.load(Ordering::Relaxed) || handled >= MAX_KEEPALIVE_REQS { break; }
        handled += 1;
        let req = match reader.next_request(max_body) {
            Ok(Some(r)) => r,
            Ok(None) => break,
            Err((code, msg)) => {
                write_json(&mut reader.stream, code, false, json!({ "error": msg }));
                break;
            }
        };
        let keep = req.keep_alive;
        let was_sse = handle_request(&mut reader.stream, peer_ip, &req, keep, &state);
        if was_sse || !keep {
            break;
        }
        // Refresh read timeout for next idle keep-alive request (shorter than active upload).
        let _ = reader.stream.set_read_timeout(Some(Duration::from_secs(15)));
    }
}

fn audit(state: &AppState, ip: IpAddr, action: &str) {
    eprintln!("[pi-rune-server] client={} action={} policy={}", ip, action, state.cfg.policy.as_str());
}

fn handle_request(stream: &mut TcpStream, peer_ip: IpAddr, req: &HttpRequest, keep: bool, state: &Arc<AppState>) -> bool {
    state.metrics.http_requests_total.fetch_add(1, Ordering::Relaxed);
    if !state.cfg.trust_all_hosts_for_tests {
        let host_hdr = req.headers.get("host").map(String::as_str).unwrap_or("");
        if !host_is_allowed(host_hdr, &state.local_ips, &state.extra_hosts) {
            write_json(stream, 403, false, json!({ "error": "forbidden host header" }));
            return false;
        }
        let origin = req.headers.get("origin").map(String::as_str);
        if !origin_is_allowed(&req.method, origin, host_hdr, &state.local_ips, &state.extra_hosts) {
            write_json(stream, 403, false, json!({ "error": "forbidden cross-site origin" }));
            return false;
        }
    }

    if req.path == "/api/health" && req.method == "GET" {
        write_json(stream, 200, keep, json!({ "ok": true, "name": "pi-rune-server", "version": env!("CARGO_PKG_VERSION"), "policy": state.cfg.policy.as_str() }));
        return false;
    }
    if (req.path == "/" || req.path == "/index.html") && req.method == "GET" {
        write_response(stream, 200, "text/html; charset=utf-8", WEB_HTML.as_bytes(), keep, &[("Content-Security-Policy".into(), CSP_HTML.into())]);
        return false;
    }
    if req.path == "/app.css" && req.method == "GET" {
        write_response(stream, 200, "text/css; charset=utf-8", WEB_CSS.as_bytes(), keep, &[]);
        return false;
    }
    if req.path == "/app.js" && req.method == "GET" {
        write_response(stream, 200, "application/javascript; charset=utf-8", WEB_JS.as_bytes(), keep, &[]);
        return false;
    }
    if req.path == "/favicon.ico" && req.method == "GET" {
        write_response(stream, 204, "image/x-icon", b"", keep, &[]);
        return false;
    }
    if (req.path == "/metrics" || req.path == "/api/metrics") && req.method == "GET" {
        let principal = state.authenticate(&req.headers);
        let is_admin = principal.as_ref().map(Principal::is_admin).unwrap_or(false);
        let has_creds = !presented_tokens(&req.headers).is_empty();
        return match metrics_access_decision(peer_ip, has_creds, is_admin) {
            Ok(()) => {
                write_response(stream, 200, metrics::CONTENT_TYPE, metrics::render_metrics(state).as_bytes(), keep, &[]);
                false
            }
            Err(code) => {
                write_json(stream, code, keep, json!({ "error": "metrics require admin" }));
                false
            }
        };
    }

    if req.path == "/api/login" && req.method == "POST" {
        let now = Instant::now();
        let client_ip = state.ip_resolver.resolve(peer_ip, &req.headers);
        if let Some(rem) = state.login_guard.lock_remaining(client_ip, now) {
            state.metrics.rate_limit_rejections_total.fetch_add(1, Ordering::Relaxed);
            write_response(stream, 429, "application/json; charset=utf-8", b"{\"error\":\"too many login attempts\"}", keep, &[("Retry-After".into(), rem.to_string())]);
            return false;
        }
        let tok_expected = state.token.lock().map(|t| t.clone()).unwrap_or_default();
        let presented = serde_json::from_slice::<Value>(&req.body).ok()
            .and_then(|v| v.get("token").and_then(Value::as_str).map(str::to_owned));
        let master_ok = presented.as_deref()
            .map(|t| !tok_expected.is_empty() && constant_time_eq(t.as_bytes(), tok_expected.as_bytes()))
            .unwrap_or(false);
        let secondary_ok = if master_ok { false } else {
            presented.as_deref().and_then(|t| state.tokens.authenticate_token(t)).is_some()
        };
        if master_ok || secondary_ok {
            state.login_guard.clear(client_ip, now);
            audit(state, client_ip, "login_success");
            let secure = req.headers.get("x-forwarded-proto").map(|v| v.eq_ignore_ascii_case("https")).unwrap_or(false);
            let cookie_val = if master_ok { tok_expected.clone() } else { presented.clone().unwrap_or_default() };
            let cookie_safe = cookie_val.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'));
            if master_ok || cookie_safe {
                let mut cookie = format!("pw_token={cookie_val}; Path=/; HttpOnly; SameSite=Strict; Max-Age=604800");
                if secure { cookie.push_str("; Secure"); }
                write_response(stream, 200, "application/json", b"{\"ok\":true}", keep, &[("Set-Cookie".into(), cookie)]);
            } else {
                write_json(stream, 200, keep, json!({ "ok": true }));
            }
        } else {
            state.metrics.login_failures_total.fetch_add(1, Ordering::Relaxed);
            let locked = state.login_guard.record_failure(client_ip, now);
            if locked {
                state.metrics.rate_limit_rejections_total.fetch_add(1, Ordering::Relaxed);
            }
            audit(state, client_ip, if locked { "login_failed_locked" } else { "login_failed" });
            thread::sleep(Duration::from_millis(100));
            if locked {
                write_json(stream, 429, keep, json!({ "error": "too many login attempts" }));
            } else {
                write_json(stream, 401, keep, json!({ "error": "invalid token" }));
            }
        }
        return false;
    }

    let Some(principal) = state.authenticate(&req.headers) else {
        write_json(stream, 401, keep, json!({ "error": "unauthorized" }));
        return false;
    };

    if req.path == "/api/logout" && req.method == "POST" {
        write_response(stream, 200, "application/json", b"{\"ok\":true}", keep, &[("Set-Cookie".into(), "pw_token=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0".into())]);
        return false;
    }

    if req.path == "/api/admin" || req.path.starts_with("/api/admin/") {
        if !principal.is_admin() {
            write_json(stream, 403, keep, json!({ "error": "admin scope required" }));
            return false;
        }
        handle_admin_request(stream, peer_ip, req, keep, state);
        return false;
    }

    // Allowed for readonly scope tokens as well (confined to effective + token workspaces below),
    // so handle it before the generic `allows_route` gate which only lists overview/session GETs.
    if req.path == "/api/file-content" && req.method == "GET" {
        handle_file_content(stream, req, keep, state, &principal);
        return false;
    }

    // Symbol definition lookup for clickable code references: readonly-friendly and workspace-jailed,
    // handled ahead of the generic route gate just like `/api/file-content`.
    if req.path == "/api/symbol-defs" && req.method == "GET" {
        handle_symbol_defs(stream, req, keep, state, &principal);
        return false;
    }

    if !principal.allows_route(&req.method, &req.path) {
        write_json(stream, 403, keep, json!({ "error": "token scope does not allow this operation" }));
        return false;
    }

    if req.path == "/api/overview" && req.method == "GET" {
        let limit = query_param(&req.query, "recent").and_then(|s| s.parse::<usize>().ok()).unwrap_or(80).min(300);
        let effective = state.effective_workspaces();
        let visible_roots: Vec<PathBuf> = if principal.is_master || principal.workspaces.is_empty() {
            effective.clone()
        } else {
            principal.workspaces.iter().filter(|r| canonical_in_workspaces(r, &effective).is_some()).cloned().collect()
        };
        let default_cwd = visible_roots.first().map(|p| p.to_string_lossy()).unwrap_or_default();
        let recent: Vec<Value> = recent_cached(state, limit).into_iter().filter(|v| value_cwd_allowed(&principal, v)).collect();
        let summaries: Vec<Value> = state.registry.summaries().into_iter().filter(|v| value_cwd_allowed(&principal, v)).collect();
        write_json(stream, 200, keep, json!({
            "defaultCwd": default_cwd,
            "sessions": summaries,
            "recentFiles": recent,
            "activeDesktop": Value::Null,
            "badge": state.badge,
            "workspaces": visible_roots.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        }));
        return false;
    }
    if req.path == "/api/files" && req.method == "GET" {
        let effective = state.effective_workspaces();
        let cwd_param = query_param(&req.query, "cwd").map(PathBuf::from)
            .or_else(|| principal.workspaces.first().cloned())
            .unwrap_or_else(|| effective[0].clone());
        let q = query_param(&req.query, "q").unwrap_or_default();
        let Some(canon_root) = canonical_in_workspaces(&cwd_param, &effective) else {
            write_json(stream, 403, keep, json!({ "error": "cwd outside allowed workspaces" }));
            return false;
        };
        if !principal.allows_cwd(&canon_root) {
            write_json(stream, 403, keep, json!({ "error": "cwd outside token workspaces" }));
            return false;
        }
        let files = search_workspace_files(state, &canon_root, &q, 40);
        write_json(stream, 200, keep, json!({ "files": files }));
        return false;
    }
    if req.path == "/api/sessions" && req.method == "POST" {
        let body = serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
        let effective = state.effective_workspaces();
        let default_cwd = principal.workspaces.first().and_then(|r| canonical_in_workspaces(r, &effective))
            .unwrap_or_else(|| effective[0].clone());
        let cwd_raw = body.get("cwd").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or(default_cwd);
        let Some(canon_cwd) = canonical_in_workspaces(&cwd_raw, &effective) else {
            write_json(stream, 403, keep, json!({ "error": "cwd outside allowed workspaces" }));
            return false;
        };
        if !principal.allows_cwd(&canon_cwd) {
            write_json(stream, 403, keep, json!({ "error": "cwd outside token workspaces" }));
            return false;
        }
        let resume = body.get("sessionPath").and_then(Value::as_str).map(str::to_owned);
        match spawn_session_in_workspaces(&state.cfg, &state.registry, canon_cwd, resume, &effective) {
            Ok((s, reused)) => {
                if !principal.allows_cwd(&s.cwd) {
                    write_json(stream, 403, keep, json!({ "error": "session cwd outside token workspaces" }));
                    return false;
                }
                if !reused {
                    state.metrics.sessions_created_total.fetch_add(1, Ordering::Relaxed);
                }
                audit(state, peer_ip, if reused { "session_reuse" } else { "session_spawn" });
                write_json(stream, 200, keep, session_spawn_response(&s, reused));
            }
            Err((code, msg)) => write_json(stream, code, keep, json!({ "error": msg })),
        }
        return false;
    }

    if let Some(rest) = req.path.strip_prefix("/api/sessions/") {
        let mut segs = rest.split('/');
        let id = segs.next().unwrap_or("");
        let action = segs.next().unwrap_or("");
        let Some(session) = state.registry.get(id) else {
            write_json(stream, 404, keep, json!({ "error": "session not found" }));
            return false;
        };
        if !principal.allows_cwd(&session.cwd) {
            write_json(stream, 403, keep, json!({ "error": "session outside token workspaces" }));
            return false;
        }
        match (action, req.method.as_str()) {
            ("command", "POST") => {
                match parse_web_command_body(&req.body) {
                    Ok((cmd, tag)) => {
                        let sent = session.sup.lock().ok().and_then(|mut s| s.send(&tag, &cmd));
                        match sent {
                            Some(rid) => write_json(stream, 200, keep, json!({ "id": rid })),
                            None => write_json(stream, 500, keep, json!({ "error": "child is not writable" })),
                        }
                    }
                    Err((code, msg)) => write_json(stream, code, keep, json!({ "error": msg })),
                }
            }
            ("reply", "POST") => {
                let body = serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
                let Some(req_id) = body.get("id").and_then(Value::as_str) else {
                    write_json(stream, 400, keep, json!({ "error": "missing id" }));
                    return false;
                };
                let cancelled = body.get("cancelled").and_then(Value::as_bool).unwrap_or(false);
                let confirmed = body.get("confirmed").and_then(Value::as_bool);
                let val = body.get("value").and_then(Value::as_str).map(str::to_owned);
                if let Ok(mut sup) = session.sup.lock() {
                    if cancelled {
                        sup.reply_ui(req_id, UiResponse::Cancelled);
                    } else if let Some(c) = confirmed {
                        sup.reply_ui(req_id, UiResponse::Confirmed(c));
                    } else {
                        sup.reply_ui(req_id, UiResponse::Value(val.as_deref().unwrap_or("")));
                    }
                }
                if let Ok(mut p) = session.pending_dialogs.lock() {
                    p.remove(req_id);
                }
                push_frame(&session.bus, json!({ "type": "web_ui_resolved", "id": req_id }));
                crate::session::push_full_frame(&session.bus, json!({ "type": "web_ui_resolved", "id": req_id }));
                audit(state, peer_ip, "ui_reply");
                write_json(stream, 200, keep, json!({ "ok": true }));
            }
            ("close", "POST") => {
                state.registry.remove_and_stop(id);
                audit(state, peer_ip, "session_close");
                write_json(stream, 200, keep, json!({ "ok": true }));
            }
            ("messages", "GET") => {
                if query_param(&req.query, "rpc").as_deref() == Some("1") {
                    let limit = query_param(&req.query, "limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(30);
                    write_json(stream, 200, keep, http_tail_json(&session, limit));
                } else {
                    let before = query_param(&req.query, "before").and_then(|s| s.parse::<u64>().ok());
                    let limit = query_param(&req.query, "limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(40);
                    let path = session.session_file.lock().ok().and_then(|g| g.clone());
                    let out = match path {
                        Some(p) => read_jsonl_messages_page(&p, before, limit).unwrap_or_else(|_| json!({
                            "messages": [], "startOffset": before.unwrap_or(0), "endOffset": before.unwrap_or(0), "hasMore": false, "empty": true
                        })),
                        None => json!({ "messages": [], "startOffset": 0, "endOffset": 0, "hasMore": false, "empty": true }),
                    };
                    write_json(stream, 200, keep, out);
                }
            }
            ("models", "GET") => write_json(stream, 200, keep, http_models_json(&session)),
            ("set-model", "POST") => {
                let body = serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
                let provider = body.get("provider").and_then(Value::as_str).unwrap_or("").to_owned();
                let model_id = body.get("modelId").and_then(Value::as_str).unwrap_or("").to_owned();
                let (code, v) = http_set_model(&session, provider, model_id);
                write_json(stream, code, keep, v);
            }
            ("events", "GET") => {
                let full = query_param(&req.query, "full").as_deref() == Some("1");
                let live = query_param(&req.query, "live").as_deref() == Some("1");
                handle_sse(stream, &session, state, full, live);
                return true;
            }
            _ => write_json(stream, 404, keep, json!({ "error": "not found" })),
        }
        return false;
    }

    write_json(stream, 404, keep, json!({ "error": "not found" }));
    false
}

const MAX_FILE_CONTENT_BYTES: usize = 512 * 1024;

fn handle_file_content(stream: &mut TcpStream, req: &HttpRequest, keep: bool, state: &AppState, principal: &Principal) {
    let Some(path_raw) = query_param(&req.query, "path").filter(|s| !s.is_empty()) else {
        write_json(stream, 400, keep, json!({ "error": "missing path query parameter" }));
        return;
    };
    let effective: Vec<PathBuf> = state.effective_workspaces().into_iter()
        .map(|r| fs::canonicalize(&r).unwrap_or(r))
        .collect();

    let requested = PathBuf::from(&path_raw);
    let candidate = if requested.is_absolute() {
        requested
    } else {
        let base = if let Some(cwd_raw) = query_param(&req.query, "cwd").filter(|s| !s.is_empty()) {
            let Ok(canon_cwd) = fs::canonicalize(PathBuf::from(&cwd_raw)) else {
                write_json(stream, 403, keep, json!({ "error": "cwd outside allowed workspaces" }));
                return;
            };
            if !canon_cwd.is_dir() || !effective.iter().any(|r| canon_cwd.starts_with(r)) {
                write_json(stream, 403, keep, json!({ "error": "cwd outside allowed workspaces" }));
                return;
            }
            if !principal.allows_cwd(&canon_cwd) {
                write_json(stream, 403, keep, json!({ "error": "cwd outside token workspaces" }));
                return;
            }
            canon_cwd
        } else {
            let mut roots = principal.workspaces.clone();
            if roots.is_empty() { roots = effective.clone(); }
            let found = roots.into_iter().find_map(|r| {
                let c = fs::canonicalize(&r).ok()?;
                (c.is_dir() && effective.iter().any(|er| c.starts_with(er)) && principal.allows_cwd(&c)).then_some(c)
            });
            let Some(base) = found else {
                write_json(stream, 403, keep, json!({ "error": "no allowed workspace for relative path" }));
                return;
            };
            base
        };
        base.join(&requested)
    };

    let canon = match fs::canonicalize(&candidate) {
        Ok(c) => c,
        Err(e) => {
            let code = if e.kind() == std::io::ErrorKind::NotFound { 404 } else { 403 };
            write_json(stream, code, keep, json!({ "error": format!("cannot resolve file: {e}") }));
            return;
        }
    };
    let matched_root = effective.iter().filter(|r| canon.starts_with(r)).max_by_key(|r| r.components().count());
    let Some(root) = matched_root else {
        write_json(stream, 403, keep, json!({ "error": "path outside allowed workspaces" }));
        return;
    };
    if !principal.allows_cwd(&canon) {
        write_json(stream, 403, keep, json!({ "error": "path outside token workspaces" }));
        return;
    }

    let meta = match fs::metadata(&canon) {
        Ok(m) => m,
        Err(e) => {
            write_json(stream, 404, keep, json!({ "error": format!("cannot stat file: {e}") }));
            return;
        }
    };
    if !meta.is_file() {
        write_json(stream, 400, keep, json!({ "error": "path is not a regular file" }));
        return;
    }
    let size = meta.len();
    let mtime_ms = meta.modified().ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);

    let mut buf = Vec::new();
    match fs::File::open(&canon).and_then(|f| f.take((MAX_FILE_CONTENT_BYTES + 1) as u64).read_to_end(&mut buf)) {
        Ok(_) => {}
        Err(e) => {
            let code = match e.kind() {
                std::io::ErrorKind::NotFound => 404,
                std::io::ErrorKind::PermissionDenied => 403,
                _ => 500,
            };
            write_json(stream, code, keep, json!({ "error": format!("cannot read file: {e}") }));
            return;
        }
    }
    let truncated = buf.len() > MAX_FILE_CONTENT_BYTES;
    buf.truncate(MAX_FILE_CONTENT_BYTES);

    if buf[..buf.len().min(8192)].contains(&0) {
        write_json(stream, 200, keep, json!({
            "path": canon.to_string_lossy(),
            "binary": true,
            "size": size,
            "content": Value::Null,
            "truncated": false,
        }));
        return;
    }

    // Trim an incomplete trailing UTF-8 sequence left by the 512 KiB cut, decode other lossily.
    let content = match std::str::from_utf8(&buf) {
        Ok(s) => s.to_owned(),
        Err(e) if e.error_len().is_none() => String::from_utf8_lossy(&buf[..e.valid_up_to()]).into_owned(),
        Err(_) => String::from_utf8_lossy(&buf).into_owned(),
    };
    let rel = canon.strip_prefix(root)
        .map(|r| r.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path_raw.clone());
    write_json(stream, 200, keep, json!({
        "path": canon.to_string_lossy(),
        "rel": rel,
        "size": size,
        "mtimeMs": mtime_ms,
        "truncated": truncated,
        "binary": false,
        "content": content,
    }));
}

fn handle_admin_request(stream: &mut TcpStream, _peer_ip: IpAddr, req: &HttpRequest, keep: bool, state: &Arc<AppState>) {
    if req.path == "/api/admin/tokens" && req.method == "GET" {
        write_json(stream, 200, keep, Value::Array(state.tokens.list_metadata()));
        return;
    }
    if req.path == "/api/admin/tokens" && req.method == "POST" {
        let body = serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
        let Some(name) = body.get("name").and_then(Value::as_str) else {
            write_json(stream, 400, keep, json!({ "error": "missing name" }));
            return;
        };
        let Some(scope_raw) = body.get("scope").and_then(Value::as_str) else {
            write_json(stream, 400, keep, json!({ "error": "missing scope" }));
            return;
        };
        let Some(scope) = Scope::parse(scope_raw) else {
            write_json(stream, 400, keep, json!({ "error": format!("invalid scope: {scope_raw}") }));
            return;
        };
        let mut ws_paths = Vec::new();
        match body.get("workspaces") {
            None | Some(Value::Null) => {}
            Some(Value::Array(arr)) => {
                for item in arr {
                    let Some(p) = item.as_str() else {
                        write_json(stream, 400, keep, json!({ "error": "workspaces must contain path strings" }));
                        return;
                    };
                    ws_paths.push(PathBuf::from(p));
                }
            }
            Some(_) => {
                write_json(stream, 400, keep, json!({ "error": "workspaces must be an array of paths" }));
                return;
            }
        }
        let effective = state.effective_workspaces();
        match state.tokens.create(name, scope, &ws_paths, &effective) {
            Ok((plaintext, rec)) => {
                let mut v = rec.metadata_json();
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("token".into(), Value::String(plaintext));
                }
                write_json(stream, 200, keep, v);
            }
            Err(e) => write_json(stream, 400, keep, json!({ "error": e })),
        }
        return;
    }
    if req.path == "/api/admin/tokens/revoke" && req.method == "POST" {
        let body = serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
        let Some(id) = body.get("id").and_then(Value::as_str) else {
            write_json(stream, 400, keep, json!({ "error": "missing id" }));
            return;
        };
        revoke_token_response(stream, id, keep, state);
        return;
    }
    if let Some(id) = req.path.strip_prefix("/api/admin/tokens/") && req.method == "DELETE" && !id.is_empty() && !id.contains('/') {
        revoke_token_response(stream, id, keep, state);
        return;
    }
    if req.path == "/api/admin/reload" && req.method == "POST" {
        write_json(stream, 200, keep, control::reload_all(state));
        return;
    }
    write_json(stream, 404, keep, json!({ "error": "not found" }));
}

fn revoke_token_response(stream: &mut TcpStream, id: &str, keep: bool, state: &AppState) {
    match state.tokens.revoke(id) {
        Ok(true) => write_json(stream, 200, keep, json!({ "ok": true })),
        Ok(false) => write_json(stream, 404, keep, json!({ "error": "token not found" })),
        Err(e) => write_json(stream, 500, keep, json!({ "error": e })),
    }
}

fn value_cwd_allowed(principal: &Principal, item: &Value) -> bool {
    if principal.is_master || principal.workspaces.is_empty() {
        return true;
    }
    let Some(raw) = item.get("cwd").and_then(Value::as_str) else { return false };
    let p = PathBuf::from(raw);
    let canon = fs::canonicalize(&p).unwrap_or(p);
    principal.allows_cwd(&canon)
}

fn session_spawn_response(s: &crate::session::WebSession, reused: bool) -> Value {
    let mut v = crate::session::session_summary_json(s);
    if let Some(m) = v.as_object_mut() {
        m.insert("sessionId".into(), Value::String(s.id.clone()));
        m.insert("reused".into(), Value::Bool(reused));
    }
    v
}

fn recent_cached(state: &Arc<AppState>, limit: usize) -> Vec<Value> {
    if let Ok(g) = state.recent_cache.lock()
        && let Some((at, items)) = &*g
            && at.elapsed() < Duration::from_secs(5) {
                return items.iter().take(limit).cloned().collect();
            }
    let fresh = recent_session_files(&state.cfg.session_root(), 300);
    if let Ok(mut g) = state.recent_cache.lock() {
        *g = Some((Instant::now(), fresh.clone()));
    }
    fresh.into_iter().take(limit).collect()
}

fn handle_symbol_defs(stream: &mut TcpStream, req: &HttpRequest, keep: bool, state: &AppState, principal: &Principal) {
    let Some(names_raw) = query_param(&req.query, "names").filter(|s| !s.is_empty()) else {
        write_json(stream, 400, keep, json!({ "error": "missing names query parameter" }));
        return;
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut names: Vec<String> = Vec::new();
    for part in names_raw.split(',') {
        let s = part.trim();
        if s.len() >= 2 && s.len() <= 80 && pi_protocol::symbol_defs::is_ident(s) && seen.insert(s.to_owned()) {
            names.push(s.to_owned());
            if names.len() >= 16 {
                break;
            }
        }
    }
    if names.is_empty() {
        write_json(stream, 400, keep, json!({ "error": "no valid symbol names" }));
        return;
    }

    let effective: Vec<PathBuf> = state.effective_workspaces().into_iter()
        .map(|r| fs::canonicalize(&r).unwrap_or(r))
        .collect();
    let canon_root = if let Some(cwd_raw) = query_param(&req.query, "cwd").filter(|s| !s.is_empty()) {
        let Ok(c) = fs::canonicalize(PathBuf::from(&cwd_raw)) else {
            write_json(stream, 403, keep, json!({ "error": "cwd outside allowed workspaces" }));
            return;
        };
        if !c.is_dir() || !effective.iter().any(|r| c.starts_with(r)) || !principal.allows_cwd(&c) {
            write_json(stream, 403, keep, json!({ "error": "cwd outside allowed workspaces" }));
            return;
        }
        c
    } else {
        let mut roots = principal.workspaces.clone();
        if roots.is_empty() {
            roots = effective.clone();
        }
        let found = roots.into_iter().find_map(|r| {
            let c = fs::canonicalize(&r).ok()?;
            (c.is_dir() && effective.iter().any(|er| c.starts_with(er)) && principal.allows_cwd(&c)).then_some(c)
        });
        let Some(r) = found else {
            write_json(stream, 403, keep, json!({ "error": "no allowed workspace" }));
            return;
        };
        r
    };

    // Bounded lexical definition scan: returns relative `path` to canon_root (same convention as `/api/files`).
    let defs = pi_protocol::symbol_defs::scan_workspace(&names, &canon_root, 15, std::time::Duration::from_millis(2500));
    write_json(stream, 200, keep, json!({ "symbols": defs }));
}

fn search_workspace_files(state: &Arc<AppState>, root: &Path, query: &str, limit: usize) -> Vec<Value> {
    const SKIP: &[&str] = &["node_modules", "target", "dist", ".next", ".nuxt", "build", ".cache", ".venv", "venv", "__pycache__", ".turbo"];
    let all = {
        let mut need_build = true;
        if let Ok(c) = state.files_cache.lock()
            && let Some((at, _items)) = c.get(root)
                && at.elapsed() < Duration::from_secs(8) {
                    need_build = false;
                }
        if need_build {
            let mut items = Vec::new();
            let mut builder = ignore::WalkBuilder::new(root);
            builder.standard_filters(true).max_depth(Some(16));
            builder.filter_entry(|e| {
                if e.depth() == 0 { return true; }
                if let Some(name) = e.file_name().to_str()
                    && (name.starts_with(".git") || SKIP.contains(&name)) { return false; }
                true
            });
            for entry in builder.build().filter_map(Result::ok) {
                if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) { continue; }
                let Ok(rel) = entry.path().strip_prefix(root) else { continue };
                let path = rel.to_string_lossy().replace('\\', "/");
                let name = entry.file_name().to_string_lossy().into_owned();
                let ext = entry.path().extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif");
                let dir = path.rsplit_once('/').map(|(d, _)| d.to_owned()).unwrap_or_default();
                items.push(WFile { path, name, dir, is_image });
                if items.len() >= 25_000 { break; }
            }
            items.sort_by(|a, b| a.path.cmp(&b.path));
            if let Ok(mut c) = state.files_cache.lock() {
                if c.len() > 8 { c.clear(); }
                c.insert(root.to_path_buf(), (Instant::now(), items.clone()));
            }
            items
        } else {
            state.files_cache.lock().ok().and_then(|c| c.get(root).map(|(_, i)| i.clone())).unwrap_or_default()
        }
    };

    let q = query.trim().to_ascii_lowercase();
    let terms: Vec<&str> = q.split_whitespace().filter(|t| !t.is_empty()).collect();
    let mut scored: Vec<(u8, &WFile)> = Vec::new();
    for f in &all {
        if terms.is_empty() { scored.push((4, f)); continue; }
        let name_l = f.name.to_lowercase();
        let path_l = f.path.to_lowercase();
        if !terms.iter().all(|t| path_l.contains(t)) { continue; }
        let rank = if name_l == q { 0 } else if name_l.starts_with(&q) { 1 } else if name_l.contains(&q) { 2 } else { 3 };
        scored.push((rank, f));
    }
    scored.sort_by(|(ra, a), (rb, b)| ra.cmp(rb).then_with(|| a.path.len().cmp(&b.path.len())).then_with(|| a.path.cmp(&b.path)));
    scored.into_iter().take(limit.min(50)).map(|(_, f)| json!({ "path": f.path, "name": f.name, "dir": f.dir, "isImage": f.is_image })).collect()
}

/// Subscribes a channel to the session bus: `full` taps lossless native `full_subs` (never web
/// history), otherwise taps web `subs` and replays `history` unless `live` is set. Extracted so the
/// subscription/replay semantics are unit-testable without sockets.
pub fn subscribe_bus(bus: &Arc<std::sync::Mutex<crate::session::BusState>>, full: bool, live: bool) -> mpsc::Receiver<Value> {
    let (tx, rx) = mpsc::channel();
    if let Ok(mut b) = bus.lock() {
        if full {
            b.full_subs.push(tx);
        } else {
            if !live {
                for item in &b.history {
                    let _ = tx.send(item.clone());
                }
            }
            b.subs.push(tx);
        }
    }
    rx
}

fn handle_sse(stream: &mut TcpStream, session: &Arc<crate::session::WebSession>, state: &Arc<AppState>, full: bool, live: bool) {
    // Per-session SSE connection cap (prevents fd/thread exhaustion via infinite SSE opens).
    let subs_count = session.sse_subs.fetch_add(1, Ordering::SeqCst);
    if subs_count >= state.cfg.max_sessions.saturating_mul(16).max(16) as u64 {
        session.sse_subs.fetch_sub(1, Ordering::SeqCst);
        write_json(stream, 429, false, json!({ "error": "too many SSE subscribers" }));
        return;
    }
    state.metrics.sse_connections_current.fetch_add(1, Ordering::SeqCst);
    struct SseGuard<'a> {
        subs: &'a std::sync::atomic::AtomicU64,
        global: &'a AtomicUsize,
    }
    impl Drop for SseGuard<'_> {
        fn drop(&mut self) {
            self.subs.fetch_sub(1, Ordering::SeqCst);
            self.global.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let _sg = SseGuard { subs: &session.sse_subs, global: &state.metrics.sse_connections_current };

    let rx = subscribe_bus(&session.bus, full, live);
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nX-Accel-Buffering: no\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: keep-alive\r\n\r\n";
    if stream.write_all(head.as_bytes()).is_err() { return; }
    let _ = stream.flush();
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    if !live && let Ok(mut sup) = session.sup.lock() {
        sup.send("sse_connect", &Command::GetMessages);
    }
    while !state.stop.load(Ordering::Relaxed) && !session.stop.load(Ordering::Relaxed) {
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


#[cfg(test)]
mod tests {
    #[test]
    fn full_subscriptions_are_live_only_and_lossless_for_desktop_backend() {
        use pi_protocol::ui::UiRequest;
        let bus = std::sync::Arc::new(std::sync::Mutex::new(crate::session::BusState {
            history: std::collections::VecDeque::new(),
            subs: Vec::new(),
            full_subs: Vec::new(),
        }));
        // Pre-existing web history must replay to web non-live, never to full/live.
        crate::session::push_frame(&bus, serde_json::json!({"type":"response","id":"old-1","command":"get_state","success":true}));
        let web_rx = subscribe_bus(&bus, false, false);
        let live_web_rx = subscribe_bus(&bus, false, true);
        let full_rx = subscribe_bus(&bus, true, true);
        assert!(web_rx.try_recv().is_ok(), "default web SSE replays history");
        assert!(live_web_rx.try_recv().is_err(), "?live=1 web SSE skips history");
        assert!(full_rx.try_recv().is_err(), "full native SSE never replays web-format history");

        // Non-dialog setStatus & widget round-trip losslessly for full subs while web record_to_json drops them.
        let raw_ui = serde_json::json!({"type":"extension_ui_request","id":"u1","method":"setStatus","statusKey":"k","statusText":"hi"});
        let req = UiRequest::from_value(&raw_ui).unwrap();
        crate::session::push_full_frame(&bus, crate::session::full_ui_request_json(&req));
        let got = full_rx.try_recv().unwrap();
        let back = UiRequest::from_value(&got).unwrap();
        assert_eq!(back, req);
        assert!(crate::session::record_to_json(&pi_protocol::record::Record::ExtensionUi(req)).is_none(), "web projection still skips status chips");
    }

    use super::*;
    use crate::config::random_hex;

    fn write_fake_pi(dir: &Path, state_file: &Path) -> PathBuf {
        let script_path = dir.join("fake-pi");
        let log_path = dir.join("argv.log");
        let script = r#"#!/bin/sh
printf '%s\n' "$@" > __LOG__
while IFS= read -r line; do
  case "$line" in
    *get_available_models*) printf '%s\n' '{"type":"response","command":"get_available_models","success":true,"data":{"models":[{"id":"m1","name":"Model One","provider":"fake"},{"id":"m2","name":"Model Two","provider":"fake"}]}}' ;;
    *set_model*)
      case "$line" in
        *bad*) printf '%s\n' '{"type":"response","command":"set_model","success":false,"error":"bad model refused"}' ;;
        *) printf '%s\n' '{"type":"response","command":"set_model","success":true,"data":{"id":"m2","name":"Model Two","provider":"fake"}}' ;;
      esac ;;
    *get_state*) printf '%s\n' '{"type":"response","command":"get_state","success":true,"data":{"model":{"id":"m1","name":"Model One","provider":"fake"},"isStreaming":false,"sessionFile":"__SF__"}}' ;;
    *get_messages*) printf '%s\n' '{"type":"response","command":"get_messages","success":true,"data":{"messages":[{"role":"user","content":"rpc-tail-hello"}]}}' ;;
    *prompt*) printf '%s\n' '{"type":"response","command":"prompt","success":true}' ;;
  esac
done
"#
        .replace("__LOG__", &log_path.to_string_lossy())
        .replace("__SF__", &state_file.to_string_lossy());
        fs::write(&script_path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        script_path
    }

    fn write_session_jsonl(path: &Path, prefix: &str, count: usize, cwd: &Path) {
        if let Some(par) = path.parent() { fs::create_dir_all(par).unwrap(); }
        let mut s = format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{prefix}\",\"cwd\":\"{}\"}}\n", cwd.display());
        for i in 0..count {
            s.push_str(&format!("{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":\"{prefix}-{i}\"}}}}\n"));
        }
        fs::write(path, s).unwrap();
    }

    fn http_one(addr: std::net::SocketAddr, method: &str, path: &str, extra_hdr: &str, body: &str) -> (u16, String, String) {
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra_hdr}\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        let txt = String::from_utf8_lossy(&out).into_owned();
        let code = txt.split_whitespace().nth(1).and_then(|x| x.parse().ok()).unwrap_or(0);
        let (head, body_s) = txt.split_once("\r\n\r\n").unwrap_or(("", ""));
        (code, body_s.to_owned(), head.to_owned())
    }

    fn make_cfg(root: &Path, ws: &Path, script: &Path, extra: &[&str]) -> ServerConfig {
        let mut args: Vec<String> = vec![
            "--bind".into(), "127.0.0.1".into(), "--port".into(), "0".into(),
            "--workspace".into(), ws.to_string_lossy().into_owned(),
            "--state-dir".into(), root.join("state").to_string_lossy().into_owned(),
            "--pi-bin".into(), script.to_string_lossy().into_owned(),
        ];
        for e in extra { args.push((*e).to_string()); }
        ServerConfig::from_args(&args, None).unwrap().unwrap()
    }

    #[test]
    fn full_live_sse_streams_native_frames_over_tcp_without_web_replay() {
        use std::io::{BufRead, BufReader, Write};
        let root = std::env::temp_dir().join(format!("pi-srv-sse-{}", random_hex(6)));
        let ws = root.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let script = write_fake_pi(&root, &ws.join("s.jsonl"));
        let cfg = make_cfg(&root, &ws, &script, &[]);
        let tok = cfg.token.clone();
        let handle = start(cfg).unwrap();
        let addr = handle.local_addr;

        let (st, body, _) = http_one(addr, "POST", "/api/sessions", &format!("Authorization: Bearer {tok}\r\n"), "{}");
        assert_eq!(st, 200, "spawn session: {body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        let sid = v["sessionId"].as_str().unwrap().to_owned();
        let session = handle.state.registry.get(&sid).unwrap();

        // Open full live SSE socket and read headers.
        let mut stream = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        let req = format!(
            "GET /api/sessions/{sid}/events?live=1&full=1 HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {tok}\r\nConnection: keep-alive\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut status_line = String::new();
        reader.read_line(&mut status_line).unwrap();
        assert!(status_line.contains("200"), "SSE headers: {status_line}");
        loop {
            let mut h = String::new();
            reader.read_line(&mut h).unwrap();
            if h == "\r\n" || h == "\n" { break; }
        }

        // Give server a moment to register subscriber after writing headers (already registered before headers).
        // Push a web-only frame (must NOT reach full subscriber) and a native setStatus frame (must reach).
        push_frame(&session.bus, json!({"type":"response","id":"web-only-1","command":"get_state","success":true}));
        let raw_ui = json!({"type":"extension_ui_request","id":"u-sse","method":"setStatus","statusKey":"sk","statusText":"native-status"});
        let req_ui = pi_protocol::ui::UiRequest::from_value(&raw_ui).unwrap();
        crate::session::push_full_frame(&session.bus, crate::session::full_ui_request_json(&req_ui));

        let mut received = String::new();
        // Read lines until native-status frame arrives (must be first data frame, no web-only replay).
        loop {
            let mut l = String::new();
            reader.read_line(&mut l).unwrap();
            received.push_str(&l);
            if l.contains("native-status") { break; }
        }
        assert!(!received.contains("web-only-1"), "full SSE must not receive web-only push_frame: {received}");
        assert!(received.contains("statusKey") && received.contains("native-status"));

        drop(reader);
        drop(stream);
        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn selfhost_security_confinement_allowlist_pagination_models_and_idle_reap() {
        let root = std::env::temp_dir().join(format!("pi-srv-int-{}", random_hex(6)));
        let ws = root.join("ws");
        let outside_ws = root.join("outside-ws");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside_ws).unwrap();

        // Bootstrap config once to create session_root, then place session files inside it.
        let dummy_script = root.join("dummy");
        fs::write(&dummy_script, "#!/bin/sh\nexit 0\n").unwrap();
        let cfg_probe = make_cfg(&root, &ws, &dummy_script, &[]);
        let sroot = fs::canonicalize(cfg_probe.session_root()).unwrap();
        let f_a = sroot.join("sess-a.jsonl");
        let f_b = sroot.join("sess-b.jsonl");
        write_session_jsonl(&f_a, "a", 60, &ws);
        write_session_jsonl(&f_b, "b", 5, &ws);

        let outside_jsonl = ws.join("outside.jsonl");
        write_session_jsonl(&outside_jsonl, "out", 5, &ws);

        let script = write_fake_pi(&root, &f_a);
        let cfg = make_cfg(&root, &ws, &script, &["--max-sessions", "1"]);
        let tok = cfg.token.clone();
        let handle = start(cfg).unwrap();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], handle.port()));
        let cookie = format!("Cookie: pw_token={tok}\r\n");

        assert_eq!(http_one(addr, "GET", "/api/health", "", "").0, 200);
        assert_eq!(http_one(addr, "GET", "/api/health", "Host: evil.com\r\n", "").0, 403, "evil Host rejected");
        assert_eq!(http_one(addr, "POST", "/api/sessions", &format!("{cookie}Origin: https://evil.com\r\n"), "{}").0, 403, "evil Origin POST rejected");
        assert_eq!(http_one(addr, "GET", "/api/overview", "", "").0, 401);
        assert_eq!(http_one(addr, "GET", &format!("/api/overview?token={tok}"), "", "").0, 401, "query token disabled");

        let (s_login, _, hdr_login) = http_one(addr, "POST", "/api/login", "X-Forwarded-Proto: https\r\n", &format!("{{\"token\":\"{tok}\"}}"));
        assert_eq!(s_login, 200);
        assert!(hdr_login.contains("HttpOnly") && hdr_login.contains("SameSite=Strict") && hdr_login.contains("Secure"), "cookie headers: {hdr_login}");

        // Workspace confinement: /etc or outside dir rejected with 403.
        assert_eq!(http_one(addr, "POST", "/api/sessions", &cookie, &format!("{{\"cwd\":\"{}\"}}", outside_ws.display())).0, 403, "cwd outside workspace refused");
        assert_eq!(http_one(addr, "POST", "/api/sessions", &cookie, "{\"cwd\":\"/etc\"}").0, 403);
        // sessionPath outside server session root refused 403.
        assert_eq!(http_one(addr, "POST", "/api/sessions", &cookie, &format!("{{\"cwd\":\"{}\",\"sessionPath\":\"{}\"}}", ws.display(), outside_jsonl.display())).0, 403);

        // Spawn inside workspace session root.
        let (s_c1, b_c1, _) = http_one(addr, "POST", "/api/sessions", &cookie, &format!("{{\"cwd\":\"{}\",\"sessionPath\":\"{}\"}}", ws.display(), f_a.display()));
        assert_eq!(s_c1, 200, "spawn body={b_c1}");
        let v1: Value = serde_json::from_str(&b_c1).unwrap();
        let sid1 = v1["sessionId"].as_str().unwrap().to_owned();

        // Dedupe returns same sessionId reused=true.
        let (_, b_c2, _) = http_one(addr, "POST", "/api/sessions", &cookie, &format!("{{\"cwd\":\"{}\",\"sessionPath\":\"{}\"}}", ws.display(), f_a.display()));
        let v2: Value = serde_json::from_str(&b_c2).unwrap();
        assert_eq!(v2["sessionId"], sid1);
        assert_eq!(v2["reused"], true);

        // max-sessions=1: different sessionPath refused 429.
        let (s_cap, b_cap, _) = http_one(addr, "POST", "/api/sessions", &cookie, &format!("{{\"cwd\":\"{}\",\"sessionPath\":\"{}\"}}", ws.display(), f_b.display()));
        assert_eq!(s_cap, 429, "max sessions cap enforced: {b_cap}");

        // Command allowlist refuses bare & wrapped Bash RPC and never executes touch marker.
        let marker = root.join("SHOULD_NEVER_TOUCH");
        let bash_wrapped = format!("{{\"command\":{{\"type\":\"bash\",\"command\":\"touch {}\"}}}}", marker.display());
        let bash_bare = format!("{{\"type\":\"bash\",\"command\":\"touch {}\"}}", marker.display());
        assert_eq!(http_one(addr, "POST", &format!("/api/sessions/{sid1}/command"), &cookie, &bash_wrapped).0, 403);
        assert_eq!(http_one(addr, "POST", &format!("/api/sessions/{sid1}/command"), &cookie, &bash_bare).0, 403);
        assert!(!marker.exists(), "Bash RPC never executed on server");
        assert_eq!(http_one(addr, "POST", &format!("/api/sessions/{sid1}/command"), &cookie, r#"{"command":{"type":"prompt","message":"hi"}}"#).0, 200, "Prompt allowed");

        // Disk pagination page1 & page2 contiguous.
        let (_, pg1, _) = http_one(addr, "GET", &format!("/api/sessions/{sid1}/messages?limit=20"), &cookie, "");
        let pj1: Value = serde_json::from_str(&pg1).unwrap();
        assert_eq!(pj1["messages"].as_array().unwrap().len(), 20);
        assert_eq!(pj1["hasMore"], true);
        assert_eq!(pj1["messages"][0]["content"], "a-40");
        assert_eq!(pj1["messages"].as_array().unwrap().last().unwrap()["content"], "a-59");

        // ?rpc=1 returns HTTP messages + busy + model without SSE.
        let (_, rpt, _) = http_one(addr, "GET", &format!("/api/sessions/{sid1}/messages?rpc=1&limit=30"), &cookie, "");
        let rv: Value = serde_json::from_str(&rpt).unwrap();
        assert_eq!(rv["messages"][0]["content"], "rpc-tail-hello");
        assert!(rv.get("busy").and_then(Value::as_bool).is_some());
        assert!(rv.get("model").is_some());

        // Models & set-model over pure HTTP.
        let (sm, bm, _) = http_one(addr, "GET", &format!("/api/sessions/{sid1}/models"), &cookie, "");
        assert_eq!(sm, 200);
        assert_eq!(serde_json::from_str::<Value>(&bm).unwrap()["models"].as_array().map(Vec::len), Some(2));
        let (ss, bs, _) = http_one(addr, "POST", &format!("/api/sessions/{sid1}/set-model"), &cookie, r#"{"provider":"fake","modelId":"m2"}"#);
        assert_eq!(ss, 200, "set-model body={bs}");
        assert_eq!(serde_json::from_str::<Value>(&bs).unwrap()["model"]["id"], "m2");
        assert_eq!(http_one(addr, "POST", &format!("/api/sessions/{sid1}/set-model"), &cookie, r#"{"provider":"fake","modelId":"bad"}"#).0, 400);

        // Fake child launched with guard + --no-extensions + --session-dir.
        std::thread::sleep(Duration::from_millis(100));
        let argv_log = fs::read_to_string(root.join("argv.log")).unwrap();
        assert!(argv_log.contains("--no-extensions"), "project extensions disabled: {argv_log}");
        assert!(argv_log.contains("--session-dir"), "session dir isolated");
        assert!(argv_log.contains("-e") && argv_log.contains("pi-rune-guard.js"), "guard loaded");

        // Workspace file search within allowed root works and rejects outside cwd.
        fs::write(ws.join("main.rs"), b"fn main(){}").unwrap();
        assert_eq!(http_one(addr, "GET", &format!("/api/files?cwd={}", url_decode(&ws.to_string_lossy())), &cookie, "").0, 200);
        assert_eq!(http_one(addr, "GET", "/api/files?cwd=/etc", &cookie, "").0, 403);

        // Idle reaper reclaims non-busy idle session child.
        if let Some(s) = handle.state.registry.get(&sid1) {
            s.busy.store(false, Ordering::Relaxed);
            s.last_active_ms.store(0, Ordering::Relaxed);
        }
        let reaped = sweep_idle_sessions(&handle.state);
        assert!(reaped >= 1, "idle session reclaimed");
        assert!(handle.state.registry.get(&sid1).is_none(), "session removed from registry after reap");

        handle.stop();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn xff_spoofing_cannot_bypass_rate_limit_and_trusted_proxy_buckets_separate_ips() {
        let root = std::env::temp_dir().join(format!("pi-srv-rl-{}", random_hex(6)));
        let ws = root.join("ws"); fs::create_dir_all(&ws).unwrap();
        let dummy = root.join("fake");
        fs::write(&dummy, "#!/bin/sh\nsleep 30\n").unwrap();

        // A: behind_proxy=false -> XFF headers ignored, 6th wrong attempt locks 127.0.0.1 with 429.
        let cfg_a = make_cfg(&root, &ws, &dummy, &[]);
        let ha = start(cfg_a).unwrap();
        let addr_a = std::net::SocketAddr::from(([127, 0, 0, 1], ha.port()));
        for i in 1..=6 {
            let (code, _, _) = http_one(addr_a, "POST", "/api/login", &format!("X-Forwarded-For: 203.0.113.{i}\r\n"), r#"{"token":"wrong-password"}"#);
            if i <= 5 {
                assert_eq!(code, 401, "attempt {i} returns 401 (XFF spoof cannot rotate buckets): got {code}");
            } else {
                assert_eq!(code, 429, "6th failure locks real peer despite fake XFF: got {code}");
            }
        }
        ha.stop();

        // B: behind_proxy=true -> loopback proxy trusted, distinct XFF buckets tracked separately.
        let root_b = std::env::temp_dir().join(format!("pi-srv-rlb-{}", random_hex(6)));
        let ws_b = root_b.join("ws"); fs::create_dir_all(&ws_b).unwrap();
        let dummy_b = root_b.join("fake");
        fs::write(&dummy_b, "#!/bin/sh\nsleep 30\n").unwrap();
        let cfg_b = make_cfg(&root_b, &ws_b, &dummy_b, &["--behind-proxy"]);
        let hb = start(cfg_b).unwrap();
        let addr_b = std::net::SocketAddr::from(([127, 0, 0, 1], hb.port()));
        for _ in 0..5 {
            assert_eq!(http_one(addr_b, "POST", "/api/login", "X-Forwarded-For: 203.0.113.50\r\n", r#"{"token":"wrong-password"}"#).0, 401);
        }
        // Different client IP behind same proxy still 401 (not 429).
        assert_eq!(http_one(addr_b, "POST", "/api/login", "X-Forwarded-For: 198.51.100.77\r\n", r#"{"token":"wrong-password"}"#).0, 401);
        // 6th failure for 203.0.113.50 -> 429 only for that IP.
        assert_eq!(http_one(addr_b, "POST", "/api/login", "X-Forwarded-For: 203.0.113.50\r\n", r#"{"token":"wrong-password"}"#).0, 429);
        assert_eq!(http_one(addr_b, "POST", "/api/login", "X-Forwarded-For: 198.51.100.77\r\n", r#"{"token":"wrong-password"}"#).0, 401);

        // Login rate-limit rejections feed the Prometheus counter.
        let (mc, mb, _) = http_one(addr_b, "GET", "/metrics", "", "");
        assert_eq!(mc, 200);
        let rl_line = mb.lines().find(|l| l.starts_with("pi_rune_rate_limit_rejections_total ")).unwrap_or("");
        let rl_val: u64 = rl_line.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
        assert!(rl_val >= 1, "rate limit rejection counter wired: {rl_line}");

        hb.stop();
    }

    #[test]
    fn keepalive_pipelining_and_smuggling_guards_work() {
        let root = std::env::temp_dir().join(format!("pi-srv-ka-{}", random_hex(6)));
        let ws = root.join("ws"); fs::create_dir_all(&ws).unwrap();
        let dummy = root.join("fake");
        fs::write(&dummy, "#!/bin/sh\nsleep 30\n").unwrap();
        let cfg = make_cfg(&root, &ws, &dummy, &[]);
        let h = start(cfg).unwrap();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], h.port()));

        // 1. Two pipelined requests on ONE TCP socket -> two 200 responses cleanly framed.
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let two = format!(
            "GET /api/health HTTP/1.1\r\nHost: {addr}\r\nConnection: keep-alive\r\n\r\nGET /api/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        );
        s.write_all(two.as_bytes()).unwrap();
        let mut reader = std::io::BufReader::new(s);
        for idx in 0..2 {
            let mut status_line = String::new();
            std::io::BufRead::read_line(&mut reader, &mut status_line).unwrap();
            assert!(status_line.contains("200 OK"), "response {idx} status: {status_line}");
            let mut cl = 0usize;
            loop {
                let mut line = String::new();
                std::io::BufRead::read_line(&mut reader, &mut line).unwrap();
                if line == "\r\n" || line.is_empty() { break; }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    cl = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0u8; cl];
            std::io::Read::read_exact(&mut reader, &mut body).unwrap();
            assert!(String::from_utf8_lossy(&body).contains("pi-rune-server"));
        }

        // 2. Duplicate Content-Length -> 400; Transfer-Encoding -> 400.
        let dup = format!("POST /api/login HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 2\r\nContent-Length: 3\r\nConnection: close\r\n\r\n{{}}");
        assert_eq!(http_one_raw(addr, dup.as_bytes()), 400);
        let te = format!("POST /api/login HTTP/1.1\r\nHost: {addr}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n0\r\n\r\n");
        assert_eq!(http_one_raw(addr, te.as_bytes()), 400);

        h.stop();
        let _ = fs::remove_dir_all(&root);
    }

    fn http_one_raw(addr: std::net::SocketAddr, raw: &[u8]) -> u16 {
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(raw).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        String::from_utf8_lossy(&out).split_whitespace().nth(1).and_then(|x| x.parse().ok()).unwrap_or(0)
    }

    fn bearer(tok: &str) -> String {
        format!("Authorization: Bearer {tok}\r\n")
    }

    fn mint_token(addr: std::net::SocketAddr, master: &str, body: &str) -> (u16, Value) {
        let (code, text, _) = http_one(addr, "POST", "/api/admin/tokens", &bearer(master), body);
        (code, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    #[test]
    fn metrics_auth_decision_loopback_vs_remote_admin() {
        let lo_v4: IpAddr = "127.0.0.1".parse().unwrap();
        let lo_v6: IpAddr = "::1".parse().unwrap();
        let remote: IpAddr = "203.0.113.9".parse().unwrap();
        assert_eq!(metrics_access_decision(lo_v4, false, false), Ok(()));
        assert_eq!(metrics_access_decision(lo_v6, false, false), Ok(()));
        assert_eq!(metrics_access_decision(remote, false, false), Err(401));
        assert_eq!(metrics_access_decision(remote, true, false), Err(403));
        assert_eq!(metrics_access_decision(remote, true, true), Ok(()));
    }

    #[test]
    fn multi_token_mint_list_revoke_and_token_file_security() {
        use crate::tokens::hash_token;

        let root = std::env::temp_dir().join(format!("pi-srv-tok-{}", random_hex(6)));
        let ws = root.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let dummy = root.join("fake");
        fs::write(&dummy, "#!/bin/sh\nsleep 30\n").unwrap();
        let cfg = make_cfg(&root, &ws, &dummy, &[]);
        let master = cfg.token.clone();
        let h = start(cfg).unwrap();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], h.port()));

        assert_eq!(http_one(addr, "GET", "/api/admin/tokens", "", "").0, 401);
        assert_eq!(http_one(addr, "POST", "/api/admin/reload", "", "{}").0, 401);

        let (code, full_v) = mint_token(addr, &master, r#"{"name":"full-a","scope":"full"}"#);
        assert_eq!(code, 200, "mint full: {full_v}");
        let full_plain = full_v["token"].as_str().unwrap().to_owned();
        let full_id = full_v["id"].as_str().unwrap().to_owned();

        let (code, ro_v) = mint_token(addr, &master, r#"{"name":"ro-a","scope":"read_only"}"#);
        assert_eq!(code, 200);
        assert_eq!(ro_v["scope"], "readonly", "read_only alias normalized");
        let ro_plain = ro_v["token"].as_str().unwrap().to_owned();
        let ro_id = ro_v["id"].as_str().unwrap().to_owned();

        let (code, adm_v) = mint_token(addr, &master, r#"{"name":"adm","scope":"admin"}"#);
        assert_eq!(code, 200);
        let adm_plain = adm_v["token"].as_str().unwrap().to_owned();

        assert_eq!(http_one(addr, "GET", "/api/admin/tokens", &bearer(&full_plain), "").0, 403);
        assert_eq!(http_one(addr, "GET", "/api/admin/tokens", &bearer(&ro_plain), "").0, 403);
        assert_eq!(http_one(addr, "POST", "/api/admin/tokens", &bearer(&full_plain), r#"{"name":"x","scope":"full"}"#).0, 403);
        assert_eq!(http_one(addr, "POST", "/api/admin/reload", &bearer(&full_plain), "{}").0, 403);
        assert_eq!(http_one(addr, "POST", "/api/admin/reload", &bearer(&ro_plain), "{}").0, 403);

        let (ls, list_body, _) = http_one(addr, "GET", "/api/admin/tokens", &bearer(&adm_plain), "");
        assert_eq!(ls, 200);
        let list_v: Value = serde_json::from_str(&list_body).unwrap();
        let arr = list_v.as_array().expect("token list is a JSON array");
        assert_eq!(arr.len(), 3);
        for item in arr {
            assert!(item.get("token").is_none() && item.get("token_hash").is_none(), "metadata only: {item}");
            for k in ["id", "name", "scope", "workspaces", "created_at"] {
                assert!(item.get(k).is_some(), "missing {k}");
            }
        }
        for secret in [&full_plain, &ro_plain, &adm_plain] {
            assert!(!list_body.contains(secret), "list never leaks plaintext");
        }
        assert!(!list_body.contains(&hash_token(&full_plain)), "list never leaks hashes");

        let disk = fs::read_to_string(h.state.tokens.path()).unwrap();
        assert!(!disk.contains(&full_plain) && !disk.contains(&ro_plain));
        assert!(disk.contains(&hash_token(&full_plain)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(h.state.tokens.path()).unwrap().permissions().mode() & 0o777, 0o600);
        }

        // Newly minted plaintext works immediately; full cannot admin.
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&full_plain), "").0, 200);
        assert_eq!(http_one(addr, "POST", "/api/sessions", &bearer(&full_plain), r#"{"cwd":"/etc"}"#).0, 403);

        // Revoke via DELETE with secondary admin token: only target loses access.
        assert_eq!(http_one(addr, "DELETE", &format!("/api/admin/tokens/{full_id}"), &bearer(&adm_plain), "").0, 200);
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&full_plain), "").0, 401);
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&ro_plain), "").0, 200);
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&master), "").0, 200);

        // Revoke via POST alias with master.
        assert_eq!(http_one(addr, "POST", "/api/admin/tokens/revoke", &bearer(&master), &format!(r#"{{"id":"{ro_id}"}}"#)).0, 200);
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&ro_plain), "").0, 401);
        assert_eq!(http_one(addr, "DELETE", "/api/admin/tokens/nonexistent", &bearer(&master), "").0, 404);
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&master), "").0, 200);

        h.stop();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn readonly_and_workspace_scoped_tokens_enforced_everywhere() {
        let root = std::env::temp_dir().join(format!("pi-srv-sc-{}", random_hex(6)));
        let ws_root = root.join("ws-root");
        let proj_a = ws_root.join("proj-a");
        let proj_b = ws_root.join("proj-b");
        let outside = root.join("outside");
        for d in [&proj_a, &proj_b, &outside] { fs::create_dir_all(d).unwrap(); }

        let dummy_for_cfg = root.join("dummy-cfg");
        fs::write(&dummy_for_cfg, "#!/bin/sh\nexit 0\n").unwrap();
        let cfg0 = make_cfg(&root, &ws_root, &dummy_for_cfg, &[]);
        let sroot = fs::canonicalize(cfg0.session_root()).unwrap();
        let f_a = sroot.join("a.jsonl");
        write_session_jsonl(&f_a, "pa", 5, &proj_a);
        let script = write_fake_pi(&root, &f_a);
        let cfg = make_cfg(&root, &ws_root, &script, &[]);
        let master = cfg.token.clone();
        let h = start(cfg).unwrap();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], h.port()));
        let mh = bearer(&master);

        let (_, b_a, _) = http_one(addr, "POST", "/api/sessions", &mh, &format!("{{\"cwd\":\"{}\",\"sessionPath\":\"{}\"}}", proj_a.display(), f_a.display()));
        let sid_a = serde_json::from_str::<Value>(&b_a).unwrap()["sessionId"].as_str().unwrap().to_owned();
        let (_, b_b, _) = http_one(addr, "POST", "/api/sessions", &mh, &format!("{{\"cwd\":\"{}\"}}", proj_b.display()));
        let sid_b = serde_json::from_str::<Value>(&b_b).unwrap()["sessionId"].as_str().unwrap().to_owned();

        let (_, ro_v) = mint_token(addr, &master, r#"{"name":"ro","scope":"readonly"}"#);
        let ro = ro_v["token"].as_str().unwrap().to_owned();
        let rh = bearer(&ro);

        assert_eq!(http_one(addr, "GET", "/api/overview", &rh, "").0, 200);
        assert_eq!(http_one(addr, "GET", &format!("/api/sessions/{sid_a}/messages"), &rh, "").0, 200);
        assert_eq!(http_one(addr, "GET", &format!("/api/sessions/{sid_a}/messages?rpc=1"), &rh, "").0, 200);
        assert_eq!(http_one(addr, "GET", &format!("/api/sessions/{sid_a}/models"), &rh, "").0, 200);

        let ro_id = ro_v["id"].as_str().unwrap();
        let ro_forbidden: Vec<(&str, String, String)> = vec![
            ("POST", "/api/sessions".into(), r#"{"cwd":"/tmp"}"#.into()),
            ("POST", "/api/sessions".into(), format!(r#"{{"cwd":"{}"}}"#, proj_a.display())),
            ("POST", format!("/api/sessions/{sid_a}/command"), r#"{"command":{"type":"prompt","message":"hi"}}"#.into()),
            ("POST", format!("/api/sessions/{sid_a}/command"), r#"{"command":{"type":"bash","command":"id"}}"#.into()),
            ("POST", format!("/api/sessions/{sid_a}/reply"), r#"{"id":"x","confirmed":true}"#.into()),
            ("POST", format!("/api/sessions/{sid_a}/set-model"), r#"{"provider":"fake","modelId":"m2"}"#.into()),
            ("POST", format!("/api/sessions/{sid_a}/close"), "{}".into()),
            ("GET", "/api/admin/tokens".into(), String::new()),
            ("POST", "/api/admin/tokens".into(), r#"{"name":"x","scope":"full"}"#.into()),
            ("DELETE", format!("/api/admin/tokens/{ro_id}"), String::new()),
            ("POST", "/api/admin/reload".into(), "{}".into()),
            ("GET", format!("/api/files?cwd={}", proj_a.to_string_lossy()), String::new()),
        ];
        for (m, p, body) in ro_forbidden {
            assert_eq!(http_one(addr, m, &p, &rh, &body).0, 403, "readonly must get 403 on {m} {p}");
        }

        // Workspace-scoped full token: confined to proj_a for create, :id routes and overview.
        let (_, ws_v) = mint_token(addr, &master, &format!(r#"{{"name":"wa","scope":"full","workspaces":["{}"]}}"#, proj_a.display()));
        let wt = ws_v["token"].as_str().unwrap().to_owned();
        let wh = bearer(&wt);

        // Default cwd resolves inside allowed workspace when allowed root differs from primary root.
        let (sc, sb, _) = http_one(addr, "POST", "/api/sessions", &wh, "{}");
        assert_eq!(sc, 200, "restricted default cwd spawn: {sb}");
        assert_eq!(http_one(addr, "POST", "/api/sessions", &wh, &format!(r#"{{"cwd":"{}"}}"#, proj_a.display())).0, 200);
        assert_eq!(http_one(addr, "POST", "/api/sessions", &wh, &format!(r#"{{"cwd":"{}"}}"#, proj_b.display())).0, 403);
        assert_eq!(http_one(addr, "POST", "/api/sessions", &wh, &format!(r#"{{"cwd":"{}"}}"#, outside.display())).0, 403);

        assert_eq!(http_one(addr, "GET", &format!("/api/sessions/{sid_a}/messages"), &wh, "").0, 200);
        assert_eq!(http_one(addr, "GET", &format!("/api/sessions/{sid_a}/models"), &wh, "").0, 200);
        assert_eq!(http_one(addr, "GET", &format!("/api/sessions/{sid_b}/messages"), &wh, "").0, 403);
        assert_eq!(http_one(addr, "GET", &format!("/api/sessions/{sid_b}/models"), &wh, "").0, 403);
        assert_eq!(http_one(addr, "GET", &format!("/api/sessions/{sid_b}/events"), &wh, "").0, 403);
        assert_eq!(http_one(addr, "POST", &format!("/api/sessions/{sid_b}/command"), &wh, r#"{"command":{"type":"prompt","message":"x"}}"#).0, 403);
        assert_eq!(http_one(addr, "POST", &format!("/api/sessions/{sid_b}/reply"), &wh, r#"{"id":"q","confirmed":true}"#).0, 403);
        assert_eq!(http_one(addr, "POST", &format!("/api/sessions/{sid_b}/set-model"), &wh, r#"{"provider":"fake","modelId":"m2"}"#).0, 403);
        assert_eq!(http_one(addr, "POST", &format!("/api/sessions/{sid_b}/close"), &wh, "{}").0, 403);
        assert!(h.state.registry.get(&sid_b).is_some(), "cross-workspace close blocked");

        let (_, ov_b, _) = http_one(addr, "GET", "/api/overview", &wh, "");
        let ov: Value = serde_json::from_str(&ov_b).unwrap();
        let ids: Vec<&str> = ov["sessions"].as_array().unwrap().iter().filter_map(|s| s["id"].as_str()).collect();
        assert!(ids.contains(&sid_a.as_str()) && !ids.contains(&sid_b.as_str()), "overview sessions filtered: {ids:?}");
        let visible_ws: Vec<&str> = ov["workspaces"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert_eq!(visible_ws, vec![fs::canonicalize(&proj_a).unwrap().to_string_lossy().as_ref()]);
        assert_eq!(http_one(addr, "GET", &format!("/api/files?cwd={}", proj_b.to_string_lossy()), &wh, "").0, 403);

        // Token workspace roots outside server roots cannot be minted.
        let (bad_ws_code, _) = mint_token(addr, &master, &format!(r#"{{"name":"bad","scope":"full","workspaces":["{}"]}}"#, outside.display()));
        assert_eq!(bad_ws_code, 400);
        let (bad_root_code, _) = mint_token(addr, &master, r#"{"name":"bad2","scope":"full","workspaces":["/etc"]}"#);
        assert_eq!(bad_root_code, 400);

        h.stop();
        let _ = fs::remove_dir_all(&root);
    }

    fn query_encode(s: &str) -> String {
        let mut out = String::new();
        for b in s.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    fn get_file_content(addr: std::net::SocketAddr, query: &str, hdr: &str) -> (u16, Value) {
        let (code, body, _) = http_one(addr, "GET", &format!("/api/file-content?{query}"), hdr, "");
        let v = serde_json::from_str(&body).unwrap_or(Value::Null);
        (code, v)
    }

    #[test]
    fn symbol_defs_endpoint_finds_definitions_and_enforces_jail_and_scopes() {
        let root = std::env::temp_dir().join(format!("pi-srv-sym-{}", random_hex(6)));
        let ws = root.join("ws");
        let outside = root.join("outside");
        fs::create_dir_all(ws.join("app")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(ws.join("app").join("svc.py"), "# def comment_fake(x):\ndef force_offline_appr_service(x):\n    return x\nforce_offline_appr_service(2)\n").unwrap();
        fs::write(outside.join("secret.py"), "def force_offline_appr_service():\n    pass\n").unwrap();

        let dummy = root.join("fake");
        fs::write(&dummy, "#!/bin/sh\nexit 0\n").unwrap();
        let cfg = make_cfg(&root, &ws, &dummy, &[]);
        let master = cfg.token.clone();
        let h = start(cfg).unwrap();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], h.port()));
        let (_, minted) = mint_token(addr, &master, r#"{"name":"ro-sym","scope":"readonly"}"#);
        let ro_tok = minted["token"].as_str().expect("minted token string").to_owned();
        let rh = bearer(&ro_tok);
        let ws_q = query_encode(&fs::canonicalize(&ws).unwrap().to_string_lossy());

        let (code, body, _) = http_one(addr, "GET", &format!("/api/symbol-defs?names=force_offline_appr_service&cwd={ws_q}"), &rh, "");
        assert_eq!(code, 200, "readonly token allowed on symbol-defs: {body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        let hits = v["symbols"]["force_offline_appr_service"].as_array().unwrap();
        assert_eq!(hits.len(), 1, "definition matched, call and comment excluded: {v}");
        assert_eq!(hits[0]["path"], "app/svc.py");
        assert_eq!(hits[0]["line"], 2);

        // cwd outside allowed workspaces rejected.
        let out_q = query_encode(&outside.to_string_lossy());
        let (c_out, _, _) = http_one(addr, "GET", &format!("/api/symbol-defs?names=force_offline_appr_service&cwd={out_q}"), &rh, "");
        assert_eq!(c_out, 403, "outside cwd must be refused");

        // Missing names -> 400; invalid names filtered.
        let (c_bad, _, _) = http_one(addr, "GET", "/api/symbol-defs", &rh, "");
        assert_eq!(c_bad, 400);
        let (c_bad2, _, _) = http_one(addr, "GET", "/api/symbol-defs?names=a%3B%20rm", &rh, "");
        assert_eq!(c_bad2, 400, "invalid symbol characters filtered out");

        // Unauthenticated -> 401.
        let (c_unauth, _, _) = http_one(addr, "GET", &format!("/api/symbol-defs?names=force_offline_appr_service&cwd={ws_q}"), "", "");
        assert_eq!(c_unauth, 401);

        drop(h);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn file_content_endpoint_reads_text_and_enforces_jail() {
        let root = std::env::temp_dir().join(format!("pi-srv-fc-{}", random_hex(6)));
        let ws = root.join("ws");
        let outside = root.join("outside");
        fs::create_dir_all(ws.join("sub")).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let text = "fn main() { println!(\"hi\"); }\n";
        fs::write(ws.join("hello.txt"), text).unwrap();
        let rel_text = "hello relative 世界";
        fs::write(ws.join("sub").join("rel.txt"), rel_text).unwrap();
        fs::write(ws.join("my file.txt"), "space ok").unwrap();
        fs::write(outside.join("secret.txt"), "outside-secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("secret.txt"), ws.join("escape.txt")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(ws.join("hello.txt"), ws.join("inside-link.txt")).unwrap();

        // 512 KiB cap cutting mid-character: 524286 'a's then 3-byte '中' then 3-byte '文' plus tail.
        let cap = 512 * 1024;
        let mut big_bytes = vec![b'a'; cap - 2];
        big_bytes.extend_from_slice("中文".as_bytes());
        big_bytes.extend_from_slice(&[b'b'; 100]);
        fs::write(ws.join("big.txt"), &big_bytes).unwrap();
        fs::write(ws.join("exact.txt"), vec![b'x'; cap]).unwrap();

        let mut bin = b"binary prefix ".to_vec();
        bin.push(0);
        bin.extend_from_slice(&[0xff, 0xfe, 1, 2, 3]);
        fs::write(ws.join("blob.bin"), &bin).unwrap();

        let dummy = root.join("fake");
        fs::write(&dummy, "#!/bin/sh\nexit 0\n").unwrap();
        let cfg = make_cfg(&root, &ws, &dummy, &[]);
        let master = cfg.token.clone();
        let h = start(cfg).unwrap();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], h.port()));
        let mh = bearer(&master);
        let canon_ws = fs::canonicalize(&ws).unwrap();
        let canon_hello = fs::canonicalize(ws.join("hello.txt")).unwrap();

        // Unauthenticated / invalid credentials -> 401.
        assert_eq!(get_file_content(addr, &format!("path={}", query_encode(&canon_hello.to_string_lossy())), "").0, 401);
        assert_eq!(get_file_content(addr, &format!("path={}", query_encode(&canon_hello.to_string_lossy())), &bearer("wrong-token")).0, 401);

        // Valid absolute path -> exact content/metadata.
        let (code, v) = get_file_content(addr, &format!("path={}", query_encode(&canon_hello.to_string_lossy())), &mh);
        assert_eq!(code, 200, "body={v}");
        assert_eq!(v["content"], text);
        assert_eq!(v["size"], text.len() as u64);
        assert_eq!(v["truncated"], false);
        assert_eq!(v["binary"], false);
        assert_eq!(v["path"], canon_hello.to_string_lossy().as_ref());
        assert_eq!(v["rel"], "hello.txt");
        assert!(v["mtimeMs"].as_u64().unwrap_or(0) > 0);

        // Cookie auth also works.
        let (cc, _) = get_file_content(addr, &format!("path={}", query_encode(&canon_hello.to_string_lossy())), &format!("Cookie: pw_token={master}\r\n"));
        assert_eq!(cc, 200);

        // Relative path resolved against cwd param (with URL-encoded space too).
        let (rc, rv) = get_file_content(addr, &format!("path=sub/rel.txt&cwd={}", query_encode(&ws.to_string_lossy())), &mh);
        assert_eq!(rc, 200, "rel body={rv}");
        assert_eq!(rv["content"], rel_text);
        assert_eq!(rv["rel"], "sub/rel.txt");
        let (_, sv) = get_file_content(addr, &format!("path={}&cwd={}", query_encode("my file.txt"), query_encode(&ws.to_string_lossy())), &mh);
        assert_eq!(sv["content"], "space ok");
        // Relative path without cwd resolves against first allowed workspace.
        let (dc, dv) = get_file_content(addr, "path=hello.txt", &mh);
        assert_eq!(dc, 200);
        assert_eq!(dv["content"], text);

        // Out-of-workspace targets, symlink escape, and disallowed cwd -> 403.
        assert_eq!(get_file_content(addr, "path=/etc/passwd", &mh).0, 403);
        assert_eq!(get_file_content(addr, &format!("path=../outside/secret.txt&cwd={}", query_encode(&ws.to_string_lossy())), &mh).0, 403);
        assert_eq!(get_file_content(addr, &format!("path={}", query_encode(&outside.join("secret.txt").to_string_lossy())), &mh).0, 403);
        assert_eq!(get_file_content(addr, &format!("path=hello.txt&cwd={}", query_encode(&outside.to_string_lossy())), &mh).0, 403);
        #[cfg(unix)]
        {
            assert_eq!(get_file_content(addr, &format!("path={}", query_encode(&canon_ws.join("escape.txt").to_string_lossy())), &mh).0, 403, "symlink escaping workspace -> 403");
            assert_eq!(get_file_content(addr, &format!("path={}", query_encode(&canon_ws.join("inside-link.txt").to_string_lossy())), &mh).0, 200, "symlink inside workspace stays allowed");
        }

        // Nonexistent file -> 404; directory -> 400; missing path -> 400.
        let (nc, nv) = get_file_content(addr, &format!("path={}", query_encode(&canon_ws.join("does-not-exist.txt").to_string_lossy())), &mh);
        assert_eq!(nc, 404);
        assert!(nv["error"].is_string());
        assert_eq!(get_file_content(addr, &format!("path={}", query_encode(&canon_ws.join("sub").to_string_lossy())), &mh).0, 400);
        assert_eq!(get_file_content(addr, "", &mh).0, 400);

        // Truncation at 512 KiB with clean UTF-8 boundary.
        let (bc, bv) = get_file_content(addr, &format!("path={}", query_encode(&canon_ws.join("big.txt").to_string_lossy())), &mh);
        assert_eq!(bc, 200);
        assert_eq!(bv["truncated"], true);
        assert_eq!(bv["binary"], false);
        assert_eq!(bv["size"], big_bytes.len() as u64);
        let content = bv["content"].as_str().unwrap();
        assert!(content.len() <= 512 * 1024, "content bytes {} <= cap", content.len());
        assert_eq!(content.len(), cap - 2, "incomplete trailing UTF-8 char trimmed without replacement char");
        assert!(content.bytes().all(|b| b == b'a'));

        // Exactly 512 KiB is not truncated.
        let (_, ev) = get_file_content(addr, &format!("path={}", query_encode(&canon_ws.join("exact.txt").to_string_lossy())), &mh);
        assert_eq!(ev["truncated"], false);
        assert_eq!(ev["content"].as_str().map(str::len), Some(cap));

        // Binary detection via NUL byte.
        let (xb, xv) = get_file_content(addr, &format!("path={}", query_encode(&canon_ws.join("blob.bin").to_string_lossy())), &mh);
        assert_eq!(xb, 200);
        assert_eq!(xv["binary"], true);
        assert!(xv["content"].is_null());
        assert_eq!(xv["size"], bin.len() as u64);
        assert_eq!(xv["truncated"], false);

        h.stop();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn file_content_scoped_tokens_and_workspace_confinement() {
        let root = std::env::temp_dir().join(format!("pi-srv-fcs-{}", random_hex(6)));
        let ws_root = root.join("ws-root");
        let proj_a = ws_root.join("proj-a");
        let proj_b = ws_root.join("proj-b");
        for d in [&proj_a, &proj_b] { fs::create_dir_all(d).unwrap(); }
        fs::write(proj_a.join("a.txt"), "alpha-content").unwrap();
        fs::write(proj_b.join("b.txt"), "beta-content").unwrap();

        let dummy = root.join("fake");
        fs::write(&dummy, "#!/bin/sh\nexit 0\n").unwrap();
        let cfg = make_cfg(&root, &ws_root, &dummy, &[]);
        let master = cfg.token.clone();
        let h = start(cfg).unwrap();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], h.port()));

        let a_abs = fs::canonicalize(proj_a.join("a.txt")).unwrap().to_string_lossy().into_owned();
        let b_abs = fs::canonicalize(proj_b.join("b.txt")).unwrap().to_string_lossy().into_owned();

        // Workspace-scoped readonly token: allowed in proj_a, denied in proj_b (also a server workspace).
        let (mc, ro_v) = mint_token(addr, &master, &format!(r#"{{"name":"ro-a","scope":"readonly","workspaces":["{}"]}}"#, proj_a.display()));
        assert_eq!(mc, 200, "mint scoped readonly: {ro_v}");
        let rh = bearer(ro_v["token"].as_str().unwrap());
        let (rc, rv) = get_file_content(addr, &format!("path={}", query_encode(&a_abs)), &rh);
        assert_eq!(rc, 200, "readonly scoped inside token root: {rv}");
        assert_eq!(rv["content"], "alpha-content");
        // Relative path default cwd falls back to principal's first allowed workspace (proj_a, not ws_root).
        let (rrc, rrv) = get_file_content(addr, "path=a.txt", &rh);
        assert_eq!(rrc, 200);
        assert_eq!(rrv["content"], "alpha-content");
        assert_eq!(get_file_content(addr, &format!("path={}", query_encode(&b_abs)), &rh).0, 403);
        assert_eq!(get_file_content(addr, &format!("path=b.txt&cwd={}", query_encode(&proj_b.to_string_lossy())), &rh).0, 403);
        // Symlink inside token root pointing into sibling workspace root also escapes token jail.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(proj_b.join("b.txt"), proj_a.join("link-to-b.txt")).unwrap();
            assert_eq!(get_file_content(addr, &format!("path={}", query_encode(&proj_a.join("link-to-b.txt").to_string_lossy())), &rh).0, 403);
        }

        // Unscoped readonly token can read inside effective workspaces.
        let (_, ro_all_v) = mint_token(addr, &master, r#"{"name":"ro-all","scope":"readonly"}"#);
        let ro_all_h = bearer(ro_all_v["token"].as_str().unwrap());
        assert_eq!(get_file_content(addr, &format!("path={}", query_encode(&b_abs)), &ro_all_h).0, 200);

        // full / admin scoped tokens can also read within their roots.
        let (_, full_v) = mint_token(addr, &master, &format!(r#"{{"name":"f-a","scope":"full","workspaces":["{}"]}}"#, proj_a.display()));
        let fh = bearer(full_v["token"].as_str().unwrap());
        assert_eq!(get_file_content(addr, &format!("path={}", query_encode(&a_abs)), &fh).0, 200);
        assert_eq!(get_file_content(addr, &format!("path={}", query_encode(&b_abs)), &fh).0, 403);

        let (_, adm_v) = mint_token(addr, &master, r#"{"name":"adm","scope":"admin"}"#);
        assert_eq!(get_file_content(addr, &format!("path={}", query_encode(&a_abs)), &bearer(adm_v["token"].as_str().unwrap())).0, 200);

        h.stop();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn metrics_loopback_exposition_counters_and_slot_gauge_return_to_zero() {
        let root = std::env::temp_dir().join(format!("pi-srv-met-{}", random_hex(6)));
        let ws = root.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let script = write_fake_pi(&root, &ws.join("s.jsonl"));
        let cfg = make_cfg(&root, &ws, &script, &[]);
        let master = cfg.token.clone();
        let h = start(cfg).unwrap();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], h.port()));

        let (code, body, head) = http_one(addr, "GET", "/metrics", "", "");
        assert_eq!(code, 200, "loopback unauth metrics 200");
        assert!(head.to_ascii_lowercase().contains("content-type: text/plain; version=0.0.4; charset=utf-8"), "headers: {head}");
        for name in [
            "pi_rune_sessions_active",
            "pi_rune_sessions_created_total",
            "pi_rune_http_requests_total",
            "pi_rune_login_failures_total",
            "pi_rune_rate_limit_rejections_total",
            "pi_rune_http_connections_current",
            "pi_rune_sse_connections_current",
            "pi_rune_child_rss_bytes",
            "pi_rune_tokens_configured",
        ] {
            assert!(body.contains(&format!("# TYPE {name} ")), "missing TYPE for {name}: {body}");
            assert!(body.contains(&format!("# HELP {name} ")), "missing HELP for {name}");
        }
        assert!(body.ends_with('\n'));
        assert!(!body.contains(&master), "tokens never in metrics");

        assert_eq!(http_one(addr, "POST", "/api/login", "", r#"{"token":"definitely-wrong"}"#).0, 401);
        let (sc, sb, _) = http_one(addr, "POST", "/api/sessions", &bearer(&master), &format!(r#"{{"cwd":"{}"}}"#, ws.display()));
        assert_eq!(sc, 200, "spawn: {sb}");
        let _ = mint_token(addr, &master, r#"{"name":"m1","scope":"readonly"}"#);

        let (mc, mbody, _) = http_one(addr, "GET", "/api/metrics", "", "");
        assert_eq!(mc, 200, "/api/metrics alias");
        let metric_val = |name: &str| -> u64 {
            mbody.lines().find_map(|l| l.strip_prefix(&format!("{name} "))).and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0)
        };
        assert!(metric_val("pi_rune_sessions_active") >= 1);
        assert!(metric_val("pi_rune_sessions_created_total") >= 1);
        assert!(metric_val("pi_rune_login_failures_total") >= 1);
        assert_eq!(metric_val("pi_rune_tokens_configured"), 1);
        assert_eq!(metric_val("pi_rune_sse_connections_current"), 0);
        #[cfg(target_os = "linux")]
        assert!(metric_val("pi_rune_child_rss_bytes") > 0, "Linux /proc VmRSS sum for live pi child");
        // During a scrape its own connection occupies 1 slot; once requests finish RAII returns to 0.
        assert!(metric_val("pi_rune_http_connections_current") <= 1);
        let mut idle = false;
        for _ in 0..50 {
            if h.state.active_http.load(Ordering::SeqCst) == 0 {
                idle = true;
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
        assert!(idle, "connection slot gauge returns to 0 after requests");

        h.stop();
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    fn control_call(sock: &Path, raw: &str) -> Value {
        use std::os::unix::net::UnixStream;
        let mut s = UnixStream::connect(sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(4))).unwrap();
        let payload = if raw.ends_with('\n') { raw.to_owned() } else { format!("{raw}\n") };
        s.write_all(payload.as_bytes()).unwrap();
        let mut reader = std::io::BufReader::new(s);
        let mut line = String::new();
        std::io::BufRead::read_line(&mut reader, &mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad control response {line:?}: {e}"))
    }

    #[cfg(unix)]
    #[test]
    fn unix_control_socket_hot_reload_and_add_workspace_without_restart() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("pi-srv-ctl-{}", random_hex(6)));
        let ws = root.join("ws");
        let extra = root.join("extra-ws");
        let extra2 = root.join("extra-ws-2");
        for d in [&ws, &extra, &extra2] { fs::create_dir_all(d).unwrap(); }
        let script = write_fake_pi(&root, &ws.join("s.jsonl"));
        let cfg = make_cfg(&root, &ws, &script, &[]);
        let master = cfg.token.clone();
        let state_dir = cfg.state_dir.clone();
        let h = start(cfg).unwrap();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], h.port()));
        let sock = state_dir.join("control.sock");
        assert!(sock.exists(), "control socket bound before start returns");
        assert_eq!(fs::metadata(&sock).unwrap().permissions().mode() & 0o777, 0o600);

        // External tokens.json edit + reload_tokens authenticates immediately without restart.
        let ext_tok = format!("ext-token-{}", random_hex(16));
        let ext_hash = crate::tokens::hash_token(&ext_tok);
        let tokens_path = state_dir.join("tokens.json");
        fs::write(&tokens_path, json!([{
            "id": "ext01", "name": "external", "token_hash": ext_hash, "scope": "full", "workspaces": [], "created_at": 100
        }]).to_string()).unwrap();
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&ext_tok), "").0, 401, "not active until reload");
        let r = control_call(&sock, r#"{"cmd":"reload_tokens"}"#);
        assert_eq!(r["ok"], true, "reload resp: {r}");
        assert_eq!(r["count"], 1);
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&ext_tok), "").0, 200);

        // Malformed JSON and invalid entry keep previous valid tokens; socket survives bad requests.
        fs::write(&tokens_path, b"{not json").unwrap();
        let r_bad = control_call(&sock, r#"{"cmd":"reload_tokens"}"#);
        assert_eq!(r_bad["ok"], false);
        assert!(r_bad.get("error").is_some());
        assert_eq!(control_call(&sock, "this is not json").get("ok"), Some(&Value::Bool(false)));
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&ext_tok), "").0, 200, "bad reload keeps prior tokens");
        fs::write(&tokens_path, r#"[{"id":"x","token_hash":"short","scope":"full"}]"#).unwrap();
        assert_eq!(control_call(&sock, r#"{"cmd":"reload_tokens"}"#)["ok"], false);
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&ext_tok), "").0, 200);

        // Missing file reload clears secondary tokens cleanly.
        fs::remove_file(&tokens_path).unwrap();
        let r0 = control_call(&sock, r#"{"cmd":"reload_tokens"}"#);
        assert_eq!(r0, json!({ "ok": true, "count": 0 }));
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&ext_tok), "").0, 401);
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&master), "").0, 200);

        // add_workspace rejects nonexistent / non-dir, persists valid dir, and cwd checks use it.
        assert_eq!(control_call(&sock, r#"{"cmd":"add_workspace","path":"/definitely/not/existing/xyz"}"#)["ok"], false);
        let plain_file = root.join("a-file");
        fs::write(&plain_file, b"x").unwrap();
        assert_eq!(control_call(&sock, &format!(r#"{{"cmd":"add_workspace","path":"{}"}}"#, plain_file.display()))["ok"], false);

        assert_eq!(http_one(addr, "POST", "/api/sessions", &bearer(&master), &format!(r#"{{"cwd":"{}"}}"#, extra.display())).0, 403, "extra not allowed before add");
        let added = control_call(&sock, &format!(r#"{{"cmd":"add_workspace","path":"{}"}}"#, extra.display()));
        assert_eq!(added["ok"], true, "add workspace: {added}");
        let canon_extra = fs::canonicalize(&extra).unwrap();
        assert!(added["workspaces"].as_array().unwrap().iter().any(|p| p.as_str() == canon_extra.to_str()));
        let canon_ws = fs::canonicalize(&ws).unwrap();
        assert!(added["workspaces"].as_array().unwrap().iter().any(|p| p.as_str() == canon_ws.to_str()));

        let ew_path = state_dir.join("extra-workspaces.json");
        let ew_raw = fs::read_to_string(&ew_path).unwrap();
        assert!(ew_raw.contains(canon_extra.to_str().unwrap()));
        assert_eq!(fs::metadata(&ew_path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(control::initial_extra_workspaces(&state_dir).contains(&canon_extra), "startup loader reads persisted extras");
        assert_eq!(http_one(addr, "POST", "/api/sessions", &bearer(&master), &format!(r#"{{"cwd":"{}"}}"#, extra.display())).0, 200, "extra cwd accepted after add");

        // Token workspace inside newly added workspace is accepted by admin mint.
        let (ws_mint_code, _) = mint_token(addr, &master, &format!(r#"{{"name":"ew","scope":"full","workspaces":["{}"]}}"#, extra.display()));
        assert_eq!(ws_mint_code, 200);

        // HTTP admin reload reloads both extra-workspaces.json and tokens.json; originals never removed.
        let http_tok = format!("http-reloaded-{}", random_hex(16));
        fs::write(&ew_path, json!([extra2.to_string_lossy()]).to_string()).unwrap();
        fs::write(&tokens_path, json!([{
            "id": "http1", "name": "via-http", "token_hash": crate::tokens::hash_token(&http_tok), "scope": "readonly"
        }]).to_string()).unwrap();
        let (rc, rb, _) = http_one(addr, "POST", "/api/admin/reload", &bearer(&master), "{}");
        assert_eq!(rc, 200);
        let rv: Value = serde_json::from_str(&rb).unwrap();
        assert_eq!(rv["ok"], true, "http reload: {rv}");
        assert_eq!(rv["count"], 1);
        assert_eq!(http_one(addr, "GET", "/api/overview", &bearer(&http_tok), "").0, 200);
        assert_eq!(http_one(addr, "POST", "/api/sessions", &bearer(&master), &format!(r#"{{"cwd":"{}"}}"#, extra2.display())).0, 200);
        assert_eq!(http_one(addr, "POST", "/api/sessions", &bearer(&master), &format!(r#"{{"cwd":"{}"}}"#, ws.display())).0, 200, "original --workspace retained");

        h.stop();
        assert!(!sock.exists(), "socket cleaned up on shutdown");
        let _ = fs::remove_dir_all(&root);
    }
}
