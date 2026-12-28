//! Private loopback IPC bridge between plugin VMs (UI thread) and pi subprocess extensions (`-e`).
//!
//! Security model:
//! - Binds ONLY `127.0.0.1` on an OS-assigned random port (`0`); never exposed to LAN.
//! - Requires `Authorization: Bearer <64-hex token>` on every request (token generated per app run,
//!   injected into spawned local `pi` subprocess env only — never written to config files).
//! - JSON bodies capped at 1 MiB; concurrent HTTP connection threads capped at 32; read/write timeouts
//!   bound stalled clients. Plugin VMs (`Rc`, `!Send`) are never touched from bridge threads: bridge
//!   threads push `BridgeJob` into a bounded queue and wait on an mpsc reply channel; the UI thread
//!   drains jobs during `script_plugins::poll` and sends results back.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, RwLock, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_QUEUE: usize = 128;
const MAX_CONNECTIONS: usize = 32;

pub enum BridgeJob {
    ToolExec {
        id: u64,
        plugin_id: String,
        full_name: String,
        args: Value,
        meta: Value,
        deadline: Instant,
        reply: mpsc::Sender<Value>,
    },
    Guard {
        id: u64,
        call: Value,
        deadline: Instant,
        reply: mpsc::Sender<Value>,
    },
}

struct BridgeShared {
    token: String,
    queue: Mutex<VecDeque<BridgeJob>>,
    tools_manifest: RwLock<Value>,
    fail_closed_on_error: AtomicBool,
    active_conns: AtomicUsize,
    stopped: AtomicBool,
}

struct BridgeHandle {
    addr: String,
    token: String,
}

fn global() -> &'static BridgeShared {
    static SHARED: OnceLock<BridgeShared> = OnceLock::new();
    SHARED.get_or_init(|| {
        let token = crate::remote_web::random_token();
        BridgeShared {
            token,
            queue: Mutex::new(VecDeque::new()),
            tools_manifest: RwLock::new(json!({ "epoch": 1, "tools": [], "guardActive": false, "failClosedOnError": false })),
            fail_closed_on_error: AtomicBool::new(false),
            active_conns: AtomicUsize::new(0),
            stopped: AtomicBool::new(false),
        }
    })
}

fn handle() -> &'static BridgeHandle {
    static HANDLE: OnceLock<BridgeHandle> = OnceLock::new();
    HANDLE.get_or_init(|| {
        let s = global();
        let listener = match TcpListener::bind("127.0.0.1:0") {
            Ok(l) => l,
            Err(e) => {
                eprintln!("[plugin-bridge] failed to bind 127.0.0.1:0: {e}");
                return BridgeHandle { addr: String::new(), token: String::new() };
            }
        };
        let local = match listener.local_addr() {
            Ok(a) => a,
            Err(e) => {
                eprintln!("[plugin-bridge] local_addr failed: {e}");
                return BridgeHandle { addr: String::new(), token: String::new() };
            }
        };
        if listener.set_nonblocking(true).is_err() {
            return BridgeHandle { addr: String::new(), token: String::new() };
        }
        let shared: &'static BridgeShared = s;
        let spawned = std::thread::Builder::new()
            .name("pi-plugin-bridge".into())
            .stack_size(512 * 1024)
            .spawn(move || accept_loop(listener, shared));
        if spawned.is_err() {
            return BridgeHandle { addr: String::new(), token: String::new() };
        }
        BridgeHandle { addr: format!("http://{local}"), token: s.token.clone() }
    })
    // Note: `BridgeShared` lives in a process-wide OnceLock and never drops.
}

/// Returns `(base_url, token)` for injecting into local `pi` subprocess env.
pub fn launch_info() -> (String, String) {
    let h = handle();
    (h.addr.clone(), h.token.clone())
}

/// Publishes the current authorised tool list + guard flags for `GET /bridge/tools`.
pub fn publish_tool_manifest(manifest: Value) {
    let fc = manifest.get("failClosedOnError").and_then(Value::as_bool).unwrap_or(false);
    let s = global();
    s.fail_closed_on_error.store(fc, Ordering::Relaxed);
    if let Ok(mut w) = s.tools_manifest.write() {
        *w = manifest;
    }
}

pub fn current_manifest() -> Value {
    global().tools_manifest.read().map(|r| r.clone()).unwrap_or_else(|_| json!({ "epoch": 1, "tools": [] }))
}

/// UI thread: pops up to `max_jobs` unexpired jobs from the bridge queue.
pub fn drain_jobs(max_jobs: usize) -> Vec<BridgeJob> {
    let now = Instant::now();
    let mut out = Vec::new();
    if let Ok(mut q) = global().queue.lock() {
        while out.len() < max_jobs {
            let Some(job) = q.pop_front() else { break };
            let expired = match &job {
                BridgeJob::ToolExec { deadline, .. } | BridgeJob::Guard { deadline, .. } => *deadline <= now,
            };
            if expired {
                continue; // dropping `job` drops its `reply` sender -> waiter gets Disconnected
            }
            out.push(job);
        }
    }
    out
}

fn accept_loop(listener: TcpListener, shared: &'static BridgeShared) {
    while !shared.stopped.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if !peer.ip().is_loopback() {
                    drop(stream);
                    continue;
                }
                if shared.active_conns.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
                    drop(stream);
                    continue;
                }
                shared.active_conns.fetch_add(1, Ordering::Relaxed);
                let _ = std::thread::Builder::new().name("pi-plugin-bridge-conn".into()).stack_size(256 * 1024).spawn(move || {
                    handle_connection(stream, shared);
                    shared.active_conns.fetch_sub(1, Ordering::Relaxed);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn handle_connection(stream: TcpStream, shared: &BridgeShared) {
    let mut stream = stream;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(10))).ok();
    let Ok(cloned) = stream.try_clone() else { return };
    let mut reader = BufReader::new(cloned);

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || request_line.len() > 8 * 1024 || request_line.is_empty() {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();

    let mut content_length = 0usize;
    let mut auth_ok = false;
    for _ in 0..64 {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line.len() > 8 * 1024 {
            return write_response(&mut stream, 400, &json!({ "error": "bad headers" }));
        }
        if line == "\r\n" || line == "\n" || line.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim();
            if kl == "content-length" {
                content_length = vt.parse::<usize>().unwrap_or(usize::MAX);
            } else if kl == "authorization" {
                auth_ok = vt == format!("Bearer {}", shared.token);
            }
        }
    }
    if !auth_ok {
        return write_response(&mut stream, 401, &json!({ "error": "unauthorized" }));
    }
    if content_length > MAX_BODY_BYTES {
        return write_response(&mut stream, 413, &json!({ "error": "body too large" }));
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body).is_err() {
        return write_response(&mut stream, 400, &json!({ "error": "incomplete body" }));
    }

    let base_path = path.split('?').next().unwrap_or("");
    match (method.as_str(), base_path) {
        ("GET", "/bridge/tools") => {
            let m = shared.tools_manifest.read().map(|r| r.clone()).unwrap_or_else(|_| json!({ "tools": [] }));
            write_response(&mut stream, 200, &m);
        }
        ("POST", "/bridge/tool-exec") => {
            let Ok(v) = serde_json::from_slice::<Value>(&body) else {
                return write_response(&mut stream, 400, &json!({ "error": "invalid json" }));
            };
            let plugin_id = v.get("pluginId").and_then(Value::as_str).unwrap_or("").to_owned();
            let full_name = v.get("fullName").and_then(Value::as_str).unwrap_or("").to_owned();
            if plugin_id.is_empty() || full_name.is_empty() {
                return write_response(&mut stream, 400, &json!({ "error": "pluginId and fullName required" }));
            }
            let timeout_ms = v.get("timeoutMs").and_then(Value::as_u64).unwrap_or(30_000).clamp(1_000, 130_000);
            let (tx, rx) = mpsc::channel();
            let id = NEXT_JOB_ID.fetch_add(1, Ordering::Relaxed);
            let job = BridgeJob::ToolExec {
                id,
                plugin_id,
                full_name,
                args: v.get("args").cloned().unwrap_or(Value::Null),
                meta: v.get("meta").cloned().unwrap_or(Value::Null),
                deadline: Instant::now() + Duration::from_millis(timeout_ms),
                reply: tx,
            };
            if !enqueue(job) {
                return write_response(&mut stream, 503, &json!({ "ok": false, "error": "bridge queue full" }));
            }
            match rx.recv_timeout(Duration::from_millis(timeout_ms + 300)) {
                Ok(val) => write_response(&mut stream, 200, &val),
                Err(_) => write_response(&mut stream, 200, &json!({ "ok": false, "error": "plugin tool execution timed out" })),
            }
        }
        ("POST", "/bridge/tool-guard") => {
            let Ok(v) = serde_json::from_slice::<Value>(&body) else {
                return write_response(&mut stream, 400, &json!({ "error": "invalid json" }));
            };
            let call = v.get("call").cloned().unwrap_or(v);
            let (tx, rx) = mpsc::channel();
            let id = NEXT_JOB_ID.fetch_add(1, Ordering::Relaxed);
            let job = BridgeJob::Guard {
                id,
                call,
                deadline: Instant::now() + Duration::from_millis(550),
                reply: tx,
            };
            if !enqueue(job) {
                if shared.fail_closed_on_error.load(Ordering::Relaxed) {
                    return write_response(&mut stream, 200, &json!({ "block": true, "reason": "guard queue full (fail-closed)" }));
                }
                return write_response(&mut stream, 200, &json!({}));
            }
            match rx.recv_timeout(Duration::from_millis(600)) {
                Ok(val) => write_response(&mut stream, 200, &val),
                Err(_) => {
                    if shared.fail_closed_on_error.load(Ordering::Relaxed) {
                        write_response(&mut stream, 200, &json!({ "block": true, "reason": "guard timed out (fail-closed)" }))
                    } else {
                        write_response(&mut stream, 200, &json!({}))
                    }
                }
            }
        }
        _ => write_response(&mut stream, 404, &json!({ "error": "not found" })),
    }
}

static NEXT_JOB_ID: AtomicU64 = AtomicU64::new(1);

fn enqueue(job: BridgeJob) -> bool {
    if let Ok(mut q) = global().queue.lock() {
        if q.len() >= MAX_QUEUE {
            return false;
        }
        q.push_back(job);
        true
    } else {
        false
    }
}

fn write_response(stream: &mut TcpStream, status: u16, body: &Value) {
    let text = body.to_string();
    let reason = match status {
        200 => "OK", 400 => "Bad Request", 401 => "Unauthorized", 403 => "Forbidden",
        404 => "Not Found", 413 => "Payload Too Large", 503 => "Service Unavailable", _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n",
        text.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(text.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;

    fn raw_http(addr: &str, method: &str, path: &str, token: &str, body: &str) -> (u16, String) {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut r = BufReader::new(s);
        let mut status = String::new();
        r.read_line(&mut status).unwrap();
        let code = status.split_whitespace().nth(1).and_then(|x| x.parse::<u16>().ok()).unwrap_or(0);
        let mut clen = 0usize;
        loop {
            let mut l = String::new();
            r.read_line(&mut l).unwrap();
            if l == "\r\n" || l.is_empty() { break; }
            if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") { clen = v.trim().parse().unwrap_or(0); }
        }
        let mut b = vec![0u8; clen];
        r.read_exact(&mut b).unwrap();
        (code, String::from_utf8_lossy(&b).into_owned())
    }

    #[test]
    fn bridge_server_enforces_token_and_roundtrips_jobs() {
        let (addr, token) = launch_info();
        assert!(addr.starts_with("http://127.0.0.1:") && token.len() >= 32);
        let host = addr.trim_start_matches("http://");
        let bad = raw_http(host, "GET", "/bridge/tools", "wrong-token", "");
        assert_eq!(bad.0, 401, "wrong token refused");

        publish_tool_manifest(json!({ "epoch": 7, "tools": [{ "fullName": "p__t1" }], "guardActive": true }));
        let ok = raw_http(host, "GET", "/bridge/tools", &token, "");
        assert_eq!(ok.0, 200);
        assert!(ok.1.contains("p__t1") && ok.1.contains("\"epoch\":7"));

        // Tool exec roundtrip: spawn an HTTP client and answer from a simulated UI drain loop.
        let host_c = host.to_owned();
        let tok_c = token.clone();
        let client = std::thread::spawn(move || {
            raw_http(&host_c, "POST", "/bridge/tool-exec", &tok_c, r#"{"pluginId":"p","fullName":"p__t1","args":{"x":42},"timeoutMs":3000}"#)
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut answered = false;
        while Instant::now() < deadline && !answered {
            for job in drain_jobs(4) {
                if let BridgeJob::ToolExec { args, reply, .. } = job {
                    assert_eq!(args.get("x").and_then(Value::as_u64), Some(42));
                    reply.send(json!({ "ok": true, "result": "hello-42" })).ok();
                    answered = true;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let (code, body) = client.join().unwrap();
        assert_eq!(code, 200);
        assert!(body.contains("hello-42"), "bridge roundtrip body: {body}");
    }
}
