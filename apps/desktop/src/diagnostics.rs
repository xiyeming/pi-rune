//! Diagnostics panel: pi child status, lifecycle notes, recent client faults, and the tail of
//! the child's stderr (`Supervisor::stderr_tail`).

use opencode_ui::palette::Pal;
use opencode_ui::style::{CODE, UI, UI_MED};
use opencode_ui::widgets::{LABEL, button};
use rune::{Cx, El, Key, KeyEvent, Tx, col, el, row, text};

use crate::state::State;

#[derive(Default)]
pub struct DiagnosticsState {
    pub open: bool,
    pub stderr: Vec<String>,
}

pub fn open(state: &mut State) {
    refresh(state);
    state.diagnostics.open = true;
    state.touch_chrome();
}

pub fn refresh(state: &mut State) {
    // Avoid cloning up to 200 strings every poll frame while the panel is idle.
    match state.supervisor.as_ref() {
        Some(sup) => {
            let changed = sup.with_stderr_tail(|lines| {
                (lines != state.diagnostics.stderr.as_slice()).then(|| lines.to_vec())
            });
            if let Some(lines) = changed {
                state.diagnostics.stderr = lines;
            }
        }
        None => state.diagnostics.stderr.clear(),
    }
}

pub fn copy_all(state: &mut State, tx: &mut Tx) {
    refresh(state);
    let mut out = format!("pi status: {:?}\n", state.supervisor.as_ref().map(|s| s.status()));
    out.push_str(&format!("session: {}\n\n--- stderr ---\n", state.identity.session_file.as_deref().unwrap_or("(none)")));
    out.push_str(&state.diagnostics.stderr.join("\n"));
    out.push_str("\n\n--- client faults ---\n");
    for fault in &state.faults {
        out.push_str(&format!("{}\n", fault.message));
    }
    let lines = out.lines().count();
    tx.copy(out);
    state.note_said("Diagnostics copied", format!("{lines} lines"));
}

pub fn keys(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if state.diagnostics.open && ev.key == Key::Escape {
        state.diagnostics.open = false;
        state.touch_chrome();
        return true;
    }
    false
}

pub fn layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    if !state.diagnostics.open {
        return None;
    }
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([1100.0, 760.0]);
    let w = (win[0] * 0.78).clamp(540.0, 960.0);
    let h = (win[1] * 0.78).clamp(360.0, 720.0);

    let status_text = match state.supervisor.as_ref().map(|s| s.status()) {
        Some(pi_supervisor::Status::Running) => crate::i18n::t("Running"),
        Some(pi_supervisor::Status::Starting) => crate::i18n::t("Starting…"),
        Some(pi_supervisor::Status::Stopped) => crate::i18n::t("Stopped"),
        Some(pi_supervisor::Status::Retrying { .. }) => crate::i18n::t("Restarting…"),
        Some(pi_supervisor::Status::Exited { .. }) => crate::i18n::t("Stopped"),
        None => crate::i18n::t("Not running"),
    };
    let status_ok = matches!(state.supervisor.as_ref().map(|s| s.status()), Some(pi_supervisor::Status::Running));

    let mut stderr_col = col().key("diag-stderr-lines").w_full().gap(1.0).padding(8.0);
    if state.diagnostics.stderr.is_empty() {
        stderr_col = stderr_col.child(text(crate::i18n::t("No stderr output from pi.")).font(UI).color(p.muted));
    }
    for (i, line) in state.diagnostics.stderr.iter().enumerate() {
        stderr_col = stderr_col.child(
            text(line.clone())
                .font(CODE)
                .color(p.muted)
                .key(format!("diag-stderr-{i}"))
                .selectable(true)
                .wrap(),
        );
    }

    let mut faults_col = col().key("diag-fault-lines").w_full().gap(3.0).padding(8.0);
    if state.faults.is_empty() {
        faults_col = faults_col.child(text(crate::i18n::t("No client faults recorded.")).font(UI).color(p.muted));
    }
    for fault in &state.faults {
        faults_col = faults_col.child(
            text(fault.message.clone())
                .font(UI)
                .color(p.danger)
                .selectable(true)
                .wrap(),
        );
    }

    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::List)
        .key("diagnostics-card")
        .w(w)
        .h(h)
        .border(1.0, p.border)
        .clip_rounded(12.0)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| { s.diagnostics.open = false; s.touch_chrome(); })
        .child(
            row().key("diag-head").w_full().h(40.0).pl(14.0).pr(8.0).gap(8.0).center_y()
                .child(text(crate::i18n::t("Diagnostics")).font(UI_MED).color(p.text))
                .child(
                    row().key("diag-status").h(20.0).px(8.0).center_y().radius(10.0).fill(if status_ok { p.accent.alpha(0.15) } else { p.danger.alpha(0.14) })
                        .child(text(status_text).font(LABEL).color(if status_ok { p.accent } else { p.danger })),
                )
                .child(el().grow(1.0))
                .child(
                    button(crate::i18n::t("Refresh"), rune_kit::ButtonVariant::Ghost)
                        .on_press(|s: &mut State| { refresh(s); s.touch_chrome(); })
                        .build(&opencode_ui::palette::kit(p)),
                )
                .child(
                    button(crate::i18n::t("Copy all"), rune_kit::ButtonVariant::Ghost)
                        .on_press(|s: &mut State, tx: &mut Tx| copy_all(s, tx))
                        .build(&opencode_ui::palette::kit(p)),
                )
                .child(
                    row().key("diag-close").w(22.0).h(22.0).justify_center().center_y().pb(4.0).radius(5.0).hover(p.hover).hit()
                        .on_press(|s: &mut State| { s.diagnostics.open = false; s.touch_chrome(); })
                        .child(text("×").font(UI).color(p.muted)),
                ),
        )
        .child(
            row().key("diag-meta").w_full().px(14.0).pb(6.0).gap(10.0)
                .child(text(format!("cwd: {}", state.cwd.as_deref().unwrap_or("(home)"))).font(CODE).color(p.faint))
                .child(text(format!("session: {}", state.identity.session_file.as_deref().unwrap_or("(none)"))).font(CODE).color(p.faint)),
        )
        .child(
            col().key("diag-split").w_full().grow(1.0).shrink().min_h(0.0).gap(8.0).px(10.0).pb(10.0)
                .child(
                    col().key("diag-stderr-box").w_full().grow(1.0).shrink().min_h(0.0).fill(p.layer1).radius(6.0)
                        .child(row().w_full().h(24.0).pl(8.0).center_y().child(text(crate::i18n::t("pi stderr (tail)")).font(LABEL).color(p.muted)))
                        .child(col().w_full().grow(1.0).shrink().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: true }).child(stderr_col)),
                )
                .child(
                    col().key("diag-faults-box").w_full().h(140.0).fill(p.layer1).radius(6.0)
                        .child(
                            row().w_full().h(24.0).pl(8.0).pr(6.0).center_y()
                                .child(text(crate::i18n::t("Client faults")).font(LABEL).color(p.muted).grow(1.0))
                                .child(
                                    text(crate::i18n::t("Clear")).font(LABEL).color(p.muted).px(6.0).radius(4.0).hover(p.hover).hit()
                                        .on_press(|s: &mut State| { s.clear_faults(); s.touch_chrome(); }),
                                ),
                        )
                        .child(col().w_full().grow(1.0).shrink().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: true }).child(faults_col)),
                ),
        );

    Some(
        col().key("diagnostics-overlay").absolute(0.0, 0.0).w_full().h_full().fill(p.bg_deep.alpha(0.45)).justify_center().center_y().child(card),
    )
}
