//! Optional OS-level isolation for the spawned `pi` process.
//!
//! One backend per platform:
//! * **Linux** — bubblewrap (`bwrap`): read-only root, workspace + `~/.pi` writable, private `/tmp`,
//!   masked credential directories, optional network namespace removal.
//! * **macOS** — Seatbelt (`/usr/bin/sandbox-exec`) with a generated SBPL profile: writes limited
//!   to the workspace, `~/.pi` and a private temp directory; credential directories unreadable;
//!   optional network denial.
//! * **Windows** — AppContainer: pi is launched by our own helper mode in an AppContainer SID
//!   whose ACL grants cover only the workspace, `~/.pi`, the guard extension and permissions file;
//!   credential directories stay inaccessible by default; optional capabilities grant network.
//!
//! These are process boundaries for model tools, not credential proxies: secrets in the
//! environment or `~/.pi` remain visible to pi itself. The sandbox applies to the next pi process
//! after enabling it in Settings › Security.

use std::path::{Path, PathBuf};

use crate::settings::Prefs;

#[derive(Debug)]
pub struct Launched {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub warning: Option<String>,
}

/// Human-readable backend for the current OS.
pub fn backend_name() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "bubblewrap"
    }
    #[cfg(target_os = "macos")]
    {
        "Seatbelt (sandbox-exec)"
    }
    #[cfg(windows)]
    {
        "AppContainer"
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        "unsupported platform"
    }
}

/// Whether the backend is available, checked without launching a probe where possible.
pub fn installed() -> bool {
    #[cfg(target_os = "linux")]
    {
        bwrap_installed()
    }
    #[cfg(target_os = "macos")]
    {
        sandbox_exec_installed()
    }
    #[cfg(windows)]
    {
        true
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        false
    }
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let raw = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    #[cfg(not(windows))]
    let raw = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    raw.map(PathBuf::from).filter(|home| !home.as_os_str().is_empty())
}

// ---------------------------------------------------------------------------------------------
// Linux: bubblewrap
// ---------------------------------------------------------------------------------------------

#[cfg(target_os = "linux")]
pub fn bwrap_installed() -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            let candidate = dir.join("bwrap");
            candidate.is_file()
                && std::fs::metadata(&candidate)
                    .map(|meta| {
                        use std::os::unix::fs::PermissionsExt;
                        meta.permissions().mode() & 0o111 != 0
                    })
                    .unwrap_or(false)
        })
    })
}

#[cfg(target_os = "linux")]
fn bwrap_available() -> bool {
    let probe = std::process::Command::new("bwrap")
        .args(["--die-with-parent", "--ro-bind", "/", "/", "--", "true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    matches!(probe, Ok(status) if status.success())
}

/// The bwrap argument prefix (up to and including `--`) for `program`/`args`. Pure so tests can
/// inspect the policy without depending on the host's bubblewrap installation.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn sandbox_args(prefs: &Prefs, program: &str, args: &[String], cwd: &Path, home: Option<&Path>) -> Vec<String> {
    let mut out = vec![
        "--die-with-parent".to_owned(),
        "--new-session".to_owned(),
        "--unshare-pid".to_owned(),
        "--unshare-ipc".to_owned(),
        "--unshare-uts".to_owned(),
        "--ro-bind".to_owned(),
        "/".to_owned(),
        "/".to_owned(),
        "--dev".to_owned(),
        "/dev".to_owned(),
        "--proc".to_owned(),
        "/proc".to_owned(),
        "--tmpfs".to_owned(),
        "/tmp".to_owned(),
    ];
    if !prefs.sandbox_allow_network {
        out.push("--unshare-net".to_owned());
    }
    let cwd = cwd.to_string_lossy().into_owned();
    out.extend(["--bind".to_owned(), cwd.clone(), cwd]);
    if let Some(home) = home {
        let pi_dir = home.join(".pi");
        if pi_dir.is_dir() {
            let pi = pi_dir.to_string_lossy().into_owned();
            out.extend(["--bind".to_owned(), pi.clone(), pi]);
        }
        // Mask credentials the model tools have no business reading even read-only. The
        // pi-rune config directory itself must stay readable: the guard extension and its
        // permissions file live there, and both are read-only inside the sandbox.
        for rel in [".ssh", ".aws", ".gnupg", ".docker", ".kube", ".config/pi-rune/plugins-data"] {
            let path = home.join(rel);
            if path.is_dir() {
                let path = path.to_string_lossy().into_owned();
                out.extend(["--tmpfs".to_owned(), path]);
            }
        }
    }
    out.push("--".to_owned());
    out.push(program.to_owned());
    out.extend(args.iter().cloned());
    out
}

#[cfg(target_os = "linux")]
fn wrap_platform(
    prefs: &Prefs,
    program: PathBuf,
    args: Vec<String>,
    mut env: Vec<(String, String)>,
    cwd: &Path,
) -> Launched {
    let home = home_dir();
    if let Some(home) = &home {
        let pi_dir = home.join(".pi");
        if !pi_dir.exists()
            && let Err(error) = std::fs::create_dir_all(&pi_dir)
        {
            return Launched {
                program,
                args,
                env,
                warning: Some(format!(
                    "Sandbox unavailable: cannot create {}: {error}; running pi unsandboxed",
                    pi_dir.display()
                )),
            };
        }
    }
    if !bwrap_available() {
        return Launched {
            program,
            args,
            env,
            warning: Some("Sandbox unavailable: bubblewrap (bwrap) is not installed or user namespaces are disabled; running pi unsandboxed".to_owned()),
        };
    }
    let program_text = program.to_string_lossy().into_owned();
    let sandboxed = sandbox_args(prefs, &program_text, &args, cwd, home.as_deref());
    env.push(("PI_RUNE_SANDBOX".to_owned(), "1".to_owned()));
    Launched { program: PathBuf::from("bwrap"), args: sandboxed, env, warning: None }
}

// ---------------------------------------------------------------------------------------------
// macOS: Seatbelt (sandbox-exec)
// ---------------------------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn sandbox_exec_installed() -> bool {
    Path::new("/usr/bin/sandbox-exec").is_file()
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn sbpl_quote(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' => out.push(' '),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Builds the SBPL profile for the Seatbelt backend. Pure so the policy can be snapshot-tested on
/// any host. Seatbelt is last-match-wins: blanket write denial comes before the scoped allows, and
/// read-denial masks come after the allows so they also hold inside a writable workspace.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn seatbelt_profile(prefs: &Prefs, cwd: &Path, home: Option<&Path>, temp: &Path) -> String {
    let canon = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let cwd = canon(cwd);
    let temp = canon(temp);
    let mut allow = vec![cwd.clone(), temp];
    let mut deny_read = Vec::new();
    let mut deny_write = Vec::new();
    if let Some(home) = home {
        let home = canon(home);
        let pi = canon(&home.join(".pi"));
        if pi.is_dir() {
            allow.push(pi);
        }
        let config = canon(&home.join(".config/pi-rune"));
        deny_write.push(config);
        for rel in [".ssh", ".aws", ".gnupg", ".docker", ".kube", ".config/pi-rune/plugins-data"] {
            deny_read.push(home.join(rel));
        }
    }
    let mut profile = String::from("(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write*\n");
    for path in &allow {
        profile.push_str(&format!("  (subpath {})\n", sbpl_quote(path)));
    }
    for device in ["/dev/null", "/dev/zero", "/dev/tty", "/dev/dtracehelper"] {
        profile.push_str(&format!("  (literal {})\n", sbpl_quote(Path::new(device))));
    }
    profile.push_str("  (subpath \"/dev/fd\")\n  (regex #\"^/dev/ttys[0-9]+$\")\n)\n");
    if !deny_read.is_empty() {
        profile.push_str("(deny file-read* file-write*\n");
        for path in &deny_read {
            profile.push_str(&format!("  (subpath {})\n", sbpl_quote(path)));
        }
        profile.push_str(")\n");
    }
    if !deny_write.is_empty() {
        profile.push_str("(deny file-write*\n");
        for path in &deny_write {
            profile.push_str(&format!("  (subpath {})\n", sbpl_quote(path)));
        }
        profile.push_str(")\n");
    }
    if !prefs.sandbox_allow_network {
        profile.push_str("(deny network*)\n");
    }
    profile
}

#[cfg(target_os = "macos")]
fn wrap_platform(
    prefs: &Prefs,
    program: PathBuf,
    args: Vec<String>,
    mut env: Vec<(String, String)>,
    cwd: &Path,
) -> Launched {
    if !sandbox_exec_installed() {
        return Launched {
            program,
            args,
            env,
            warning: Some("Sandbox unavailable: /usr/bin/sandbox-exec was not found; running pi unsandboxed".to_owned()),
        };
    }
    let home = home_dir();
    let temp = home
        .as_ref()
        .map(|home| home.join(".pi").join("rune-tmp"))
        .unwrap_or_else(|| cwd.join(".pi-rune-tmp"));
    if let Err(error) = std::fs::create_dir_all(&temp) {
        return Launched {
            program,
            args,
            env,
            warning: Some(format!(
                "Sandbox unavailable: cannot create temp directory {}: {error}; running pi unsandboxed",
                temp.display()
            )),
        };
    }
    let profile = seatbelt_profile(prefs, cwd, home.as_deref(), &temp);
    let temp_env = std::fs::canonicalize(&temp).unwrap_or_else(|_| temp.clone());
    env.push(("PI_RUNE_SANDBOX".to_owned(), "1".to_owned()));
    env.push(("TMPDIR".to_owned(), temp_env.to_string_lossy().into_owned()));
    let mut sandboxed = vec!["-p".to_owned(), profile, program.to_string_lossy().into_owned()];
    sandboxed.extend(args);
    Launched {
        program: PathBuf::from("/usr/bin/sandbox-exec"),
        args: sandboxed,
        env,
        warning: None,
    }
}

// ---------------------------------------------------------------------------------------------
// Windows: AppContainer helper mode (the helper lives in crates/pi-sandbox-win)
// ---------------------------------------------------------------------------------------------

#[cfg(windows)]
fn resolve_program(program: &Path) -> PathBuf {
    if program.components().count() > 1 {
        return program.to_path_buf();
    }
    let name = program.to_string_lossy();
    let exe = format!("{name}.exe");
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(&exe);
            if candidate.is_file() {
                return candidate;
            }
            let raw = dir.join(&*name);
            if raw.is_file() {
                return raw;
            }
        }
    }
    program.to_path_buf()
}

/// Arguments from `--pi-sandbox-helper` on, before the helper parses the child command after `--`.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_helper_args(
    prefs: &Prefs,
    program: &Path,
    args: &[String],
    cwd: &Path,
    home: Option<&Path>,
    guard_extensions: Option<&Path>,
    permissions: Option<&Path>,
) -> Vec<String> {
    let cwd_text = cwd.to_string_lossy().into_owned();
    let mut out = vec![
        "--pi-sandbox-helper".to_owned(),
        "--allow-network".to_owned(),
        if prefs.sandbox_allow_network { "1" } else { "0" }.to_owned(),
        "--cwd".to_owned(),
        cwd_text.clone(),
    ];
    if let Some(home) = home {
        let pi_dir = home.join(".pi");
        let temp = pi_dir.join("rune-tmp");
        out.extend(["--temp".to_owned(), temp.to_string_lossy().into_owned()]);
        out.extend(["--grant-rw".to_owned(), pi_dir.to_string_lossy().into_owned()]);
        out.extend(["--grant-rw".to_owned(), temp.to_string_lossy().into_owned()]);
    }
    if let Some(extensions) = guard_extensions.filter(|path| path.is_dir()) {
        out.extend(["--grant-ro".to_owned(), extensions.to_string_lossy().into_owned()]);
    }
    if let Some(permissions) = permissions.filter(|path| path.is_file()) {
        out.extend(["--grant-ro-file".to_owned(), permissions.to_string_lossy().into_owned()]);
    }
    out.extend(["--grant-rw".to_owned(), cwd_text]);
    if let Some(parent) = program.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        out.extend(["--grant-ro".to_owned(), parent.to_string_lossy().into_owned()]);
    }
    out.push("--".to_owned());
    out.push(program.to_string_lossy().into_owned());
    out.extend(args.iter().cloned());
    out
}

#[cfg(windows)]
fn wrap_platform(
    prefs: &Prefs,
    program: PathBuf,
    args: Vec<String>,
    mut env: Vec<(String, String)>,
    cwd: &Path,
) -> Launched {
    let home = home_dir();
    if let Some(home) = &home {
        let pi_dir = home.join(".pi");
        if let Err(error) = std::fs::create_dir_all(pi_dir.join("rune-tmp")) {
            return Launched {
                program,
                args,
                env,
                warning: Some(format!(
                    "Sandbox unavailable: cannot create temp directory: {error}; running pi unsandboxed"
                )),
            };
        }
    }
    let program = resolve_program(&program);
    let extensions = crate::guard::extension_path().parent().map(Path::to_path_buf);
    let permissions = crate::guard::permissions_path();
    let args = windows_helper_args(
        prefs,
        &program,
        &args,
        cwd,
        home.as_deref(),
        extensions.as_deref(),
        Some(permissions.as_path()),
    );
    let helper = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("pi-client.exe"));
    env.push(("PI_RUNE_SANDBOX".to_owned(), "1".to_owned()));
    Launched { program: helper, args, env, warning: None }
}

/// Wraps the pi launch when `prefs.sandbox` is on. Falls back to the direct launch with a warning
/// when the platform backend is unavailable, so the client stays usable.
pub fn wrap(
    prefs: &Prefs,
    program: PathBuf,
    args: Vec<String>,
    env: Vec<(String, String)>,
    cwd: Option<&Path>,
) -> Launched {
    if !prefs.sandbox {
        return Launched { program, args, env, warning: None };
    }
    let Some(cwd) = cwd else {
        return Launched {
            program,
            args,
            env,
            warning: Some("Sandbox unavailable: no project directory to bind; running pi unsandboxed".to_owned()),
        };
    };
    let Ok(cwd) = std::fs::canonicalize(cwd) else {
        return Launched {
            program,
            args,
            env,
            warning: Some("Sandbox unavailable: project directory cannot be resolved; running pi unsandboxed".to_owned()),
        };
    };
    #[cfg(target_os = "linux")]
    return wrap_platform(prefs, program, args, env, &cwd);
    #[cfg(target_os = "macos")]
    return wrap_platform(prefs, program, args, env, &cwd);
    #[cfg(windows)]
    return wrap_platform(prefs, program, args, env, &cwd);
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Launched {
            program,
            args,
            env,
            warning: Some("Sandbox unavailable: this platform has no sandbox backend; running pi unsandboxed".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Prefs;

    #[test]
    fn sandbox_args_bind_workspace_and_toggle_network() {
        let home = std::path::Path::new("/home/tester");
        let cwd = std::path::Path::new("/home/tester/project");
        let mut prefs = Prefs { sandbox_allow_network: true, ..Prefs::default() };
        let args = sandbox_args(&prefs, "pi", &["--mode".into(), "rpc".into()], cwd, Some(home));
        assert!(args.windows(3).any(|w| w == ["--ro-bind", "/", "/"]));
        assert!(args.windows(3).any(|w| w == ["--bind", "/home/tester/project", "/home/tester/project"]));
        assert!(!args.contains(&"--unshare-net".to_owned()));
        assert!(args.ends_with(&["--".to_owned(), "pi".to_owned(), "--mode".to_owned(), "rpc".to_owned()]));
        prefs.sandbox_allow_network = false;
        let args = sandbox_args(&prefs, "pi", &[], cwd, Some(home));
        assert!(args.contains(&"--unshare-net".to_owned()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_sandbox_keeps_guard_readable_and_masks_plugin_data() {
        let fake_home = std::env::temp_dir().join(format!("pi-rune-sandbox-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&fake_home);
        std::fs::create_dir_all(fake_home.join(".ssh")).unwrap();
        std::fs::create_dir_all(fake_home.join(".config/pi-rune/plugins-data")).unwrap();
        std::fs::create_dir_all(fake_home.join(".config/pi-rune/extensions/pi-rune-guard")).unwrap();
        std::fs::write(fake_home.join(".config/pi-rune/permissions.json"), "{}").unwrap();
        let prefs = Prefs::default();
        let args = sandbox_args(&prefs, "pi", &[], &fake_home, Some(&fake_home));
        let config = fake_home.join(".config/pi-rune");
        let config_text = config.display().to_string();
        assert!(!args.contains(&config_text), "the guard config dir is readable, not masked");
        let plugin_data = config.join("plugins-data").display().to_string();
        assert!(args.windows(2).any(|w| w == ["--tmpfs", plugin_data.as_str()]));
        let ssh = fake_home.join(".ssh").display().to_string();
        assert!(args.windows(2).any(|w| w == ["--tmpfs", ssh.as_str()]));
        let _ = std::fs::remove_dir_all(&fake_home);
    }

    #[test]
    fn seatbelt_profile_orders_allows_before_masks() {
        let home = std::path::Path::new("/Users/tester");
        let cwd = std::path::Path::new("/Users/tester/project");
        let temp = std::path::Path::new("/Users/tester/.pi/rune-tmp");
        let mut prefs = Prefs { sandbox_allow_network: false, ..Prefs::default() };
        let profile = seatbelt_profile(&prefs, cwd, Some(home), temp);
        assert!(profile.starts_with("(version 1)\n(allow default)\n(deny file-write*)"));
        let allow = profile.find("(allow file-write*").unwrap();
        let mask = profile.find("(deny file-read* file-write*").unwrap();
        let config_deny = profile.rfind("(deny file-write*").unwrap();
        assert!(allow < mask && mask < config_deny, "last-match-wins order:\n{profile}");
        assert!(profile.contains("\"/Users/tester/project\""));
        assert!(profile.contains("\"/Users/tester/.config/pi-rune/plugins-data\""));
        assert!(profile.contains("(deny network*)"));
        prefs.sandbox_allow_network = true;
        let open = seatbelt_profile(&prefs, cwd, Some(home), temp);
        assert!(!open.contains("(deny network*)"));
    }

    #[test]
    fn windows_helper_args_grant_only_scoped_paths() {
        let home = std::path::Path::new("C:\\Users\\tester");
        let cwd = std::path::Path::new("C:\\Users\\tester\\project");
        let program = home.join("bin").join("pi.exe");
        let program = program.as_path();
        let prefs = Prefs { sandbox_allow_network: false, ..Prefs::default() };
        let extensions = std::path::Path::new("C:\\Users\\tester\\.config\\pi-rune\\extensions");
        let permissions = std::path::Path::new("C:\\Users\\tester\\.config\\pi-rune\\permissions.json");
        let args = windows_helper_args(&prefs, program, &["--mode".into(), "rpc".into()], cwd, Some(home), Some(extensions), Some(permissions));
        assert_eq!(args[0], "--pi-sandbox-helper");
        assert!(args.windows(2).any(|w| w == ["--allow-network", "0"]));
        assert!(args.windows(2).any(|w| w == ["--grant-rw", "C:\\Users\\tester\\project"]));
        let pi_dir = home.join(".pi").to_string_lossy().into_owned();
        assert!(args.windows(2).any(|w| w[0] == "--grant-rw" && w[1] == pi_dir));
        let bin_dir = program.parent().unwrap().to_string_lossy().into_owned();
        assert!(args.windows(2).any(|w| w[0] == "--grant-ro" && w[1] == bin_dir));
        let split = args.iter().position(|arg| arg == "--").unwrap();
        assert_eq!(args[split + 1], program.to_string_lossy());
        assert_eq!(&args[split + 2..], &["--mode", "rpc"]);
    }

    #[test]
    fn disabled_sandbox_is_a_passthrough() {
        let prefs = Prefs::default();
        let launched = wrap(&prefs, PathBuf::from("pi"), vec!["--mode".into()], Vec::new(), None);
        assert_eq!(launched.program, PathBuf::from("pi"));
        assert_eq!(launched.args, vec!["--mode"]);
        assert!(launched.warning.is_none());
    }
}
