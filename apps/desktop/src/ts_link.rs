//! Tailscale private high-speed link integration.
//!
//! Why this is much faster than public tunnels for phone <-> own PC: WireGuard P2P traffic goes
//! directly between phone and PC after NAT traversal (no third-party public relay in the common path),
//! with built-in encryption and fixed Tailscale IPs / MagicDNS names. Optional `tailscale serve`
//! exposes a fixed `https://<device>.<tailnet>.ts.net` URL with an automatic Let's Encrypt certificate
//! that proxies to `http://127.0.0.1:<port>` — reachable ONLY inside your tailnet, even when pi-rune's
//! remote server binds `127.0.0.1`.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TsStatus {
    pub installed: bool,
    pub running: bool,
    pub needs_login: bool,
    pub daemon_down: bool,
    pub ip: Option<String>,
    pub dns_name: Option<String>,
    pub serve_https_base: Option<String>,
    pub note: String,
}

#[cfg(test)]
static TEST_BIN_OVERRIDE: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

#[cfg(test)]
pub fn set_test_binary(p: Option<PathBuf>) {
    if let Ok(mut g) = TEST_BIN_OVERRIDE.get_or_init(|| Mutex::new(None)).lock() {
        *g = p;
    }
    clear_cache();
}

fn binary_path() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(over) = TEST_BIN_OVERRIDE.get()
        && let Ok(g) = over.lock()
            && let Some(p) = g.clone() {
                return Some(p);
            }
    let exe_name = format!("tailscale{}", std::env::consts::EXE_SUFFIX);
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let cand = dir.join(&exe_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    let mut fallbacks: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "linux")]
    {
        fallbacks.push(PathBuf::from("/usr/bin/tailscale"));
        fallbacks.push(PathBuf::from("/usr/local/bin/tailscale"));
    }
    #[cfg(target_os = "macos")]
    {
        fallbacks.push(PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale"));
        fallbacks.push(PathBuf::from("/usr/local/bin/tailscale"));
        fallbacks.push(PathBuf::from("/opt/homebrew/bin/tailscale"));
    }
    #[cfg(windows)]
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        fallbacks.push(PathBuf::from(pf).join("Tailscale").join("tailscale.exe"));
    }
    fallbacks.into_iter().find(|p| p.is_file())
}

/// Bounded runner that ALWAYS returns captured stdout/stderr even if it had to kill on timeout.
fn run_ts_raw(bin: &Path, args: &[&str], max_ms: u64) -> Result<(bool, String, String), String> {
    use std::io::Read;
    use std::sync::atomic::{AtomicBool, Ordering};
    let mut cmd = Command::new(bin);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Detach process group so a killed `tailscale up` never leaves child processes holding our pipes open.
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| format!("启动 tailscale 失败: {e}"))?;
    let out_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let err_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let out_done = Arc::new(AtomicBool::new(false));
    let err_done = Arc::new(AtomicBool::new(false));

    if let Some(mut out) = child.stdout.take() {
        let b = Arc::clone(&out_buf);
        let d = Arc::clone(&out_done);
        std::thread::spawn(move || {
            let mut tmp = [0u8; 8192];
            while let Ok(n) = out.read(&mut tmp) {
                if n == 0 { break; }
                if let Ok(mut g) = b.lock() { g.extend_from_slice(&tmp[..n]); }
            }
            d.store(true, Ordering::Relaxed);
        });
    }
    if let Some(mut err) = child.stderr.take() {
        let b = Arc::clone(&err_buf);
        let d = Arc::clone(&err_done);
        std::thread::spawn(move || {
            let mut tmp = [0u8; 8192];
            while let Ok(n) = err.read(&mut tmp) {
                if n == 0 { break; }
                if let Ok(mut g) = b.lock() { g.extend_from_slice(&tmp[..n]); }
            }
            d.store(true, Ordering::Relaxed);
        });
    }

    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                // Give pipe readers a brief bounded moment to flush remaining bytes.
                let drain_start = Instant::now();
                while !(out_done.load(Ordering::Relaxed) && err_done.load(Ordering::Relaxed)) {
                    if drain_start.elapsed() > Duration::from_millis(250) { break; }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let o = String::from_utf8_lossy(&out_buf.lock().map(|g| g.clone()).unwrap_or_default()).into_owned();
                let e = String::from_utf8_lossy(&err_buf.lock().map(|g| g.clone()).unwrap_or_default()).into_owned();
                return Ok((st.success(), o, e));
            }
            Ok(None) => {
                if start.elapsed() >= Duration::from_millis(max_ms) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("tailscale 状态异常: {e}"));
            }
        }
    }
    // Kill whole process group on Unix so `tailscale up` children don't linger holding pipes.
    #[cfg(unix)]
    {
        let _ = Command::new("kill").args(["-9", &format!("-{}", child.id())]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    let _ = child.kill();
    let _ = child.wait();
    std::thread::sleep(Duration::from_millis(60));
    let o = String::from_utf8_lossy(&out_buf.lock().map(|g| g.clone()).unwrap_or_default()).into_owned();
    let e = String::from_utf8_lossy(&err_buf.lock().map(|g| g.clone()).unwrap_or_default()).into_owned();
    Ok((false, o, e))
}

pub fn parse_ts_status_json(v: &Value) -> (bool, bool, Option<String>, Option<String>, bool) {
    let backend = v.get("BackendState").and_then(Value::as_str).unwrap_or("");
    let running = backend == "Running";
    let needs_login = backend == "NeedsLogin";
    let daemon_down = backend.is_empty() && v.is_null();
    let mut ip = None;
    if let Some(arr) = v.get("Self").and_then(|s| s.get("TailscaleIPs")).and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str()
                && !s.contains(':') && (s.starts_with("100.") || !s.is_empty()) {
                    ip = Some(s.to_owned());
                    break;
                }
        }
    }
    let dns = v.get("Self").and_then(|s| s.get("DNSName")).and_then(Value::as_str).map(|s| s.trim_end_matches('.').to_owned()).filter(|s| !s.is_empty());
    (running, needs_login, ip, dns, daemon_down)
}

/// Recursively checks whether Tailscale serve JSON `Web` config proxies to local `port`.
pub fn serve_maps_local_port(v: &Value, port: u16) -> bool {
    fn string_has_port(s: &str, port: u16) -> bool {
        for host in ["127.0.0.1:", "localhost:", "[::1]:"] {
            let mut rest = s;
            while let Some(idx) = rest.find(host) {
                let after = &rest[idx + host.len()..];
                let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
                if digits.parse::<u16>().ok() == Some(port) {
                    return true;
                }
                rest = &after[after.len().min(1)..];
            }
        }
        false
    }
    match v {
        Value::String(s) => string_has_port(s, port),
        Value::Array(a) => a.iter().any(|x| serve_maps_local_port(x, port)),
        Value::Object(m) => m.values().any(|x| serve_maps_local_port(x, port)),
        _ => false,
    }
}
pub fn find_login_url(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        let t = token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '/' && c != '-' && c != '_' && c != ':' && c != '.').trim_end_matches(['.', ',']);
        if t.starts_with("https://login.tailscale.com/") {
            return Some(t.to_owned());
        }
    }
    None
}

static STATUS_CACHE: OnceLock<Mutex<Option<(u16, Instant, TsStatus)>>> = OnceLock::new();

fn clear_cache() {
    if let Some(c) = STATUS_CACHE.get()
        && let Ok(mut g) = c.lock() {
            *g = None;
        }
}

/// Cached (3s TTL) status — safe to call from UI build every frame without spawning processes per frame.
pub fn status(port: u16) -> TsStatus {
    if let Some(c) = STATUS_CACHE.get()
        && let Ok(g) = c.lock()
            && let Some((p, at, st)) = &*g
                && *p == port && at.elapsed() < Duration::from_secs(3) {
                    return st.clone();
                }
    let st = compute_status(port);
    if let Ok(mut g) = STATUS_CACHE.get_or_init(|| Mutex::new(None)).lock() {
        *g = Some((port, Instant::now(), st.clone()));
    }
    st
}

pub fn refresh(port: u16) -> TsStatus {
    clear_cache();
    status(port)
}

fn compute_status(port: u16) -> TsStatus {
    let Some(bin) = binary_path() else {
        return TsStatus { note: "未安装 Tailscale".into(), ..Default::default() };
    };
    let mut st = TsStatus { installed: true, note: String::new(), ..Default::default() };
    match run_ts_raw(&bin, &["status", "--json"], 1800) {
        Ok((_ok, out, err)) => {
            if let Ok(v) = serde_json::from_str::<Value>(&out) {
                let (running, needs_login, ip, dns, _d) = parse_ts_status_json(&v);
                st.running = running;
                st.needs_login = needs_login;
                st.ip = ip;
                st.dns_name = dns;
            }
            if !st.running && !st.needs_login {
                st.daemon_down = true;
                let e = err.trim();
                st.note = if e.is_empty() { "tailscaled 守护进程未运行或未连接".into() } else { e.chars().take(120).collect() };
            }
        }
        Err(e) => {
            st.daemon_down = true;
            st.note = e;
        }
    }

    if st.running {
        if let Ok((_ok, out, _)) = run_ts_raw(&bin, &["serve", "status", "--json"], 1500)
            && let Ok(sv) = serde_json::from_str::<Value>(&out)
                && serve_maps_local_port(&sv, port)
                    && let Some(d) = &st.dns_name {
                        st.serve_https_base = Some(format!("https://{d}"));
                    }
        st.note = format!("Tailscale 已连接（IP {}）", st.ip.as_deref().unwrap_or("-"));
    } else if st.needs_login {
        st.note = "Tailscale 已安装但未登录（点击「登录 Tailscale」在浏览器完成授权）".into();
    }
    st
}

/// Enables background `tailscale serve --bg --yes <port>` HTTPS reverse proxy (free Let's Encrypt cert).
pub fn enable_https_serve(port: u16) -> Result<String, String> {
    if port == 0 {
        return Err("远程服务端口无效".into());
    }
    let bin = binary_path().ok_or("未找到 tailscale 可执行文件，请先安装 Tailscale")?;
    let pstr = port.to_string();
    let r1 = run_ts_raw(&bin, &["serve", "--bg", "--yes", &pstr], 8000).map_err(|e| e.to_string())?;
    if !r1.0 {
        // Older Tailscale builds may not know --yes; retry with plain --bg.
        let r2 = run_ts_raw(&bin, &["serve", "--bg", &pstr], 8000).map_err(|e| e.to_string())?;
        if !r2.0 {
            let err = if r2.2.trim().is_empty() { r2.1 } else { r2.2 };
            return Err(friendly_ts_error(&err));
        }
    }
    clear_cache();
    let st = status(port);
    if let Some(base) = st.serve_https_base.or_else(|| st.dns_name.map(|d| format!("https://{d}"))) {
        Ok(base)
    } else {
        Err("serve 映射已下发，但未获取到 Tailscale 设备域名（请确认设备已登录 tailnet）".into())
    }
}

pub fn disable_https_serve() -> Result<(), String> {
    let bin = binary_path().ok_or("未找到 tailscale 可执行文件")?;
    let r = run_ts_raw(&bin, &["serve", "reset"], 6000).map_err(|e| e.to_string())?;
    clear_cache();
    if r.0 { Ok(()) } else { Err(friendly_ts_error(&r.2)) }
}

/// Runs `tailscale up` with a short bounded wait to harvest the login URL if interactive login is needed.
/// The daemon (`tailscaled`) continues completing login in the background after the browser is opened.
pub fn request_login() -> Result<Option<String>, String> {
    let bin = binary_path().ok_or("未找到 tailscale 可执行文件")?;
    let r = run_ts_raw(&bin, &["up", "--accept-routes=false"], 8000).map_err(|e| e.to_string())?;
    clear_cache();
    let combined = format!("{}\n{}", r.1, r.2);
    if let Some(url) = find_login_url(&combined) {
        return Ok(Some(url));
    }
    let st = status(4179);
    if st.running || r.0 {
        Ok(None)
    } else {
        Err(friendly_ts_error(&if r.2.trim().is_empty() { r.1 } else { r.2 }))
    }
}

fn friendly_ts_error(raw: &str) -> String {
    let t = raw.trim();
    if t.contains("access denied") || t.contains("permission denied") || t.contains("operator") {
        format!("权限不足（tailscaled socket）：请在终端运行一次 `sudo tailscale set --operator=$USER` 后再点，或先登录。原始信息：{t:.180}")
    } else if t.contains("Failed to connect to local Tailscale daemon") || t.contains("socket") {
        format!("tailscaled 守护进程未运行：请先执行 `sudo systemctl enable --now tailscaled`（macOS/Windows 请先打开 Tailscale 应用）。{t:.140}")
    } else {
        t.chars().take(220).collect()
    }
}

/// Official pairing URL for Tailscale HTTPS serve link (token lives in URL fragment, never sent over HTTP).
pub fn pairing_link(https_base: &str, token: &str) -> String {
    format!("{}/#token={}", https_base.trim_end_matches('/'), token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn parsers_extract_tailscale_status_serve_and_login_url() {
        let v = json!({
            "BackendState": "Running",
            "Self": { "TailscaleIPs": ["100.101.102.103", "fd7a:115c:a1e0::1"], "DNSName": "my-pc.example-tail.ts.net." }
        });
        let (running, needs, ip, dns, down) = parse_ts_status_json(&v);
        assert!(running && !needs && !down);
        assert_eq!(ip.as_deref(), Some("100.101.102.103"));
        assert_eq!(dns.as_deref(), Some("my-pc.example-tail.ts.net"));

        let sv = json!({ "Web": { "my-pc.example-tail.ts.net:443": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:4179" } } } } });
        assert!(serve_maps_local_port(&sv, 4179));
        assert!(!serve_maps_local_port(&sv, 8080), "different port not treated as our mapping");

        let login_out = "To authenticate, visit:\n\n\thttps://login.tailscale.com/a/12345abcde\n";
        assert_eq!(find_login_url(login_out).as_deref(), Some("https://login.tailscale.com/a/12345abcde"));
        assert_eq!(pairing_link("https://my-pc.example-tail.ts.net/", "tok123"), "https://my-pc.example-tail.ts.net/#token=tok123");
    }

    #[cfg(unix)]
    #[test]
    fn fake_tailscale_cli_end_to_end_status_serve_login_disable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ts-link-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-tailscale");
        let status_json = json!({"BackendState":"Running","Self":{"TailscaleIPs":["100.64.1.9"],"DNSName":"pc.demo-tail.ts.net."}}).to_string();
        let serve_json = json!({"Web":{"pc.demo-tail.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:4179"}}}}}).to_string();
        fs::write(dir.join("status.json"), status_json).unwrap();
        fs::write(dir.join("serve.json"), serve_json).unwrap();
        let dpath = dir.display().to_string();
        let script_body = "#!/bin/sh\n".to_owned() + &format!(
            "case \"$1\" in\n  status)\n    cat {dpath}/status.json\n    ;;\n  serve)\n    if [ \"$2\" = \"status\" ]; then\n      cat {dpath}/serve.json\n    else\n      echo \"$@\" >> {dpath}/calls.log\n      echo ok\n    fi\n    ;;\nesac\nexit 0\n"
        );
        fs::write(&script, script_body).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        set_test_binary(Some(script.clone()));

        let st = refresh(4179);
        assert!(st.installed && st.running && !st.needs_login);
        assert_eq!(st.ip.as_deref(), Some("100.64.1.9"));
        assert_eq!(st.serve_https_base.as_deref(), Some("https://pc.demo-tail.ts.net"), "serve status maps our port");

        let base = enable_https_serve(4179).expect("enable serve ok");
        assert_eq!(base, "https://pc.demo-tail.ts.net");
        let calls = fs::read_to_string(dir.join("calls.log")).unwrap_or_default();
        assert!(calls.contains("serve --bg --yes 4179"), "real command invoked with expected args: {calls}");

        assert!(disable_https_serve().is_ok());
        assert_eq!(find_login_url("x https://login.tailscale.com/a/abc999\n").as_deref(), Some("https://login.tailscale.com/a/abc999"));

        set_test_binary(None);
        let _ = fs::remove_dir_all(&dir);
    }
}
