//! Lightweight collaborative Markdown docs for a project.
//!
//! - Docs live in `<project>/.pi-rune/docs/*.md` — ordinary Markdown files the agent can also
//!   read and edit directly with its tools, and `@` pills can reference in prompts.
//! - Opening a doc uses the client's native `file_viewer` (Markdown preview + source editor).
//! - Version snapshots/diffs live outside the repo under `<config>/doc-versions/<hash>/<seq>.md`
//!   so they never dirty `git status`; rollback auto-snapshots current content first.
//! - Selected text (or whole-doc) annotations collect into a basket and send to pi in one prompt.

use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use opencode_ui::palette::Pal;
use opencode_ui::style::{field, UI, UI_MED};
use opencode_ui::widgets::{BODY, LABEL};
use rune::{El, TextEdit, col, row, text};

use crate::state::State;

pub const DOCS_SUBDIR: &str = ".pi-rune/docs";

#[derive(Clone, Debug)]
pub struct DocInfo {
    pub rel: String,
    pub stem: String,
    pub title: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DocVersion {
    pub seq: u32,
    pub created_ms: u64,
    pub note: String,
    pub chars: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DocAnnotation {
    pub rel: String,
    pub quote: String,
    pub comment: String,
}

#[derive(Default)]
pub struct DocsState {
    pub new_name: TextEdit,
    pub snapshot_note: TextEdit,
    pub history_for: Option<String>,
    /// `(doc rel, selected quote or "")` waiting for a comment in the Docs panel composer.
    pub pending_quote: Option<(String, String)>,
    pub note_input: TextEdit,
    pub notes: Vec<DocAnnotation>,
}

pub fn docs_dir(cwd: &Path) -> PathBuf {
    cwd.join(".pi-rune").join("docs")
}

pub fn version_store_root() -> PathBuf {
    crate::projects::config_dir().join("doc-versions")
}

pub fn doc_store_dir(store_root: &Path, project: &Path, rel: &str) -> PathBuf {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (project.to_string_lossy().as_ref(), rel).hash(&mut h);
    store_root.join(format!("{:016x}", h.finish()))
}

/// Only plain file names: no path traversal, no leading dot, must end in `.md`.
pub fn sanitize_doc_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let stem = trimmed.strip_suffix(".md").unwrap_or(trimmed).trim();
    if stem.is_empty() {
        return Err("文档名称不能为空".into());
    }
    if stem.starts_with('.') || stem == ".." {
        return Err("文档名不能以 `.` 开头".into());
    }
    if stem.contains('/') || stem.contains('\\') || stem.contains('\0') {
        return Err("文档名不能包含路径分隔符".into());
    }
    if !stem.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | '（' | '）' | '(' | ')')) {
        return Err("文档名只允许中英文、数字、空格、-、_、括号".into());
    }
    Ok(format!("{stem}.md"))
}

fn doc_title_from(content: &str, fallback: &str) -> String {
    for line in content.lines().take(30) {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("# ") {
            let t = rest.trim();
            if !t.is_empty() {
                return t.to_owned();
            }
        }
    }
    fallback.to_owned()
}

fn rel_of(cwd: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(cwd).ok().map(|p| p.to_string_lossy().replace('\\', "/"))
}

pub fn list_docs(cwd: &Path) -> Vec<DocInfo> {
    let mut out = Vec::new();
    fn walk(root: &Path, cwd: &Path, dir: &Path, depth: usize, out: &mut Vec<DocInfo>) {
        if depth > 3 {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else { return };
        let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                walk(root, cwd, &path, depth + 1, out);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(rel) = rel_of(cwd, &path) else { continue };
            let meta = path.metadata().ok();
            let bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let head = fs::read_to_string(&path).unwrap_or_default();
            let head_sample: String = head.chars().take(4096).collect();
            out.push(DocInfo {
                rel,
                title: doc_title_from(&head_sample, &stem),
                stem,
                bytes,
            });
        }
        let _ = root;
    }
    walk(cwd, cwd, &docs_dir(cwd), 0, &mut out);
    out
}

/// Creates `<project>/.pi-rune/docs/<name>.md` (if missing) and returns its project-relative path.
pub fn create_doc(cwd: &Path, raw_name: &str) -> Result<String, String> {
    let name = sanitize_doc_name(raw_name)?;
    let dir = docs_dir(cwd);
    fs::create_dir_all(&dir).map_err(|e| format!("创建文档目录失败: {e}"))?;
    let stem = name.trim_end_matches(".md").to_owned();
    let path = dir.join(&name);
    if !path.exists() {
        let content = format!("# {stem}\n\n");
        fs::write(&path, content).map_err(|e| format!("写入文档失败: {e}"))?;
    }
    Ok(format!("{DOCS_SUBDIR}/{name}"))
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes).map_err(|e| format!("写临时文件失败 {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("替换文件失败 {}: {e}", path.display()))
}

pub fn snapshot(store_root: &Path, project: &Path, rel: &str, content: &str, note: &str) -> Result<DocVersion, String> {
    let dir = doc_store_dir(store_root, project, rel);
    let existing = list_versions(store_root, project, rel);
    if let Some(latest) = existing.first()
        && read_version(store_root, project, rel, latest.seq).as_deref() == Some(content)
    {
        return Ok(latest.clone());
    }
    fs::create_dir_all(&dir).map_err(|e| format!("创建快照目录失败: {e}"))?;
    let next_seq = existing.iter().map(|v| v.seq).max().unwrap_or(0).saturating_add(1);
    let created_ms = now_ms();
    let chars = content.chars().count();
    write_atomic(&dir.join(format!("{next_seq:06}.md")), content.as_bytes())?;
    let meta = serde_json::json!({ "created_ms": created_ms, "note": note.trim(), "chars": chars }).to_string();
    write_atomic(&dir.join(format!("{next_seq:06}.json")), meta.as_bytes())?;
    Ok(DocVersion { seq: next_seq, created_ms, note: note.trim().to_owned(), chars })
}

pub fn read_version(store_root: &Path, project: &Path, rel: &str, seq: u32) -> Option<String> {
    let dir = doc_store_dir(store_root, project, rel);
    fs::read_to_string(dir.join(format!("{seq:06}.md"))).ok()
}

pub fn list_versions(store_root: &Path, project: &Path, rel: &str) -> Vec<DocVersion> {
    let dir = doc_store_dir(store_root, project, rel);
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(seq) = path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<u32>().ok()) else { continue };
            let content_len = fs::metadata(&path).map(|m| m.len() as usize).unwrap_or(0);
            let mut v = DocVersion { seq, created_ms: 0, note: String::new(), chars: content_len };
            if let Ok(meta) = fs::read_to_string(dir.join(format!("{seq:06}.json")))
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&meta)
            {
                v.created_ms = val.get("created_ms").and_then(|x| x.as_u64()).unwrap_or(0);
                v.note = val.get("note").and_then(|x| x.as_str()).unwrap_or("").to_owned();
                v.chars = val.get("chars").and_then(|x| x.as_u64()).map(|n| n as usize).unwrap_or(content_len);
            }
            out.push(v);
        }
    }
    out.sort_by_key(|v| std::cmp::Reverse(v.seq));
    out
}

/// Restores `seq` onto `<project>/<rel>` after snapshotting the current content as a backup.
pub fn rollback(store_root: &Path, project: &Path, rel: &str, seq: u32) -> Result<DocVersion, String> {
    let target = read_version(store_root, project, rel, seq).ok_or_else(|| format!("版本 #{seq} 不存在"))?;
    let current = fs::read_to_string(project.join(rel)).unwrap_or_default();
    if current != target {
        snapshot(store_root, project, rel, &current, &format!("回滚到 #{seq} 前的自动备份"))?;
    }
    write_atomic(&project.join(rel), target.as_bytes())?;
    let versions = list_versions(store_root, project, rel);
    versions.into_iter().find(|v| v.seq == seq).ok_or_else(|| format!("版本 #{seq} 记录缺失"))
}

fn open_buffer_for(state: &State, rel: &str) -> Option<(usize, bool, String)> {
    if let Some(i) = state.active_file
        && let Some(v) = state.open_files.get(i)
        && v.rel == rel
    {
        return Some((i, true, v.edit.text.clone()));
    }
    if let Some(v) = state.file_view.as_ref()
        && v.rel == rel
    {
        return Some((usize::MAX, false, v.edit.text.clone()));
    }
    None
}

pub fn snapshot_in_state(state: &mut State, rel: &str, note: &str) {
    let Some(cwd) = state.cwd.as_deref().map(PathBuf::from) else {
        state.note_said("快照", "请先打开项目");
        return;
    };
    // Save active editor buffer first so the snapshot matches what the user sees on screen.
    if open_buffer_for(state, rel).is_some() {
        crate::file_viewer::save(state);
    }
    let content = fs::read_to_string(cwd.join(rel)).unwrap_or_else(|_| {
        open_buffer_for(state, rel).map(|(_, _, t)| t).unwrap_or_default()
    });
    let store = version_store_root();
    match snapshot(&store, &cwd, rel, &content, note) {
        Ok(v) => state.note_said("已保存版本快照", format!("{rel} · 版本 #{}（{} 字）", v.seq, v.chars)),
        Err(e) => state.note_fault(e, None),
    }
}

pub fn rollback_in_state(state: &mut State, rel: &str, seq: u32) {
    let Some(cwd) = state.cwd.as_deref().map(PathBuf::from) else { return };
    let store = version_store_root();
    match rollback(&store, &cwd, rel, seq) {
        Ok(_) => {
            if let Ok(content) = fs::read_to_string(cwd.join(rel)) {
                for v in state.open_files.iter_mut().filter(|v| v.rel == rel) {
                    v.edit = TextEdit::new(content.clone());
                    v.saved_text = content.clone();
                }
                if let Some(v) = state.file_view.as_mut().filter(|v| v.rel == rel) {
                    v.edit = TextEdit::new(content.clone());
                    v.saved_text = content.clone();
                }
            }
            state.note_said("已回滚文档版本", format!("已恢复到 #{seq}，回滚前的内容已自动备份为新快照"));
        }
        Err(e) => state.note_fault(e, None),
    }
}

pub fn diff_version_with_current(state: &mut State, rel: &str, seq: u32) {
    let Some(cwd) = state.cwd.as_deref().map(PathBuf::from) else { return };
    let store = version_store_root();
    let Some(old) = read_version(&store, &cwd, rel, seq) else {
        state.note_fault(format!("找不到版本 #{seq}"), None);
        return;
    };
    let current = fs::read_to_string(cwd.join(rel)).unwrap_or_default();
    let label_old = format!("{rel} (版本 #{seq})");
    let label_new = format!("{rel} (当前)");
    let diff = rune_kit::diff::FileDiff::between(Some(label_old), Some(label_new), &old, &current);
    state.history.diff = Some(opencode_code_view::DiffDocState::new(vec![diff]));
    state.history.diff_title = format!("{rel} · 版本 #{seq} 对比当前");
    state.history.open = true;
    state.touch_chrome();
}

pub fn build_doc_prompt(notes: &[DocAnnotation]) -> String {
    let mut out = String::from("请根据以下批注直接修改对应的 Markdown 文档文件（用编辑工具落盘，不要只在对话里给建议）。保持文档其余内容和 Markdown 结构完整。\n");
    for (i, n) in notes.iter().enumerate() {
        out.push_str(&format!("\n### 批注 {} — 文档 `{}`\n", i + 1, n.rel));
        if n.quote.trim().is_empty() {
            out.push_str("范围：整篇文档（未指定单段引用）\n");
        } else {
            let quote_block = n.quote.trim().lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n");
            out.push_str(&format!("引用原文：\n{quote_block}\n"));
        }
        out.push_str(&format!("修改意见：{}\n", n.comment.trim()));
    }
    out
}

pub fn send_annotations(state: &mut State) {
    if state.docs.notes.is_empty() {
        return;
    }
    let prompt = build_doc_prompt(&state.docs.notes);
    if crate::pi::send_prompt_text(state, prompt) {
        state.docs.notes.clear();
        state.docs.pending_quote = None;
        state.touch_chrome();
    } else {
        state.note_fault("发送文档批注失败：会话未就绪", None);
    }
}

pub fn mention_doc(state: &mut State, rel: &str) {
    let (_, end) = state.composer.range();
    state.composer.replace_with_pill(end..end, format!("path:{rel}"), rel);
    state.pill_values.insert(format!("path:{rel}"), crate::attach::format_path_reference(rel));
    let (_, caret) = state.composer.range();
    if !state.composer.text[caret..].chars().next().is_some_and(char::is_whitespace) {
        state.composer.insert(" ");
    }
    state.menu_dismissed = false;
    state.menu_text_seen = state.composer.text.clone();
    state.note_said("已引用到输入框", format!("@{rel} — 补充要求后发送即可"));
    state.touch_chrome();
}

/// Adds a selection (or whole-doc) annotation request for `rel`, opening the Docs panel composer.
pub fn start_annotation(state: &mut State, rel: &str, quote: String) {
    state.docs.pending_quote = Some((rel.to_owned(), quote));
    state.docs.note_input = TextEdit::new("");
    state.git_panel.open = true;
    state.git_panel.tab = crate::git_panel::Tab::Docs;
    state.git_panel.plugin_tab = None;
    state.docs.history_for = None;
    state.touch_chrome();
}

pub fn commit_pending_annotation(state: &mut State) {
    let Some((rel, quote)) = state.docs.pending_quote.take() else { return };
    let comment = state.docs.note_input.text.trim().to_owned();
    state.docs.note_input = TextEdit::new("");
    if comment.is_empty() {
        // Empty comment: put quote back so nothing the user selected is lost.
        state.docs.pending_quote = Some((rel, quote));
        state.note_said("批注", "请先写下修改意见再添加");
        state.touch_chrome();
        return;
    }
    state.docs.notes.push(DocAnnotation { rel, quote, comment });
    state.touch_chrome();
}

fn small_btn(key: &str, label: &str, p: &Pal, on: impl Fn(&mut State) + 'static) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .h(24.0)
        .px(7.0)
        .center_y()
        .radius(5.0)
        .fill(p.layer2)
        .hover(p.hover)
        .hit()
        .on_press(move |s: &mut State, _tx: &mut rune::Tx| on(s))
        .child(text(label.to_owned()).font(LABEL).color(p.text))
}

fn format_ts(ms: u64) -> String {
    if ms == 0 {
        return "—".into();
    }
    // Simple UTC timestamp YYYY-MM-DD HH:MM without pulling chrono for one label.
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    // Civil from days (Howard Hinnant algorithm).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02} {hh:02}:{mm:02}")
}

fn render_annotations(state: &State, p: &Pal) -> Option<El> {
    if state.docs.pending_quote.is_none() && state.docs.notes.is_empty() {
        return None;
    }
    let mut card = col().w_full().gap(6.0).padding(8.0).radius(7.0).border(1.0, p.accent.alpha(0.45)).fill(p.layer1);
    if let Some((rel, quote)) = state.docs.pending_quote.as_ref() {
        card = card.child(text(format!("批注文档：{rel}")).font(UI_MED).color(p.text));
        let q = if quote.trim().is_empty() { "（针对整篇文档的意见）".to_owned() } else {
            let s: String = quote.chars().take(300).collect();
            format!("引用：{}", if quote.chars().count() > 300 { format!("{s}…") } else { s })
        };
        card = card.child(text(q).font(LABEL).color(p.muted).w_full().wrap());
        let input = field(&state.docs.note_input, BODY)
            .w_full()
            .color(p.text)
            .caret(p.text, p.selection)
            .placeholder("写下修改意见（回车加入批注篮）", p.faint)
            .on_edit(|s: &mut State| &mut s.docs.note_input)
            .on_submit(|s: &mut State, _tx: &mut rune::Tx| commit_pending_annotation(s));
        card = card.child(input);
        card = card.child(
            row()
                .w_full()
                .gap(6.0)
                .child(small_btn("doc-note-add", "加入批注", p, commit_pending_annotation))
                .child(small_btn("doc-note-cancel", "取消", p, |s: &mut State| {
                    s.docs.pending_quote = None;
                    s.docs.note_input = TextEdit::new("");
                    s.touch_chrome();
                })),
        );
    }
    if !state.docs.notes.is_empty() {
        let n = state.docs.notes.len();
        card = card.child(text(format!("批注篮：已收集 {n} 条")).font(UI_MED).color(p.text).w_full());
        for (i, note) in state.docs.notes.iter().enumerate().take(8) {
            let summary: String = note.comment.chars().take(46).collect();
            card = card.child(text(format!("{}. {}：{}", i + 1, note.rel, summary)).font(LABEL).color(p.muted).shrink().min_w(0.0).truncate_fade());
        }
        card = card.child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .key("doc-notes-send")
                        .h(26.0)
                        .px(10.0)
                        .center_y()
                        .radius(5.0)
                        .fill(p.accent)
                        .hover(p.hover)
                        .hit()
                        .on_press(|s: &mut State| send_annotations(s))
                        .child(text(format!("发送 {n} 条批注给 AI 改文档")).font(UI_MED).color(rune::Color::WHITE)),
                )
                .child(small_btn("doc-notes-clear", "清空", p, |s: &mut State| {
                    s.docs.notes.clear();
                    s.touch_chrome();
                })),
        );
    }
    Some(card)
}

fn render_history(state: &State, p: &Pal, cwd: &Path, rel: &str) -> El {
    let store = version_store_root();
    let versions = list_versions(&store, cwd, rel);
    let mut list = col().w_full().gap(6.0).padding(10.0).grow(1.0);
    list = list.child(
        row()
            .w_full()
            .center_y()
            .gap(8.0)
            .child(small_btn("doc-hist-back", "← 返回", p, |s: &mut State| {
                s.docs.history_for = None;
                s.touch_chrome();
            }))
            .child(text(rel.to_owned()).font(UI_MED).color(p.text).shrink().min_w(0.0).truncate_fade()),
    );
    let snap_input = field(&state.docs.snapshot_note, BODY)
        .w_full()
        .shrink()
        .min_w(0.0)
        .color(p.text)
        .caret(p.text, p.selection)
        .placeholder("版本说明（可选，如：定稿前初稿）", p.faint)
        .on_edit(|s: &mut State| &mut s.docs.snapshot_note);
    let rel_snap = rel.to_owned();
    let take_snap = small_btn("doc-take-snapshot", "拍快照", p, move |s: &mut State| {
        let note = s.docs.snapshot_note.text.trim().to_owned();
        snapshot_in_state(s, &rel_snap, &note);
        s.docs.snapshot_note = TextEdit::new("");
        s.touch_chrome();
    });
    list = list.child(row().w_full().gap(6.0).center_y().child(snap_input).child(take_snap));

    if versions.is_empty() {
        list = list.child(text("还没有版本快照。点击上方「拍快照」记录第一个版本。").font(LABEL).color(p.muted));
    }
    for v in versions {
        let seq = v.seq;
        let rel_c = rel.to_owned();
        let rel_d = rel.to_owned();
        let note_line = if v.note.is_empty() { String::new() } else { format!(" · {}", v.note) };
        list = list.child(
            col()
                .w_full()
                .gap(4.0)
                .padding(8.0)
                .radius(6.0)
                .border(1.0, p.border)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .child(text(format!("#{seq}  {}  ·  {} 字{note_line}", format_ts(v.created_ms), v.chars)).font(UI).color(p.text).shrink().min_w(0.0).wrap()),
                )
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .child(small_btn(&format!("doc-diff-{seq}"), "对比当前", p, move |s: &mut State| diff_version_with_current(s, &rel_c, seq)))
                        .child(small_btn(&format!("doc-rollback-{seq}"), "回滚到此版本", p, move |s: &mut State| rollback_in_state(s, &rel_d, seq))),
                ),
        );
    }
    list
}

fn render_list(state: &State, p: &Pal, cwd: &Path) -> El {
    let mut list = col().w_full().gap(8.0).padding(10.0).grow(1.0);
    list = list.child(
        row()
            .w_full()
            .center_y()
            .gap(8.0)
            .child(text("项目协作文档").font(UI_MED).color(p.text))
            .child(text(DOCS_SUBDIR).font(LABEL).color(p.muted).shrink().min_w(0.0).truncate_fade()),
    );
    list = list.child(
        text("保存在项目 .pi-rune/docs/ 内，AI 可直接读写；点「@」插入引用，点「打开」预览或编辑。")
            .font(LABEL)
            .color(p.muted)
            .w_full()
            .wrap(),
    );
    let new_input = field(&state.docs.new_name, BODY)
        .w_full()
        .shrink()
        .min_w(0.0)
        .color(p.text)
        .caret(p.text, p.selection)
        .placeholder("新文档名，如：发布方案.md", p.faint)
        .on_edit(|s: &mut State| &mut s.docs.new_name)
        .on_submit(|s: &mut State, _tx: &mut rune::Tx| create_doc_in_state(s));
    list = list.child(row().w_full().gap(6.0).center_y().child(new_input).child(small_btn("docs-create-new", "新建", p, create_doc_in_state)));

    if let Some(b) = render_annotations(state, p) {
        list = list.child(b);
    }

    let docs = list_docs(cwd);
    if docs.is_empty() {
        list = list.child(text("暂无协作文档，输入名称新建第一个。").font(LABEL).color(p.muted));
    }
    for (idx, info) in docs.into_iter().enumerate() {
        let rel = info.rel.clone();
        let rel_open = rel.clone();
        let rel_snap = rel.clone();
        let rel_hist = rel.clone();
        let rel_mention = rel.clone();
        list = list.child(
            col()
                .key(format!("doc-item-{idx}"))
                .w_full()
                .gap(5.0)
                .padding(8.0)
                .radius(6.0)
                .border(1.0, p.border)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(text(info.title.clone()).font(UI_MED).color(p.text).grow(1.0).shrink().truncate_fade())
                        .child(text(format!("{} KB", (info.bytes / 1024).max(1))).font(LABEL).color(p.muted)),
                )
                .child(text(info.stem.clone()).font(LABEL).color(p.muted))
                .child(
                    row()
                        .w_full()
                        .gap(4.0)
                        .child(small_btn(&format!("doc-open-{idx}"), "打开", p, move |s: &mut State| {
                            if let Err(e) = crate::file_viewer::open(s, &rel_open) {
                                s.note_fault(e, None);
                            }
                        }))
                        .child(small_btn(&format!("doc-snap-{idx}"), "快照", p, move |s: &mut State| {
                            snapshot_in_state(s, &rel_snap, "手动快照");
                        }))
                        .child(small_btn(&format!("doc-hist-{idx}"), "历史", p, move |s: &mut State| {
                            s.docs.history_for = Some(rel_hist.clone());
                            s.touch_chrome();
                        }))
                        .child(small_btn(&format!("doc-at-{idx}"), "@ 引用", p, move |s: &mut State| mention_doc(s, &rel_mention)))
                        .child(small_btn(&format!("doc-note-{idx}"), "批注", p, move |s: &mut State| {
                            start_annotation(s, &rel, String::new());
                        })),
                ),
        );
    }
    list
}

pub fn create_doc_in_state(state: &mut State) {
    let name = state.docs.new_name.text.trim().to_owned();
    let Some(cwd) = state.cwd.as_deref().map(PathBuf::from) else {
        state.note_said("新建文档", "请先打开项目");
        return;
    };
    match create_doc(&cwd, &name) {
        Ok(rel) => {
            state.docs.new_name = TextEdit::new("");
            snapshot_in_state(state, &rel, "初始版本");
            if let Err(e) = crate::file_viewer::open(state, &rel) {
                state.note_fault(e, None);
            }
            state.touch_chrome();
        }
        Err(e) => state.note_fault(e, None),
    }
}

/// Body of the right-panel Docs tab (`Tab::Docs`).
pub fn panel(state: &State, p: &Pal) -> El {
    let inner = match (state.cwd.as_deref().map(PathBuf::from), state.docs.history_for.as_deref()) {
        (None, _) => col().w_full().padding(12.0).child(text("请先打开项目后再使用协作文档").font(UI).color(p.muted)),
        (Some(cwd), Some(rel)) => render_history(state, p, &cwd, rel),
        (Some(cwd), None) => render_list(state, p, &cwd),
    };
    col().key("docs-panel").w_full().grow(1.0).shrink().min_h(0.0).child(
        opencode_ui::scroller::scroller("docs-panel-scroll")
            .bar(opencode_ui::scroller::Bar::ScrollView)
            .always_visible()
            .build::<State>(
                p,
                col().key("docs-panel-viewport").w_full().grow(1.0).shrink().min_h(0.0),
                inner,
            )
            .w_full()
            .grow(1.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pi-docs-{tag}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn doc_name_sanitizer_blocks_traversal_and_separators() {
        assert_eq!(sanitize_doc_name("架构 方案.md").unwrap(), "架构 方案.md");
        assert_eq!(sanitize_doc_name("release-plan").unwrap(), "release-plan.md");
        assert!(sanitize_doc_name("../evil").is_err());
        assert!(sanitize_doc_name("a/b").is_err());
        assert!(sanitize_doc_name(".hidden").is_err());
        assert!(sanitize_doc_name("   ").is_err());
    }

    #[test]
    fn create_list_snapshot_and_safe_rollback_roundtrip() {
        let project = temp_dir("proj");
        let store = temp_dir("store");
        let rel = create_doc(&project, "发布计划").unwrap();
        assert_eq!(rel, ".pi-rune/docs/发布计划.md");
        fs::write(project.join(&rel), "# 发布计划\n\n第一版内容 KEEP-A\n").unwrap();
        let docs = list_docs(&project);
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].title, "发布计划");

        let c1 = fs::read_to_string(project.join(&rel)).unwrap();
        let v1 = snapshot(&store, &project, &rel, &c1, "初稿").unwrap();
        let v1_again = snapshot(&store, &project, &rel, &c1, "相同内容重复拍").unwrap();
        assert_eq!(v1.seq, v1_again.seq, "unchanged content dedupes");

        fs::write(project.join(&rel), "# 发布计划\n\n第二版内容 KEEP-B\n").unwrap();
        snapshot(&store, &project, &rel, &fs::read_to_string(project.join(&rel)).unwrap(), "第二稿").unwrap();
        let versions = list_versions(&store, &project, &rel);
        assert!(versions.len() == 2, "two distinct contents -> two versions, got {versions:?}");

        rollback(&store, &project, &rel, v1.seq).unwrap();
        let restored = fs::read_to_string(project.join(&rel)).unwrap();
        assert!(restored.contains("KEEP-A"));
        assert!(!restored.contains("KEEP-B"));

        // Rollback itself must have backed up KEEP-B in a newer version.
        let all_after = list_versions(&store, &project, &rel);
        let backup = all_after.iter().find_map(|v| read_version(&store, &project, &rel, v.seq).filter(|t| t.contains("KEEP-B")));
        assert!(backup.is_some(), "pre-rollback content preserved in a snapshot");

        fs::remove_dir_all(&project).ok();
        fs::remove_dir_all(&store).ok();
    }

    #[test]
    fn doc_prompt_quotes_markdown_lines_and_comment() {
        let prompt = build_doc_prompt(&[DocAnnotation {
            rel: ".pi-rune/docs/a.md".into(),
            quote: "第一行\n第二行".into(),
            comment: "改成更具体的表述".into(),
        }]);
        assert!(prompt.contains("`.pi-rune/docs/a.md`"));
        assert!(prompt.contains("> 第一行\n> 第二行"));
        assert!(prompt.contains("修改意见：改成更具体的表述"));
    }
}
