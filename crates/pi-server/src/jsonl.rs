use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Value, json};

/// Byte-offset cursor pagination from end of `.jsonl`. O(page) disk IO, exact contiguous pages.
pub fn read_jsonl_messages_page(path: &Path, before: Option<u64>, limit: usize) -> Result<Value, String> {
    let limit = limit.clamp(1, 150);
    let mut f = fs::File::open(path).map_err(|e| format!("打开会话文件失败: {e}"))?;
    let file_len = f.metadata().map_err(|e| e.to_string())?.len();
    let end = before.unwrap_or(file_len).min(file_len);
    if end == 0 {
        return Ok(json!({ "messages": [], "startOffset": 0, "endOffset": 0, "hasMore": false }));
    }
    const MAX_WINDOW: u64 = 32 * 1024 * 1024;
    let mut want = 512 * 1024u64;
    loop {
        let wstart = end.saturating_sub(want);
        let read_len = (end - wstart) as usize;
        let mut buf = vec![0u8; read_len];
        f.seek(SeekFrom::Start(wstart)).map_err(|e| e.to_string())?;
        f.read_exact(&mut buf).map_err(|e| e.to_string())?;

        let mut msg_lines: Vec<(u64, Value)> = Vec::new();
        let mut pos = 0usize;
        if wstart > 0 {
            match buf.iter().position(|b| *b == b'\n') {
                Some(nl) => pos = nl + 1,
                None => pos = buf.len(),
            }
        }
        while pos < buf.len() {
            let rel_end = buf[pos..].iter().position(|b| *b == b'\n').map(|k| pos + k).unwrap_or(buf.len());
            let line = &buf[pos..rel_end];
            let line_off = wstart + pos as u64;
            pos = rel_end + 1;
            if line.is_empty() || line.len() > 4 * 1024 * 1024 { continue; }
            if !line.windows(7).any(|w| w == b"message") { continue; }
            if let Ok(v) = serde_json::from_slice::<Value>(line)
                && v.get("type").and_then(Value::as_str) == Some("message")
                    && let Some(m) = v.get("message").filter(|m| m.is_object()) {
                        msg_lines.push((line_off, m.clone()));
                    }
        }

        if msg_lines.len() > limit || wstart == 0 || end - wstart >= MAX_WINDOW {
            let total_found = msg_lines.len();
            let take = total_found.min(limit);
            let skip = total_found - take;
            let chosen = &msg_lines[skip..];
            let start_offset = chosen.first().map(|x| x.0).unwrap_or(end);
            let messages: Vec<Value> = chosen.iter().map(|x| x.1.clone()).collect();
            let has_more = total_found > take || wstart > 0;
            return Ok(json!({
                "messages": messages,
                "startOffset": start_offset,
                "endOffset": end,
                "hasMore": has_more,
            }));
        }
        want = (want * 2).min(end);
    }
}

pub fn session_header_cwd(path: &Path) -> Option<PathBuf> {
    let f = fs::File::open(path).ok()?;
    let first = BufReader::new(f).lines().next()?.ok()?;
    let v: Value = serde_json::from_str(&first).ok()?;
    v.get("cwd").and_then(Value::as_str).map(PathBuf::from)
}

pub fn session_file_meta(path: &Path, mtime: SystemTime) -> Value {
    let mut cwd = String::new();
    let mut sid = String::new();
    let mut preview = String::new();
    let mut custom_name = String::new();
    if let Ok(f) = fs::File::open(path) {
        let reader = BufReader::new(f);
        for (idx, line) in reader.lines().take(80).map_while(Result::ok).enumerate() {
            if line.len() > 262144 { continue; }
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if idx == 0 || v.get("type").and_then(Value::as_str) == Some("session") {
                if cwd.is_empty() {
                    cwd = v.get("cwd").and_then(Value::as_str).unwrap_or("").to_owned();
                }
                if sid.is_empty() {
                    sid = v.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                }
                continue;
            }
            let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
            if (ty == "session_info" || ty == "session_name") && !v.get("name").and_then(Value::as_str).unwrap_or("").is_empty() {
                custom_name = v.get("name").and_then(Value::as_str).unwrap_or("").chars().take(60).collect();
            }
            if preview.is_empty()
                && ty == "message"
                && v.get("message").and_then(|m| m.get("role")).and_then(Value::as_str) == Some("user") {
                    let c = v.get("message").and_then(|m| m.get("content"));
                    let txt = match c {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Array(arr)) => arr.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join(" "),
                        _ => String::new(),
                    };
                    preview = txt.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
                }
            if !preview.is_empty() && !custom_name.is_empty() { break; }
        }
    }
    let mtime_ms = mtime.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let title = if !custom_name.is_empty() { custom_name } else if !preview.is_empty() { preview.clone() } else { "未命名会话".to_owned() };
    let project = PathBuf::from(&cwd).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| cwd.clone());
    json!({
        "path": path.to_string_lossy(),
        "cwd": cwd,
        "name": name,
        "sid": sid,
        "title": title,
        "preview": preview,
        "mtime": mtime_ms,
        "project": project,
    })
}

pub fn recent_session_files(root: &Path, limit: usize) -> Vec<Value> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<(SystemTime, PathBuf)>) {
        if depth > 3 { return; }
        let Ok(rd) = fs::read_dir(dir) else { return };
        for entry in rd.filter_map(Result::ok) {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, depth + 1, out);
            } else if p.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                let mt = entry.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
                out.push((mt, p));
            }
        }
    }
    let mut all = Vec::new();
    walk(root, 0, &mut all);
    all.sort_by_key(|x| std::cmp::Reverse(x.0));
    all.into_iter().take(limit).map(|(mt, p)| session_file_meta(&p, mt)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::random_hex;

    #[test]
    fn cursor_pages_are_exact_across_three_pages() {
        let dir = std::env::temp_dir().join(format!("pi-srv-jsonl-{}", random_hex(5)));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("s.jsonl");
        let mut s = String::from("{\"type\":\"session\",\"id\":\"s\"}\n");
        for i in 0..95 {
            s.push_str(&format!("{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":\"u{i}\"}}}}\n"));
        }
        fs::write(&p, s).unwrap();
        let p1 = read_jsonl_messages_page(&p, None, 40).unwrap();
        let p2 = read_jsonl_messages_page(&p, Some(p1["startOffset"].as_u64().unwrap()), 40).unwrap();
        let p3 = read_jsonl_messages_page(&p, Some(p2["startOffset"].as_u64().unwrap()), 40).unwrap();
        assert_eq!(p1["messages"].as_array().unwrap().len(), 40);
        assert_eq!(p2["messages"].as_array().unwrap().len(), 40);
        assert_eq!(p3["messages"].as_array().unwrap().len(), 15);
        assert!(p1["hasMore"].as_bool().unwrap() && p2["hasMore"].as_bool().unwrap() && !p3["hasMore"].as_bool().unwrap());
        assert_eq!(p3["messages"][0]["message"], serde_json::Value::Null); // page extracts inner `message` object directly
        assert_eq!(p3["messages"][0]["content"], "u0");
        let _ = fs::remove_dir_all(&dir);
    }
}
