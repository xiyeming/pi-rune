use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Value, json};

pub const GUARD_JS: &str = include_str!("../../../apps/desktop/pi-extensions/pi-rune-guard.js");
pub const WEB_HTML: &str = include_str!("../../../apps/desktop/src/remote_web_page.html");
pub const WEB_CSS: &str = include_str!("../../../apps/desktop/src/remote_web_page.css");
pub const WEB_JS: &str = include_str!("../../../apps/desktop/src/remote_web_page.js");

pub const DEFAULT_PORT: u16 = 4179;
pub const MIN_PUBLIC_TOKEN_LEN: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyKind {
    /// Guard `smart` mode + --no-extensions (only explicit guard -e loaded).
    Guarded,
    /// Guard `strict` mode (asks before every tool call).
    Strict,
    /// Read-only tools only (`--tools read`) + guard; model cannot run bash or write/edit.
    ReadOnly,
    /// Guard `off` + --no-extensions: model runs without tool approvals. Trusted env only.
    Auto,
}

impl PolicyKind {
    pub fn guard_id(self) -> &'static str {
        match self {
            PolicyKind::Guarded => "smart",
            PolicyKind::Strict => "strict",
            PolicyKind::ReadOnly => "smart",
            PolicyKind::Auto => "off",
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            PolicyKind::Guarded => "guarded",
            PolicyKind::Strict => "strict",
            PolicyKind::ReadOnly => "readonly",
            PolicyKind::Auto => "auto",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub bind: String,
    pub port: u16,
    pub workspaces: Vec<PathBuf>,
    pub state_dir: PathBuf,
    pub token: String,
    pub token_from_file: bool,
    pub policy: PolicyKind,
    pub allow_project_extensions: bool,
    pub max_sessions: usize,
    pub idle_timeout_secs: u64,
    pub behind_proxy: bool,
    pub trusted_proxies: Vec<IpAddr>,
    pub public_base: Option<String>,
    pub extra_hosts: Vec<String>,
    pub max_body_bytes: usize,
    pub max_http_conns: usize,
    pub pi_bin: PathBuf,
    pub trust_all_hosts_for_tests: bool,
}

impl ServerConfig {
    pub fn guard_ext_path(&self) -> PathBuf {
        self.state_dir.join("guard").join("pi-rune-guard.js")
    }
    pub fn guard_cfg_path(&self) -> PathBuf {
        self.state_dir.join("guard").join("permissions.json")
    }
    pub fn session_root(&self) -> PathBuf {
        self.state_dir.join("sessions")
    }
    pub fn server_token_path(&self) -> PathBuf {
        self.state_dir.join("server-token")
    }

    /// Pure CLI parser: takes explicit `args` (without argv[0]) and optional env token string so tests
    /// never mutate process environment. Pass `env_token` from `std::env::var` in main.rs.
    pub fn from_args(args: &[String], env_token: Option<String>) -> Result<Option<Self>, String> {
        let mut bind = "127.0.0.1".to_owned();
        let mut port: u16 = DEFAULT_PORT;
        let mut workspaces: Vec<PathBuf> = Vec::new();
        let mut state_dir: Option<PathBuf> = None;
        let mut token_arg: Option<String> = None;
        let mut token_file: Option<PathBuf> = None;
        let mut policy = PolicyKind::Guarded;
        let mut allow_project_extensions = false;
        let mut max_sessions: usize = 8;
        let mut idle_timeout_secs: u64 = 1800;
        let mut behind_proxy = false;
        let mut public_base: Option<String> = None;
        let mut extra_hosts: Vec<String> = Vec::new();
        let mut pi_bin: Option<PathBuf> = None;

        let mut i = 0;
        while i < args.len() {
            let a = args[i].as_str();
            let next = |i: &mut usize| -> Result<String, String> {
                *i += 1;
                args.get(*i).cloned().ok_or_else(|| format!("参数 {a} 缺少值"))
            };
            match a {
                "-h" | "--help" => return Ok(None),
                "--bind" => bind = next(&mut i)?,
                "--port" => {
                    let v = next(&mut i)?;
                    port = v.parse::<u16>().map_err(|_| format!("端口无效: {v}"))?;
                }
                "--workspace" | "--workspace-root" | "--dir" => workspaces.push(PathBuf::from(next(&mut i)?)),
                "--state-dir" => state_dir = Some(PathBuf::from(next(&mut i)?)),
                "--token" => token_arg = Some(next(&mut i)?),
                "--token-file" => token_file = Some(PathBuf::from(next(&mut i)?)),
                "--policy" => {
                    let v = next(&mut i)?;
                    policy = match v.as_str() {
                        "guarded" | "smart" => PolicyKind::Guarded,
                        "strict" => PolicyKind::Strict,
                        "readonly" | "read-only" => PolicyKind::ReadOnly,
                        "auto" | "off" => PolicyKind::Auto,
                        other => return Err(format!("未知 --policy `{other}`（可选 guarded / strict / readonly / auto）")),
                    };
                }
                "--allow-project-extensions" => allow_project_extensions = true,
                "--max-sessions" => {
                    let v = next(&mut i)?;
                    max_sessions = v.parse::<usize>().map_err(|_| "--max-sessions 需为正整数".to_owned())?.clamp(1, 64);
                }
                "--idle-timeout" => {
                    let v = next(&mut i)?;
                    idle_timeout_secs = v.parse::<u64>().map_err(|_| "--idle-timeout 需为非负秒数（0 表示禁用闲置回收）".to_owned())?;
                }
                "--behind-proxy" => behind_proxy = true,
                "--public-base" => public_base = Some(next(&mut i)?),
                "--extra-host" => extra_hosts.push(next(&mut i)?),
                "--pi-bin" => pi_bin = Some(PathBuf::from(next(&mut i)?)),
                other => return Err(format!("未知参数 `{other}`（运行 --help 查看帮助）")),
            }
            i += 1;
        }

        let bind_ip: IpAddr = bind.parse().map_err(|_| format!("--bind 需为 IP 地址（如 127.0.0.1 / 0.0.0.0），收到 `{bind}`"))?;
        let bind = bind_ip.to_string();

        if workspaces.is_empty() {
            workspaces.push(std::env::current_dir().map_err(|e| e.to_string())?);
        }
        let mut canon_ws = Vec::new();
        for w in workspaces {
            let c = fs::canonicalize(&w).map_err(|_| format!("工作区目录不存在: {}", w.display()))?;
            if !c.is_dir() {
                return Err(format!("工作区路径不是目录: {}", c.display()));
            }
            if !canon_ws.contains(&c) {
                canon_ws.push(c);
            }
        }

        let default_state = default_state_dir();
        let state_dir = state_dir.unwrap_or(default_state);
        ensure_private_dir(&state_dir)?;
        ensure_private_dir(&state_dir.join("guard"))?;
        ensure_private_dir(&state_dir.join("sessions"))?;
        let state_dir = fs::canonicalize(&state_dir).map_err(|e| e.to_string())?;

        // Token resolution: --token-file (create if absent) -> --token -> env -> persistent server-token file.
        let mut token_from_file = false;
        let token = if let Some(tf) = token_file {
            if tf.is_file() {
                let t = fs::read_to_string(&tf).map_err(|e| format!("读取 --token-file 失败: {e}"))?.trim().to_owned();
                if t.is_empty() {
                    return Err("--token-file 内容为空".into());
                }
                t
            } else {
                if let Some(parent) = tf.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let t = random_hex(16);
                write_private_file(&tf, t.as_bytes())?;
                token_from_file = true;
                t
            }
        } else if let Some(t) = token_arg {
            t.trim().to_owned()
        } else if let Some(t) = env_token.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
            t
        } else {
            let tf = state_dir.join("server-token");
            if tf.is_file() {
                let existing = fs::read_to_string(&tf).map_err(|e| e.to_string())?.trim().to_owned();
                if existing.len() >= MIN_PUBLIC_TOKEN_LEN {
                    token_from_file = true;
                    existing
                } else {
                    let t = random_hex(16);
                    write_private_file(&tf, t.as_bytes())?;
                    token_from_file = true;
                    t
                }
            } else {
                let t = random_hex(16);
                write_private_file(&tf, t.as_bytes())?;
                token_from_file = true;
                t
            }
        };

        if token.is_empty() {
            return Err("令牌不能为空".into());
        }
        if !bind_ip.is_loopback() && token.chars().count() < MIN_PUBLIC_TOKEN_LEN {
            return Err(format!(
                "非回环公网/局域网监听要求令牌至少 {MIN_PUBLIC_TOKEN_LEN} 个字符（当前 {} 个）；请使用强随机令牌或省略 --token 让服务端自动生成 32 位十六进制令牌写入 0600 文件",
                token.chars().count()
            ));
        }

        // Materialize guard extension + server-owned permissions.json (preserves prior allow rules).
        let guard_ext = state_dir.join("guard").join("pi-rune-guard.js");
        if fs::read_to_string(&guard_ext).ok().as_deref() != Some(GUARD_JS) {
            write_private_file(&guard_ext, GUARD_JS.as_bytes())?;
        }
        let guard_cfg = state_dir.join("guard").join("permissions.json");
        let existing_allow = fs::read_to_string(&guard_cfg)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.get("allow").and_then(Value::as_array).cloned())
            .unwrap_or_default()
            .into_iter()
            .filter(|x| x.is_string())
            .collect::<Vec<Value>>();
        let mode = policy.guard_id();
        let cfg_json = json!({ "mode": mode, "allow": existing_allow, "language": "zh-CN" });
        let mut pretty = serde_json::to_string_pretty(&cfg_json).map_err(|e| e.to_string())?;
        pretty.push('\n');
        write_private_file(&guard_cfg, pretty.as_bytes())?;

        let mut trusted_proxies = vec![IpAddr::from([127, 0, 0, 1]), "::1".parse::<IpAddr>().map_err(|e| format!("{e}"))?];
        if let Ok(extra_tp) = std::env::var("PI_RUNE_TRUSTED_PROXIES") {
            for item in extra_tp.split(',') {
                if let Ok(ip) = item.trim().parse::<IpAddr>() {
                    trusted_proxies.push(ip);
                }
            }
        }

        let pi_bin = pi_bin.unwrap_or_else(|| PathBuf::from("pi"));

        Ok(Some(Self {
            bind,
            port,
            workspaces: canon_ws,
            state_dir,
            token,
            token_from_file,
            policy,
            allow_project_extensions,
            max_sessions,
            idle_timeout_secs,
            behind_proxy,
            trusted_proxies,
            public_base,
            extra_hosts,
            max_body_bytes: 12 * 1024 * 1024,
            max_http_conns: 128,
            pi_bin,
            trust_all_hosts_for_tests: false,
        }))
    }

    pub fn pub_usage() -> &'static str {
        r#"pi-rune-server — standalone headless Rust server for self-hosted Pi remote access
用法: pi-rune-server [选项]
  --bind <IP>               监听地址，默认 127.0.0.1（公网/局域网监听必须非弱令牌，推荐仅回环 + HTTPS 反代）
  --port <端口>             默认 4179（0 表示随机可用端口）
  --workspace <目录>        允许的工作区根目录（可重复多次；别名 --workspace-root / --dir；会话 cwd 只允许落在这些目录内）
  --state-dir <目录>        状态目录（令牌文件 0600、guard 配置、独立 sessions/ 存储），默认 ~/.local/share/pi-rune-server
  --token-file <文件>       从文件读令牌（不存在则自动生成强随机令牌并以 0600 写入，推荐）
  --token <字符串>          直接指定令牌（注意会出现在 ps 命令行里，多用户主机不推荐）
  --policy <模式>           guarded(默认,guard smart 审批) | strict(每次工具都审批) | readonly(只允许 read 工具) | auto(关闭审批,慎用)
  --max-sessions <N>        最大同时存活会话子进程数，默认 8（超出拒绝新建，防内存耗尽）
  --idle-timeout <秒>       空闲会话子进程自动回收秒数，默认 1800（30 分钟；0 禁用；磁盘历史保留可随时恢复）
  --behind-proxy            反向代理（Caddy/Nginx）后启用：仅对可信回环代理采信 X-Forwarded-For 真实 IP 做限速
  --public-base <URL>       对外访问基准 URL（如 https://pi.example.com），自动把该域名加入 Host 白名单
  --extra-host <域名>       追加允许的 Host 域名（可重复多次）
  --allow-project-extensions 允许加载项目内 .pi/extensions（默认禁用防恶意项目代码自启，仅强制加载 guard）
  --pi-bin <路径>           pi 可执行文件路径，默认从 PATH 查找 `pi`
环境变量:
  PI_RUNE_SERVER_TOKEN      未传 --token/--token-file 时使用的访问令牌
  PI_RUNE_TRUSTED_PROXIES   额外可信代理 IP（逗号分隔，追加到默认 127.0.0.1, ::1；用于 --behind-proxy 限速 XFF 判定）
  PI_RUNE_REMOTE_HOSTS      额外允许的 Host 域名（逗号分隔，等价于可传多次的 --extra-host）"#
    }
}

pub fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes.max(1)];
    if getrandom::getrandom(&mut b).is_err() {
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let pid = std::process::id() as u128;
        let hex = format!("{:032x}{:032x}", nanos, nanos ^ (pid << 64) ^ 0x9e3779b97f4a7c15);
        for (i, slot) in b.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap_or(0);
        }
    }
    b.truncate(bytes);
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn default_state_dir() -> PathBuf {
    if let Ok(d) = std::env::var("XDG_DATA_HOME")
        && !d.trim().is_empty() {
            return PathBuf::from(d).join("pi-rune-server");
        }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join(".local").join("share").join("pi-rune-server")
}

pub fn ensure_private_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("创建目录 {} 失败: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

pub fn write_private_file(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
        f.write_all(data).map_err(|e| e.to_string())?;
        f.sync_all().ok();
    }
    #[cfg(not(unix))]
    fs::write(&tmp, data).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Visual anti-phishing badge derived from local secret that never leaves the host.
pub fn compute_badge(secret_hex: &str) -> String {
    const EMOJIS: [&str; 16] = ["🦊", "🐼", "🦉", "🐳", "🦋", "🐢", "🦁", "🐸", "🦄", "🐙", "🌊", "🔥", "🌈", "⭐", "🍀", "🍋"];
    let mut out = String::new();
    for salt in [11u64, 37, 91] {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in secret_hex.as_bytes().iter().copied().chain(salt.to_le_bytes()) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        out.push_str(EMOJIS[(h % EMOJIS.len() as u64) as usize]);
    }
    let mut h2: u64 = 0xcbf29ce484222325;
    for b in secret_hex.as_bytes().iter().rev() {
        h2 ^= *b as u64;
        h2 = h2.wrapping_mul(0x100000001b3);
    }
    out.push_str(&format!(" · {:04X}", (h2 & 0xFFFF) as u16));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_bind_rejects_weak_token_and_token_file_is_0600_and_persistent() {
        let tmp = std::env::temp_dir().join(format!("pi-srv-cfg-{}", random_hex(6)));
        let ws = tmp.join("ws");
        fs::create_dir_all(&ws).unwrap();

        // Weak explicit token on 0.0.0.0 must fail.
        let args: Vec<String> = ["--bind", "0.0.0.0", "--port", "0", "--token", "short", "--state-dir", tmp.to_str().unwrap(), "--workspace", ws.to_str().unwrap()]
            .iter().map(|s| s.to_string()).collect();
        assert!(ServerConfig::from_args(&args, None).is_err(), "weak public token refused");

        // Loopback auto-token persists to file with 0600 across runs.
        let args_loop: Vec<String> = ["--port", "0", "--state-dir", tmp.to_str().unwrap(), "--workspace", ws.to_str().unwrap()]
            .iter().map(|s| s.to_string()).collect();
        let c1 = ServerConfig::from_args(&args_loop, None).unwrap().unwrap();
        let c2 = ServerConfig::from_args(&args_loop, None).unwrap().unwrap();
        assert_eq!(c1.token, c2.token, "auto token persists across restarts");
        assert_eq!(c1.token.len(), 32);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(c1.server_token_path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Default policy writes guard config with smart mode.
        let cfg_text = fs::read_to_string(c1.guard_cfg_path()).unwrap();
        assert!(cfg_text.contains("\"mode\": \"smart\""));
        assert!(c1.guard_ext_path().is_file());

        // Policy readonly sets mode smart guard + read_only tools via policy enum.
        let args_ro: Vec<String> = ["--port", "0", "--policy", "readonly", "--state-dir", tmp.to_str().unwrap(), "--workspace", ws.to_str().unwrap()]
            .iter().map(|s| s.to_string()).collect();
        let c_ro = ServerConfig::from_args(&args_ro, None).unwrap().unwrap();
        assert_eq!(c_ro.policy, PolicyKind::ReadOnly);

        // Duplicate workspace flags (including aliases) collapse to one canonical root.
        let args_dup: Vec<String> = [
            "--port", "0", "--state-dir", tmp.to_str().unwrap(),
            "--workspace", ws.to_str().unwrap(), "--dir", ws.to_str().unwrap(),
        ].iter().map(|s| s.to_string()).collect();
        let c_dup = ServerConfig::from_args(&args_dup, None).unwrap().unwrap();
        assert_eq!(c_dup.workspaces.len(), 1, "workspace roots must be deduplicated");

        let _ = fs::remove_dir_all(&tmp);
    }
}
