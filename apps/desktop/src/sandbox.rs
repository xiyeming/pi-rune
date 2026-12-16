//! Optional bubblewrap isolation for the spawned `pi` process.
//!
//! The whole pi child runs inside one bwrap sandbox: the root filesystem is read-only, the active
//! workspace and `~/.pi` are writable, `/tmp` is private, and common credential directories are
//! masked. This is a process boundary for model tools, not a credential proxy: secrets visible in
//! the environment or `~/.pi` remain visible to pi itself. Network can be removed for offline
//! tasks.

use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use crate::settings::Prefs;

#[derive(Debug)]
pub struct Launched {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub warning: Option<String>,
}

/// Whether `bwrap` is on PATH, without spawning a probe (used by the settings page every frame).
pub fn bwrap_installed() -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            let candidate = dir.join("bwrap");
            candidate.is_file()
                && std::fs::metadata(&candidate)
                    .map(|meta| meta.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
        })
    })
}

/// Whether `bwrap` exists and can create a minimal sandbox in this environment.
pub fn bwrap_available() -> bool {
    let probe = std::process::Command::new("bwrap")
        .args(["--die-with-parent", "--ro-bind", "/", "/", "--", "true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    matches!(probe, Ok(status) if status.success())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).filter(|home| !home.as_os_str().is_empty())
}

/// The bwrap argument prefix (up to and including `--`) for `program`/`args`. Pure so tests can
/// inspect the policy without depending on the host's bubblewrap installation.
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
        // Mask credentials the model tools have no business reading even read-only.
        for rel in [".ssh", ".aws", ".gnupg", ".docker", ".kube", ".config/pi-rune"] {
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

/// Wraps the pi launch when `prefs.sandbox` is on. Falls back to the direct launch with a warning
/// when bubblewrap is unavailable or the workspace cannot be bound, so the client stays usable.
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
                warning: Some(format!("Sandbox unavailable: cannot create {}: {error}; running pi unsandboxed", pi_dir.display())),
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
    let sandboxed = sandbox_args(prefs, &program_text, &args, &cwd, home.as_deref());
    let mut env = env;
    env.push(("PI_RUNE_SANDBOX".to_owned(), "1".to_owned()));
    Launched { program: PathBuf::from("bwrap"), args: sandboxed, env, warning: None }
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

    #[test]
    fn disabled_sandbox_is_a_passthrough() {
        let prefs = Prefs::default();
        let launched = wrap(&prefs, PathBuf::from("pi"), vec!["--mode".into()], Vec::new(), None);
        assert_eq!(launched.program, PathBuf::from("pi"));
        assert_eq!(launched.args, vec!["--mode"]);
        assert!(launched.warning.is_none());
    }
}
