//! Remote sessions over SSH: run `pi --mode rpc` on an SSH host and drive it from pi-client,
//! plus interactive `ssh -tt` remote terminal tabs.
//!
//! Security: `host` is validated against a strict whitelist (rejects leading `-` so it can never
//! be parsed as an `ssh -oProxyCommand=…` option, and rejects whitespace/shell metacharacters).
//! Local spawn uses an argv array for `ssh` and a single pre-quoted remote shell command string.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use opencode_ui::dialog::DialogSize;
use opencode_ui::palette::{Pal, kit};
use opencode_ui::style::{UI, UI_MED};
use opencode_ui::widgets::{self, BODY, DialogKind, Fit, LABEL};
use rune::{Cx, El, TextEdit, col, row, text};
use rune_kit::{ButtonVariant, ControlSize};

use crate::state::State;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshRemote {
    pub host: String,
    pub remote_cwd: String,
    pub remote_pi: String,
}

pub struct SshEditor {
    pub project: PathBuf,
    pub host: TextEdit,
    pub remote_cwd: TextEdit,
    pub remote_pi: TextEdit,
}

pub fn is_valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || !host.as_bytes()[0].is_ascii_alphanumeric() {
        return false;
    }
    host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'))
}

fn is_valid_pi_cmd(cmd: &str) -> bool {
    !cmd.is_empty()
        && !cmd.starts_with('-')
        && cmd.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
}

/// POSIX single-quote escaping (`a'b` -> `'a'\''b'`).
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Remote directory expression supporting leading `~` expansion via `$HOME`.
pub fn quote_remote_dir(dir: &str) -> String {
    let d = dir.trim();
    if d == "~" {
        return "\"$HOME\"".into();
    }
    if let Some(rest) = d.strip_prefix("~/") {
        let escaped: String = rest.chars().flat_map(|c| match c {
            '\\' | '$' | '`' | '"' => vec!['\\', c],
            c => vec![c],
        }).collect();
        return format!("\"$HOME/{escaped}\"");
    }
    sh_quote(d)
}

pub fn validate_remote(host: &str, cwd: &str, pi_cmd: &str) -> Result<SshRemote, String> {
    let host = host.trim().to_owned();
    if !is_valid_host(&host) {
        return Err("SSH 主机名无效：只允许 字母数字/@/. _ -，且不能以 - 开头（如 user@host 或 ssh 别名）".into());
    }
    let cwd = cwd.trim().to_owned();
    if cwd.is_empty() {
        return Err("远端工作目录不能为空".into());
    }
    if cwd.contains('\0') || cwd.contains('\n') || cwd.contains('\r') {
        return Err("远端工作目录不能包含换行或 NUL".into());
    }
    let pi = if pi_cmd.trim().is_empty() { "pi".to_owned() } else { pi_cmd.trim().to_owned() };
    if !is_valid_pi_cmd(&pi) {
        return Err("pi 命令只支持可执行文件路径或名称（字母数字 / . _ - /，不能以 - 开头）".into());
    }
    Ok(SshRemote { host, remote_cwd: cwd, remote_pi: pi })
}

pub fn build_remote_cmd(remote: &SshRemote, pi_args: &[String]) -> String {
    let quoted_args: Vec<String> = pi_args.iter().map(|a| sh_quote(a)).collect();
    let exec_part = format!("exec {} {}", remote.remote_pi, quoted_args.join(" "));
    format!("cd {} && {}", quote_remote_dir(&remote.remote_cwd), exec_part)
}

pub fn supervisor_config(remote: &SshRemote, pi_args: Vec<String>) -> pi_supervisor::Config {
    let cmd = build_remote_cmd(remote, &pi_args);
    pi_supervisor::Config {
        program: PathBuf::from("ssh"),
        args: vec![
            "-T".into(),
            "-o".into(),
            "BatchMode=yes".into(),
            "-o".into(),
            "ConnectTimeout=10".into(),
            "-o".into(),
            "ServerAliveInterval=15".into(),
            remote.host.clone(),
            cmd,
        ],
        cwd: None,
        env: Vec::new(),
    }
}

pub fn config_path() -> PathBuf {
    crate::projects::config_dir().join("ssh-projects.json")
}

fn read_map_from(path: &Path) -> BTreeMap<String, serde_json::Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<BTreeMap<String, serde_json::Value>>(&t).ok())
        .unwrap_or_default()
}

fn write_map_to(path: &Path, map: &BTreeMap<String, serde_json::Value>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
    }
    let text = serde_json::to_string_pretty(map).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("写入 SSH 配置失败: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| format!("保存 SSH 配置失败: {e}"))
}

pub fn lookup_from(cfg_path: &Path, project: &Path) -> Option<SshRemote> {
    let map = read_map_from(cfg_path);
    let key = project.to_string_lossy().to_string();
    let v = map.get(&key)?;
    validate_remote(
        v.get("host")?.as_str()?,
        v.get("remote_cwd").and_then(|x| x.as_str()).unwrap_or("/tmp"),
        v.get("remote_pi").and_then(|x| x.as_str()).unwrap_or("pi"),
    )
    .ok()
}

pub fn lookup(project: &Path) -> Option<SshRemote> {
    lookup_from(&config_path(), project)
}

pub fn save_binding_from(cfg_path: &Path, project: &Path, remote: Option<&SshRemote>) -> Result<(), String> {
    let mut map = read_map_from(cfg_path);
    let key = project.to_string_lossy().to_string();
    match remote {
        Some(r) => {
            map.insert(key, serde_json::json!({ "host": r.host, "remote_cwd": r.remote_cwd, "remote_pi": r.remote_pi }));
        }
        None => {
            map.remove(&key);
        }
    }
    write_map_to(cfg_path, &map)
}

pub fn open_editor(state: &mut State, project: &Path) {
    let existing = lookup(project);
    state.ssh_editor = Some(SshEditor {
        project: project.to_path_buf(),
        host: TextEdit::new(existing.as_ref().map(|r| r.host.as_str()).unwrap_or("")),
        remote_cwd: TextEdit::new(existing.as_ref().map(|r| r.remote_cwd.as_str()).unwrap_or("")),
        remote_pi: TextEdit::new(existing.as_ref().map(|r| r.remote_pi.as_str()).unwrap_or("pi")),
    });
    state.touch_chrome();
}

fn remote_from_editor(ed: &SshEditor) -> Result<SshRemote, String> {
    validate_remote(&ed.host.text, &ed.remote_cwd.text, &ed.remote_pi.text)
}

pub fn save_editor_and_remote_session(state: &mut State) {
    let Some(ed) = state.ssh_editor.as_ref() else { return };
    let project = ed.project.clone();
    let remote = match remote_from_editor(ed) {
        Ok(r) => r,
        Err(e) => {
            state.note_fault(e, None);
            return;
        }
    };
    if let Err(e) = save_binding_from(&config_path(), &project, Some(&remote)) {
        state.note_fault(e, None);
        return;
    }
    state.ssh_editor = None;
    state.note_said("已绑定 SSH 远端", format!("{} · 目录 {}（在该项目发第一条消息时连接）", remote.host, remote.remote_cwd));
    crate::pi::new_session_in_project(state, &project);
}

pub fn save_editor_only(state: &mut State) {
    let Some(ed) = state.ssh_editor.as_ref() else { return };
    let project = ed.project.clone();
    let remote = match remote_from_editor(ed) {
        Ok(r) => r,
        Err(e) => {
            state.note_fault(e, None);
            return;
        }
    };
    match save_binding_from(&config_path(), &project, Some(&remote)) {
        Ok(()) => {
            state.ssh_editor = None;
            state.note_said("SSH 远端配置已保存", remote.host);
            state.touch_chrome();
        }
        Err(e) => state.note_fault(e, None),
    }
}

pub fn clear_editor_binding(state: &mut State) {
    let Some(ed) = state.ssh_editor.as_ref() else { return };
    if let Err(e) = save_binding_from(&config_path(), &ed.project, None) {
        state.note_fault(e, None);
        return;
    }
    state.ssh_editor = None;
    state.note_said("已清除 SSH 绑定", "该项目后续新会话恢复为本机 pi");
    state.touch_chrome();
}

pub fn open_terminal_for(state: &mut State, project: &Path) {
    let Some(remote) = lookup(project) else {
        open_editor(state, project);
        state.note_said("先配置 SSH 远端", "填写主机与远端目录后即可打开 SSH 终端");
        return;
    };
    open_terminal_host(state, &remote.host);
}

pub fn open_terminal_host(state: &mut State, host: &str) {
    let waker = state.pi_waker.clone().unwrap_or_else(|| std::sync::Arc::new(|| {}) as rune::Waker);
    match state.terminals.start_ssh_terminal(host, waker) {
        Ok(()) => {
            state.terminal_open = true;
            state.terminal_focused = true;
            state.touch_chrome();
        }
        Err(e) => state.note_fault(e, None),
    }
}

pub fn layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([1100.0, 760.0]);
    if state.ssh_sessions.open {
        return Some(sessions_modal(state, p, win));
    }
    let ed = state.ssh_editor.as_ref()?;
    let host_in = opencode_ui::style::field(&ed.host, BODY)
        .w_full()
        .color(p.text)
        .caret(p.text, p.selection)
        .placeholder("user@192.168.1.10 或 ~/.ssh/config 别名", p.faint)
        .on_edit_opt(|s: &mut State| s.ssh_editor.as_mut().map(|e| &mut e.host));
    let cwd_in = opencode_ui::style::field(&ed.remote_cwd, BODY)
        .w_full()
        .color(p.text)
        .caret(p.text, p.selection)
        .placeholder("/home/user/project 或 ~/project", p.faint)
        .on_edit_opt(|s: &mut State| s.ssh_editor.as_mut().map(|e| &mut e.remote_cwd));
    let pi_in = opencode_ui::style::field(&ed.remote_pi, BODY)
        .w_full()
        .color(p.text)
        .caret(p.text, p.selection)
        .placeholder("pi（默认）或远端绝对路径", p.faint)
        .on_edit_opt(|s: &mut State| s.ssh_editor.as_mut().map(|e| &mut e.remote_pi));

    let b_save_only = widgets::button("仅保存配置", ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut State| save_editor_only(s))
        .build(&kit(p));
    let b_term = widgets::button("保存并开 SSH 终端", ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut State| {
            let Some(ed) = s.ssh_editor.as_ref() else { return };
            let project = ed.project.clone();
            let remote = match remote_from_editor(ed) {
                Ok(r) => r,
                Err(e) => { s.note_fault(e, None); return; }
            };
            if let Err(e) = save_binding_from(&config_path(), &project, Some(&remote)) {
                s.note_fault(e, None);
                return;
            }
            s.ssh_editor = None;
            open_terminal_host(s, &remote.host);
        })
        .build(&kit(p));
    let b_session = widgets::button("保存并新建远端会话", ButtonVariant::Submit)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut State| save_editor_and_remote_session(s))
        .build(&kit(p));

    let card = widgets::dialog_card(p, DialogKind::Form)
        .key("ssh-config-card")
        .w(470.0)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut State, _tx: &mut rune::Tx| {
            s.ssh_editor = None;
            s.touch_chrome();
        })
        .child(
            col()
                .w_full()
                .padding(16.0)
                .gap(8.0)
                .child(text(format!("SSH 远端 · {}", ed.project.file_name().map(|n| n.to_string_lossy()).unwrap_or_default())).font(UI_MED).color(p.text))
                .child(text("SSH 主机（免密密钥登录需先在本机配好 ssh-agent / key）").font(LABEL).color(p.muted))
                .child(host_in)
                .child(text("远端工作目录").font(LABEL).color(p.muted))
                .child(cwd_in)
                .child(text("远端 pi 可执行文件").font(LABEL).color(p.muted))
                .child(pi_in)
                .child(
                    text("说明：远端通过 `ssh -T <host>` 运行 `pi --mode rpc`，不注入本机 guard 扩展路径；远端会话历史存在远端主机，本地侧栏仅索引本机 .jsonl。SSH 终端为交互式连接，可在终端内输密码并自行运行远端 tmux。")
                        .font(LABEL)
                        .color(p.muted)
                        .wrap(),
                )
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .child(b_save_only)
                        .child(b_term)
                        .child(row().w(0.0).grow(1.0))
                        .child(b_session),
                )
                .child(
                    row()
                        .w_full()
                        .justify_end()
                        .child(
                            widgets::button("清除该项目 SSH 绑定", ButtonVariant::Ghost)
                                .control_size(ControlSize::Small)
                                .on_press(|s: &mut State| clear_editor_binding(s))
                                .build(&kit(p)),
                        ),
                ),
        );
    let children = widgets::sized_modal("ssh-config-modal", p, DialogSize::Normal, Fit::Fixed, win, card);
    Some(
        col()
            .key("ssh-config-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(children),
    )
}



#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSessionInfo {
    pub path: String,
    pub id: String,
    pub timestamp: String,
    pub cwd: String,
    pub preview: String,
}

#[derive(Default)]
pub struct SshSessionsUi {
    pub open: bool,
    pub project: Option<PathBuf>,
    pub loading: bool,
    pub error: Option<String>,
    pub items: Vec<RemoteSessionInfo>,
    pub rx: Option<std::sync::mpsc::Receiver<Result<Vec<RemoteSessionInfo>, String>>>,
}

/// Rule: brand-new drafts (resume=None) or remote session files (path absent locally) run on
/// the remote host; explicit local `.jsonl` files clicked in the sidebar run locally.
pub fn should_spawn_remote(resume: Option<&Path>) -> bool {
    match resume {
        None => true,
        Some(p) => !p.exists(),
    }
}

fn unescape_json_string_prefix(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '"' { break; }
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('r') | Some('t') => out.push(' '),
                Some(other) => out.push(other),
                None => break,
            }
        } else if c == '\n' {
            out.push(' ');
        } else {
            out.push(c);
        }
        if out.chars().count() >= 140 { break; }
    }
    out.trim().to_owned()
}

fn preview_of_user_line(line: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(line)
        && let Some(m) = v.get("message")
    {
        match m.get("content") {
            Some(serde_json::Value::String(s)) if !s.trim().is_empty() => {
                return s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
            }
            Some(serde_json::Value::Array(arr)) => {
                for b in arr {
                    if let Some(t) = b.get("text").and_then(|x| x.as_str())
                        && !t.trim().is_empty()
                    {
                        return t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(pos) = line.find("\"text\":\"") {
        return unescape_json_string_prefix(&line[pos + 8..]);
    }
    String::new()
}

/// Parses `path \t header_json \t first_user_line` rows produced by `REMOTE_SESSION_LIST_CMD`.
pub fn parse_remote_session_lines(raw: &str) -> Vec<RemoteSessionInfo> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let mut parts = line.splitn(3, '\t');
        let Some(path) = parts.next().map(str::trim).filter(|s| s.ends_with(".jsonl")) else { continue };
        let header = parts.next().unwrap_or("");
        let user_line = parts.next().unwrap_or("");
        let Ok(h) = serde_json::from_str::<serde_json::Value>(header) else { continue };
        let id = h.get("id").and_then(|v| v.as_str()).unwrap_or("").to_owned();
        let cwd = h.get("cwd").and_then(|v| v.as_str()).unwrap_or("").to_owned();
        let timestamp = h.get("timestamp").and_then(|v| v.as_str()).unwrap_or("").to_owned();
        let mut preview = preview_of_user_line(user_line);
        if preview.is_empty() {
            preview = format!("会话 {}", &id[..id.len().min(8)]);
        }
        out.push(RemoteSessionInfo { path: path.to_owned(), id, timestamp, cwd, preview });
    }
    out.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    out
}

/// Fixed remote shell script (no interpolated user/model input): newest ISO-named `.jsonl`
/// files, emitting header JSON and the first user message line separated by tabs.
pub const REMOTE_SESSION_LIST_CMD: &str = r#"d="$HOME/.pi/agent/sessions"; [ -d "$d" ] || exit 0; find "$d" -type f -name '*.jsonl' 2>/dev/null | sort -r | head -n 80 | while IFS= read -r f; do h=$(head -n 1 "$f" | tr '\n' ' '); u=$(grep -m 1 '"role":"user"' "$f" 2>/dev/null | cut -c 1-800 | tr '\n' ' '); printf '%s\t%s\t%s\n' "$f" "$h" "$u"; done"#;

/// Cross-platform child runner with hard timeout (no external GNU `timeout` binary needed on
/// macOS/Windows). Reads stdout/stderr on helper threads so pipes never fill, polls `try_wait`.
pub fn run_with_timeout(mut cmd: Command, timeout: std::time::Duration) -> Result<(bool, Vec<u8>, Vec<u8>), String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let out_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let err_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let out_done = Arc::new(AtomicBool::new(false));
    let err_done = Arc::new(AtomicBool::new(false));

    if let Some(mut out) = child.stdout.take() {
        let b = Arc::clone(&out_buf);
        let d = Arc::clone(&out_done);
        std::thread::spawn(move || {
            use std::io::Read;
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
            use std::io::Read;
            let mut tmp = [0u8; 8192];
            while let Ok(n) = err.read(&mut tmp) {
                if n == 0 { break; }
                if let Ok(mut g) = b.lock() { g.extend_from_slice(&tmp[..n]); }
            }
            d.store(true, Ordering::Relaxed);
        });
    }

    let start = std::time::Instant::now();
    let mut timed_out = false;
    let status_ok = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.success(),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => return Err(format!("ssh 等待失败: {e}")),
        }
    };
    // Bounded grace for reader threads to flush remaining pipe bytes (never block on grandchildren holding pipes).
    let grace_deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
    while start.elapsed() < timeout || !timed_out {
        if (out_done.load(Ordering::Relaxed) && err_done.load(Ordering::Relaxed)) || std::time::Instant::now() >= grace_deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let stdout = out_buf.lock().map(|v| v.clone()).unwrap_or_default();
    let stderr = err_buf.lock().map(|v| v.clone()).unwrap_or_default();
    if timed_out {
        return Err("SSH 读取超时（已终止连接）".into());
    }
    Ok((status_ok, stdout, stderr))
}

pub fn fetch_remote_sessions(remote: &SshRemote) -> Result<Vec<RemoteSessionInfo>, String> {
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=6",
        &remote.host,
        REMOTE_SESSION_LIST_CMD,
    ]);
    let (ok, stdout, stderr) = run_with_timeout(cmd, std::time::Duration::from_secs(20))
        .map_err(|e| format!("无法执行 ssh: {e}"))?;
    if !ok {
        let err = String::from_utf8_lossy(&stderr);
        let msg = err.lines().last().unwrap_or("SSH 连接失败").trim().to_owned();
        return Err(format!("读取远端会话失败：{msg}"));
    }
    Ok(parse_remote_session_lines(&String::from_utf8_lossy(&stdout)))
}

pub fn open_sessions_modal(state: &mut State, project: &Path) {
    let Some(remote) = lookup(project) else {
        open_editor(state, project);
        return;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    state.ssh_sessions = SshSessionsUi {
        open: true,
        project: Some(project.to_path_buf()),
        loading: true,
        error: None,
        items: Vec::new(),
        rx: Some(rx),
    };
    std::thread::Builder::new()
        .name("pi-ssh-list-sessions".into())
        .spawn(move || {
            let _ = tx.send(fetch_remote_sessions(&remote));
        })
        .ok();
    state.touch_chrome();
}

pub fn poll_remote_sessions(state: &mut State) -> bool {
    let Some(rx) = state.ssh_sessions.rx.as_ref() else { return false };
    match rx.try_recv() {
        Ok(Ok(items)) => {
            state.ssh_sessions.items = items;
            state.ssh_sessions.loading = false;
            state.ssh_sessions.rx = None;
            state.touch_chrome();
            true
        }
        Ok(Err(e)) => {
            state.ssh_sessions.error = Some(e);
            state.ssh_sessions.loading = false;
            state.ssh_sessions.rx = None;
            state.touch_chrome();
            true
        }
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            state.ssh_sessions.loading = false;
            state.ssh_sessions.error = Some("读取线程意外结束".into());
            state.ssh_sessions.rx = None;
            state.touch_chrome();
            true
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => false,
    }
}

/// Switches the project's running remote `pi` child to `session_path` via RPC `switch_session`.
pub fn switch_to_remote_session(state: &mut State, session_path: &str) {
    if state.streaming {
        state.note_said("正在生成回复", "等本轮结束后再切换远端会话");
        return;
    }
    if !session_path.ends_with(".jsonl") || session_path.contains('\n') {
        state.note_fault("无效的远端会话路径".to_owned(), None);
        return;
    }
    let project = state.ssh_sessions.project.clone();
    state.ssh_sessions.open = false;
    if let Some(project) = project {
        let active_matches = crate::runtime::active_project(state).as_deref() == Some(project.as_path())
            && state.cwd.as_deref() == project.to_str();
        if !active_matches || state.supervisor.is_none() {
            crate::pi::new_session_in_project(state, &project);
        }
    }
    if !crate::pi::ensure_started(state) || state.supervisor.is_none() {
        state.note_fault("无法启动 SSH 远端 pi 进程".to_owned(), None);
        state.touch_chrome();
        return;
    }
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let tag = format!("swrem-{}", SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    if let Some(sup) = state.supervisor.as_mut() {
        sup.send(&tag, &pi_protocol::Command::SwitchSession { session_path: session_path.to_owned() });
    }
    state.note_said("正在切换远端会话", session_path.rsplit('/').next().unwrap_or(session_path).to_owned());
    state.touch_chrome();
}

fn sessions_modal(state: &State, p: &Pal, win: [f32; 2]) -> El {
    let mut content = col().w_full().gap(6.0).padding(4.0);
    if state.ssh_sessions.loading {
        content = content.child(text("正在通过 SSH 读取远端会话列表…").font(UI).color(p.muted));
    }
    if let Some(err) = state.ssh_sessions.error.as_ref() {
        content = content.child(text(err.clone()).font(LABEL).color(p.danger).w_full().wrap());
    }
    if !state.ssh_sessions.loading && state.ssh_sessions.error.is_none() && state.ssh_sessions.items.is_empty() {
        content = content.child(text("远端主机上暂无该项目的 .jsonl 会话记录（也可能目录不是默认的 ~/.pi/agent/sessions）。").font(LABEL).color(p.muted).w_full().wrap());
    }
    let cur_file = state.identity.session_file.as_deref().unwrap_or("");
    let mut sorted = state.ssh_sessions.items.clone();
    // Current remote cwd matches first, newest first within each group.
    let proj_str = state.ssh_sessions.project.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let _ = proj_str;
    sorted.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    let list_h = if state.ssh_sessions.loading || state.ssh_sessions.items.is_empty() {
        96.0
    } else {
        (state.ssh_sessions.items.len().min(4) as f32 * 84.0 + 16.0).clamp(96.0, 360.0)
    };
    for (i, item) in sorted.iter().take(40).enumerate() {
        let is_cur = item.path == cur_file;
        let path = item.path.clone();
        let path_short = item.path.rsplit('/').next().unwrap_or(&item.path).to_owned();
        let ts_short: String = item.timestamp.chars().take(16).collect();
        let row_card = col()
            .key(format!("ssh-session-item-{i}"))
            .w_full()
            .gap(4.0)
            .padding(8.0)
            .radius(6.0)
            .border(1.0, if is_cur { p.accent } else { p.border })
            .fill(p.layer1)
            .child(text(item.preview.clone()).font(UI_MED).color(p.text).w_full().wrap())
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(6.0)
                    .child(text(format!("{ts_short} · {path_short}{}", if is_cur { "（当前）" } else { "" })).font(LABEL).color(p.muted).shrink().min_w(0.0).truncate_fade())
                    .child(
                        row()
                            .key(format!("ssh-session-open-{i}"))
                            .role("button")
                            .h(24.0)
                            .px(8.0)
                            .center_y()
                            .radius(5.0)
                            .fill(p.accent)
                            .hover(p.hover)
                            .hit()
                            .on_press(move |s: &mut State| switch_to_remote_session(s, &path))
                            .child(text("切换到此会话").font(LABEL).color(rune::Color::WHITE)),
                    ),
            );
        content = content.child(row_card);
    }
    let project = state.ssh_sessions.project.clone();
    let proj_label = project
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let card = widgets::dialog_card(p, DialogKind::Form)
        .key("ssh-sessions-card")
        .w(580.0)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut State, _tx: &mut rune::Tx| {
            s.ssh_sessions.open = false;
            s.touch_chrome();
        })
        .child(
            col()
                .w_full()
                .padding(16.0)
                .gap(10.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(8.0)
                        .child(text(format!("远端历史会话（SSH） · {proj_label}")).font(UI_MED).color(p.text).shrink().min_w(0.0).truncate_fade())
                        .child(
                            row()
                                .key("ssh-sessions-refresh")
                                .h(26.0)
                                .px(9.0)
                                .center_y()
                                .radius(5.0)
                                .fill(p.layer2)
                                .hover(p.hover)
                                .hit()
                                .on_press(move |s: &mut State| {
                                    if let Some(proj) = project.clone() { open_sessions_modal(s, &proj); }
                                })
                                .child(text("刷新").font(LABEL).color(p.text)),
                        ),
                )
                .child(
                    text("选择后通过 RPC switch_session 切换到远端会话；点击侧栏本地 .jsonl 会话文件仍会启动本机 pi。")
                        .font(LABEL)
                        .color(p.muted)
                        .w_full()
                        .wrap(),
                )
                .child(col().w_full().h(list_h).child(
                    opencode_ui::scroller::scroller("ssh-sessions-scroll")
                        .bar(opencode_ui::scroller::Bar::ScrollView)
                        .always_visible()
                        .build::<State>(p, col().w_full(), content)
                        .w_full(),
                )),
        );
    let children = widgets::sized_modal("ssh-sessions-modal", p, DialogSize::Normal, Fit::Fixed, win, card);
    col()
        .key("ssh-sessions-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .children(children)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn run_with_timeout_kills_hung_child_and_captures_output() {
        let mut fast = Command::new("sh");
        fast.args(["-c", "printf 'hello-out'; printf 'hello-err' >&2"]);
        let (ok, out, err) = run_with_timeout(fast, std::time::Duration::from_secs(5)).unwrap();
        assert!(ok && String::from_utf8_lossy(&out).contains("hello-out") && String::from_utf8_lossy(&err).contains("hello-err"));

        let mut slow = Command::new("sh");
        slow.args(["-c", "sleep 30"]);
        let start = std::time::Instant::now();
        let res = run_with_timeout(slow, std::time::Duration::from_millis(250));
        assert!(res.is_err(), "hung child timed out");
        assert!(start.elapsed() < std::time::Duration::from_secs(3), "timeout returned promptly");
    }

    #[cfg(unix)]
    #[test]
    fn remote_list_shell_command_parses_fixture_sessions_via_sh() {
        let home = std::env::temp_dir().join(format!("pi-fake-home-{}", std::process::id()));
        fs::remove_dir_all(&home).ok();
        let sdir = home.join(".pi/agent/sessions/--srv-app--");
        fs::create_dir_all(&sdir).unwrap();
        for (fname, sid, text) in [
            ("2026-12-01T08-00-00-000Z_a.jsonl", "sess-a", "第一条需求 KEEP-A"),
            ("2026-12-20T08-00-00-000Z_b.jsonl", "sess-b", "最新需求 KEEP-B"),
        ] {
            let content = format!(
                "{{\"type\":\"session\",\"version\":3,\"id\":\"{sid}\",\"timestamp\":\"2026-12-01T08:00:00Z\",\"cwd\":\"/srv/app\"}}\n{{\"type\":\"message\",\"id\":\"m-{sid}\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}\n"
            );
            fs::write(sdir.join(fname), content).unwrap();
        }
        let out = Command::new("sh")
            .arg("-c")
            .arg(REMOTE_SESSION_LIST_CMD)
            .env("HOME", &home)
            .output()
            .expect("run sh fixture script");
        assert!(out.status.success(), "sh status {}", out.status);
        let parsed = parse_remote_session_lines(&String::from_utf8_lossy(&out.stdout));
        assert_eq!(parsed.len(), 2, "parsed rows: {parsed:?}");
        assert!(parsed[0].path.ends_with("2026-12-20T08-00-00-000Z_b.jsonl"), "newest first: {:?}", parsed[0].path);
        assert!(parsed.iter().any(|r| r.preview == "第一条需求 KEEP-A"));
        fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn parse_remote_session_lines_handles_full_and_truncated_user_json() {
        let raw = concat!(
            "/h/.pi/agent/sessions/--srv-proj--/2026-12-01T10-00-00-000Z_abc.jsonl\t",
            "{\"type\":\"session\",\"version\":3,\"id\":\"abc123\",\"timestamp\":\"2026-12-01T10:00:00Z\",\"cwd\":\"/srv/proj\"}\t",
            "{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"部署前先把备份确认好\"}]}\n",
            "/h/.pi/agent/sessions/--srv-proj--/2026-12-05T11-00-00-000Z_def.jsonl\t",
            "{\"type\":\"session\",\"version\":3,\"id\":\"def456\",\"timestamp\":\"2026-12-05T11:00:00Z\",\"cwd\":\"/srv/other\"}\t",
            "{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"被截断的长消息前半句内容保留下来"
        );
        let list = parse_remote_session_lines(raw);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].path, "/h/.pi/agent/sessions/--srv-proj--/2026-12-05T11-00-00-000Z_def.jsonl");
        assert!(list[0].preview.contains("被截断的长消息"), "fallback extractor works on cut JSON: {}", list[0].preview);
        assert_eq!(list[1].preview, "部署前先把备份确认好");
    }

    #[test]
    fn remote_spawn_rule_distinguishes_drafts_and_local_files() {
        assert!(should_spawn_remote(None));
        assert!(should_spawn_remote(Some(Path::new("/remote/nonexistent-on-local/.pi/session.jsonl"))));
        let tmp = std::env::temp_dir().join(format!("pi-local-sess-{}.jsonl", std::process::id()));
        fs::write(&tmp, b"{\"type\":\"session\"}\n").unwrap();
        assert!(!should_spawn_remote(Some(&tmp)), "existing local session file runs locally");
        fs::remove_file(&tmp).ok();
    }

    use super::*;

    #[test]
    fn ssh_host_whitelist_blocks_option_and_shell_injection() {
        assert!(is_valid_host("dev@192.168.1.5"));
        assert!(is_valid_host("user.name@build-box.internal"));
        assert!(!is_valid_host("-oProxyCommand=touch /tmp/pwn"));
        assert!(!is_valid_host("host; touch /tmp/pwn"));
        assert!(!is_valid_host("host -l root"));
        assert!(!is_valid_host(""));
    }

    #[test]
    fn remote_command_quotes_cwd_and_supports_home_expansion() {
        assert_eq!(sh_quote("a'b"), r#"'a'\''b'"#);
        assert_eq!(quote_remote_dir("~/my proj"), "\"$HOME/my proj\"");
        let r = validate_remote("dev@box", "/srv/a'b; rm -rf x", "pi").unwrap();
        let cfg = supervisor_config(&r, vec!["--mode".into(), "rpc".into()]);
        assert_eq!(cfg.program, PathBuf::from("ssh"));
        assert!(cfg.args.iter().any(|a| a == "-T"));
        assert!(cfg.args.iter().any(|a| a == "BatchMode=yes"));
        assert_eq!(cfg.args[cfg.args.len() - 2], "dev@box");
        let remote_shell = cfg.args.last().unwrap();
        assert!(remote_shell.contains(r#"cd '/srv/a'\''b; rm -rf x' && exec pi '--mode' 'rpc'"#), "{remote_shell}");
        // No BatchMode on interactive terminal is handled in term.rs (password prompts allowed there).
    }

    #[test]
    fn ssh_binding_file_roundtrip_and_clear() {
        let dir = std::env::temp_dir().join(format!("pi-ssh-cfg-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        let cfg = dir.join("nested/ssh-projects.json");
        let proj = PathBuf::from("/home/local/proj");
        let r = validate_remote("ubuntu@example.internal", "~/work", "/usr/local/bin/pi").unwrap();
        save_binding_from(&cfg, &proj, Some(&r)).unwrap();
        assert_eq!(lookup_from(&cfg, &proj), Some(r.clone()));
        assert_eq!(lookup_from(&cfg, Path::new("/other")), None);
        save_binding_from(&cfg, &proj, None).unwrap();
        assert_eq!(lookup_from(&cfg, &proj), None);
        fs::remove_dir_all(&dir).ok();
    }
}
