//! Managed `cloudflared` process for remote access over the public internet.
//!
//! - Quick tunnel (临时域名): `cloudflared tunnel --protocol http2 --url http://127.0.0.1:<port>`
//!   parses `https://<words>.trycloudflare.com` from cloudflared's stderr.
//! - Named tunnel (自有域名): `cloudflared tunnel run` with `TUNNEL_TOKEN` env (keeps token out of
//!   process argv) and a user-provided `https://<host>` public domain.
//! - Binary discovery prefers `cloudflared` on PATH, then our managed copy under
//!   `<config_dir>/bin/cloudflared`; one-click background installer uses `gh release download`
//!   or `curl` from Cloudflare's official GitHub releases (no sudo needed).

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::state::State;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TunnelStatus {
    pub available: bool,
    pub installing: bool,
    pub running: bool,
    pub mode: String,
    pub public_base: Option<String>,
    pub error: Option<String>,
    pub log_tail: String,
}

struct Runtime {
    child: Child,
    mode: String,
    log: Arc<Mutex<Vec<String>>>,
    found_url: Arc<Mutex<Option<String>>>,
    named_public: Option<String>,
}

#[derive(Default)]
struct Manager {
    runtime: Option<Arc<Mutex<Runtime>>>,
}

static MGR: OnceLock<Mutex<Manager>> = OnceLock::new();
static INSTALLING: AtomicBool = AtomicBool::new(false);
static INSTALL_ERR: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn mgr() -> &'static Mutex<Manager> {
    MGR.get_or_init(|| Mutex::new(Manager::default()))
}

fn install_err_slot() -> &'static Mutex<Option<String>> {
    INSTALL_ERR.get_or_init(|| Mutex::new(None))
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{name}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

pub fn managed_binary_path() -> PathBuf {
    crate::projects::config_dir().join("bin").join("cloudflared")
}

#[cfg(test)]
static TEST_BIN_OVERRIDE: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

#[cfg(test)]
pub fn set_test_binary(path: Option<PathBuf>) {
    *TEST_BIN_OVERRIDE.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(|e| e.into_inner()) = path;
}

pub fn binary_path() -> Option<PathBuf> {
    #[cfg(test)]
    {
        if let Some(over) = TEST_BIN_OVERRIDE.get()
            && let Some(p) = over.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                return Some(p);
            }
    }
    if let Some(p) = find_on_path("cloudflared") {
        return Some(p);
    }
    let managed = managed_binary_path();
    if managed.is_file() {
        return Some(managed);
    }
    // Common user-local install location outside PATH in non-login desktop sessions.
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(h) = home {
        let local = h.join(".local/bin/cloudflared");
        if local.is_file() {
            return Some(local);
        }
    }
    None
}

pub fn extract_trycloudflare_url(text: &str) -> Option<String> {
    let mut offset = 0;
    while let Some(rel) = text[offset..].find("https://") {
        let pos = offset + rel + 8;
        let tail = &text[pos..];
        let host_end = tail
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '|' || c == '/')
            .unwrap_or(tail.len());
        let host = &tail[..host_end];
        if host.ends_with(".trycloudflare.com") && host.len() > ".trycloudflare.com".len() {
            return Some(format!("https://{host}"));
        }
        offset = pos + host_end.min(tail.len()).max(1);
        if offset >= text.len() {
            break;
        }
    }
    None
}

/// Validates a user-supplied public base URL: `http`/`https` scheme only, non-empty host, no spaces.
pub fn normalize_public_url(input: &str) -> Result<String, String> {
    let s = input.trim().trim_end_matches('/');
    let Some(rest) = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")) else {
        return Err("公网域名需以 https://（推荐）或 http:// 开头".into());
    };
    let host_part = rest.split('/').next().unwrap_or("");
    if host_part.is_empty() || rest.contains(char::is_whitespace) || rest.contains(|c: char| c.is_control()) {
        return Err("公网域名格式无效（例如 https://pi.example.com）".into());
    }
    if s.contains("?") || s.contains("#") {
        return Err("自有域名只需填根地址，不要带 ? 或 # 后缀（令牌会自动拼上）".into());
    }
    Ok(s.to_owned())
}

pub fn build_pairing_link(public_base: &str, token: &str) -> String {
    format!("{}/#token={}", public_base.trim_end_matches('/'), token)
}

fn local_proxy() -> Option<String> {
    for key in ["https_proxy", "HTTPS_PROXY"] {
        if let Ok(v) = std::env::var(key)
            && !v.trim().is_empty()
        {
            return Some(v);
        }
    }
    // Fall back to common local Clash/Mihomo port only when it is actually listening.
    if let Ok(addr) = "127.0.0.1:7897".parse()
        && TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok()
    {
        return Some("http://127.0.0.1:7897".into());
    }
    None
}

pub fn install_cloudflared_async() -> Result<(), String> {
    if binary_path().is_some() {
        return Err("已检测到 cloudflared，无需重复安装".into());
    }
    if INSTALLING.swap(true, Ordering::SeqCst) {
        return Err("cloudflared 正在后台下载中".into());
    }
    let dest = managed_binary_path();
    let arch = std::env::consts::ARCH;
    let pkg = match arch {
        "x86_64" => "cloudflared-linux-amd64",
        "aarch64" => "cloudflared-linux-arm64",
        other => {
            INSTALLING.store(false, Ordering::SeqCst);
            return Err(format!("暂不支持自动下载该 CPU 架构 `{other}`，请手动安装 cloudflared"));
        }
    };
    if let Ok(mut e) = install_err_slot().lock() {
        *e = None;
    }
    std::thread::Builder::new()
        .name("pi-cloudflared-install".into())
        .spawn(move || {
            let result = run_install(&dest, pkg);
            if let Err(ref msg) = result
                && let Ok(mut e) = install_err_slot().lock() {
                    *e = Some(msg.clone());
                }
            INSTALLING.store(false, Ordering::SeqCst);
        })
        .map_err(|e| {
            INSTALLING.store(false, Ordering::SeqCst);
            format!("无法启动下载线程: {e}")
        })?;
    Ok(())
}

fn run_install(dest: &Path, pkg: &str) -> Result<(), String> {
    let dir = dest.parent().ok_or("安装目录无效")?;
    fs::create_dir_all(dir).map_err(|e| format!("创建安装目录失败: {e}"))?;
    let staging = dir.join(format!(".staging-{}", std::process::id()));
    fs::remove_dir_all(&staging).ok();
    fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

    let proxy = local_proxy();
    // Prefer `gh release download` when gh is installed (handles GitHub S3 redirects reliably).
    let gh = find_on_path("gh");
    let mut ok = false;
    if let Some(gh_bin) = gh {
        let mut cmd = Command::new(gh_bin);
        cmd.args(["release", "download", "--repo", "cloudflare/cloudflared", "--pattern", pkg, "--dir"])
            .arg(&staging)
            .arg("--clobber");
        if let Some(p) = &proxy {
            cmd.env("https_proxy", p).env("HTTPS_PROXY", p);
        }
        if let Ok(out) = cmd.output() {
            ok = out.status.success() && staging.join(pkg).is_file();
        }
    }
    if !ok {
        let url = format!("https://github.com/cloudflare/cloudflared/releases/latest/download/{pkg}");
        let tmp_file = staging.join("cloudflared.bin");
        let mut cmd = Command::new("curl");
        cmd.args(["-fL", "--retry", "2", "--connect-timeout", "20", "--max-time", "240", "-o"])
            .arg(&tmp_file)
            .arg(&url);
        if let Some(p) = &proxy {
            cmd.env("https_proxy", p).env("HTTPS_PROXY", p);
        }
        let out = cmd.output().map_err(|e| format!("curl 不可用: {e}（可改用 `sudo pacman -S cloudflared`）"))?;
        if out.status.success() && tmp_file.is_file() {
            ok = true;
        }
    }
    if !ok {
        fs::remove_dir_all(&staging).ok();
        return Err("下载 cloudflared 失败：网络连接 GitHub 超时，请手动下载后放入 ~/.config/pi-rune/bin/ 或执行包管理器安装".into());
    }
    let bin_file = if staging.join(pkg).is_file() {
        staging.join(pkg)
    } else {
        staging.join("cloudflared.bin")
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&bin_file, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    let ver = Command::new(&bin_file).arg("--version").output();
    match ver {
        Ok(o) if o.status.success() => {}
        _ => {
            fs::remove_dir_all(&staging).ok();
            return Err("下载文件校验失败（不是可执行的 cloudflared）".into());
        }
    }
    fs::rename(&bin_file, dest).map_err(|e| format!("写入最终路径失败: {e}"))?;
    fs::remove_dir_all(&staging).ok();
    Ok(())
}

pub fn start_quick(port: u16) -> Result<(), String> {
    if port == 0 {
        return Err("远程 Web 服务尚未监听端口".into());
    }
    let bin = binary_path().ok_or("未找到 cloudflared：请先点「下载安装 cloudflared」或用包管理器安装")?;
    stop_tunnel();
    let mut cmd = Command::new(&bin);
    cmd.args([
        "tunnel",
        "--no-autoupdate",
        "--protocol",
        "http2",
        "--url",
        &format!("http://127.0.0.1:{port}"),
    ]);
    spawn_managed(cmd, "quick", None)
}

pub fn start_named(token: &str, public_base: &str) -> Result<(), String> {
    let token = token.trim();
    if token.len() < 16 || token.chars().any(char::is_whitespace) {
        return Err("命名隧道 Token 无效（应从 Cloudflare Zero Trust 控制台复制的 eyJ... 长字符串）".into());
    }
    let public = normalize_public_url(public_base)?;
    let bin = binary_path().ok_or("未找到 cloudflared：请先点「下载安装 cloudflared」或用包管理器安装")?;
    stop_tunnel();
    let mut cmd = Command::new(&bin);
    cmd.args(["tunnel", "--no-autoupdate", "run"]);
    // Token via env keeps it out of `ps` argv listings.
    cmd.env("TUNNEL_TOKEN", token);
    spawn_managed(cmd, "named", Some(public))
}

fn spawn_managed(mut cmd: Command, mode: &str, named_public: Option<String>) -> Result<(), String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("启动 cloudflared 失败: {e}"))?;
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let found_url: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    if let Some(out) = child.stdout.take() {
        let log = Arc::clone(&log);
        let found = Arc::clone(&found_url);
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                record_log(&log, &found, &line);
            }
        });
    }
    if let Some(err) = child.stderr.take() {
        let log = Arc::clone(&log);
        let found = Arc::clone(&found_url);
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                record_log(&log, &found, &line);
            }
        });
    }

    let rt = Arc::new(Mutex::new(Runtime {
        child,
        mode: mode.to_owned(),
        log,
        found_url,
        named_public,
    }));
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    m.runtime = Some(rt);
    Ok(())
}

fn record_log(log: &Arc<Mutex<Vec<String>>>, found: &Arc<Mutex<Option<String>>>, line: &str) {
    if let Ok(mut l) = log.lock() {
        l.push(line.to_owned());
        while l.len() > 60 {
            l.remove(0);
        }
    }
    if let Some(u) = extract_trycloudflare_url(line)
        && let Ok(mut f) = found.lock() {
            *f = Some(u);
        }
}

pub fn stop_tunnel() {
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(rt) = m.runtime.take()
        && let Ok(mut r) = rt.lock() {
            let _ = r.child.kill();
            let _ = r.child.wait();
        }
}

pub fn status() -> TunnelStatus {
    let available = binary_path().is_some();
    let installing = INSTALLING.load(Ordering::SeqCst);
    let install_err = install_err_slot().lock().ok().and_then(|e| e.clone());
    let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
    let mut out = TunnelStatus {
        available,
        installing,
        running: false,
        mode: String::new(),
        public_base: None,
        error: install_err,
        log_tail: String::new(),
    };
    if let Some(rt) = m.runtime.clone().as_ref()
        && let Ok(mut r) = rt.lock() {
            match r.child.try_wait() {
                Ok(Some(exit)) => {
                    out.error = Some(format!("cloudflared 已退出（退出码 {:?}），详情见下方日志", exit.code()));
                    out.log_tail = r.log.lock().map(|l| l.last().cloned().unwrap_or_default()).unwrap_or_default();
                    m.runtime = None;
                    return out;
                }
                Ok(None) => {
                    out.running = true;
                    out.mode = r.mode.clone();
                    out.public_base = if let Some(named) = &r.named_public {
                        Some(named.clone())
                    } else {
                        r.found_url.lock().ok().and_then(|u| u.clone())
                    };
                    out.log_tail = r.log.lock().map(|l| l.last().cloned().unwrap_or_default()).unwrap_or_default();
                }
                Err(_) => {}
            }
        }
    out
}

pub fn external_pairing_url(token: &str) -> Option<String> {
    let st = status();
    if !st.running {
        return None;
    }
    let base = st.public_base?;
    Some(build_pairing_link(&base, token))
}

fn status_signature(st: &TunnelStatus) -> String {
    format!("{}|{}|{}|{}|{}", st.available, st.installing, st.running, st.public_base.as_deref().unwrap_or(""), st.error.as_deref().unwrap_or(""))
}

/// Keeps the two settings TextEdits synced from prefs and wakes UI when tunnel status changes.
pub fn poll_ui(state: &mut State) -> bool {
    // Only touch state / report redraws while the Security settings page is visible so idle
    // `pi::poll` behavior (and other pages' frames) stays unchanged.
    if state.settings_page != Some(crate::settings::Page::Security) {
        return false;
    }
    let mut changed = false;
    if !state.remote_cf_synced {
        state.remote_cf_domain_edit = rune::TextEdit::new(state.prefs.remote_cf_domain.clone());
        state.remote_cf_token_edit = rune::TextEdit::new(state.prefs.remote_cf_token.clone());
        state.remote_cf_synced = true;
        changed = true;
    }
    if state.settings_page.is_some() {
        thread_local! {
            static LAST_SIG: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
        }
        let sig = status_signature(&status());
        let differ = LAST_SIG.with(|c| {
            if *c.borrow() != sig {
                *c.borrow_mut() = sig;
                true
            } else {
                false
            }
        });
        changed |= differ;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_trycloudflare_origin_from_real_log_lines() {
        let line1 = "2026-12-26T09:00:00Z INF |  https://donation-trustees-powerpoint-village.trycloudflare.com  |";
        let line2 = "INF +---------------------------------------------------------------+";
        assert_eq!(
            extract_trycloudflare_url(line1).as_deref(),
            Some("https://donation-trustees-powerpoint-village.trycloudflare.com")
        );
        assert_eq!(extract_trycloudflare_url(line2), None);
    }

    #[test]
    fn public_url_normalizer_accepts_https_http_and_rejects_bad_schemes() {
        assert_eq!(normalize_public_url("https://pi.example.com/").unwrap(), "https://pi.example.com");
        assert_eq!(normalize_public_url("https://pi.example.com:8443").unwrap(), "https://pi.example.com:8443");
        assert!(normalize_public_url("javascript:alert(1)").is_err());
        assert!(normalize_public_url("pi.example.com").is_err());
        assert!(normalize_public_url("https://pi.example.com/#token=foo").is_err());
        assert_eq!(
            build_pairing_link("https://pi.example.com", "abc"),
            "https://pi.example.com/#token=abc"
        );
    }

    #[cfg(unix)]
    #[test]
    fn fake_cloudflared_lifecycle_url_parse_and_env_token() {
        use std::os::unix::fs::PermissionsExt;
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let dir = std::env::temp_dir().join(format!("pi-fake-cf-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        set_test_binary(None);
        let script = dir.join("cloudflared");
        fs::write(
            &script,
            "#!/bin/sh\nif [ \"$3\" = \"run\" ] || [ \"$2\" = \"run\" ] || echo \"$@\" | grep -q 'run'; then\n  echo \"named token present: ${TUNNEL_TOKEN:+yes}\" >&2\nelse\n  echo 'INF | https://unit-test-quick.trycloudflare.com |' >&2\nfi\nsleep 60\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        set_test_binary(Some(script.clone()));

        let r1 = start_quick(4179);
        assert!(r1.is_ok(), "{r1:?}");
        let mut got_quick = false;
        for _ in 0..50 {
            let st = status();
            if st.running && st.public_base.as_deref() == Some("https://unit-test-quick.trycloudflare.com") {
                got_quick = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(got_quick, "quick url parsed: {:?}", status());
        assert_eq!(
            external_pairing_url("tok123").as_deref(),
            Some("https://unit-test-quick.trycloudflare.com/#token=tok123")
        );

        // Switch to named tunnel via start_named -> stops quick automatically.
        let r2 = start_named("eyJhIjoiZmFrZV90b2tlbl90ZXN0XzEyMzQ1Njc4OQ", "https://pi.example.com/");
        assert!(r2.is_ok(), "{r2:?}");
        let st = status();
        assert!(st.running && st.mode == "named");
        assert_eq!(st.public_base.as_deref(), Some("https://pi.example.com"));
        let mut saw_env = false;
        for _ in 0..50 {
            if status().log_tail.contains("named token present: yes") {
                saw_env = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(saw_env, "TUNNEL_TOKEN passed via env: {:?}", status().log_tail);

        stop_tunnel();
        assert!(!status().running);
        set_test_binary(None);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    #[ignore = "requires internet and cloudflared binary"]
    fn live_cloudflared_quick_reaches_local_server_over_public_https() {
        let port_srv = crate::remote_web::start_server(crate::remote_web::ServeOptions {
            bind: "127.0.0.1".into(),
            port: 0,
            token: "live-tok".into(),
            default_cwd: std::env::temp_dir(),
        })
        .unwrap()
        .port;
        start_quick(port_srv).expect("start real quick tunnel");
        let mut base = None;
        for _ in 0..80 {
            if let Some(u) = status().public_base {
                base = Some(u);
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let base = base.expect("got real trycloudflare URL");
        println!("LIVE public base: {base}");
        // Give edge routing a couple seconds to converge.
        std::thread::sleep(Duration::from_secs(3));
        let out = Command::new("curl")
            .args(["-sS", "--max-time", "15", "-o", "/dev/null", "-w", "%{http_code}", &format!("{base}/api/health")])
            .output()
            .expect("curl public health");
        let code = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        stop_tunnel();
        crate::remote_web::stop_server();
        assert_eq!(code, "200", "public HTTPS health returned {code}");
        println!("LIVE PUBLIC TUNNEL OK: health 200 over {base}");
    }
}
