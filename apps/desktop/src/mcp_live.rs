//! Live MCP runtime status (`pi mcp list --json`) and OAuth sign-in/out (`pi mcp login|logout`).
//!
//! Both run as Pi's documented standalone shell subcommands (they do not load session extensions
//! or start an agent). Rules enforced here from testing Pi 1.11:
//! * `pi mcp list --json` exits **1** when an enabled server fails to connect, yet stdout is still
//!   a valid report with `state: "failed"` and `error` — so parse stdout first and only fail when
//!   stdout is not a valid report. Child `stdout`/`stderr` are drained on threads with byte caps so
//!   pipes never fill, and a hard deadline kills + reaps the child.
//! * `--approve` is a session flag: `pi mcp` subcommands reject it. Saved `trust.json` governs the
//!   probe, and Pi's `note` field (e.g. "ignored because the project is not trusted") is surfaced.
//! * OAuth runs for up to `--timeout` seconds while the user finishes in a browser; we poll
//!   `try_wait` on the UI thread (never block) and kill + `wait` on cancel, timeout or Drop so no
//!   orphan login listener survives closing the window.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::Value;

use opencode_ui::palette::Pal;
use rune::{El, Tx};

use crate::state::State;

const PROBE_TIMEOUT: Duration = Duration::from_secs(25);
const PROBE_INTERVAL: Duration = Duration::from_secs(30);
const OAUTH_LOGIN_TIMEOUT_SECS: u64 = 180;
const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const STDERR_TAIL_MAX: usize = 4_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveServer {
    pub name: String,
    pub scope: String,
    pub enabled: bool,
    pub exposure: Option<String>,
    pub state: String,
    pub error: Option<String>,
    pub tools: Vec<String>,
    pub resources: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveReport {
    pub servers: Vec<LiveServer>,
    pub errors: Vec<String>,
    pub note: Option<String>,
}

/// Parses Pi's `pi mcp list --json` stdout tolerantly (unknown fields/states preserved as strings).
pub fn parse_report(raw: &str) -> Result<LiveReport, String> {
    let value: Value = serde_json::from_str(raw).map_err(|e| format!("invalid JSON from pi mcp list: {e}"))?;
    let obj = value.as_object().ok_or("pi mcp list JSON root is not an object")?;
    let mut servers = Vec::new();
    if let Some(items) = obj.get("servers").and_then(Value::as_array) {
        for item in items {
            let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let tools = item
                .get("tools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|t| t.as_str().or_else(|| t.get("name").and_then(Value::as_str)))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            servers.push(LiveServer {
                name: name.to_owned(),
                scope: item.get("scope").and_then(Value::as_str).unwrap_or("").to_owned(),
                enabled: item
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                exposure: item.get("exposure").and_then(Value::as_str).map(str::to_owned),
                state: item.get("state").and_then(Value::as_str).unwrap_or("unknown").to_owned(),
                error: item.get("error").and_then(Value::as_str).map(str::to_owned),
                tools,
                resources: item.get("resources").and_then(Value::as_bool).unwrap_or(false),
            });
        }
    }
    let errors = obj
        .get("errors")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|e| {
                    e.as_str()
                        .or_else(|| e.get("message").and_then(Value::as_str))
                        .map(str::to_owned)
                        .unwrap_or_else(|| e.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(LiveReport {
        servers,
        errors,
        note: obj.get("note").and_then(Value::as_str).map(str::to_owned),
    })
}

fn tail_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    text.chars().skip(count - max_chars).collect()
}

/// Kills and reaps a child without panicking, so Drop paths never leave zombies.
pub(crate) fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Kills the child's whole process group on Unix (when spawned with `process_group(0)`) so
/// grandchildren cannot keep holding pipes open, then reaps the direct child.
fn kill_child_group(child: &mut Child) {
    #[cfg(unix)]
    {
        let group = format!("-{}", child.id());
        let _ = Command::new("/bin/kill")
            .args(["-KILL", &group])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

struct PipeReader {
    buf: Arc<Mutex<Vec<u8>>>,
    done: Arc<AtomicBool>,
}

impl PipeReader {
    fn spawn<R: Read + Send + 'static>(mut reader: R) -> Self {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(AtomicBool::new(false));
        let b2 = Arc::clone(&buf);
        let d2 = Arc::clone(&done);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut g = b2.lock().unwrap_or_else(|e| e.into_inner());
                        if g.len() < MAX_OUTPUT_BYTES {
                            let take = n.min(MAX_OUTPUT_BYTES - g.len());
                            g.extend_from_slice(&chunk[..take]);
                        }
                    }
                }
            }
            d2.store(true, Ordering::Release);
        });
        Self { buf, done }
    }

    fn take_bytes(&self) -> Vec<u8> {
        let mut g = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *g)
    }
}

fn wait_readers_done(readers: &[&PipeReader], grace: Duration) {
    let deadline = Instant::now() + grace;
    loop {
        if readers.iter().all(|r| r.done.load(Ordering::Acquire)) || Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Runs `<program> <args...>` with a hard deadline and capped output readers.
///
/// Readers stream into shared buffers and never gate the deadline on pipe EOF: an orphaned
/// grandchild keeping stdout open can neither stall timeout return nor discard bytes already read.
fn run_capped_child(program: &Path, args: &[String], cwd: Option<&Path>, timeout: Duration) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), String> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    // Multithreaded hosts (tests, parallel probes) can hit ETXTBSY (26) when spawning a freshly
    // written executable while a sibling fork child briefly holds an inherited write fd.
    let mut attempt = 0u32;
    let mut child = loop {
        match command.spawn() {
            Ok(c) => break c,
            Err(e) if e.raw_os_error() == Some(26) && attempt < 30 => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("could not run {}: {e}", program.display())),
        }
    };
    let out_reader = child.stdout.take().map(PipeReader::spawn);
    let err_reader = child.stderr.take().map(PipeReader::spawn);

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    kill_child_group(&mut child);
                    let refs: Vec<&PipeReader> = [&out_reader, &err_reader].into_iter().flatten().collect();
                    wait_readers_done(&refs, Duration::from_millis(250));
                    let err = err_reader.as_ref().map(PipeReader::take_bytes).unwrap_or_default();
                    let tail = tail_chars(&String::from_utf8_lossy(&err), 200);
                    return Err(if tail.is_empty() {
                        format!("{} timed out after {}s", program.display(), timeout.as_secs())
                    } else {
                        format!("{} timed out after {}s: {}", program.display(), timeout.as_secs(), tail)
                    });
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                kill_child_group(&mut child);
                return Err(format!("could not poll {}: {e}", program.display()));
            }
        }
    };
    let refs: Vec<&PipeReader> = [&out_reader, &err_reader].into_iter().flatten().collect();
    // Once the direct child exits, any real output in the kernel pipe buffer drains immediately;
    // cap the grace so a background grandchild still holding the pipe cannot stall the caller.
    wait_readers_done(&refs, Duration::from_millis(400));
    let out = out_reader.as_ref().map(PipeReader::take_bytes).unwrap_or_default();
    let err = err_reader.as_ref().map(PipeReader::take_bytes).unwrap_or_default();
    Ok((status, out, err))
}

fn run_probe_program(program: &Path, args: &[String], cwd: &Path) -> Result<LiveReport, String> {
    let (status, out, err) = run_capped_child(program, args, Some(cwd), PROBE_TIMEOUT)?;
    let stdout = String::from_utf8_lossy(&out);
    // Exit code 1 is normal when a server is merely disconnected/failing: trust valid JSON stdout.
    if let Ok(report) = parse_report(&stdout) {
        return Ok(report);
    }
    let stderr_tail = tail_chars(&String::from_utf8_lossy(&err), 600);
    Err(format!("pi mcp list failed ({status}): {stderr_tail}"))
}

fn push_stderr_bounded(slot: &Arc<Mutex<String>>, bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes);
    if let Ok(mut guard) = slot.lock() {
        guard.push_str(&text);
        while guard.chars().count() > STDERR_TAIL_MAX {
            if let Some((idx, _)) = guard.char_indices().nth(200) {
                guard.drain(..idx);
            } else {
                break;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OAuthKind {
    Login,
    Logout,
}

impl OAuthKind {
    pub const fn verb(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Logout => "logout",
        }
    }
}

pub struct OAuthJob {
    pub server: String,
    pub kind: OAuthKind,
    pub child: Child,
    pub started: Instant,
    pub timeout: Duration,
    pub stderr_tail: Arc<Mutex<String>>,
}

impl Drop for OAuthJob {
    fn drop(&mut self) {
        terminate_child(&mut self.child);
    }
}

/// Runtime state for live probes and the (at most one) in-flight OAuth job.
#[derive(Default)]
pub struct LiveState {
    pub statuses: BTreeMap<String, LiveServer>,
    pub errors: Vec<String>,
    pub note: Option<String>,
    pub last_error: Option<String>,
    pub last_run: Option<Instant>,
    pub running: bool,
    pub dirty: bool,
    rx: Option<mpsc::Receiver<Result<LiveReport, String>>>,
    pub job: Option<OAuthJob>,
    pub last_log_tail: String,
}

/// User/menu entry: kicks an immediate live refresh on the next `poll`.
pub fn refresh_now(state: &mut State) {
    state.mcp_live.dirty = true;
    state.mcp_live.last_run = None;
    state.touch_chrome();
}

/// Starts `pi mcp login|logout <server>` in the background. `project` adds `-l` (project scope).
pub fn start_oauth(state: &mut State, server: &str, project: bool, kind: OAuthKind) {
    if state.mcp_live.job.is_some() {
        state.note_fault("another MCP OAuth operation is already running", None);
        return;
    }
    if server.trim().is_empty() {
        return;
    }
    let mut args = vec!["mcp".to_owned(), kind.verb().to_owned(), server.to_owned()];
    if project {
        args.push("-l".to_owned());
    }
    if kind == OAuthKind::Login {
        args.push("--timeout".to_owned());
        args.push(OAUTH_LOGIN_TIMEOUT_SECS.to_string());
    }
    let cwd = state.cwd.as_deref().map(PathBuf::from);
    let mut command = Command::new("pi");
    command.args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    if let Some(dir) = cwd.as_deref() {
        command.current_dir(dir);
    }
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            state.note_fault(format!("could not start pi mcp {}: {e}", kind.verb()), None);
            return;
        }
    };
    let stderr_tail = Arc::new(Mutex::new(String::new()));
    if let Some(mut stderr) = child.stderr.take() {
        let thread_slot = Arc::clone(&stderr_tail);
        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            loop {
                match stderr.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => push_stderr_bounded(&thread_slot, &buf[..n]),
                }
            }
        });
    }
    let job = OAuthJob {
        server: server.to_owned(),
        kind,
        child,
        started: Instant::now(),
        timeout: Duration::from_secs(OAUTH_LOGIN_TIMEOUT_SECS + 30),
        stderr_tail,
    };
    store_job(state, job);
}

fn store_job(state: &mut State, job: OAuthJob) {
    state.mcp_live.job = Some(job);
    state.mcp_live.last_log_tail.clear();
    state.touch_chrome();
}

pub fn cancel_oauth(state: &mut State) {
    if let Some(mut job) = state.mcp_live.job.take() {
        terminate_child(&mut job.child);
        state.note_said(crate::i18n::t("MCP sign-in cancelled"), job.server.clone());
        state.touch_chrome();
    }
}

fn poll_job(state: &mut State, tx: &mut Tx) -> bool {
    let mut finished = None;
    let mut timed_out = false;
    let mut tail_now = None;
    if let Some(job) = state.mcp_live.job.as_mut() {
        match job.child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code();
                finished = Some((status.success(), code));
            }
            Ok(None) => {
                if job.started.elapsed() >= job.timeout {
                    timed_out = true;
                } else {
                    let tail = job.stderr_tail.lock().map(|g| tail_chars(&g, 500)).unwrap_or_default();
                    tail_now = Some(tail);
                    tx.wake_after(Duration::from_millis(300));
                }
            }
            Err(_) => {
                timed_out = true;
            }
        }
    }
    if let Some(tail) = tail_now
        && state.mcp_live.last_log_tail != tail
    {
        state.mcp_live.last_log_tail = tail;
        state.touch_chrome();
        return true;
    }
    if !timed_out && finished.is_none() {
        return false;
    }
    let Some(job) = state.mcp_live.job.take() else { return false };
    if timed_out {
        state.note_fault(format!("pi mcp {} timed out for {}", job.kind.verb(), job.server), None);
        return true;
    }
    let (ok, code) = finished.unwrap_or((false, None));
    if ok {
        state.note_said(
            crate::i18n::t(if job.kind == OAuthKind::Login { "MCP sign-in succeeded" } else { "MCP signed out" }),
            job.server.clone(),
        );
        state.mcp_live.dirty = true;
        crate::toggle::reload_pi(state);
    } else {
        let tail = job.stderr_tail.lock().map(|g| tail_chars(&g, 600)).unwrap_or_default();
        state.note_fault(
            format!(
                "pi mcp {} {} failed (exit {:?}): {}",
                job.kind.verb(),
                job.server,
                code,
                tail
            ),
            None,
        );
        state.mcp_live.dirty = true;
    }
    state.touch_chrome();
    true
}

fn start_probe(state: &mut State) {
    let cwd = state
        .cwd
        .clone()
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok());
    let Some(cwd) = cwd else { return };
    let (tx, rx) = mpsc::channel();
    state.mcp_live.rx = Some(rx);
    state.mcp_live.running = true;
    state.mcp_live.dirty = false;
    state.mcp_live.last_run = Some(Instant::now());
    std::thread::spawn(move || {
        let result = run_probe_program(Path::new("pi"), &["mcp".into(), "list".into(), "--json".into()], &cwd);
        let _ = tx.send(result);
    });
}

/// Per-frame non-blocking poll wired into `pi::poll`.
pub fn poll(state: &mut State, tx: &mut Tx) -> bool {
    let mut changed = poll_job(state, tx);

    if let Some(rx) = state.mcp_live.rx.as_ref() {
        match rx.try_recv() {
            Ok(result) => {
                state.mcp_live.rx = None;
                state.mcp_live.running = false;
                state.mcp_live.last_run = Some(Instant::now());
                match result {
                    Ok(report) => {
                        state.mcp_live.statuses = report.servers.into_iter().map(|s| (s.name.clone(), s)).collect();
                        state.mcp_live.errors = report.errors;
                        state.mcp_live.note = report.note;
                        state.mcp_live.last_error = None;
                    }
                    Err(error) => state.mcp_live.last_error = Some(error),
                }
                changed = true;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                state.mcp_live.rx = None;
                state.mcp_live.running = false;
                state.mcp_live.last_error = Some("live MCP status worker stopped unexpectedly".to_owned());
                changed = true;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    let on_ext_page = state.settings_page == Some(crate::settings::Page::Extensions);
    if on_ext_page && !state.mcp_live.running {
        let due = state.mcp_live.dirty
            || state.mcp_live.last_run.is_none_or(|at| at.elapsed() >= PROBE_INTERVAL);
        if due {
            start_probe(state);
            changed = true;
        }
    }
    if state.mcp_live.running {
        tx.wake_after(Duration::from_millis(250));
    }
    if changed {
        state.touch_chrome();
    }
    changed
}

/// Small status chip for a row, showing live connection state and tool count with a rich tooltip.
pub fn live_chip(p: &Pal, live: &LiveServer, index: usize) -> El {
    let t = crate::i18n::t;
    let state_l = live.state.to_ascii_lowercase();
    let needs_auth = state_l.contains("auth") || state_l.contains("login") || state_l.contains("oauth");
    let (label, color) = if state_l == "connected" {
        (format!("{} · {}", t("Connected"), live.tools.len()), p.success)
    } else if needs_auth {
        (t("Sign-in required").into_owned(), p.warning)
    } else if state_l == "failed" || state_l == "error" {
        (t("Connection failed").into_owned(), p.danger)
    } else if state_l == "disabled" || !live.enabled {
        (t("Disabled").into_owned(), p.muted)
    } else {
        (live.state.clone(), p.muted)
    };
    let mut detail = String::new();
    if let Some(exposure) = &live.exposure {
        detail.push_str(&format!("exposure: {exposure}"));
    }
    if live.resources {
        if !detail.is_empty() {
            detail.push('\n');
        }
        detail.push_str(&t("MCP resources supported"));
    }
    if let Some(err) = &live.error {
        if !detail.is_empty() {
            detail.push('\n');
        }
        detail.push_str(err);
    }
    if !live.tools.is_empty() {
        if !detail.is_empty() {
            detail.push('\n');
        }
        let sample = live.tools.iter().take(12).cloned().collect::<Vec<_>>().join(", ");
        detail.push_str(&format!("{}: {sample}", live.tools.len()));
        if live.tools.len() > 12 {
            detail.push_str(" …");
        }
    }
    let mut chip = crate::ext_ui::tag(p, &format!("ext-mcp-live-{index}"), label, color);
    if !detail.is_empty() {
        chip = chip.help(detail);
    }
    chip
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parses_realistic_connected_failed_and_note_shapes() {
        let raw = r#"{
            "servers": [
                {"name":"fetch","scope":"global","enabled":true,"exposure":"codemode","state":"connected","resources":true,"tools":["fetch"]},
                {"name":"bad","scope":"project","enabled":true,"exposure":"codemode","state":"failed","error":"MCP connection closed","tools":[]},
                {"name":"off","scope":"global","enabled":false,"state":"disabled","tools":[]},
                {"name":"oauth","scope":"global","enabled":true,"state":"needs-sign-in","tools":[]}
            ],
            "errors": [{"message":"one warning"}, "plain warning"],
            "note": "untrusted note"
        }"#;
        let r = parse_report(raw).unwrap();
        assert_eq!(r.servers.len(), 4);
        assert_eq!(r.servers[0].state, "connected");
        assert_eq!(r.servers[0].tools, vec!["fetch"]);
        assert!(r.servers[0].resources);
        assert_eq!(r.servers[1].error.as_deref(), Some("MCP connection closed"));
        assert_eq!(r.errors, vec!["one warning", "plain warning"]);
        assert_eq!(r.note.as_deref(), Some("untrusted note"));
        assert!(parse_report("not json").is_err());
    }

    #[test]
    fn probe_accepts_exit_code_one_when_stdout_is_valid_report_and_kills_hung_procs() {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("pi-rune-mcplive-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-pi");
        fs::write(
            &script,
            "#!/bin/sh\nprintf '%s' '{\"servers\":[{\"name\":\"x\",\"state\":\"failed\",\"error\":\"down\",\"tools\":[]}],\"errors\":[]}'\nexit 1\n",
        ).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
            let r = run_probe_program(&script, &[], &dir).expect("valid JSON accepted despite exit 1");
            assert_eq!(r.servers.len(), 1);
            assert_eq!(r.servers[0].state, "failed");

            // Hung command is killed and reaped at its short deadline (probe timeout const replaced via child runner).
            let args = vec!["-c".to_owned(), "sleep 30".to_owned()];
            let start = Instant::now();
            let res = run_capped_child(Path::new("/bin/sh"), &args, None, Duration::from_millis(250));
            assert!(res.is_err());
            assert!(start.elapsed() < Duration::from_secs(5), "timeout kill returns promptly");
        }
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn timeout_and_exit_do_not_wait_for_grandchild_holding_pipe() {
        #[cfg(unix)]
        {
            // Background `sleep` inherits stdout and shell `wait` builtin prevents `exec`:
            // killing only the shell would leave `sleep` holding the pipe for 30s.
            for _ in 0..5 {
                let start = Instant::now();
                let res = run_capped_child(
                    Path::new("/bin/sh"),
                    &["-c".into(), "sleep 30 & wait".into()],
                    None,
                    Duration::from_millis(200),
                );
                assert!(res.is_err(), "hung command reports timeout");
                assert!(start.elapsed() < Duration::from_secs(4), "timeout path returns promptly, took {:?}", start.elapsed());
            }
            // Normal shell exit while background child keeps stdout open: also bounded.
            let start = Instant::now();
            let (status, out, _) = run_capped_child(
                Path::new("/bin/sh"),
                &["-c".into(), "sleep 30 & printf done".into()],
                None,
                Duration::from_secs(10),
            )
            .expect("shell exits cleanly");
            assert!(status.success());
            assert_eq!(String::from_utf8_lossy(&out), "done");
            assert!(start.elapsed() < Duration::from_secs(5), "normal exit pipe drain bounded, took {:?}", start.elapsed());
        }
    }

    #[test]
    fn terminate_child_reaps_sleeping_process() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "sleep 30"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let start = Instant::now();
        terminate_child(&mut child);
        assert!(child.try_wait().unwrap().is_some(), "child reaped");
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn oauth_job_drop_kills_running_child() {
        let child = Command::new("/bin/sh")
            .args(["-c", "sleep 30"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let job = OAuthJob {
            server: "demo".into(),
            kind: OAuthKind::Login,
            child,
            started: Instant::now(),
            timeout: Duration::from_secs(60),
            stderr_tail: Arc::new(Mutex::new(String::new())),
        };
        drop(job);
        // /proc/<pid> is gone or a zombie being cleaned by init (child.wait() in Drop reaped it directly).
        #[cfg(target_os = "linux")]
        assert!(!Path::new(&format!("/proc/{pid}")).exists(), "no leftover process after Drop");
    }
}
