//! Online token/workspace reload via shared handlers, HTTP `/api/admin/reload`, and (Unix) control socket.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::config::write_private_file;
use crate::server::AppState;

pub fn extra_workspaces_path(state_dir: &Path) -> PathBuf {
    state_dir.join("extra-workspaces.json")
}

fn load_extra_workspaces_file(state_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let path = extra_workspaces_path(state_dir);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("读取 extra-workspaces.json 失败: {e}")),
    };
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("extra-workspaces.json JSON 解析失败: {e}"))?;
    let arr = v.as_array().ok_or_else(|| "extra-workspaces.json 必须是路径字符串数组".to_owned())?;
    let mut out = Vec::new();
    for item in arr {
        let raw = item.as_str().ok_or_else(|| "extra-workspaces.json 元素必须是字符串".to_owned())?;
        let c = fs::canonicalize(raw).map_err(|_| format!("extra workspace 目录不存在: {raw}"))?;
        if !c.is_dir() {
            return Err(format!("extra workspace 不是目录: {}", c.display()));
        }
        if !out.contains(&c) {
            out.push(c);
        }
    }
    Ok(out)
}

pub fn initial_extra_workspaces(state_dir: &Path) -> Vec<PathBuf> {
    match load_extra_workspaces_file(state_dir) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[pi-rune-server] 忽略无效的 extra-workspaces.json: {e}");
            Vec::new()
        }
    }
}

pub fn reload_extra_workspaces(state: &AppState) -> Result<Vec<PathBuf>, String> {
    let mut guard = state.extra_workspaces.write().map_err(|_| "extra workspace lock poisoned".to_owned())?;
    let next = load_extra_workspaces_file(&state.cfg.state_dir)?;
    *guard = next;
    drop(guard);
    Ok(state.effective_workspaces())
}

pub fn add_extra_workspace(state: &AppState, raw: &Path) -> Result<Vec<PathBuf>, String> {
    let canon = fs::canonicalize(raw).map_err(|_| format!("workspace 目录不存在: {}", raw.display()))?;
    if !canon.is_dir() {
        return Err(format!("workspace 路径不是目录: {}", canon.display()));
    }
    let mut guard = state.extra_workspaces.write().map_err(|_| "extra workspace lock poisoned".to_owned())?;
    let mut next = guard.clone();
    if !next.contains(&canon) {
        next.push(canon);
    }
    let items: Vec<String> = next.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let mut text = serde_json::to_string_pretty(&items).map_err(|e| e.to_string())?;
    text.push('\n');
    write_private_file(&extra_workspaces_path(&state.cfg.state_dir), text.as_bytes())?;
    *guard = next;
    drop(guard);
    Ok(state.effective_workspaces())
}

fn workspace_list_json(roots: &[PathBuf]) -> Vec<String> {
    roots.iter().map(|p| p.to_string_lossy().into_owned()).collect()
}

/// `POST /api/admin/reload` handler: reload extra workspaces, then secondary tokens.
pub fn reload_all(state: &AppState) -> Value {
    let extra_res = reload_extra_workspaces(state);
    let effective = state.effective_workspaces();
    let tok_res = state.tokens.reload(&effective);

    let mut errors = Vec::new();
    if let Err(e) = extra_res {
        errors.push(e);
    }
    let count = match &tok_res {
        Ok(n) => *n,
        Err(e) => {
            errors.push(e.clone());
            state.tokens.count()
        }
    };
    if errors.is_empty() {
        json!({ "ok": true, "count": count, "workspaces": workspace_list_json(&effective) })
    } else {
        json!({ "ok": false, "error": errors.join("; "), "count": count, "workspaces": workspace_list_json(&effective) })
    }
}

pub fn handle_control_command(state: &Arc<AppState>, req: &Value) -> Value {
    match req.get("cmd").and_then(Value::as_str).unwrap_or("") {
        "reload_tokens" => {
            let effective = state.effective_workspaces();
            match state.tokens.reload(&effective) {
                Ok(count) => json!({ "ok": true, "count": count }),
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        "add_workspace" => {
            let Some(path) = req.get("path").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
                return json!({ "ok": false, "error": "missing path" });
            };
            match add_extra_workspace(state, Path::new(path)) {
                Ok(roots) => json!({ "ok": true, "workspaces": workspace_list_json(&roots) }),
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        other => json!({ "ok": false, "error": format!("unknown cmd: {other}") }),
    }
}

#[cfg(unix)]
pub fn bind_control_socket(state_dir: &Path) -> Result<(std::os::unix::net::UnixListener, PathBuf), String> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    let path = state_dir.join("control.sock");
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path).map_err(|e| format!("绑定 {} 失败: {e}", path.display()))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("设置 control.sock 权限失败: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    Ok((listener, path))
}

#[cfg(unix)]
pub fn run_control_socket(listener: std::os::unix::net::UnixListener, socket_path: PathBuf, state: Arc<AppState>) {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::thread;
    use std::time::{Duration, Instant};

    fn serve_one(mut stream: UnixStream, state: &Arc<AppState>) {
        let deadline = Instant::now() + Duration::from_secs(2);
        if stream.set_nonblocking(true).is_err() {
            return;
        }
        let mut buf = Vec::with_capacity(1024);
        let mut response = None;
        loop {
            let mut tmp = [0u8; 4096];
            match stream.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(nl) = buf.iter().position(|b| *b == b'\n') {
                        buf.truncate(nl + 1);
                        break;
                    }
                    if buf.len() > 65_536 {
                        response = Some(json!({ "ok": false, "error": "request too large" }));
                        break;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        response = Some(json!({ "ok": false, "error": "read timeout" }));
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return,
            }
        }

        let resp = match response {
            Some(r) => r,
            None => {
                let line = String::from_utf8_lossy(&buf);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    json!({ "ok": false, "error": "empty request" })
                } else {
                    match serde_json::from_str::<Value>(trimmed) {
                        Ok(v) if v.is_object() => handle_control_command(state, &v),
                        Ok(_) => json!({ "ok": false, "error": "request must be a JSON object" }),
                        Err(e) => json!({ "ok": false, "error": format!("invalid JSON: {e}") }),
                    }
                }
            }
        };
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let out = format!("{resp}\n");
        let _ = stream.write_all(out.as_bytes());
        let _ = stream.flush();
    }

    while !state.stop.load(std::sync::atomic::Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => serve_one(stream, &state),
            Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(25)),
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
    let _ = fs::remove_file(socket_path);
}
