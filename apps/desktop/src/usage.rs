//! Context-window and session-cost statistics modal, opened from the header's context meter.
//! Reads the full `get_session_stats` breakdown cached in `State::session_stats`.

use opencode_ui::palette::Pal;
use opencode_ui::style::{CODE, UI, UI_MED};
use opencode_ui::widgets::{LABEL, button};
use pi_protocol::response::SessionStats;
use rune::{Cx, El, Key, KeyEvent, Tx, col, el, row, text};

use crate::state::State;

#[derive(Default)]
pub struct UsageState {
    pub open: bool,
}

pub fn open(state: &mut State) {
    state.usage.open = true;
    if let Some(sup) = state.supervisor.as_mut() {
        sup.send("stats", &pi_protocol::Command::GetSessionStats);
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

fn token_row(p: &Pal, label: &str, value: u64, total: u64, tint: rune::Color) -> El {
    let frac = if total == 0 { 0.0 } else { (value as f32 / total as f32).clamp(0.0, 1.0) };
    let pct = if total == 0 { 0.0 } else { value as f64 * 100.0 / total as f64 };
    row()
        .key(format!("usage-row-{label}"))
        .w_full()
        .h(30.0)
        .gap(10.0)
        .center_y()
        .child(text(label.to_owned()).font(UI).color(p.muted).w(96.0))
        .child(
            el()
                .grow(1.0)
                .h(5.0)
                .radius(2.5)
                .fill(p.layer2)
                .child(el().w_frac(frac).h(5.0).radius(2.5).fill(tint)),
        )
        .child(text(fmt_tokens(value)).font(CODE).color(p.text).w(64.0))
        .child(text(format!("{pct:.1}%")).font(LABEL).color(p.faint).w(44.0))
}

pub fn copy_all(state: &mut State, tx: &mut Tx) {
    let s = state.session_stats.clone().unwrap_or_default();
    let cu = s.context_usage.unwrap_or_default();
    let out = format!(
        "Model: {}\nContext: {} / {} tokens ({:.1}%)\nInput: {}\nOutput: {}\nCache read: {}\nCache write: {}\nTotal tokens: {}\nCost: ${:.4}\nMessages: {} (user {}, assistant {})\nTool calls: {}\nSession: {}\n",
        state.identity.model.as_deref().unwrap_or("unknown"),
        cu.tokens.unwrap_or(0),
        cu.context_window.unwrap_or(0),
        cu.percent.unwrap_or(0.0),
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
    tx.copy(out);
    state.note_said("Usage copied", "context & cost summary");
}

pub fn keys(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if state.usage.open && ev.key == Key::Escape {
        state.usage.open = false;
        state.touch_chrome();
        return true;
    }
    false
}

pub fn layer(state: &State, _cx: &mut Cx<State>) -> Option<El> {
    if !state.usage.open {
        return None;
    }
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let s: SessionStats = state.session_stats.clone().unwrap_or_default();
    let cu = s.context_usage.unwrap_or_default();
    let used = cu.tokens.unwrap_or(0);
    let window = cu.context_window.unwrap_or(0);
    let percent = cu.percent.or(state.identity.context_percent).unwrap_or_else(|| {
        if window == 0 { 0.0 } else { used as f64 * 100.0 / window as f64 }
    });
    let remaining = window.saturating_sub(used);
    let bar_ink = if percent >= 80.0 { p.warning } else { p.accent };

    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::Form)
        .key("usage-card")
        .w(480.0)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| { s.usage.open = false; s.touch_chrome(); })
        .child(
            col().key("usage-body").w_full().padding(18.0).gap(14.0)
                // Header
                .child(
                    row().w_full().center_y()
                        .child(text(crate::i18n::t("Context & cost")).font(opencode_ui::dialog::TITLE).color(p.text).grow(1.0))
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
                            row().key("usage-close").w(22.0).h(22.0).justify_center().center_y().pb(3.0).radius(5.0).hover(p.hover).hit()
                                .on_press(|s: &mut State| { s.usage.open = false; s.touch_chrome(); })
                                .child(text("×").font(UI).color(p.muted)),
                        ),
                )
                .child(text(state.identity.model.clone().unwrap_or_else(|| crate::i18n::t("Unknown model"))).font(UI).color(p.muted))
                // Context window hero
                .child(
                    col().key("usage-context-hero").w_full().fill(p.layer1).radius(8.0).padding(12.0).gap(8.0)
                        .child(
                            row().w_full().center_y()
                                .child(text(crate::i18n::t("Context window")).font(UI_MED).color(p.text).grow(1.0))
                                .child(text(format!("{percent:.1}%")).font(UI_MED).color(bar_ink)),
                        )
                        .child(
                            el().w_full().h(8.0).radius(4.0).fill(p.layer2)
                                .child(el().w_frac((percent as f32 / 100.0).clamp(0.0, 1.0)).h(8.0).radius(4.0).fill(bar_ink)),
                        )
                        .child(
                            row().w_full().gap(8.0)
                                .child(text(format!("{} / {} tokens", fmt_tokens(used), if window > 0 { fmt_tokens(window) } else { "—".into() })).font(CODE).color(p.muted).grow(1.0))
                                .child(text(format!("{} {}", crate::i18n::t("Remaining:"), if window > 0 { fmt_tokens(remaining) } else { "—".into() })).font(LABEL).color(p.faint)),
                        ),
                )
                // Token breakdown
                .child(
                    col().key("usage-tokens").w_full().gap(2.0)
                        .child(text(crate::i18n::t("Token breakdown (session total)")).font(LABEL).color(p.muted))
                        .child(token_row(p, &crate::i18n::t("Input"), s.tokens.input, s.tokens.total.max(1), p.accent))
                        .child(token_row(p, &crate::i18n::t("Output"), s.tokens.output, s.tokens.total.max(1), rune::Color::srgb_u8(92, 196, 128)))
                        .child(token_row(p, &crate::i18n::t("Cache read"), s.tokens.cache_read, s.tokens.total.max(1), rune::Color::srgb_u8(96, 180, 220)))
                        .child(token_row(p, &crate::i18n::t("Cache write"), s.tokens.cache_write, s.tokens.total.max(1), rune::Color::srgb_u8(214, 168, 66)))
                        .child(
                            row().w_full().h(28.0).gap(10.0).center_y()
                                .child(text(crate::i18n::t("Total tokens")).font(UI_MED).color(p.text).grow(1.0))
                                .child(text(s.tokens.total.to_string()).font(CODE).color(p.text)),
                        ),
                )
                // Cost & session counts
                .child(
                    row().key("usage-cost-cards").w_full().gap(8.0)
                        .child(
                            col().grow(1.0).fill(p.layer1).radius(8.0).padding(10.0).gap(3.0)
                                .child(text(crate::i18n::t("Session cost")).font(LABEL).color(p.muted))
                                .child(text(format!("${:.4}", s.cost.max(state.identity.cost.unwrap_or(0.0)))).font(UI_MED).color(p.text)),
                        )
                        .child(
                            col().grow(1.0).fill(p.layer1).radius(8.0).padding(10.0).gap(3.0)
                                .child(text(crate::i18n::t("Messages")).font(LABEL).color(p.muted))
                                .child(text(format!("{}", s.total_messages)).font(UI_MED).color(p.text)),
                        )
                        .child(
                            col().grow(1.0).fill(p.layer1).radius(8.0).padding(10.0).gap(3.0)
                                .child(text(crate::i18n::t("Tool calls")).font(LABEL).color(p.muted))
                                .child(text(format!("{}", s.tool_calls)).font(UI_MED).color(p.text)),
                        ),
                )
                .child(text(state.identity.session_file.as_deref().unwrap_or("")).font(CODE).color(p.faint).w_full().truncate_fade())
                .child(
                    row().w_full().justify_end().child(
                        button(crate::i18n::t("Copy summary"), rune_kit::ButtonVariant::Neutral)
                            .on_press(|s: &mut State, tx: &mut Tx| copy_all(s, tx))
                            .build(&opencode_ui::palette::kit(p)),
                    ),
                ),
        );

    Some(
        col().key("usage-overlay").absolute(0.0, 0.0).w_full().h_full().fill(p.bg_deep.alpha(0.35)).justify_center().center_y().child(card),
    )
}
