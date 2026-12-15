//! Context-window and session-cost statistics modal, opened from the header's context meter.
//!
//! Shows the context-window summary and cache hit rate, a proportional treemap of what occupies
//! the context (system/tools/files/tool results/conversation/free space), and a filterable
//! breakdown list — fed by `get_session_stats` plus an estimate over the live transcript.

use std::collections::BTreeMap;

use opencode_ui::palette::Pal;
use opencode_ui::style::{CODE, UI, UI_MED};
use opencode_ui::widgets::{LABEL, button};
use pi_protocol::response::SessionStats;
use rune::{Cx, El, Key, KeyEvent, Tx, col, el, row, text};

use crate::state::State;

#[derive(Default)]
pub struct UsageState {
    pub open: bool,
    pub filter: Option<Category>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    System,
    ToolCalls,
    Files,
    Images,
    ToolResults,
    Conversation,
    Free,
}

impl Category {
    pub const ALL: [Category; 7] = [
        Self::System,
        Self::ToolCalls,
        Self::Files,
        Self::Images,
        Self::ToolResults,
        Self::Conversation,
        Self::Free,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System prompt",
            Self::ToolCalls => "Tools",
            Self::Files => "Files",
            Self::Images => "Images",
            Self::ToolResults => "Tool results",
            Self::Conversation => "Conversation",
            Self::Free => "Free space",
        }
    }

    pub fn color(self, p: &Pal) -> rune::Color {
        match self {
            Self::System => rune::Color::srgb_u8(148, 132, 240),
            Self::ToolCalls => rune::Color::srgb_u8(84, 158, 235),
            Self::Files => rune::Color::srgb_u8(92, 196, 128),
            Self::Images => rune::Color::srgb_u8(64, 196, 190),
            Self::ToolResults => rune::Color::srgb_u8(224, 156, 72),
            Self::Conversation => rune::Color::srgb_u8(96, 148, 235),
            Self::Free => p.faint,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Block {
    pub label: String,
    pub detail: String,
    pub category: Category,
    pub tokens: u64,
}

/// Dependency-free token estimate: ~4 chars/token for ASCII, ~1.5 chars/token for CJK.
pub fn estimate_tokens(text: &str) -> u64 {
    let ascii = text.bytes().filter(|b| b.is_ascii()).count() as f64;
    let non_ascii = (text.chars().count() as f64 - ascii).max(0.0);
    ((ascii / 4.0) + (non_ascii / 1.5)).ceil() as u64
}

/// Builds the context blocks from the live transcript, scaled so their sum matches pi's reported
/// `used_tokens` when known.
pub fn build_blocks(state: &State, used_tokens: u64, window_tokens: u64) -> Vec<Block> {
    let mut raw: Vec<Block> = Vec::new();
    let mut tool_groups: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut older_turns = 0u64;
    let mut older_tokens = 0u64;
    let msg_count = state.transcript.messages.len();

    for (idx, msg) in state.transcript.messages.iter().enumerate() {
        match msg {
            opencode_kit::model::Message::User { id, text } => {
                let t = estimate_tokens(&text.as_cow());
                let images = opencode_kit::model::user_files(id);
                if !images.is_empty() {
                    raw.push(Block {
                        label: "图片".into(),
                        detail: format!("{} · image", images.len()),
                        category: Category::Images,
                        tokens: t.max(64) * images.len() as u64,
                    });
                }
                if text.as_cow().contains("@") {
                    raw.push(Block {
                        label: "文件引用".into(),
                        detail: "files".into(),
                        category: Category::Files,
                        tokens: t / 2,
                    });
                }
                let rest = t.max(8);
                if idx + 4 < msg_count {
                    older_turns += 1;
                    older_tokens += rest;
                } else {
                    raw.push(Block {
                        label: format!("第 {} 轮", idx + 1),
                        detail: "user".into(),
                        category: Category::Conversation,
                        tokens: rest,
                    });
                }
            }
            opencode_kit::model::Message::Assistant(a) => {
                let mut convo = 0u64;
                for part in a.parts.iter() {
                    match part {
                        opencode_kit::model::Part::Text { text } => convo += estimate_tokens(&text.as_cow()),
                        opencode_kit::model::Part::Reasoning { text, .. } => convo += estimate_tokens(&text.as_cow()),
                        opencode_kit::model::Part::Tool(tool) => {
                            let input_t = estimate_tokens(&tool.payload.input().to_string());
                            let meta = tool.payload.metadata();
                            let out_t = meta.get("output").and_then(|v| v.as_str()).map(estimate_tokens).unwrap_or(0);
                            let entry = tool_groups.entry(tool.name.to_string()).or_insert((0, 0));
                            entry.0 += 1;
                            entry.1 += input_t + out_t;
                        }
                    }
                }
                if idx + 4 < msg_count {
                    older_turns += 1;
                    older_tokens += convo;
                } else {
                    raw.push(Block {
                        label: format!("第 {} 轮", idx + 1),
                        detail: "assistant".into(),
                        category: Category::Conversation,
                        tokens: convo.max(4),
                    });
                }
            }
            _ => {}
        }
    }
    if older_turns > 0 {
        raw.push(Block {
            label: format!("更早的 {older_turns} 轮"),
            detail: "conversation".into(),
            category: Category::Conversation,
            tokens: older_tokens.max(1),
        });
    }
    for (name, (count, tokens)) in tool_groups {
        raw.push(Block {
            label: if count > 1 { format!("{name} ×{count}") } else { name },
            detail: "result".into(),
            category: Category::ToolResults,
            tokens: tokens.max(8),
        });
    }

    // Scale estimated content so the total matches pi's reported context usage.
    let raw_sum: u64 = raw.iter().map(|b| b.tokens).sum();
    if used_tokens > 0 && raw_sum > 0 {
        for b in &mut raw {
            b.tokens = ((b.tokens as f64 / raw_sum as f64) * used_tokens as f64).round().max(1.0) as u64;
        }
    }
    raw.sort_by_key(|b| std::cmp::Reverse(b.tokens));
    if window_tokens > used_tokens {
        raw.push(Block {
            label: "剩余空间".into(),
            detail: "free".into(),
            category: Category::Free,
            tokens: window_tokens - used_tokens,
        });
    }
    raw
}

pub fn category_totals(blocks: &[Block]) -> Vec<(Category, u64)> {
    Category::ALL
        .iter()
        .filter_map(|&cat| {
            let sum: u64 = blocks.iter().filter(|b| b.category == cat).map(|b| b.tokens).sum();
            (sum > 0).then_some((cat, sum))
        })
        .collect()
}

pub fn open(state: &mut State) {
    state.usage.open = true;
    if let Some(sup) = state.supervisor.as_mut() {
        sup.send("stats", &pi_protocol::Command::GetSessionStats);
        sup.send("messages", &pi_protocol::Command::GetMessages);
    }
    state.touch_chrome();
}

fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn copy_all(state: &mut State, tx: &mut Tx) {
    let s = state.session_stats.clone().unwrap_or_default();
    let cu = s.context_usage.unwrap_or_default();
    let out = format!(
        "Model: {}\nContext: {} / {} tokens ({:.1}%)\nInput: {}\nOutput: {}\nCache read: {}\nCache write: {}\nTotal tokens: {}\nCost: ${:.4}\nMessages: {} (user {}, assistant {})\nTool calls: {}\nSession: {}\n",
        state.identity.model.as_deref().unwrap_or("unknown"),
        cu.tokens.unwrap_or(0),
        cu.context_window.unwrap_or(0),
        cu.percent.or(state.identity.context_percent).unwrap_or(0.0),
        s.tokens.input,
        s.tokens.output,
        s.tokens.cache_read,
        s.tokens.cache_write,
        s.tokens.total,
        s.cost,
        s.total_messages,
        s.user_messages,
        s.assistant_messages,
        s.tool_calls,
        state.identity.session_file.as_deref().unwrap_or("(none)"),
    );
    let lines = out.lines().count();
    tx.copy(out);
    state.note_said("Usage copied", format!("{lines} lines"));
}

pub fn keys(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if state.usage.open && ev.key == Key::Escape {
        state.usage.open = false;
        state.touch_chrome();
        return true;
    }
    false
}

pub fn layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    if !state.usage.open {
        return None;
    }
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([1100.0, 760.0]);
    let w = (win[0] * 0.86).clamp(680.0, 1040.0);
    let h = (win[1] * 0.86).clamp(480.0, 820.0);

    let s: SessionStats = state.session_stats.clone().unwrap_or_default();
    let cu = s.context_usage.unwrap_or_default();
    let used = cu.tokens.unwrap_or(0);
    let window = cu.context_window.unwrap_or(0);
    let percent = cu.percent.or(state.identity.context_percent).unwrap_or_else(|| {
        if window == 0 { 0.0 } else { used as f64 * 100.0 / window as f64 }
    });
    let bar_ink = if percent >= 80.0 { p.warning } else { p.accent };
    let cache_total = s.tokens.input + s.tokens.cache_read + s.tokens.cache_write;
    let cache_hit = if cache_total == 0 { 0.0 } else { s.tokens.cache_read as f64 * 100.0 / cache_total as f64 };

    let blocks = build_blocks(state, used, window);
    let totals = category_totals(&blocks);

    // Two-row slice-and-dice treemap over the non-free blocks, plus a free-space block at right.
    let content_blocks: Vec<&Block> = blocks.iter().filter(|b| b.category != Category::Free).collect();
    let total_content: u64 = content_blocks.iter().map(|b| b.tokens).sum::<u64>().max(1);
    let total_all: u64 = blocks.iter().map(|b| b.tokens).sum::<u64>().max(1);
    let content_w = ((total_content as f32 / total_all as f32) * (w - 48.0)).max(80.0);
    let free_w = ((w - 48.0) - content_w).max(0.0);
    let split_at = if content_blocks.is_empty() {
        0
    } else {
        let half = total_content / 2;
        let mut acc = 0u64;
        let mut idx = 0usize;
        for (i, b) in content_blocks.iter().enumerate() {
            acc += b.tokens;
            idx = i + 1;
            if acc >= half {
                break;
            }
        }
        idx.clamp(1, content_blocks.len())
    };
    let row_a = &content_blocks[..split_at];
    let row_b = &content_blocks[split_at..];
    let sum_a: u64 = row_a.iter().map(|b| b.tokens).sum::<u64>().max(1);
    let sum_b: u64 = row_b.iter().map(|b| b.tokens).sum::<u64>().max(1);

    let treemap_row = |items: &[&Block], row_sum: u64, height: f32| {
        let mut r = row().w(content_w).h(height).gap(3.0);
        for (i, b) in items.iter().enumerate() {
            let bw = ((b.tokens as f32 / row_sum as f32) * (content_w - items.len() as f32 * 3.0)).max(6.0);
            let tint = b.category.color(p);
            r = r.child(
                col()
                    .key(format!("tm-{}-{i}", b.category.label()))
                    .w(bw)
                    .h_full()
                    .fill(tint.alpha(if b.category == Category::ToolResults { 0.28 } else { 0.38 }))
                    .border(1.0, tint.alpha(0.55))
                    .padding(6.0)
                    .gap(2.0)
                    .child(text(b.label.clone()).font(LABEL).color(p.text).truncate_fade())
                    .children((bw > 72.0).then(|| text(format!("{} · {}", fmt_tokens(b.tokens), b.detail)).font(LABEL).color(p.muted).truncate_fade())),
            );
        }
        r
    };

    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::Form)
        .key("usage-card")
        .w(w)
        .h(h)
        .border(1.0, p.border)
        .clip_rounded(12.0)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| { s.usage.open = false; s.touch_chrome(); })
        .child(
            col().key("usage-body").w_full().h_full().padding(18.0).gap(12.0)
                // Header + summary row
                .child(
                    row().w_full().center_y()
                        .child(text(crate::i18n::t("Context window")).font(opencode_ui::dialog::TITLE).color(p.text))
                        .children((percent >= 80.0).then(|| text(crate::i18n::t("Nearly full")).font(LABEL).color(p.warning).px(6.0)))
                        .child(el().grow(1.0))
                        .child(text(state.identity.model.clone().unwrap_or_else(|| crate::i18n::t("Unknown model"))).font(UI).color(p.muted))
                        .child(
                            row().key("usage-close").w(22.0).h(22.0).justify_center().center_y().pb(3.0).radius(5.0).hover(p.hover).hit()
                                .on_press(|s: &mut State| { s.usage.open = false; s.touch_chrome(); })
                                .child(text("×").font(UI).color(p.muted)),
                        ),
                )
                .child(
                    row().w_full().gap(24.0)
                        .child(
                            col().w(250.0).gap(4.0)
                                .child(text(crate::i18n::t("Context used")).font(LABEL).color(p.muted))
                                .child(
                                    row().gap(6.0).center_y()
                                        .child(text(fmt_tokens(used)).font(opencode_ui::dialog::TITLE).color(p.text))
                                        .child(text(format!("/ {} token", if window > 0 { fmt_tokens(window) } else { "—".into() })).font(UI).color(p.faint)),
                                )
                                .child(text(format!("{} {:.0}%", crate::i18n::t("Used"), percent)).font(LABEL).color(bar_ink)),
                        )
                        .child(
                            col().grow(1.0).gap(4.0)
                                .child(text(crate::i18n::t("Prompt cache hit")).font(LABEL).color(p.muted))
                                .child(text(format!("{cache_hit:.2}%")).font(UI_MED).color(p.text))
                                .child(el().w_full().h(6.0).radius(3.0).fill(p.layer2).child(el().w_frac((cache_hit as f32 / 100.0).clamp(0.0, 1.0)).h(6.0).radius(3.0).fill(rune::Color::srgb_u8(120, 200, 150)))),
                        ),
                )
                // Treemap
                .child(
                    row().key("usage-treemap").w_full().h(190.0).gap(4.0)
                        .child(
                            col().key("usage-treemap-rows").w(content_w).h_full().gap(4.0)
                                .child(treemap_row(row_a, sum_a, 92.0))
                                .child(treemap_row(row_b, sum_b, 92.0)),
                        )
                        .children((free_w > 8.0).then(|| {
                            col()
                                .key("usage-treemap-free")
                                .w(free_w)
                                .h_full()
                                .fill(p.layer1)
                                .border(1.0, p.border)
                                .padding(6.0)
                                .child(text(format!("{}\n{}", crate::i18n::t("Free space"), fmt_tokens(window.saturating_sub(used)))).font(LABEL).color(p.faint))
                        })),
                )
                // Legend
                .child(
                    row().key("usage-legend").w_full().gap(12.0).center_y().scroll_xy()
                        .children(totals.iter().map(|(cat, tokens)| {
                            row().key(format!("legend-{}", cat.label())).gap(5.0).center_y()
                                .child(el().size(8.0, 8.0).radius(2.0).fill(cat.color(p)))
                                .child(text(format!("{} {}", crate::i18n::t(cat.label()), fmt_tokens(*tokens))).font(LABEL).color(p.muted))
                        })),
                )
                // Breakdown list with category filter
                .child(
                    row().w_full().gap(6.0).center_y()
                        .child(text(crate::i18n::t("Contents")).font(LABEL).color(p.muted).grow(1.0))
                        .child(
                            row().key("usage-filter-all").h(22.0).px(8.0).center_y().radius(4.0)
                                .fill(if state.usage.filter.is_none() { p.layer2 } else { rune::Color::TRANSPARENT })
                                .hover(p.hover).hit()
                                .on_press(|s: &mut State| { s.usage.filter = None; s.touch_chrome(); })
                                .child(text(crate::i18n::t("All")).font(LABEL).color(p.text)),
                        )
                        .children([Category::ToolResults, Category::Conversation, Category::Files, Category::ToolCalls, Category::System].iter().map(|&cat| {
                            let on = state.usage.filter == Some(cat);
                            row().key(format!("usage-filter-{}", cat.label())).h(22.0).px(8.0).center_y().radius(4.0)
                                .fill(if on { p.layer2 } else { rune::Color::TRANSPARENT })
                                .hover(p.hover).hit()
                                .on_press(move |s: &mut State| { s.usage.filter = Some(cat); s.touch_chrome(); })
                                .child(text(crate::i18n::t(cat.label())).font(LABEL).color(if on { p.text } else { p.muted }))
                        })),
                )
                .child(
                    col().key("usage-block-list").w_full().grow(1.0).shrink().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).gap(3.0)
                        .children(blocks.iter().enumerate().filter(|(_, b)| state.usage.filter.is_none_or(|f| b.category == f)).map(|(i, b)| {
                            let frac = (b.tokens as f32 / total_all as f32).clamp(0.0, 1.0);
                            let tint = b.category.color(p);
                            row()
                                .key(format!("usage-block-{i}"))
                                .w_full()
                                .h(26.0)
                                .gap(8.0)
                                .center_y()
                                .child(el().size(7.0, 7.0).radius(2.0).fill(tint))
                                .child(text(b.label.clone()).font(UI).color(p.text).w(180.0).truncate_fade())
                                .child(text(b.detail.clone()).font(LABEL).color(p.faint).w(90.0).truncate_fade())
                                .child(el().grow(1.0).h(4.0).radius(2.0).fill(p.layer2).child(el().w_frac(frac).h(4.0).radius(2.0).fill(tint)))
                                .child(text(fmt_tokens(b.tokens)).font(CODE).color(p.text).w(64.0))
                        })),
                )
                .child(
                    row().w_full().gap(8.0).justify_end()
                        .child(
                            button(crate::i18n::t("Refresh"), rune_kit::ButtonVariant::Ghost)
                                .on_press(|s: &mut State| {
                                    if let Some(sup) = s.supervisor.as_mut() {
                                        sup.send("stats", &pi_protocol::Command::GetSessionStats);
                                    }
                                })
                                .build(&opencode_ui::palette::kit(p)),
                        )
                        .child(
                            button(crate::i18n::t("Copy summary"), rune_kit::ButtonVariant::Neutral)
                                .on_press(|s: &mut State, tx: &mut Tx| copy_all(s, tx))
                                .build(&opencode_ui::palette::kit(p)),
                        ),
                ),
        );

    Some(
        col().key("usage-overlay").absolute(0.0, 0.0).w_full().h_full().fill(p.bg_deep.alpha(0.45)).justify_center().center_y().child(card),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn estimates_ascii_and_cjk_tokens() {
        assert_eq!(super::estimate_tokens("abcd"), 1);
        assert!(super::estimate_tokens("你好世界") >= 2);
    }

    #[test]
    fn scales_blocks_and_adds_free_space() {
        let mut state = crate::state::State::default();
        state.transcript.messages.push(opencode_kit::model::Message::User {
            id: "u1".into(),
            text: opencode_kit::model::ProseText::settled(&"hello world ".repeat(100)),
        });
        let blocks = super::build_blocks(&state, 10_000, 20_000);
        let sum: u64 = blocks.iter().map(|b| b.tokens).sum();
        assert_eq!(sum, 20_000);
        assert!(blocks.iter().any(|b| b.category == super::Category::Free));
    }
}
