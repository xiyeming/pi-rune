//! Context-window and session-cost statistics modal, opened from the header's context meter.
//!
//! Shows the context-window summary and cache hit rate, a proportional treemap of what occupies
//! the context (system/tools/files/tool results/conversation/free space), and a filterable
//! breakdown list — fed by `get_session_stats` plus an estimate over the live transcript.

use std::collections::BTreeMap;

use opencode_ui::palette::Pal;
use opencode_ui::style::{CODE, UI, UI_MED};
use opencode_ui::widgets::LABEL;
use pi_protocol::response::SessionStats;
use rune::{Cx, El, Key, KeyEvent, Tx, col, el, row, text};

use crate::state::State;

#[derive(Default)]
pub struct UsageState {
    pub open: bool,
    pub filter: Option<Category>,
    pub temporal: u8,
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
    let mut file_groups: BTreeMap<String, (String, u64)> = BTreeMap::new();
    let mut tool_defs: std::collections::BTreeSet<String> = ["read", "bash", "edit", "write"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut older_turns = 0u64;
    let mut older_tokens = 0u64;
    let msg_count = state.transcript.messages.len();

    // System prompt: base agent prompt + global and project AGENTS.md instructions.
    let global_agents = std::env::var_os("HOME").map(std::path::PathBuf::from).map(|h| h.join(".pi/agent/AGENTS.md")).and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let project_agents = state
        .cwd
        .as_deref()
        .map(std::path::Path::new)
        .map(|root| {
            ["AGENTS.md", "CLAUDE.md"]
                .iter()
                .filter_map(|name| std::fs::read_to_string(root.join(name)).ok())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    raw.push(Block {
        label: crate::i18n::t("Base system prompt"),
        detail: "system".into(),
        category: Category::System,
        tokens: 900,
    });
    if !global_agents.trim().is_empty() {
        raw.push(Block {
            label: crate::i18n::t("AGENTS.md (global)"),
            detail: "rules".into(),
            category: Category::System,
            tokens: estimate_tokens(&global_agents),
        });
    }
    if !project_agents.trim().is_empty() {
        raw.push(Block {
            label: crate::i18n::t("AGENTS.md (project)"),
            detail: "rules".into(),
            category: Category::System,
            tokens: estimate_tokens(&project_agents),
        });
    }
    let mcp_count = ["read", "fetch", "playwright", "chrome-devtools"]
        .iter()
        .filter(|name| {
            state
                .commands
                .iter()
                .any(|c| c.name.contains(**name))
        })
        .count() as u64;
    if mcp_count > 0 {
        raw.push(Block {
            label: crate::i18n::t("MCP instructions"),
            detail: format!("{mcp_count} servers"),
            category: Category::System,
            tokens: mcp_count * 110,
        });
    }
    let skill_count = state.commands.iter().filter(|c| c.source.as_deref() == Some("skill")).count() as u64;
    if skill_count > 0 {
        raw.push(Block {
            label: crate::i18n::t("Skills"),
            detail: format!("{skill_count} skills"),
            category: Category::System,
            tokens: skill_count * 130,
        });
    }

    for (idx, msg) in state.transcript.messages.iter().enumerate() {
        match msg {
            opencode_kit::model::Message::User { id, text } => {
                let cow = text.as_cow();
                let t = estimate_tokens(&cow);
                let images = opencode_kit::model::user_files(id);
                if !images.is_empty() {
                    raw.push(Block {
                        label: format!("图片 ×{}", images.len()),
                        detail: "image".into(),
                        category: Category::Images,
                        tokens: (t / 2).max(256) * images.len() as u64,
                    });
                }
                for line in cow.lines() {
                    let candidate = line.trim().strip_prefix('@').unwrap_or(line.trim());
                    let looks_path = candidate.contains('/') && !candidate.contains(' ') && candidate.len() > 3;
                    if looks_path {
                        let path = std::path::Path::new(candidate);
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| candidate.to_owned());
                        let dir = path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(2048);
                        let entry = file_groups.entry(candidate.to_owned()).or_insert((format!("{name} · {dir}"), 0));
                        entry.1 += (size / 4).clamp(64, 8192);
                    }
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
                            tool_defs.insert(tool.name.to_string());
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
    let tool_count = tool_defs.len();
    raw.push(Block {
        label: format!("{} ({tool_count})", crate::i18n::t("Tool catalog")),
        detail: "tools".into(),
        category: Category::ToolCalls,
        tokens: (tool_count as u64) * 160,
    });
    for (_, (label, tokens)) in file_groups {
        raw.push(Block {
            label,
            detail: "file".into(),
            category: Category::Files,
            tokens,
        });
    }

    // Scale estimated content so the sum matches pi's reported context usage.
    let raw_sum: u64 = raw.iter().map(|b| b.tokens).sum();
    if used_tokens > 0 && raw_sum > 0 {
        let mut scaled_sum = 0u64;
        for b in &mut raw {
            b.tokens = ((b.tokens as f64 / raw_sum as f64) * used_tokens as f64).round().max(1.0) as u64;
            scaled_sum += b.tokens;
        }
        if let Some(last) = raw.last_mut() {
            if scaled_sum > used_tokens {
                last.tokens = last.tokens.saturating_sub(scaled_sum - used_tokens).max(1);
            } else {
                last.tokens += used_tokens - scaled_sum;
            }
        }
    }
    // Merge tiny blocks (< 1.2% of context) per category into one "Other N items" tile.
    let threshold = (used_tokens / 80).max(64);
    let mut merged: Vec<Block> = Vec::new();
    let mut small: BTreeMap<Category, (usize, u64)> = BTreeMap::new();
    for b in raw {
        if b.tokens < threshold && b.category != Category::System {
            let e = small.entry(b.category).or_insert((0, 0));
            e.0 += 1;
            e.1 += b.tokens;
        } else {
            merged.push(b);
        }
    }
    for (cat, (count, tokens)) in small {
        merged.push(Block {
            label: format!("{} {count} 项", crate::i18n::t("Other")),
            detail: cat.label().into(),
            category: cat,
            tokens,
        });
    }
    merged.sort_by_key(|b| std::cmp::Reverse(b.tokens));
    if window_tokens > used_tokens {
        merged.push(Block {
            label: crate::i18n::t("Free space"),
            detail: "free".into(),
            category: Category::Free,
            tokens: window_tokens - used_tokens,
        });
    }
    merged
}


/// Aggregates leaf blocks into the reference's map buckets (`plugins/context/tab_charts.js`).
fn map_buckets(blocks: &[Block], denom: u64) -> Vec<Block> {
    let mut groups: BTreeMap<&'static str, (String, Category, u64)> = BTreeMap::new();
    let mut small_sum = 0u64;
    for b in blocks.iter().filter(|b| b.category != Category::Free && b.tokens > 0) {
        if b.tokens * 1000 / denom.max(1) < 18 {
            small_sum += b.tokens;
            continue;
        }
        let (key, label, cat) = match b.category {
            Category::ToolCalls => ("catalog", crate::i18n::t("Tool catalog"), Category::ToolCalls),
            Category::System if b.label.contains("Skill") => ("skills", crate::i18n::t("Skills"), Category::System),
            Category::System if b.label.starts_with("AGENTS.md") => {
                if b.label.contains("global") {
                    ("agents_global", crate::i18n::t("AGENTS.md (global)"), Category::System)
                } else {
                    ("agents_local", crate::i18n::t("AGENTS.md (project)"), Category::System)
                }
            }
            Category::System if b.label.contains("MCP") => ("mcp", crate::i18n::t("MCP instructions"), Category::System),
            Category::System => ("system", crate::i18n::t("System"), Category::System),
            Category::ToolResults => ("results", crate::i18n::t("Tool results"), Category::ToolResults),
            Category::Files => ("files", crate::i18n::t("Files"), Category::Files),
            Category::Images => ("images", crate::i18n::t("Images"), Category::Images),
            Category::Conversation => ("chat", crate::i18n::t("Messages"), Category::Conversation),
            Category::Free => unreachable!(),
        };
        let entry = groups.entry(key).or_insert((label, cat, 0));
        entry.2 += b.tokens;
    }
    let mut out: Vec<Block> = groups
        .into_values()
        .map(|(label, category, tokens)| Block { label, detail: String::new(), category, tokens })
        .collect();
    if small_sum > 0 {
        out.push(Block { label: crate::i18n::t("Other"), detail: String::new(), category: Category::System, tokens: small_sum });
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.tokens));
    out
}

/// A rectangle in a squarified treemap (`x, y, w, h`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    pub index: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Classic squarified treemap (Bruls et al.): packs blocks into roughly square tiles inside a
/// `w × h` rectangle without gaps or out-of-bounds slivers.
pub fn squarify(items: &[(usize, u64)], w: f32, h: f32) -> Vec<Tile> {
    if items.is_empty() || w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let total: f64 = items.iter().map(|(_, v)| (*v).max(1) as f64).sum();
    let scale = (w as f64 * h as f64) / total;
    let mut out = Vec::with_capacity(items.len());
    let (mut rx, mut ry, mut rw, mut rh) = (0.0f64, 0.0f64, w as f64, h as f64);
    let mut row: Vec<(usize, f64)> = Vec::new();

    let worst = |row: &[(usize, f64)], side: f64| -> f64 {
        if row.is_empty() || side <= 0.0 {
            return f64::INFINITY;
        }
        let sum: f64 = row.iter().map(|(_, a)| a).sum();
        let min = row.iter().map(|(_, a)| *a).fold(f64::INFINITY, f64::min);
        let max = row.iter().map(|(_, a)| *a).fold(0.0f64, f64::max);
        ((side * side * max) / (sum * sum)).max((sum * sum) / (side * side * min))
    };
    let layout_row = |row: &mut Vec<(usize, f64)>, rx: &mut f64, ry: &mut f64, rw: &mut f64, rh: &mut f64, out: &mut Vec<Tile>| {
        let sum: f64 = row.iter().map(|(_, a)| a).sum();
        if rw >= rh {
            let col_w = sum / *rh;
            let mut y = *ry;
            for (idx, area) in row.drain(..) {
                let ih = area / col_w;
                out.push(Tile { index: idx, x: *rx as f32, y: y as f32, w: col_w as f32, h: ih as f32 });
                y += ih;
            }
            *rx += col_w;
            *rw -= col_w;
        } else {
            let row_h = sum / *rw;
            let mut x = *rx;
            for (idx, area) in row.drain(..) {
                let iw = area / row_h;
                out.push(Tile { index: idx, x: x as f32, y: *ry as f32, w: iw as f32, h: row_h as f32 });
                x += iw;
            }
            *ry += row_h;
            *rh -= row_h;
        }
    };

    for &(idx, value) in items {
        let area = (value.max(1) as f64) * scale;
        let side = rw.min(rh);
        if row.is_empty() || worst(&row, side) >= worst(&[row.clone(), vec![(idx, area)]].concat(), side) {
            row.push((idx, area));
        } else {
            layout_row(&mut row, &mut rx, &mut ry, &mut rw, &mut rh, &mut out);
            row.push((idx, area));
        }
    }
    if !row.is_empty() {
        layout_row(&mut row, &mut rx, &mut ry, &mut rw, &mut rh, &mut out);
    }
    // Clamp sub-pixel float drift so no tile can poke past the canvas edge.
    for t in &mut out {
        t.x = t.x.clamp(0.0, w);
        t.y = t.y.clamp(0.0, h);
        t.w = t.w.min(w - t.x).max(0.0);
        t.h = t.h.min(h - t.y).max(0.0);
    }
    out
}


/// Mirrors `plugins/context/analyze.js` `computeReconcile`: scales the client-side estimate to
/// the provider's measured prompt total when tokenizer drift is within tolerance (15%).
pub fn reconcile(measured: u64, est_total: u64) -> (f64, Option<String>) {
    if measured == 0 || est_total == 0 {
        return (1.0, None);
    }
    if est_total <= measured {
        let residual = measured - est_total;
        if residual > measured / 100 {
            return (1.0, Some(format!("+{} {}", fmt_tokens(residual), crate::i18n::t("unattributed tokens"))));
        }
        return (1.0, None);
    }
    let over = (est_total - measured) as f64 / measured as f64;
    let over_pct = (over * 100.0).round().max(1.0) as u32;
    if over <= 0.15 {
        (
            measured as f64 / est_total as f64,
            Some(format!("{} {over_pct}% {}", crate::i18n::t("Breakdown scaled down"), crate::i18n::t("to match provider prompt total"))),
        )
    } else {
        (measured as f64 / est_total as f64, Some(crate::i18n::t("Estimate adjusted to provider total")))
    }
}

/// Per-turn token deltas for the "Added over time" strip (oldest to newest, up to 40 turns).
pub fn turn_deltas(state: &State) -> Vec<u64> {
    let mut out = Vec::new();
    for msg in &state.transcript.messages {
        let tokens = match msg {
            opencode_kit::model::Message::User { text, .. } => estimate_tokens(&text.as_cow()),
            opencode_kit::model::Message::Assistant(a) => a
                .parts
                .iter()
                .map(|part| match part {
                    opencode_kit::model::Part::Text { text } => estimate_tokens(&text.as_cow()),
                    opencode_kit::model::Part::Reasoning { text, .. } => estimate_tokens(&text.as_cow()),
                    opencode_kit::model::Part::Tool(t) => estimate_tokens(&t.payload.input().to_string()) + 64,
                })
                .sum(),
            _ => 0,
        };
        if tokens > 0 {
            out.push(tokens);
        }
    }
    let start = out.len().saturating_sub(40);
    out.split_off(start)
}


/// Cache hit rate of the most recent assistant turn (`lastRead / (lastIn + lastRead + lastWrite)`),
/// matching `plugins/context/analyze.js` rather than the whole-session sum.
pub fn last_turn_cache_hit(state: &State) -> Option<f64> {
    for msg in state.transcript.messages.iter().rev() {
        if let opencode_kit::model::Message::Assistant(a) = msg
            && let Some(t) = a.tokens()
        {
            let denom = t.input + t.cache_read + t.cache_write;
            if denom > 0 {
                return Some(t.cache_read as f64 * 100.0 / denom as f64);
            }
        }
    }
    None
}
fn setup_categories(cat: Category) -> bool {
    matches!(cat, Category::System | Category::ToolCalls)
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


/// Embedded Context tab view (mirrors `opencode-rune/plugins/context`'s right-hand tab).
pub fn context_panel(state: &State, p: &Pal) -> El {
    let s: SessionStats = state.session_stats.clone().unwrap_or_default();
    let cu = s.context_usage.unwrap_or_default();
    let used = cu.tokens.unwrap_or(0);
    let window = cu.context_window.unwrap_or(0);
    let percent = cu.percent.or(state.identity.context_percent).unwrap_or(0.0);
    let blocks = build_blocks(state, used, window);
    let est_sum: u64 = blocks.iter().filter(|b| b.category != Category::Free).map(|b| b.tokens).sum();
    let (_, note) = reconcile(used, est_sum);
    let seg_total = est_sum.max(1) as f32;
    let cache_hit = last_turn_cache_hit(state).unwrap_or(0.0);

    let mut seg = row().w_full().h(28.0).gap(2.0);
    for (i, b) in blocks.iter().filter(|b| b.category != Category::Free).take(5).enumerate() {
        let tint = b.category.color(p);
        seg = seg.child(
            col()
                .key(format!("ctx-seg-{i}"))
                .w_frac((b.tokens as f32 / seg_total).clamp(0.02, 1.0))
                .h_full()
                .fill(tint.alpha(0.28))
                .border(1.0, tint.alpha(0.5))
                .padding(3.0)
                .child(text(format!("{} {}", b.label, fmt_tokens(b.tokens))).font(LABEL).color(p.text).truncate_fade()),
        );
    }
    let deltas = turn_deltas(state);
    let max_d = deltas.iter().copied().max().unwrap_or(1).max(1) as f32;
    let mut strip = row().key("ctx-temporal").w_full().h(32.0).gap(1.5).items_end();
    for (i, &d) in deltas.iter().enumerate() {
        strip = strip.child(el().key(format!("ctx-bar-{i}")).w(5.0).h(((d as f32 / max_d) * 24.0).clamp(2.0, 24.0)).radius(1.0).fill(p.accent.alpha(0.7)));
    }
    col()
        .key("context-tab-panel")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .padding(8.0)
        .gap(10.0)
        .child(
            row().w_full().center_y()
                .child(text(format!("{}%", percent.round())).font(UI_MED).color(p.text))
                .child(text(format!("· {} / {}", fmt_tokens(used), if window > 0 { fmt_tokens(window) } else { "—".into() })).font(UI).color(p.muted).grow(1.0))
                .child(text(format!("{} {:.1}%", crate::i18n::t("Cache"), cache_hit)).font(LABEL).color(rune::Color::srgb_u8(120, 200, 150))),
        )
        .child(seg)
        .children(note.map(|n| text(n).font(LABEL).color(p.faint).wrap()))
        .child(text(crate::i18n::t("Added over time")).font(LABEL).color(p.muted))
        .child(strip)
        .child(ledger_group(p, &blocks, true))
        .child(ledger_group(p, &blocks, false))
}

fn ledger_group(p: &Pal, blocks: &[Block], setup: bool) -> El {
    let title = if setup { "Setup & rules" } else { "Session" };
    let sum: u64 = blocks.iter().filter(|b| setup_categories(b.category) == setup && b.category != Category::Free).map(|b| b.tokens).sum::<u64>().max(1);
    let mut card = col().key(format!("ctx-ledger-{title}")).w_full().fill(p.layer1).radius(8.0).padding(8.0).gap(4.0);
    card = card.child(
        row().w_full().h(20.0).center_y()
            .child(text(crate::i18n::t(title)).font(UI_MED).color(p.text).grow(1.0))
            .child(text(fmt_tokens(sum)).font(LABEL).color(p.muted)),
    );
    for b in blocks.iter().filter(|b| setup_categories(b.category) == setup && b.category != Category::Free) {
        let ratio = (b.tokens as f32 / sum as f32).clamp(0.0, 1.0);
        let tint = b.category.color(p);
        card = card.child(
            row().key(format!("ctx-lr-{}", b.label)).w_full().h(22.0).gap(6.0).center_y()
                .child(el().size(6.0, 6.0).radius(2.0).fill(tint))
                .child(text(b.label.clone()).font(UI).color(p.text).w(108.0).truncate_fade())
                .child(el().grow(1.0).h(3.0).radius(1.5).fill(p.layer2).child(el().w_frac(ratio).h(3.0).radius(1.5).fill(tint)))
                .child(text(fmt_tokens(b.tokens)).font(CODE).color(p.text).w(48.0))
                .child(text(format!("{:.0}%", ratio * 100.0)).font(LABEL).color(p.faint).w(32.0)),
        );
    }
    card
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

    // Reference `getMapLayout`: 96 pt horizontal strip of category buckets (<1.8% -> Other),
    // plus the remaining free-space tile at the right edge; 1 pt moat, 2-4 pt corner radius.
    let canvas_w = w - 36.0;
    let canvas_h = 96.0;
    let buckets = map_buckets(&blocks, used.max(1));
    let free_tokens = window.saturating_sub(used);
    let free_share = if window > 0 { free_tokens as f32 / window as f32 } else { 0.0 };
    let free_w = if free_share >= 0.015 { canvas_w * free_share } else { 0.0 };
    let known_w = (canvas_w - free_w).max(40.0);
    let items: Vec<(usize, u64)> = buckets.iter().enumerate().map(|(i, b)| (i, b.tokens)).collect();
    let tiles = squarify(&items, known_w, canvas_h);
    let mut canvas = el().key("usage-treemap").w_full().h(canvas_h).clip_rounded(4.0);
    for tile in tiles {
        let b = &buckets[tile.index];
        let tint = b.category.color(p);
        let tw = (tile.w - 2.0).max(2.0);
        let th = (tile.h - 2.0).max(2.0);
        let rad = (tw.min(th) * 0.45).clamp(2.0, 4.0);
        let share = b.tokens as f64 / used.max(1) as f64 * 100.0;
        canvas = canvas.child(
            col()
                .key(format!("tm-tile-{}", tile.index))
                .absolute(tile.x + 1.0, tile.y + 1.0)
                .w(tw)
                .h(th)
                .radius(rad)
                .fill(tint.alpha(0.22))
                .border(1.0, tint.alpha(0.45))
                .padding(7.0)
                .child(text(b.label.clone()).font(UI_MED).color(p.text).truncate_fade())
                .child(el().grow(1.0))
                .children((tw >= 48.0 && th >= 42.0).then(|| {
                    row().gap(6.0).center_y()
                        .child(text(format!("{share:.0}%")).font(UI_MED).color(p.text))
                        .child(text(fmt_tokens(b.tokens)).font(LABEL).color(p.muted))
                })),
        );
    }
    if free_w > 2.0 {
        canvas = canvas.child(
            col()
                .key("tm-free")
                .absolute(known_w + 1.0, 1.0)
                .w((free_w - 2.0).max(2.0))
                .h(canvas_h - 2.0)
                .radius(3.0)
                .fill(p.layer1)
                .border(1.0, p.border)
                .padding(6.0)
                .child(text(crate::i18n::t("Free space")).font(LABEL).color(p.faint).truncate_fade())
                .child(el().grow(1.0))
                .children((free_w >= 48.0).then(|| text(format!("{:.0}%", free_share * 100.0)).font(UI_MED).color(p.muted))),
        );
    }

    // 1) "Used context" segmented horizontal bar (top blocks) + reconcile note.
    let est_sum: u64 = blocks.iter().filter(|b| b.category != Category::Free).map(|b| b.tokens).sum();
    let (_, reconcile_note) = reconcile(used, est_sum);
    let seg_total = est_sum.max(1) as f32;
    let mut seg_bar = row().w_full().h(34.0).gap(2.0);
    for (i, b) in blocks.iter().filter(|b| b.category != Category::Free).take(5).enumerate() {
        let frac = (b.tokens as f32 / seg_total).clamp(0.02, 1.0);
        let tint = b.category.color(p);
        seg_bar = seg_bar.child(
            col()
                .key(format!("seg-{i}"))
                .w_frac(frac)
                .h_full()
                .fill(tint.alpha(0.28))
                .border(1.0, tint.alpha(0.5))
                .padding(4.0)
                .child(text(format!("{} {}", b.label, fmt_tokens(b.tokens))).font(LABEL).color(p.text).truncate_fade()),
        );
    }

    // 2) "Added over time" strip (Added / Total / Cache).
    let deltas = turn_deltas(state);
    let max_delta = deltas.iter().copied().max().unwrap_or(1).max(1) as f32;
    let mut temporal = row().key("usage-temporal").w_full().h(40.0).gap(2.0).items_end();
    let start_x = deltas.len().saturating_sub(36);
    let mut running = 0u64;
    for (i, &d) in deltas.iter().enumerate() {
        running += d;
        let v = match state.usage.temporal {
            1 => running,
            2 => s.tokens.cache_read.min(running.max(1)),
            _ => d,
        };
        let bh = ((v as f32 / if state.usage.temporal == 1 { running.max(1) as f32 } else { max_delta }) * 30.0).clamp(2.0, 30.0);
        let bar_color = if state.usage.temporal == 2 { rune::Color::srgb_u8(120, 200, 150) } else { p.accent };
        temporal = temporal.child(
            el()
                .key(format!("turn-bar-{i}"))
                .w(8.0)
                .h(bh)
                .radius(1.5)
                .fill(bar_color.alpha(if i + start_x + 1 == deltas.len() { 1.0 } else { 0.55 })),
        );
    }

    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::Form)
        .key("usage-card")
        .w(w)
        .h(h)
        .border(1.0, p.border)
        .clip_rounded(12.0)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| { s.usage.open = false; s.touch_chrome(); })
        .child(
            col().key("usage-body").w_full().h_full().px(18.0).pt(12.0).pb(16.0).gap(9.0)
                // 1. Header: `○ 74% · 148k / 200k` + model + Raw + close
                .child(
                    row().w_full().h(28.0).gap(8.0).center_y()
                        .child(el().size(14.0, 14.0).radius(7.0).border(1.5, bar_ink))
                        .child(text(format!("{percent:.0}%")).font(opencode_ui::dialog::TITLE).color(p.text))
                        .child(text(format!("· {} / {}", fmt_tokens(used), if window > 0 { fmt_tokens(window) } else { "—".into() })).font(UI).color(p.muted).grow(1.0))
                        .children((percent >= 80.0).then(|| text(crate::i18n::t("Nearly full")).font(LABEL).color(p.warning).px(6.0)))
                        .child(text(state.identity.model.clone().unwrap_or_else(|| crate::i18n::t("Unknown model"))).font(LABEL).color(p.faint))
                        .child(
                            row().key("usage-raw").h(26.0).px(8.0).center_y().radius(5.0).fill(p.layer1).border(1.0, p.border).hover(p.hover).hit()
                                .on_press(|s: &mut State, tx: &mut Tx| copy_all(s, tx))
                                .child(text("Raw").font(LABEL).color(p.muted)),
                        )
                        .child(
                            row().key("usage-close").w(32.0).h(32.0).justify_center().center_y().pb(4.0).radius(6.0).hover(p.hover).hit()
                                .on_press(|s: &mut State| { s.usage.open = false; s.touch_chrome(); })
                                .child(text("×").font(UI).color(p.muted)),
                        ),
                )
                // 2. Thin 4 pt rail + cache hit rate row
                .child(el().w_full().h(4.0).radius(2.0).fill(p.layer2).child(el().w_frac((percent as f32 / 100.0).clamp(0.0, 1.0)).h(4.0).radius(2.0).fill(bar_ink)))
                .child(
                    row().w_full().h(22.0).gap(8.0).center_y()
                        .child(text(crate::i18n::t("Prompt cache hit")).font(LABEL).color(p.muted))
                        .child(text(format!("{cache_hit:.2}%")).font(LABEL).color(rune::Color::srgb_u8(120, 200, 150)))
                        .child(el().w(120.0).h(4.0).radius(2.0).fill(p.layer2).child(el().w_frac((cache_hit as f32 / 100.0).clamp(0.0, 1.0)).h(4.0).radius(2.0).fill(rune::Color::srgb_u8(120, 200, 150))))
                        .child(el().grow(1.0))
                        .child(text(format!("{} · {} · {} / {}", crate::i18n::t("Messages"), s.total_messages, crate::i18n::t("Tool calls"), s.tool_calls)).font(LABEL).color(p.faint)),
                )
                // 3. Scrollable content: map -> drift note -> temporal -> Session -> Setup & rules
                .child(
                    col().key("usage-scroll").w_full().grow(1.0).shrink().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).gap(9.0)
                        .child(row().w_full().h(18.0).center_y().child(text(crate::i18n::t("Used context")).font(LABEL).color(p.muted)))
                        .child(canvas)
                        .child(
                            row().w_full().h(16.0).gap(10.0).center_y()
                                .children(totals.iter().map(|(cat, tokens)| {
                                    row().key(format!("legend-{}", cat.label())).gap(4.0).center_y()
                                        .child(el().size(7.0, 7.0).radius(2.0).fill(cat.color(p)))
                                        .child(text(format!("{} {}", crate::i18n::t(cat.label()), fmt_tokens(*tokens))).font(LABEL).color(p.muted))
                                })),
                        )
                        .children(reconcile_note.map(|note| text(note).font(LABEL).color(p.faint).wrap()))
                        .child(
                            col().key("usage-temporal-sec").w_full().gap(4.0)
                                .child(
                                    row().w_full().h(18.0).center_y()
                                        .child(text(crate::i18n::t("Added over time")).font(LABEL).color(p.muted).grow(1.0))
                                        .children([(0u8, "Added"), (1, "Total"), (2, "Cache")].iter().map(|&(mode, label)| {
                                            let on = state.usage.temporal == mode;
                                            row().key(format!("temporal-{mode}")).h(18.0).px(6.0).center_y().radius(4.0)
                                                .fill(if on { p.layer2 } else { rune::Color::TRANSPARENT })
                                                .hover(p.hover).hit()
                                                .on_press(move |s: &mut State| { s.usage.temporal = mode; s.touch_chrome(); })
                                                .child(text(crate::i18n::t(label)).font(LABEL).color(if on { p.text } else { p.muted }))
                                        })),
                                )
                                .child(
                                    col().w_full().fill(p.layer1).radius(6.0).border(1.0, p.border).padding(8.0).gap(4.0)
                                        .child(temporal)
                                        .child(
                                            row().w_full().center_y()
                                                .child(text(format!("#1 · {}", deltas.first().map(|d| fmt_tokens(*d)).unwrap_or_else(|| "0".into()))).font(LABEL).color(p.faint).grow(1.0))
                                                .child(text(format!("#{} · {}", deltas.len(), deltas.last().map(|d| fmt_tokens(*d)).unwrap_or_else(|| "0".into()))).font(LABEL).color(p.faint)),
                                        ),
                                ),
                        )
                        .child(ledger_section(p, "Session", &blocks, false))
                        .child(ledger_section(p, "Setup & rules", &blocks, true)),
                ),
        );
    Some(
        col()
            .key("usage-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(p.bg_deep.alpha(0.45))
            .justify_center()
            .center_y()
            .child(card),
    )
}

fn ledger_section(p: &Pal, title: &str, blocks: &[Block], setup: bool) -> El {
    let sum: u64 = blocks.iter().filter(|b| setup_categories(b.category) == setup && b.category != Category::Free).map(|b| b.tokens).sum::<u64>().max(1);
    let mut card = col().key(format!("ledger-card-{title}")).w_full().fill(p.layer1).radius(6.0).border(1.0, p.border).padding(8.0).gap(4.0);
    for b in blocks.iter().filter(|b| setup_categories(b.category) == setup && b.category != Category::Free).take(10) {
        let ratio = (b.tokens as f32 / sum as f32).clamp(0.0, 1.0);
        let tint = b.category.color(p);
        card = card.child(
            row().key(format!("ledger-row-{title}-{}", b.label)).w_full().h(24.0).gap(8.0).center_y()
                .child(el().size(8.0, 8.0).radius(2.0).fill(tint))
                .child(text(b.label.clone()).font(UI).color(p.text).w(196.0).truncate_fade())
                .child(el().grow(1.0).h(3.0).radius(1.5).fill(p.layer2).child(el().w_frac(ratio).h(3.0).radius(1.5).fill(tint)))
                .child(text(fmt_tokens(b.tokens)).font(CODE).color(p.text).w(58.0))
                .child(text(format!("{:.1}%", ratio * 100.0)).font(LABEL).color(p.faint).w(42.0)),
        );
    }
    col().key(format!("ledger-sec-{title}")).w_full().gap(4.0)
        .child(
            row().w_full().h(18.0).center_y()
                .child(text(crate::i18n::t(title)).font(LABEL).color(p.muted).grow(1.0))
                .child(text(fmt_tokens(sum)).font(LABEL).color(p.faint)),
        )
        .child(card)
}

#[cfg(test)]
mod tests {
    #[test]
    fn estimates_ascii_and_cjk_tokens() {
        assert_eq!(super::estimate_tokens("abcd"), 1);
        assert!(super::estimate_tokens("你好世界") >= 2);
    }

    #[test]
    fn squarified_tiles_conserve_area_and_stay_in_bounds() {
        let items = vec![(0, 460), (1, 310), (2, 79), (3, 68), (4, 70)];
        let tiles = super::squarify(&items, 600.0, 200.0);
        assert_eq!(tiles.len(), 5);
        let area: f32 = tiles.iter().map(|t| t.w * t.h).sum();
        assert!((area - 120_000.0).abs() < 50.0, "area={area}");
        for t in &tiles {
            assert!(t.x >= -0.1 && t.y >= -0.1 && t.x + t.w <= 600.5 && t.y + t.h <= 200.5);
        }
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
