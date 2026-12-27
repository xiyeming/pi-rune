use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use pi_protocol::command::Command;
use pi_protocol::ui::UiResponse;
use serde_json::{Value, json};

use crate::auth::{ClientIpResolver, LoginLimiter, authorized, constant_time_eq};
use crate::config::{ServerConfig, compute_badge, ensure_private_dir, random_hex, write_private_file, WEB_CSS, WEB_HTML, WEB_JS};
use crate::jsonl::{read_jsonl_messages_page, recent_session_files};
use crate::session::{
    SessionRegistry, http_models_json, http_set_model, http_tail_json, parse_web_command_body, push_frame, spawn_session,
};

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
    pub stop: Arc<AtomicBool>,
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

    let token_now = cfg.token.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let ip_resolver = ClientIpResolver { behind_proxy: cfg.behind_proxy, trusted_proxies: cfg.trusted_proxies.clone() };
    let idle_secs = cfg.idle_timeout_secs;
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
        stop: Arc::clone(&stop),
    });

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
                        let _ = thread::Builder::new().name("pi-srv-conn".into()).spawn(move || {
                            struct Guard(Arc<AppState>);
                            impl Drop for Guard {
                                fn drop(&mut self) { self.0.active_http.fetch_sub(1, Ordering::SeqCst); }
                            }
                            let _g = Guard(Arc::clone(&app));
                            handle_conn(stream, peer.ip(), app);
                        });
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
    if req.path == "/api/login" && req.method == "POST" {
        let now = Instant::now();
        let client_ip = state.ip_resolver.resolve(peer_ip, &req.headers);
        if let Some(rem) = state.login_guard.lock_remaining(client_ip, now) {
            write_response(stream, 429, "application/json; charset=utf-8", b"{\"error\":\"too many login attempts\"}", keep, &[("Retry-After".into(), rem.to_string())]);
            return false;
        }
        let tok_expected = state.token.lock().map(|t| t.clone()).unwrap_or_default();
        let ok = serde_json::from_slice::<Value>(&req.body).ok()
            .and_then(|v| v.get("token").and_then(Value::as_str).map(str::to_owned))
            .map(|t| constant_time_eq(t.as_bytes(), tok_expected.as_bytes()))
            .unwrap_or(false);
        if ok {
            state.login_guard.clear(client_ip, now);
            audit(state, client_ip, "login_success");
            let secure = req.headers.get("x-forwarded-proto").map(|v| v.eq_ignore_ascii_case("https")).unwrap_or(false);
            let mut cookie = format!("pw_token={tok_expected}; Path=/; HttpOnly; SameSite=Strict; Max-Age=604800");
            if secure { cookie.push_str("; Secure"); }
            write_response(stream, 200, "application/json", b"{\"ok\":true}", keep, &[("Set-Cookie".into(), cookie)]);
        } else {
            let locked = state.login_guard.record_failure(client_ip, now);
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

    let tok_now = state.token.lock().map(|t| t.clone()).unwrap_or_default();
    if !authorized(&req.headers, &tok_now) {
        write_json(stream, 401, keep, json!({ "error": "unauthorized" }));
        return false;
    }

    if req.path == "/api/logout" && req.method == "POST" {
        write_response(stream, 200, "application/json", b"{\"ok\":true}", keep, &[("Set-Cookie".into(), "pw_token=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0".into())]);
        return false;
    }
    if req.path == "/api/overview" && req.method == "GET" {
        let limit = query_param(&req.query, "recent").and_then(|s| s.parse::<usize>().ok()).unwrap_or(80).min(300);
        let recent = recent_cached(state, limit);
        write_json(stream, 200, keep, json!({
            "defaultCwd": state.cfg.workspaces.first().map(|p| p.to_string_lossy()).unwrap_or_default(),
            "sessions": state.registry.summaries(),
            "recentFiles": recent,
            "activeDesktop": Value::Null,
            "badge": state.badge,
            "workspaces": state.cfg.workspaces.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        }));
        return false;
    }
    if req.path == "/api/files" && req.method == "GET" {
        let cwd_param = query_param(&req.query, "cwd").map(PathBuf::from).unwrap_or_else(|| state.cfg.workspaces[0].clone());
        let q = query_param(&req.query, "q").unwrap_or_default();
        let Some(canon_root) = crate::session::canonical_in_workspaces(&cwd_param, &state.cfg.workspaces) else {
            write_json(stream, 403, keep, json!({ "error": "cwd outside allowed workspaces" }));
            return false;
        };
        let files = search_workspace_files(state, &canon_root, &q, 40);
        write_json(stream, 200, keep, json!({ "files": files }));
        return false;
    }
    if req.path == "/api/sessions" && req.method == "POST" {
        let body = serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
        let cwd = body.get("cwd").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| state.cfg.workspaces[0].clone());
        let resume = body.get("sessionPath").and_then(Value::as_str).map(str::to_owned);
        match spawn_session(&state.cfg, &state.registry, cwd, resume) {
            Ok((s, reused)) => {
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
                handle_sse(stream, &session, state);
                return true;
            }
            _ => write_json(stream, 404, keep, json!({ "error": "not found" })),
        }
        return false;
    }

    write_json(stream, 404, keep, json!({ "error": "not found" }));
    false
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

fn handle_sse(stream: &mut TcpStream, session: &Arc<crate::session::WebSession>, state: &Arc<AppState>) {
    // Per-session SSE connection cap (prevents fd/thread exhaustion via infinite SSE opens).
    let subs_count = session.sse_subs.fetch_add(1, Ordering::SeqCst);
    if subs_count >= state.cfg.max_sessions.saturating_mul(16).max(16) as u64 {
        session.sse_subs.fetch_sub(1, Ordering::SeqCst);
        write_json(stream, 429, false, json!({ "error": "too many SSE subscribers" }));
        return;
    }
    struct SseGuard<'a>(&'a std::sync::atomic::AtomicU64);
    impl Drop for SseGuard<'_> {
        fn drop(&mut self) { self.0.fetch_sub(1, Ordering::SeqCst); }
    }
    let _sg = SseGuard(&session.sse_subs);

    let (tx, rx) = mpsc::channel();
    if let Ok(mut b) = session.bus.lock() {
        for item in &b.history {
            let _ = tx.send(item.clone());
        }
        b.subs.push(tx);
    }
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nX-Accel-Buffering: no\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: keep-alive\r\n\r\n";
    if stream.write_all(head.as_bytes()).is_err() { return; }
    let _ = stream.flush();
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    if let Ok(mut sup) = session.sup.lock() {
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
}
