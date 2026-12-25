//! Remote sessions over SSH: run `pi --mode rpc` on an SSH host and drive it from pi-client,
//! plus interactive `ssh -tt` remote terminal tabs.
//!
//! Security: `host` is validated against a strict whitelist (rejects leading `-` so it can never
//! be parsed as an `ssh -oProxyCommand=…` option, and rejects whitespace/shell metacharacters).
//! Local spawn uses an argv array for `ssh` and a single pre-quoted remote shell command string.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use opencode_ui::dialog::DialogSize;
use opencode_ui::palette::{Pal, kit};
use opencode_ui::style::UI_MED;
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
    let ed = state.ssh_editor.as_ref()?;
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([1100.0, 760.0]);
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


#[cfg(test)]
mod tests {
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
