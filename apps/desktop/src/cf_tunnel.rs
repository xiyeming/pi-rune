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
    pub candidate_base: Option<String>,
    pub error: Option<String>,
    pub log_tail: String,
}

struct Runtime {
    child: Child,
    mode: String,
    log: Arc<Mutex<Vec<String>>>,
    found_url: Arc<Mutex<Option<String>>>,
    /// Public base URL that has passed a real public HTTPS /api/health probe returning our marker.
    verified_url: Arc<Mutex<Option<String>>>,
    probe_stop: Arc<AtomicBool>,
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

pub fn managed_binary_name() -> String {
    format!("cloudflared{}", std::env::consts::EXE_SUFFIX)
}

pub fn managed_binary_path() -> PathBuf {
    crate::projects::config_dir().join("bin").join(managed_binary_name())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetKind {
    BareBinary,
    TarGz,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetSpec {
    pub file_name: String,
    pub kind: AssetKind,
}

/// Pure platform→official GitHub asset mapping (verified against cloudflare/cloudflared release assets).
pub fn asset_for(os: &str, arch: &str) -> Result<AssetSpec, String> {
    let (name, kind) = match (os, arch) {
        ("linux", "x86_64") => ("cloudflared-linux-amd64", AssetKind::BareBinary),
        ("linux", "aarch64") => ("cloudflared-linux-arm64", AssetKind::BareBinary),
        ("linux", "arm") => ("cloudflared-linux-arm", AssetKind::BareBinary),
        ("windows", "x86_64") => ("cloudflared-windows-amd64.exe", AssetKind::BareBinary),
        // Official release has no windows-arm64 binary; Windows on ARM runs x64 via built-in emulation.
        ("windows", "aarch64") => ("cloudflared-windows-amd64.exe", AssetKind::BareBinary),
        ("windows", "x86") => ("cloudflared-windows-386.exe", AssetKind::BareBinary),
        ("macos", "x86_64") => ("cloudflared-darwin-amd64.tgz", AssetKind::TarGz),
        ("macos", "aarch64") => ("cloudflared-darwin-arm64.tgz", AssetKind::TarGz),
        _ => return Err(format!("暂不支持自动下载 `{os}/{arch}`，请手动安装 cloudflared")),
    };
    Ok(AssetSpec { file_name: name.to_owned(), kind })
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
        let local = h.join(".local/bin").join(managed_binary_name());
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
    let spec = match asset_for(std::env::consts::OS, std::env::consts::ARCH) {
        Ok(s) => s,
        Err(e) => {
            INSTALLING.store(false, Ordering::SeqCst);
            return Err(e);
        }
    };
    if let Ok(mut e) = install_err_slot().lock() {
        *e = None;
    }
    std::thread::Builder::new()
        .name("pi-cloudflared-install".into())
        .spawn(move || {
            let result = run_install(&dest, &spec);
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

fn find_extracted_binary(root: &Path, depth: usize) -> Option<PathBuf> {
    if depth > 4 {
        return None;
    }
    let names = [format!("cloudflared{}", std::env::consts::EXE_SUFFIX), "cloudflared".to_owned()];
    if let Ok(rd) = fs::read_dir(root) {
        for entry in rd.filter_map(Result::ok) {
            let p = entry.path();
            if p.is_dir() {
                if let Some(found) = find_extracted_binary(&p, depth + 1) {
                    return Some(found);
                }
            } else if let Some(fname) = p.file_name().and_then(|n| n.to_str())
                && names.iter().any(|n| n == fname) {
                    return Some(p);
                }
        }
    }
    None
}

fn run_install(dest: &Path, spec: &AssetSpec) -> Result<(), String> {
    let dir = dest.parent().ok_or("安装目录无效")?;
    fs::create_dir_all(dir).map_err(|e| format!("创建安装目录失败: {e}"))?;
    let staging = dir.join(format!(".staging-{}", std::process::id()));
    fs::remove_dir_all(&staging).ok();
    fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

    let pkg = &spec.file_name;
    let proxy = local_proxy();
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
        let tmp_file = staging.join(pkg);
        let mut cmd = Command::new("curl");
        cmd.args(["-fL", "--retry", "2", "--connect-timeout", "20", "--max-time", "240", "-o"])
            .arg(&tmp_file)
            .arg(&url);
        if let Some(p) = &proxy {
            cmd.env("https_proxy", p).env("HTTPS_PROXY", p);
        }
        let out = cmd.output().map_err(|e| {
            let _ = fs::remove_dir_all(&staging);
            format!("curl 不可用: {e}（可改用系统包管理器安装 cloudflared）")
        })?;
        if out.status.success() && tmp_file.is_file() {
            ok = true;
        }
    }
    if !ok {
        fs::remove_dir_all(&staging).ok();
        return Err("下载 cloudflared 失败：连接 GitHub 超时。可手动下载官方安装包，或执行包管理器安装 cloudflared".into());
    }

    let bin_file = match spec.kind {
        AssetKind::BareBinary => staging.join(pkg),
        AssetKind::TarGz => {
            // macOS / Windows 10+ built-in tar handles .tgz natively.
            let unpack = staging.join("unpacked");
            fs::create_dir_all(&unpack).map_err(|e| e.to_string())?;
            let status = Command::new("tar")
                .arg("-xzf")
                .arg(staging.join(pkg))
                .arg("-C")
                .arg(&unpack)
                .status();
            match status {
                Ok(st) if st.success() => find_extracted_binary(&unpack, 0).ok_or_else(|| {
                    let _ = fs::remove_dir_all(&staging);
                    "解压后未找到 cloudflared 二进制".to_owned()
                })?,
                _ => {
                    fs::remove_dir_all(&staging).ok();
                    return Err("解压 cloudflared .tgz 失败（系统缺少 tar 命令）".into());
                }
            }
        }
    };

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&bin_file, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        // Remove quarantine attr if present (CLI downloads normally do not set it).
        let _ = Command::new("xattr").arg("-d").arg("com.apple.quarantine").arg(&bin_file).status();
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
    reap_orphan_cloudflared();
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
    reap_orphan_cloudflared();
    let mut cmd = Command::new(&bin);
    cmd.args(["tunnel", "--no-autoupdate", "run"]);
    // Token via env keeps it out of `ps` argv listings.
    cmd.env("TUNNEL_TOKEN", token);
    spawn_managed(cmd, "named", Some(public))
}

fn spawn_managed(mut cmd: Command, mode: &str, named_public: Option<String>) -> Result<(), String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("启动 cloudflared 失败: {e}"))?;
    // Pure-safe parent-death watchdog: if this pi-client process dies for ANY reason (clean exit,
    // SIGTERM, SIGKILL/crash), the watchdog kills cloudflared within ~0.4s and exits. A background
    // thread waits on the watchdog so even the watchdog itself never becomes a zombie.
    #[cfg(unix)]
    if let Some(wchild) = spawn_death_watchdog(std::process::id(), child.id()) {
        std::thread::spawn(move || {
            let mut w = wchild;
            let _ = w.wait();
        });
    }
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

    let verified_url: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let probe_stop = Arc::new(AtomicBool::new(false));
    let rt = Arc::new(Mutex::new(Runtime {
        child,
        mode: mode.to_owned(),
        log: Arc::clone(&log),
        found_url,
        verified_url,
        probe_stop,
        named_public,
    }));
    {
        let mut m = mgr().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = m.runtime.take()
            && let Ok(mut r) = old.lock() {
                r.probe_stop.store(true, Ordering::Relaxed);
                let _ = r.child.kill();
                let _ = r.child.wait();
            }
        m.runtime = Some(Arc::clone(&rt));
    }
    spawn_readiness_probe(&rt, &log);
    Ok(())
}

/// Spawns a tiny POSIX-sh watcher (no unsafe code needed): while `watch_pid` is alive AND `victim_pid`
/// is still present it sleeps 0.4s; as soon as either dies it kills `victim_pid` and exits.
/// Both PIDs are passed as positional parameters ($1/$2), never interpolated into shell text.
#[cfg(unix)]
fn spawn_death_watchdog(watch_pid: u32, victim_pid: u32) -> Option<Child> {
    Command::new("sh")
        .args([
            "-c",
            "while kill -0 \"$1\" 2>/dev/null && kill -0 \"$2\" 2>/dev/null; do sleep 0.4; done; if ! kill -0 \"$1\" 2>/dev/null; then kill -9 \"$2\" 2>/dev/null || true; fi",
            "pi-rune-watchdog",
            &watch_pid.to_string(),
            &victim_pid.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

fn body_proves_pi_rune(body: &str) -> bool {
    body.contains("\"pi-rune-remote\"")
}

/// Public HTTPS readiness probe: only succeeds when the real public URL returns pi-rune's
/// unauthenticated `/api/health` JSON marker (not Cloudflare 1016/530 HTML error pages).
pub fn probe_public_ready(base: &str) -> bool {
    let url = format!("{}/api/health", base.trim_end_matches('/'));
    if !url.starts_with("https://") {
        return false;
    }
    let out = Command::new("curl")
        .args(["-sS", "--max-time", "5", "-w", "\n%{http_code}", &url])
        .stdin(Stdio::null())
        .output();
    let Ok(out) = out else { return false };
    if !out.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let trimmed = text.trim_end();
    let http_ok = trimmed.ends_with("\n200");
    let body = trimmed.strip_suffix("\n200").unwrap_or(trimmed);
    http_ok && body_proves_pi_rune(body)
}

fn spawn_readiness_probe(rt: &Arc<Mutex<Runtime>>, log: &Arc<Mutex<Vec<String>>>) {
    let weak = Arc::downgrade(rt);
    let log = Arc::clone(log);
    std::thread::spawn(move || {
        let start = std::time::Instant::now();
        let mut announced = false;
        while start.elapsed() < Duration::from_secs(180) {
            std::thread::sleep(Duration::from_millis(1500));
            let Some(arc) = weak.upgrade() else { return };
            let (base, cancelled, exited) = {
                let Ok(mut r) = arc.lock() else { return };
                if r.probe_stop.load(Ordering::Relaxed) {
                    return;
                }
                let dead = matches!(r.child.try_wait(), Ok(Some(_)) | Err(_));
                let b = r.named_public.clone().or_else(|| r.found_url.lock().ok().and_then(|u| u.clone()));
                (b, r.probe_stop.load(Ordering::Relaxed), dead)
            };
            if cancelled || exited {
                return;
            }
            let Some(base) = base else { continue };
            if probe_public_ready(&base) {
                if let Some(arc2) = weak.upgrade()
                    && let Ok(r) = arc2.lock()
                        && !r.probe_stop.load(Ordering::Relaxed)
                            && let Ok(mut v) = r.verified_url.lock() {
                                *v = Some(base);
                            }
                if let Ok(mut l) = log.lock() {
                    l.push("公网 HTTPS 健康检查已通过：域名可正常打开，链接已就绪".into());
                    while l.len() > 60 { l.remove(0); }
                }
                return;
            }
            if !announced {
                announced = true;
                if let Ok(mut l) = log.lock() {
                    l.push("cloudflared 已给出地址，正在等待边缘 DNS 传播并验证公网连通…（变蓝前请勿打开链接）".into());
                }
            }
        }
    });
}

fn is_managed_orphan(ppid: u32, parent_comm: &str, exe_name: &str, args: &str) -> bool {
    // A cloudflared still owned by a live pi-client has that pi-client as its parent (by comm name).
    // If its parent is now init (1), systemd --user subreaper (e.g. pid 1091 comm "systemd"), or anything
    // not a pi-client, the launching client died and this tunnel is an orphan.
    let parent_alive_piclient = ppid != 1 && parent_comm.trim().starts_with("pi-client");
    !parent_alive_piclient
        && exe_name.starts_with("cloudflared")
        && args.contains("--no-autoupdate")
        && (args.contains("--url http://127.0.0.1:") || args.contains(" tunnel "))
}

/// Kills cloudflared children whose parent pi-client has died (now parented to init or a
/// subreaper such as systemd --user). Never kills cloudflared still parented to a live pi-client.
pub fn reap_orphan_cloudflared() {
    let self_pid = std::process::id();
    #[cfg(target_os = "linux")]
    {
        let Ok(rd) = std::fs::read_dir("/proc") else { return };
        for entry in rd.filter_map(Result::ok) {
            let name = entry.file_name();
            let Some(pid_str) = name.to_str() else { continue };
            let Ok(pid_num) = pid_str.parse::<u32>() else { continue };
            if pid_num == self_pid { continue; }
            let base = entry.path();
            let Ok(stat) = std::fs::read_to_string(base.join("stat")) else { continue };
            let Some(after) = stat.rfind(')').map(|k| &stat[k + 1..]) else { continue };
            let fields: Vec<&str> = after.split_whitespace().collect();
            let Some(ppid) = fields.get(1).and_then(|s| s.parse::<u32>().ok()) else { continue };
            let exe_name = std::fs::read_link(base.join("exe"))
                .ok()
                .and_then(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_default();
            if !exe_name.starts_with("cloudflared") { continue; }
            let parent_comm = std::fs::read_to_string(format!("/proc/{ppid}/comm")).unwrap_or_default().trim().to_owned();
            if parent_comm.starts_with("pi-client") { continue; }
            let Ok(cmdline) = std::fs::read(base.join("cmdline")) else { continue };
            let args = cmdline.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect::<Vec<_>>().join(" ");
            if is_managed_orphan(ppid, &parent_comm, &exe_name, &args) {
                let _ = Command::new("kill").args(["-9", &pid_num.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            }
        }
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        if let Ok(out) = Command::new("ps").args(["-Ao", "pid=,ppid=,comm=,args="]).output() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() < 4 { continue; }
                let (Ok(pid_n), Ok(ppid)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) else { continue };
                if pid_n == self_pid { continue; }
                let exe_name = Path::new(parts[2]).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                if !exe_name.starts_with("cloudflared") { continue; }
                let parent_comm = Command::new("ps").args(["-o", "comm=", "-p", &ppid.to_string()]).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default();
                if parent_comm.starts_with("pi-client") { continue; }
                let args = parts[3..].join(" ");
                if is_managed_orphan(ppid, &parent_comm, &exe_name, &args) {
                    let _ = Command::new("kill").args(["-9", parts[0]]).stdout(Stdio::null()).stderr(Stdio::null()).status();
                }
            }
        }
    }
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
            r.probe_stop.store(true, Ordering::Relaxed);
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
        candidate_base: None,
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
                    out.public_base = r.verified_url.lock().ok().and_then(|u| u.clone());
                    out.candidate_base = if let Some(named) = &r.named_public {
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
    static ORPHAN_REAP_ON_BOOT: AtomicBool = AtomicBool::new(false);
    if !ORPHAN_REAP_ON_BOOT.swap(true, Ordering::Relaxed) {
        reap_orphan_cloudflared();
    }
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

    #[cfg(unix)]
    #[test]
    fn death_watchdog_kills_victim_when_watched_parent_dies_and_self_terminates() {
        use std::process::Command as PCommand;
        // Victim sleeps 60s unless watchdog kills it.
        let mut victim = PCommand::new("sh").args(["-c", "sleep 60"]).spawn().unwrap();
        // Watched "parent" exits on its own after 0.5s (simulates client process dying).
        let mut fake_parent = PCommand::new("sh").args(["-c", "sleep 0.5"]).spawn().unwrap();
        let wd = spawn_death_watchdog(fake_parent.id(), victim.id()).expect("watchdog spawned");
        let _ = fake_parent.wait();

        // Wait for watchdog itself to exit cleanly (bounded 4s so a bug fails fast).
        let mut wchild = wd;
        let mut wd_exited = false;
        for _ in 0..40 {
            if matches!(wchild.try_wait(), Ok(Some(_))) { wd_exited = true; break; }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(wd_exited, "watchdog self-terminates shortly after watched parent exits");
        let _ = wchild.wait();

        // Victim must now be dead (killed by watchdog) and reaped cleanly.
        let mut victim_dead = false;
        for _ in 0..30 {
            if matches!(victim.try_wait(), Ok(Some(_))) { victim_dead = true; break; }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(victim_dead, "victim child killed automatically after parent death");
        let _ = victim.kill();
        let _ = victim.wait();

        // Normal stop case: if victim dies FIRST while parent still alive, watchdog also exits cleanly.
        let mut victim2 = PCommand::new("sh").args(["-c", "sleep 0.2"]).spawn().unwrap();
        let mut parent2 = PCommand::new("sh").args(["-c", "sleep 5"]).spawn().unwrap();
        let mut wd2 = spawn_death_watchdog(parent2.id(), victim2.id()).unwrap();
        let _ = victim2.wait();
        let mut wd2_done = false;
        for _ in 0..40 {
            if matches!(wd2.try_wait(), Ok(Some(_))) { wd2_done = true; break; }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(wd2_done, "watchdog does not linger after normal child stop");
        let _ = wd2.wait();
        let _ = parent2.kill();
        let _ = parent2.wait();
    }

    #[test]
    fn orphan_filter_only_matches_orphaned_managed_cloudflared() {
        assert!(is_managed_orphan(1, "", "cloudflared", "/home/u/.config/pi-rune/bin/cloudflared tunnel --no-autoupdate --protocol http2 --url http://127.0.0.1:4179"));
        assert!(is_managed_orphan(1091, "systemd", "cloudflared", "/opt/cloudflared tunnel --no-autoupdate run"));
        assert!(!is_managed_orphan(12345, "pi-client", "cloudflared", "cloudflared tunnel --no-autoupdate --url http://127.0.0.1:4179"));
        assert!(!is_managed_orphan(12345, "pi-client-bin", "cloudflared", "cloudflared tunnel --no-autoupdate run"));
        assert!(!is_managed_orphan(1091, "systemd", "cloudflared", "/usr/bin/cloudflared --config /etc/cloudflared/config.yml run"));
        assert!(!is_managed_orphan(1091, "systemd", "bash", "cloudflared --no-autoupdate --url http://127.0.0.1:4179"));
    }

    #[test]
    fn readiness_marker_rejects_cloudflare_error_pages() {
        assert!(body_proves_pi_rune("{\"ok\":true,\"name\":\"pi-rune-remote\",\"version\":\"0.0.19\"}"));
        assert!(!body_proves_pi_rune("<html><title>Error 1016</title>Origin DNS error</html>"));
        assert!(!body_proves_pi_rune(""));
    }

    #[test]
    #[ignore = "live network check; pass PI_RUNE_LIVE_TUN_URL via env"]
    fn live_public_probe_accepts_real_tunnel_and_rejects_1016() {
        let u = std::env::var("PI_RUNE_LIVE_TUN_URL").expect("PI_RUNE_LIVE_TUN_URL set");
        assert!(probe_public_ready(&u), "live URL must pass readiness probe: {u}");
        assert!(!probe_public_ready("https://pi-rune-definitely-nonexistent-83920147.trycloudflare.com"), "bogus URL returning 1016 must NOT pass probe");
    }

    #[test]
    fn official_asset_matrix_covers_windows_macos_linux() {
        assert_eq!(asset_for("linux", "x86_64").unwrap().file_name, "cloudflared-linux-amd64");
        assert_eq!(asset_for("linux", "aarch64").unwrap().file_name, "cloudflared-linux-arm64");
        let win = asset_for("windows", "x86_64").unwrap();
        assert_eq!(win.file_name, "cloudflared-windows-amd64.exe");
        assert_eq!(win.kind, AssetKind::BareBinary);
        let mac = asset_for("macos", "aarch64").unwrap();
        assert_eq!(mac.file_name, "cloudflared-darwin-arm64.tgz");
        assert_eq!(mac.kind, AssetKind::TarGz);
        assert_eq!(asset_for("macos", "x86_64").unwrap().kind, AssetKind::TarGz);
        assert!(asset_for("linux", "riscv128").is_err());
        // Managed binary path carries .exe suffix on Windows via EXE_SUFFIX semantics.
        assert!(managed_binary_name().starts_with("cloudflared"));
    }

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
        let _g = crate::remote_web::global_server_test_lock();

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
            if st.running && st.candidate_base.as_deref() == Some("https://unit-test-quick.trycloudflare.com") {
                got_quick = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(got_quick, "quick url parsed: {:?}", status());
        // Fake domain is unreachable -> candidate is parsed, but public_base stays unverified
        // and external_pairing_url refuses to hand out a link that could 1016.
        assert_eq!(status().public_base, None, "unverified URL must not become ready public_base");
        assert_eq!(external_pairing_url("tok123"), None, "pairing URL withheld until public health probe passes");

        // Switch to named tunnel via start_named -> stops quick automatically.
        let r2 = start_named("eyJhIjoiZmFrZV90b2tlbl90ZXN0XzEyMzQ1Njc4OQ", "https://pi.example.com/");
        assert!(r2.is_ok(), "{r2:?}");
        let st = status();
        assert!(st.running && st.mode == "named");
        assert_eq!(st.candidate_base.as_deref(), Some("https://pi.example.com"));
        assert_eq!(st.public_base, None, "named tunnel also waits for public verification");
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
    #[ignore = "kills its own host process with SIGKILL via external harness"]
    fn sigkill_harness_spawns_real_tunnel_and_reports_pids() {
        let port = crate::remote_web::start_server(crate::remote_web::ServeOptions {
            bind: "127.0.0.1".into(),
            port: 0,
            token: "sigkill-tok".into(),
            default_cwd: std::env::temp_dir(),
        }).unwrap().port;
        start_quick(port).expect("start quick tunnel");
        let cf_pid = {
            let m = mgr().lock().unwrap();
            let rt = m.runtime.as_ref().unwrap();
            let r = rt.lock().unwrap();
            r.child.id()
        };
        println!("HARNESS_PIDS host={} cf={cf_pid}", std::process::id());
        std::thread::sleep(Duration::from_secs(30));
    }

    #[test]
    #[ignore = "requires internet and cloudflared binary"]
    fn live_cloudflared_quick_reaches_local_server_over_public_https() {
        let _g = crate::remote_web::global_server_test_lock();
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
        for _ in 0..300 {
            if let Some(u) = status().public_base {
                base = Some(u);
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let base = base.expect("verified public trycloudflare URL (probe passed)");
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
