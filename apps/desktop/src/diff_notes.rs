//! Line comments on `DiffViewer` (git working-tree diff and commit diff): hover a line number,
//! press `+` (or select a range of lines then press `+`), write a note, and send all collected
//! notes in one message to the AI to edit the code.

use std::hash::{Hash, Hasher};
use std::path::Path;
use std::rc::Rc;

use opencode_code_view::{Handoff, LineNotes, LineRange};
use opencode_ui::palette::{Pal, kit};
use opencode_ui::style::{field, UI_MED};
use opencode_ui::widgets::{self, BODY, LABEL};
use rune_kit::ButtonVariant;
use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::ControlSize;
use rune_kit::diff::Side;

use crate::state::State;

#[derive(Clone, Debug, PartialEq)]
pub struct DiffNote {
    pub id: u64,
    pub path: String,
    pub start: u32,
    pub end: u32,
    pub side: Side,
    pub text: String,
}

pub struct DiffNoteDraft {
    pub path: String,
    pub range: LineRange,
    pub text: TextEdit,
}

pub fn bump(state: &mut State) {
    state.diff_notes_version = state.diff_notes_version.wrapping_add(1);
    state.touch_chrome();
}

fn anchor_matches(range: LineRange, side: Side, line: u32) -> bool {
    range.anchor_side() == side && range.anchor_line() == line
}

pub fn open_draft(state: &mut State, path: &str, range: LineRange) {
    state.diff_note_draft = Some(DiffNoteDraft {
        path: path.to_owned(),
        range,
        text: TextEdit::new(""),
    });
    bump(state);
}

pub fn save_draft(state: &mut State) {
    let Some(draft) = state.diff_note_draft.take() else { return };
    let body = draft.text.text.trim().to_owned();
    if body.is_empty() {
        state.diff_note_draft = Some(draft);
        bump(state);
        return;
    }
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (start, end) = draft.range.ordered();
    state.diff_notes.push(DiffNote {
        id,
        path: draft.path,
        start,
        end,
        side: draft.range.anchor_side(),
        text: body,
    });
    state.diff_note_selected = None;
    bump(state);
}

pub fn remove_note(state: &mut State, id: u64) {
    state.diff_notes.retain(|n| n.id != id);
    bump(state);
}

fn side_cn(side: Side) -> &'static str {
    match side {
        Side::Old => "旧代码行",
        _ => "新代码行",
    }
}

fn line_label(n: &DiffNote) -> String {
    if n.start == n.end {
        format!("第 {} 行", n.start)
    } else {
        format!("第 {}–{} 行", n.start, n.end)
    }
}

/// Builds the single prompt sent to pi when the user clicks "发送批注给 AI".
pub fn build_review_prompt(notes: &[DiffNote], cwd: Option<&str>) -> String {
    let mut out = String::from("请按以下代码 diff 行批注逐条修改代码。修改完成后简要说明每条批注的处理结果。\n");
    for (i, n) in notes.iter().enumerate() {
        out.push_str(&format!(
            "\n### 批注 {} — 文件 `{}` 的{}{}\n",
            i + 1,
            n.path,
            side_cn(n.side),
            line_label(n),
        ));
        // Include current file lines on the new side when readable (cap length).
        if n.side != Side::Old
            && let Some(root) = cwd
        {
            let path = Path::new(root).join(&n.path);
            if let Ok(content) = std::fs::read_to_string(path) {
                let lines: Vec<&str> = content.lines().collect();
                let s = (n.start as usize).saturating_sub(1).min(lines.len());
                let e = (n.end as usize).min(lines.len());
                if s < e {
                    let snippet = lines[s..e].join("\n");
                    let snippet = if snippet.chars().count() > 1200 {
                        snippet.chars().take(1200).collect::<String>() + "…"
                    } else {
                        snippet
                    };
                    out.push_str(&format!("对应代码片段：\n```\n{snippet}\n```\n"));
                }
            }
        }
        out.push_str(&format!("批注内容：{}\n", n.text));
    }
    out.push_str("\n注意：旧代码行批注针对被删除的行，请结合上下文理解修改意图，不要机械按行号偏移。\n");
    out
}

pub fn submit_to_agent(state: &mut State) -> bool {
    if state.diff_notes.is_empty() {
        return false;
    }
    let prompt = build_review_prompt(&state.diff_notes, state.cwd.as_deref());
    if !crate::pi::send_prompt_text(state, prompt) {
        if !crate::pi::is_compacting(state) {
            state.note_fault("发送批注失败：会话未就绪", None);
        }
        return false;
    }
    state.diff_notes.clear();
    state.diff_note_draft = None;
    state.diff_note_selected = None;
    // Close the diff overlays so the user immediately sees the agent working on it.
    state.git_panel.diff = None;
    state.history.diff = None;
    state.history.open = false;
    state.terminal_focused = false;
    bump(state);
    true
}

pub fn controller() -> Rc<dyn LineNotes<State>> {
    Rc::new(DiffNoteController)
}

struct DiffNoteController;

impl LineNotes<State> for DiffNoteController {
    fn text_selection(&self, _s: &mut State, _viewer: &str, _dragging: bool, _selected: Option<(&str, LineRange, bool)>, _tx: &mut Tx) {
        // Keep native text selection (for copying code) untouched.
    }

    fn version(&self, s: &State, _path: &str) -> u64 {
        s.diff_notes_version
    }

    fn commented(&self, s: &State, path: &str, side: Side, line: u32) -> bool {
        s.diff_notes.iter().any(|n| n.path == path && n.side == side && line >= n.start && line <= n.end)
            || s.diff_note_draft.as_ref().is_some_and(|d| {
                d.path == path && {
                    let (a, b) = d.range.ordered();
                    let sa = d.range.side.unwrap_or(Side::New);
                    sa == side && line >= a && line <= b
                }
            })
    }

    fn commented_lines(&self, s: &State, path: &str) -> Vec<(Side, u32)> {
        s.diff_notes.iter().filter(|n| n.path == path).map(|n| (n.side, n.end.max(n.start))).collect()
    }

    fn saved_comments_version(&self, s: &State, path: &str) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for n in s.diff_notes.iter().filter(|n| n.path == path) {
            (n.id, n.start, n.end, n.side, &n.text).hash(&mut h);
        }
        h.finish()
    }

    fn has_annotations(&self, s: &State, _p: &Pal, path: &str, side: Side, line: u32) -> bool {
        s.diff_notes.iter().any(|n| n.path == path && n.side == side && anchor_line_of(n) == line)
            || s.diff_note_draft.as_ref().is_some_and(|d| d.path == path && anchor_matches(d.range, side, line))
    }

    fn annotations(&self, s: &State, p: &Pal, path: &str, side: Side, line: u32) -> Vec<El> {
        let mut out = Vec::new();
        for n in s.diff_notes.iter().filter(|n| n.path == path && n.side == side && anchor_line_of(n) == line) {
            let id = n.id;
            let meta = format!("{} · {}", side_cn(n.side), line_label(n));
            let card = col()
                .w_full()
                .gap(6.0)
                .radius(6.0)
                .border(1.0, p.border)
                .fill(p.layer1)
                .padding(8.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(8.0)
                        .child(text(meta).font(LABEL).color(p.muted).grow(1.0).shrink())
                        .child(
                            row()
                                .key(format!("diff-note-del-{id}"))
                                .w(22.0)
                                .h(22.0)
                                .justify_center()
                                .center_y()
                                .radius(4.0)
                                .hover(p.hover)
                                .hit()
                                .on_press(move |s: &mut State| remove_note(s, id))
                                .child(text("×").font(UI_MED).color(p.muted)),
                        ),
                )
                .child(text(n.text.clone()).font(BODY).color(p.text));
            out.push(card);
        }

        if let Some(d) = s.diff_note_draft.as_ref().filter(|d| d.path == path && anchor_matches(d.range, side, line)) {
            let r = d.range;
            let meta = format!("批注 {} · {} · 第 {} 行{}", path, side_cn(r.anchor_side()), r.anchor_line(), if r.start != r.end { format!("（选区 {}–{}）", r.ordered().0, r.ordered().1) } else { String::new() });
            let input = field(&d.text, BODY)
                .w_full()
                .color(p.text)
                .caret(p.text, p.selection)
                .on_edit_opt(|s: &mut State| s.diff_note_draft.as_mut().map(|d| &mut d.text))
                .on_submit(|s: &mut State, _tx: &mut Tx| save_draft(s));
            let save_btn = widgets::button("添加批注 (Enter)", ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| save_draft(s))
                .build(&kit(p));
            let cancel_btn = widgets::button("取消", ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| {
                    s.diff_note_draft = None;
                    bump(s);
                })
                .build(&kit(p));
            let card = col()
                .w_full()
                .gap(8.0)
                .radius(6.0)
                .border(1.0, p.accent.alpha(0.5))
                .fill(p.bg_base)
                .padding(10.0)
                .child(text(meta).font(LABEL).color(p.muted))
                .child(input)
                .child(row().w_full().gap(8.0).child(save_btn).child(cancel_btn));
            out.push(card);
        }
        out
    }

    fn handoff(&self, s: &mut State, _path: &str, h: Handoff, _tx: &mut Tx) {
        match h {
            Handoff::Selected(r) | Handoff::Ended(r) => {
                s.diff_note_selected = r;
            }
            Handoff::Unselected(_) => {
                s.diff_note_selected = None;
            }
        }
    }

    fn plus(&self, s: &mut State, path: &str, side: Option<Side>, line: u32, _tx: &mut Tx) {
        let range = s
            .diff_note_selected
            .filter(|r| r.contains(line, side))
            .unwrap_or_else(|| LineRange::line(line, side));
        open_draft(s, path, range);
    }

    fn plus_quiet(&self, s: &State) -> bool {
        s.diff_note_draft.is_some()
    }

    fn pointer_moved(&self, _s: &mut State, tx: &mut Tx) {
        tx.live_only();
    }
}

fn anchor_line_of(n: &DiffNote) -> u32 {
    n.end.max(n.start)
}

/// Toolbar row placed above a diff viewer in its modal body.
pub fn toolbar(state: &State, p: &Pal) -> El {
    let count = state.diff_notes.len();
    let mut bar = row().w_full().h(34.0).pl(8.0).pr(4.0).center_y().gap(8.0).child(
        text("行批注：悬停行号点 +（或先选多行再点 +）")
            .font(LABEL)
            .color(p.muted)
            .shrink(),
    );
    bar = bar.child(row().w(0.0).grow(1.0));
    if count > 0 {
        let clear = widgets::button("清空批注", ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut State| {
                s.diff_notes.clear();
                bump(s);
            })
            .build(&kit(p));
        let send = widgets::button(format!("发送 {count} 条批注给 AI 改代码"), ButtonVariant::Submit)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut State| {
                submit_to_agent(s);
            })
            .build(&kit(p));
        bar = bar.child(clear).child(send);
    }
    bar
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plus_then_save_collects_note_and_builds_prompt() {
        let mut state = State::default();
        let ctrl = controller();
        ctrl.plus(&mut state, "src/lib.rs", Some(Side::New), 12, &mut Tx::default());
        assert!(state.diff_note_draft.is_some());
        state.diff_note_draft.as_mut().unwrap().text.text = "这里把超时时间提取成常量".into();
        save_draft(&mut state);
        assert_eq!(state.diff_notes.len(), 1);
        assert!(state.diff_note_draft.is_none());
        assert!(ctrl.commented(&state, "src/lib.rs", Side::New, 12));
        assert!(ctrl.has_annotations(&state, &opencode_ui::palette::pal(true), "src/lib.rs", Side::New, 12));
        assert!(!ctrl.annotations(&state, &opencode_ui::palette::pal(true), "src/lib.rs", Side::New, 12).is_empty());

        let prompt = build_review_prompt(&state.diff_notes, None);
        assert!(prompt.contains("`src/lib.rs`"));
        assert!(prompt.contains("这里把超时时间提取成常量"));
        assert!(prompt.contains("第 12 行"));

        let first_id = state.diff_notes[0].id;
        remove_note(&mut state, first_id);
        assert!(state.diff_notes.is_empty());
    }

    #[test]
    fn selected_range_used_when_plus_pressed_inside_it() {
        let mut state = State::default();
        state.diff_note_selected = Some(LineRange { start: 5, end: 9, side: Some(Side::New), end_side: None });
        let ctrl = controller();
        ctrl.plus(&mut state, "a.rs", Some(Side::New), 7, &mut Tx::default());
        let d = state.diff_note_draft.as_ref().unwrap();
        assert_eq!(d.range.ordered(), (5, 9));
    }
}
