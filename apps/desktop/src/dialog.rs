//! pi's `ctx.ui` requests, drawn as OpenCode's dialogs.
//!
//! Not a lookalike: this module calls `opencode-ui`'s own dialog code — `DialogSize`,
//! `sized_modal`, `dialog_card`, `dialog_close_button`, `TITLE`/`BODY`, `Button`, and `kit()`.
//! The geometry therefore matches OpenCode pixel for pixel, and a design change upstream arrives
//! with the dependency instead of being re-implemented here.
//!
//! Structure copied from `features/session-menu/src/view.rs::confirm` (Desktop's `<Dialog fit>`):
//!
//! ```text
//! card  radius 12 · layer-01 · overlay elevation · clip_soft(0) · modal(click-outside, Escape)
//! ├─ header  col  padding 16  gap 4
//! │           title  TITLE 15/20/530/−0.13
//! │           description  BODY 13/20/440  muted
//! └─ footer  row  padding 16  gap 8   spacer | Cancel(Ghost) | primary(Contrast/Danger)
//! ```
//!
//! Cancel carries `autofocus()`, Escape and a press outside both cancel, and dismissing always
//! writes a `cancelled` response: pi blocks the extension on that id.

use std::ops::Range;

use opencode_ui::dialog::{DialogSize, TITLE};
use opencode_ui::palette::{kit, Pal};
use opencode_ui::style::{CODE, UI, UI_SMALL};
use opencode_ui::widgets::{button, dialog_card, sized_modal, DialogKind, Fit, BODY, LABEL};
use pi_protocol::ui::{UiBody, UiRequest};
use rune::{Color, Cx, El, Span, Tx, col, el, icon, row, spacer, text};
use rune_kit::ButtonVariant;
use rune_theme_opencode::icons as ic;

use crate::state::State;

/// Which dialog each request gets. Mirrors how Desktop sizes the equivalent: a confirmation fits
/// its content, a list takes the large fixed card, a paragraph gets `Tall`.
fn size(request: &UiRequest) -> (DialogSize, Fit) {
    match &request.body {
        UiBody::Confirm { .. } => (DialogSize::Normal, Fit::Content),
        UiBody::Input { .. } => (DialogSize::Normal, Fit::Content),
        UiBody::Editor { .. } => (DialogSize::Tall, Fit::Content),
        UiBody::Select { .. } => (DialogSize::Large, Fit::Fixed),
        _ => (DialogSize::Normal, Fit::Content),
    }
}

/// Whether this request takes the composer's place instead of the window.
///
/// Desktop docks a request that can be answered with buttons over the composer
/// (`session-permission-dock.tsx`, the question dock), so the timeline stays readable and the
/// answer is one press away. A request that needs typing (`input`, `editor`) stays a modal.
pub fn docked(request: &UiRequest) -> bool {
    if RichAsk::parse(request).is_some() {
        return true;
    }
    matches!(request.body, UiBody::Select { .. } | UiBody::Confirm { .. })
}

/// The dock's face: the request drawn where the composer was.
pub fn face(state: &State, p: &Pal) -> Option<Vec<El>> {
    let dialog = state.dialog.as_ref()?;
    let request = &dialog.request;
    if !docked(request) {
        return None;
    }

    if let Some(rich) = &dialog.rich {
        return Some(vec![rich_face(state, p, dialog, rich)]);
    }
    if let Some(permission) = PermissionAsk::parse(request) {
        return Some(vec![permission_face(state, p, &permission)]);
    }
    let mut body = col().key("pi-dock").w_full().padding(12.0).gap(10.0);
    body = body.child(
        col()
            .key("pi-dock-question")
            .w_full()
            .gap(2.0)
            .child(
                row()
                    .key("pi-dock-title-row")
                    .w_full()
                    .pl(if matches!(request.body, UiBody::Select { .. }) {
                        ROW_MARK_INSET
                    } else {
                        0.0
                    })
                    .child(
                        text(request.heading().to_owned())
                            .key("pi-dock-title")
                            .font(opencode_ui::style::UI_MED)
                            .color(p.text)
                            .wrap()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    ),
            )
            .children(match &request.body {
                UiBody::Confirm { message, .. } if !message.is_empty() => {
                    Some(text(message.clone()).font(BODY).color(p.text).wrap().w_full())
                }
                _ => None,
            }),
    );

    match &request.body {
        UiBody::Select { options, .. } if dialog.typing => {
            // "Other…" was taken: the same dock becomes a field, so "pick one *or* type your own"
            // is one screen rather than two round trips. The typed text is the answer.
            body = body
                .child(field_box(p, &dialog.answer, false, None))
                .child(
                    row()
                        .key("pi-dock-actions")
                        .w_full()
                        .gap(8.0)
                        .child(ghost(p, "pi-dock-back", "Back", Answer::Back, false))
                        .child(filled(p, "pi-dock-ok", "Continue", Answer::Value)),
                );
        }
        UiBody::Select { options, .. } => {
            // A list, as the reference's question dock draws its options: one row each, full
            // width, `row()` metrics from the pickers rather than buttons side by side. The row
            // carries the whole option text (which may be `label — description`) and a hover
            // tooltip with it, because a row truncates.
            let mut list = col().key("pi-dock-options").w_full().gap(2.0).max_h(240.0)
                .scroll(rune::ScrollSpec { stick_bottom: false });
            let selected = state.menu_index.min(options.len().saturating_sub(1));
            for (at, label) in options.iter().enumerate() {
                let whole = label.clone();
                let (head, note) = split_option(label);
                let other = is_other(label);
                list = list.child(
                    // A row grows with its text: an option is frequently a whole sentence, and a
                    // truncated one cannot be chosen responsibly. The list scrolls past `max_h`.
                    row()
                        .key(format!("pi-dock-option-{at}"))
                        .role("option")
                        .label(whole.clone())
                        .w_full()
                        .min_h(32.0)
                        .py(4.0)
                        .px(8.0)
                        .gap(8.0)
                        .center_y()
                        .radius(6.0)
                        .fill(if at == selected { p.hover } else { Color::TRANSPARENT })
                        .hover(p.hover)
                        .hit()
                        .help(whole)
                        // The label sits **over** its description rather than beside it: an
                        // option is often a sentence, and side by side they would squeeze each
                        // other into slivers.
                        .child(
                            col()
                                .key("pi-dock-row-text")
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    // The ordinal sits on the label's line, so a two-line row
                                    // never leaves it floating between the halves.
                                    row()
                                        .w_full()
                                        .gap(8.0)
                                        .center_y()
                                        .child(
                                            // A fixed column whose digit hugs its left edge, so
                                            // every label lines up and the title above lands on
                                            // the same edge as the marks.
                                            row()
                                                .key(format!("pi-dock-mark-{at}"))
                                                .w(14.0)
                                                .center_y()
                                                .child(
                                                    text(format!("{at}", at = at + 1))
                                                        .font(LABEL)
                                                        .color(p.faint),
                                                ),
                                        )
                                        .child(
                                            text(head)
                                                .font(opencode_ui::style::UI)
                                                .color(p.text)
                                                .wrap()
                                                .shrink()
                                                .min_w(0.0),
                                        ),
                                )
                                .children((!note.is_empty()).then(|| {
                                    text(note)
                                        .key(format!("pi-dock-note-{at}"))
                                        .font(OPTION_NOTE)
                                        .color(p.muted)
                                        .wrap()
                                        .w_full()
                                        .pl(20.0)
                                })),
                        )
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            if other {
                                start_typing(s);
                                tx.instant();
                            } else {
                                answer(s, Answer::Option(at), tx)
                            }
                        }),
                );
            }
            body = body.child(list).child(
                row()
                    .key("pi-dock-actions")
                    .w_full()
                    .gap(8.0)
                    .child(el().grow(1.0))
                    .child(ghost(p, "pi-dock-cancel", "Cancel", Answer::Cancelled, false)),
            );
        }
        UiBody::Confirm { .. } => {
            body = body.child(
                row()
                    .key("pi-dock-actions")
                    .w_full()
                    .gap(8.0)
                    .child(el().grow(1.0))
                    .child(ghost(p, "pi-dock-cancel", "Cancel", Answer::Cancelled, false))
                    .child(ghost(p, "pi-dock-deny", "Deny", Answer::Confirmed(false), false))
                    .child(filled(p, "pi-dock-allow", "Allow", Answer::Confirmed(true))),
            );
        }
        _ => {}
    }
    Some(vec![body])
}

/// A rich question: the question, its rows with a tick or a dot, an optional field, and Continue.
fn rich_face(state: &State, p: &Pal, dialog: &crate::state::Dialog, rich: &RichAsk) -> El {
    let mut body = col().key("pi-dock").w_full().padding(12.0).gap(10.0).child(
        col()
            .key("pi-dock-question")
            .w_full()
            .gap(2.0)
            .child(
                // The title stands over the **marks**, not over their text: it names the list,
                // and a list's marks are its left edge. Everything under it (note, labels,
                // descriptions, a field) starts one column further in. The padding sits on a
                // wrapping row: a text node's own `.pl` does not move its box.
                row()
                    .key("pi-dock-title-row")
                    .w_full()
                    .pl(ROW_MARK_INSET)
                    .child(
                        text(rich.question.clone())
                            .key("pi-dock-title")
                            .font(opencode_ui::style::UI_MED)
                            .color(p.text)
                            .wrap()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    ),
            )
            // The note belongs to the **title**, not to the list: it qualifies the question, so it
            // shares the title's column rather than the options' text column.
            .children((!rich.note.is_empty()).then(|| {
                row().w_full().pl(ROW_MARK_INSET).child(
                    text(rich.note.clone())
                        .key("pi-dock-note")
                        .font(BODY)
                        .color(p.muted)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
            })),
    );

    if rich.kind != RichKind::Text {
        let mut list = col().key("pi-dock-options").w_full().gap(4.0).max_h(220.0)
            .scroll(rune::ScrollSpec { stick_bottom: false });
        let lit = state.menu_index.min(rich.options.len().saturating_sub(1));
        for (at, option) in rich.options.iter().enumerate() {
            let on = rich.selected.contains(&at);
            let mark = match rich.kind {
                RichKind::Multi => el()
                    .key(format!("pi-dock-mark-{at}"))
                    .size(14.0, 14.0)
                    .radius(3.0)
                    .border(1.0, if on { p.accent } else { p.border })
                    .fill(if on { p.accent } else { Color::TRANSPARENT })
                    .center()
                    .children(on.then(|| text("✓").font(LABEL).color(p.on_fill))),
                _ => el()
                    .key(format!("pi-dock-mark-{at}"))
                    .size(14.0, 14.0)
                    .radius(7.0)
                    .border(1.0, if on { p.accent } else { p.border })
                    .center()
                    .children(on.then(|| el().size(6.0, 6.0).radius(3.0).fill(p.accent))),
            };
            list = list.child(
                row()
                    .key(format!("pi-dock-option-{at}"))
                    .role("option")
                    .label(option.label.clone())
                    .w_full()
                    .min_h(32.0)
                    .py(4.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(6.0)
                    .fill(if at == lit { p.hover } else { Color::TRANSPARENT })
                    .hover(p.hover)
                    .hit()
                    .help(format!(
                        "{}{}",
                        option.label,
                        if option.description.is_empty() {
                            String::new()
                        } else {
                            format!(" — {}", option.description)
                        }
                    ))
                    .child(
                        col()
                            .key("pi-dock-row-text")
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                row()
                                    .w_full()
                                    .gap(8.0)
                                    .center_y()
                                    .child(mark)
                                    .child(
                                        text(option.label.clone())
                                            .font(opencode_ui::style::UI)
                                            .color(p.text)
                                            .wrap()
                                            .shrink()
                                            .min_w(0.0),
                                    ),
                            )
                            .children((!option.description.is_empty()).then(|| {
                                text(option.description.clone())
                                    .font(OPTION_NOTE)
                                    .color(p.muted)
                                    .wrap()
                                    .w_full()
                                    .pl(22.0)
                            })),
                    )
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        if let Some(rich) = s.dialog.as_mut().and_then(|d| d.rich.as_mut()) {
                            rich.toggle(at);
                        }
                        s.menu_index = at;
                        tx.instant();
                        s.touch_chrome();
                    }),
            );
        }
        body = body.child(list);
    }

    if rich.kind == RichKind::Text || rich.allow_input {
        body = body.child(
            col()
                .key("pi-dock-field")
                .w_full()
                .pl(ROW_TEXT_INSET)
                .gap(4.0)
                .children(
                    (rich.kind != RichKind::Text)
                        .then(|| text(rich.input_label.clone()).font(LABEL).color(p.muted)),
                )
                .child(field_box(p, &dialog.answer, false, None)),
        );
    }

    // Nothing ticked and nothing typed is not an answer: the primary stays disabled rather than
    // sending an empty reply the model would have to interpret.
    let ready = rich.ready(dialog.answer.text.as_str());
    let mut submit = filled(p, "pi-dock-submit", "Continue", Answer::Submit);
    if !ready {
        submit = submit.disabled(true);
    }
    body.child(
        row()
            .key("pi-dock-actions")
            .w_full()
            .gap(8.0)
            .child(el().grow(1.0))
            .child(ghost(p, "pi-dock-cancel", "Cancel", Answer::Cancelled, false))
            .child(submit),
    )
}

/// The scrim and the card, ready to hang off the window root, or `None` when nothing is pending
/// (or the request is docked over the composer instead).
pub fn layer(state: &State, cx: &mut Cx<State>) -> Option<Vec<El>> {
    let dialog = state.dialog.as_ref()?;
    let request = &dialog.request;
    if docked(request) {
        return None;
    }
    let pal = crate::view::palette();
    let palette = &*pal;
    let p: &Pal = palette;
    // The window in points. Our shell has no zoom transform, so the root's laid-out size is it.
    // The first frame has no measurement yet: `sized_modal` clamps against whatever it gets.
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let win = [win[0].max(0.0), win[1].max(0.0)];
    let (size, fit) = size(request);

    let card = dialog_card(p, kind(request))
        .border(1.5, p.text.alpha(0.28))
        .key("pi-dialog")
        .role("dialog")
        .label(request.heading().to_owned())
        .clip_soft(0.0)
        .modal_tx(true, |s: &mut State, tx: &mut Tx| {
            crate::dialog::answer(s, Answer::Cancelled, tx)
        });

    let card = match &request.body {
        UiBody::Confirm { message, .. } => {
            let card = if message.is_empty() {
                card
            } else {
                card.child(
                    col()
                        .key("pi-dialog-header")
                        .w_full()
                        .padding(16.0)
                        .gap(4.0)
                        .child(text(request.heading().to_owned()).font(TITLE).color(p.text))
                        .child(text(message.clone()).font(BODY).color(p.text).wrap().w_full()),
                )
            };
            card.child(
                row()
                    .key("pi-dialog-footer")
                    .w_full()
                    .padding(16.0)
                    .gap(8.0)
                    .child(spacer())
                    .child(ghost(p, "pi-dialog-cancel", "Cancel", Answer::Cancelled, true))
                    .child(filled(p, "pi-dialog-confirm", "Allow", Answer::Confirmed(true))),
            )
        }
        UiBody::Select { options, .. } => {
            // `compact_option_row` is the row *shell* (32 tall, 8/6 insets, 6 pt corners, hover
            // fill, `role="option"`); the label is the caller's child, as OpenCode's menus do it.
            let mut list = opencode_ui::dialog::compact_results_col("pi-dialog-options");
            for (at, label) in options.iter().enumerate() {
                let key = format!("pi-dialog-option-{at}");
                list = list.child(
                    opencode_ui::dialog::compact_option_row(p, key, label.clone(), false, 6.0)
                        .hover(p.hover)
                        .hit()
                        .child(text(label.clone()).font(UI).color(p.text).grow(1.0).shrink())
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            answer(s, Answer::Option(at), tx)
                        }),
                );
            }
            card.child(
                col()
                    .key("pi-dialog-header")
                    .w_full()
                    .padding(16.0)
                    .child(text(request.heading().to_owned()).font(TITLE).color(p.text)),
            )
            // The card's height is fixed (`Fit::Fixed`), so the list must take the room between
            // the header and the footer; otherwise the footer floats up under the title.
            .child(
                col()
                    .key("pi-dialog-body")
                    .w_full()
                    .grow(1.0)
                    .shrink()
                    .min_h(0.0)
                    .px(6.0)
                    .scroll(rune::ScrollSpec { stick_bottom: false })
                    .child(list),
            )
            .child(
                row()
                    .key("pi-dialog-footer")
                    .w_full()
                    .padding(16.0)
                    .gap(8.0)
                    .child(spacer())
                    .child(ghost(p, "pi-dialog-cancel", "Cancel", Answer::Cancelled, true)),
            )
        }
        UiBody::Input { .. } | UiBody::Editor { .. } => {
            let multiline = matches!(request.body, UiBody::Editor { .. });
            let hint = match &request.body {
                UiBody::Input { placeholder, .. } => placeholder.clone(),
                UiBody::Editor { prefill, .. } => prefill.clone(),
                _ => None,
            };
            let field = field_box(p, &dialog.answer, multiline, hint.as_deref());
            card.child(
                col()
                    .key("pi-dialog-header")
                    .w_full()
                    .padding(16.0)
                    .child(text(request.heading().to_owned()).font(TITLE).color(p.text)),
            )
            .child(col().key("pi-dialog-body").w_full().px(16.0).child(field))
            .child(
                row()
                    .key("pi-dialog-footer")
                    .w_full()
                    .padding(16.0)
                    .gap(8.0)
                    .child(spacer())
                    .child(ghost(p, "pi-dialog-cancel", "Cancel", Answer::Cancelled, false))
                    .child(filled(p, "pi-dialog-submit", "Continue", Answer::Value)),
            )
        }
        // A request this client shows but cannot answer meaningfully: offer the only honest exit.
        _ => card.child(
            row()
                .key("pi-dialog-footer")
                .w_full()
                .padding(16.0)
                .gap(8.0)
                .child(spacer())
                .child(ghost(p, "pi-dialog-cancel", "Dismiss", Answer::Cancelled, true)),
        ),
    };

    Some(sized_modal("pi-dialog", p, size, fit, win, card))
}

/// Forms keep `layer-01`; searchable lists and pickers keep the base surface (Desktop's
/// `DialogKind`).
fn kind(request: &UiRequest) -> DialogKind {
    match &request.body {
        UiBody::Select { .. } => DialogKind::List,
        _ => DialogKind::Form,
    }
}

/// Where a dock row's mark (a radio, a tick, an ordinal) starts: the row's own `px(8)`. A dock's
/// title sits on this column, over the marks rather than over their text.
const ROW_MARK_INSET: f32 = 8.0;

/// Where a dock row's text starts: its `px(8)` + the 14 pt mark + the 8 pt gap. Prose that sits
/// *outside* a row (the question's note, a free-text field and its label) is inset to this column
/// so every left text edge in the dock lines up (`docs/pitfalls.md` #55).
const ROW_TEXT_INSET: f32 = 30.0;

/// A row's grey half: 12/18, one step down from the label's 13/16 — prose, not a label.
const OPTION_NOTE: rune::TextStyle = rune::TextStyle::new(12.0, 440.0).lh(18.0);

/// A rich question carried over `ctx.ui.editor`, the one method whose payload is free text.
///
/// pi's RPC UI has `select` (single choice), `input` (one line), `editor` (multi-line) and
/// `confirm`; it has no multi-select and no "choose or type". So a richer question travels as
/// **JSON in an `editor`'s prefill**, under a title that names the convention:
///
/// ```text
/// title:    "pi:ui:v1"
/// prefill:  {"kind":"multi","question":"…","options":[{"label":"A","description":"…"}],
///            "allow_input":true,"input_label":"补充描述"}
/// answer:   {"kind":"multi","selected":["A","C"],"text":"…"}      (as the editor's value)
/// ```
///
/// Five shapes fall out of two fields: `kind` (`single` / `multi` / `text`) and `allow_input`.
#[derive(Clone, Debug, PartialEq)]
pub struct RichAsk {
    pub kind: RichKind,
    pub question: String,
    pub note: String,
    pub options: Vec<RichOption>,
    /// A free-text answer beside the list ("choose one *or* type your own").
    pub allow_input: bool,
    pub input_label: String,
    /// Rows the user has ticked (multi) or the row they picked (single).
    pub selected: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RichKind {
    Single,
    Multi,
    /// No list: just the field.
    Text,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RichOption {
    pub label: String,
    pub description: String,
}

/// The convention's title. Versioned so a later shape can coexist.
pub const RICH_TITLE: &str = "pi:ui:v1";

impl RichAsk {
    /// Unpacks an `editor` request that carries the convention, or `None` for an ordinary editor.
    pub fn parse(request: &UiRequest) -> Option<RichAsk> {
        let UiBody::Editor { title, prefill } = &request.body else {
            return None;
        };
        if title.trim() != RICH_TITLE {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(prefill.as_deref()?).ok()?;
        let kind = match value.get("kind").and_then(serde_json::Value::as_str) {
            Some("multi") => RichKind::Multi,
            Some("text") => RichKind::Text,
            _ => RichKind::Single,
        };
        let options = value
            .get("options")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| {
                        if let Some(text) = item.as_str() {
                            let (label, description) = split_option(text);
                            RichOption { label, description }
                        } else {
                            RichOption {
                                label: item
                                    .get("label")
                                    .and_then(serde_json::Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                description: item
                                    .get("description")
                                    .and_then(serde_json::Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                            }
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(RichAsk {
            kind,
            question: value
                .get("question")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            note: value
                .get("note")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            options,
            allow_input: value
                .get("allow_input")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            input_label: value
                .get("input_label")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("补充说明")
                .to_owned(),
            selected: Vec::new(),
        })
    }

    /// Ticks or unticks row `at`: one choice for `single`, any number for `multi`.
    pub fn toggle(&mut self, at: usize) {
        if at >= self.options.len() {
            return;
        }
        match self.kind {
            RichKind::Single => {
                self.selected = vec![at];
            }
            RichKind::Multi => {
                if let Some(open) = self.selected.iter().position(|row| *row == at) {
                    self.selected.remove(open);
                } else {
                    self.selected.push(at);
                }
            }
            RichKind::Text => {}
        }
    }

    /// Whether Continue would send something.
    pub fn ready(&self, typed: &str) -> bool {
        match self.kind {
            RichKind::Text => !typed.trim().is_empty(),
            _ if self.allow_input && !typed.trim().is_empty() => true,
            _ => !self.selected.is_empty(),
        }
    }

    /// The answer the extension receives as the editor's value.
    pub fn answer(&self, typed: &str) -> String {
        let selected: Vec<&str> = self
            .selected
            .iter()
            .filter_map(|at| self.options.get(*at))
            .map(|option| option.label.as_str())
            .collect();
        serde_json::json!({
            "kind": match self.kind {
                RichKind::Single => "single",
                RichKind::Multi => "multi",
                RichKind::Text => "text",
            },
            "selected": selected,
            "text": typed.trim(),
        })
        .to_string()
    }
}

/// The wire marker the bundled permission guard puts on the second line of a `select` title,
/// followed by a JSON payload. The client turns that payload into a structured permission card
/// instead of dumping the raw title (which used to be the whole command) into the header.
pub const PERMISSION_TITLE: &str = "pi-rune:permission:v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionKind {
    Shell,
    UserShell,
    File,
    Tool,
}

impl PermissionKind {
    fn label(self) -> &'static str {
        match self {
            PermissionKind::Shell => "Shell command",
            PermissionKind::UserShell => "Terminal command",
            PermissionKind::File => "File access",
            PermissionKind::Tool => "Tool call",
        }
    }
}

/// A concise summary of a dialog for notifications: `(is_permission, detail)`.
pub fn notice_detail(request: &UiRequest) -> (bool, String) {
    let detail = if let Some(permission) = PermissionAsk::parse(request) {
        let mut parts: Vec<String> = Vec::new();
        if !permission.question.trim().is_empty() {
            parts.push(permission.question.trim().to_owned());
        }
        if !permission.detail.trim().is_empty() {
            parts.push(permission.detail.trim().to_owned());
        }
        let joined = parts.join(" — ");
        return (true, truncate_notice(&joined, 160));
    } else {
        let heading = request.heading().trim().to_owned();
        if heading.is_empty() {
            format!("{:?}", request.method)
        } else {
            heading
        }
    };
    (false, truncate_notice(&detail, 160))
}

fn truncate_notice(text: &str, limit: usize) -> String {
    let single = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= limit {
        single
    } else {
        let mut cut: String = single.chars().take(limit.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

/// A structured permission request (the guard's `select` with the marker + JSON title).
#[derive(Clone, Debug, PartialEq)]
pub struct PermissionAsk {
    pub kind: PermissionKind,
    pub question: String,
    pub tool: String,
    pub workspace: Option<String>,
    /// Command for shells, tool input for MCP/custom tools, absolute path for file access.
    pub detail: String,
    pub outside: bool,
    pub sensitive: bool,
    /// The guard's four choices in wire order: allow once, session, always, deny.
    pub options: Vec<String>,
}

impl PermissionAsk {
    /// Whether the open pi dialog is a structured permission request.
    pub fn is_open(state: &State) -> bool {
        state
            .dialog
            .as_ref()
            .and_then(|dialog| Self::parse(&dialog.request))
            .is_some()
    }

    pub fn parse(request: &UiRequest) -> Option<Self> {
        let UiBody::Select { title, options } = &request.body else {
            return None;
        };
        if options.len() != 4 {
            return None;
        }
        let (head, payload) = title.split_once(PERMISSION_TITLE)?;
        let value: serde_json::Value = serde_json::from_str(payload.trim()).ok()?;
        let kind = match value.get("kind").and_then(serde_json::Value::as_str)? {
            "shell" => PermissionKind::Shell,
            "user_shell" => PermissionKind::UserShell,
            "file" => PermissionKind::File,
            "tool" => PermissionKind::Tool,
            _ => return None,
        };
        let text = |name: &str| value.get(name).and_then(serde_json::Value::as_str).map(str::to_owned);
        let detail = match kind {
            PermissionKind::Shell | PermissionKind::UserShell => text("command"),
            PermissionKind::File => text("path"),
            PermissionKind::Tool => text("input"),
        }
        .unwrap_or_default();
        Some(Self {
            kind,
            question: head.trim().to_owned(),
            tool: text("tool").unwrap_or_default(),
            workspace: text("workspace"),
            detail,
            outside: value.get("outside").and_then(serde_json::Value::as_bool).unwrap_or(false),
            sensitive: value.get("sensitive").and_then(serde_json::Value::as_bool).unwrap_or(false),
            options: options.clone(),
        })
    }

    /// The reference permission dock shows Deny, Always allow, Allow for this session, Allow once
    /// left to right; slot 0 is Deny (the safe default).
    pub fn option_for_slot(&self, slot: usize) -> usize {
        self.options.len().saturating_sub(1).saturating_sub(slot)
    }
}

fn permission_option_note(index: usize) -> &'static str {
    match index {
        0 => "This call only",
        1 => "For this session",
        2 => "Save to allow rules",
        _ => "Block this call",
    }
}

fn permission_action(
    p: &Pal,
    key: &str,
    label: &str,
    variant: ButtonVariant,
    selected: bool,
    note: String,
    option_index: usize,
) -> El {
    let kit = kit(p);
    let button_el = button(label.to_owned(), variant)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            answer(s, Answer::Option(option_index), tx);
        })
        .build(&kit);
    row()
        .key(key)
        .padding(1.0)
        .radius(9.0)
        .border(1.0, if selected { p.v2.border_focus } else { Color::TRANSPARENT })
        .help(note)
        .child(button_el)
}

fn shorten_home_path(path: &str) -> String {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| home.to_string_lossy().into_owned())
        .unwrap_or_default();
    let home = home.trim_end_matches(['/', '\\']);
    if !home.is_empty() {
        if path == home {
            return "~".to_owned();
        }
        if let Some(rest) = path.strip_prefix(home)
            && (rest.starts_with('/') || rest.starts_with('\\'))
        {
            return format!("~{rest}");
        }
    }
    path.to_owned()
}

fn relative_in_workspace(workspace: Option<&str>, path: &str) -> Option<String> {
    let workspace = workspace?.trim_end_matches(['/', '\\']);
    let rest = path.strip_prefix(workspace)?;
    let rest = rest.trim_start_matches(['/', '\\']);
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// Path-like tokens in a command or JSON snippet. Deliberately small and dependency-free:
/// URLs and flags are skipped, `--flag=path` keeps the value, and `:line[:col]` suffixes stay in
/// the highlighted range.
fn file_reference_ranges(source: &str) -> Vec<Range<usize>> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut a = start;
        let mut b = i;
        while a < b && matches!(bytes[a], b'"' | b'\'' | b'`' | b'(' | b'[' | b'{' | b'<' | b',' | b';') {
            a += 1;
        }
        while b > a && matches!(bytes[b - 1], b'"' | b'\'' | b'`' | b')' | b']' | b'}' | b'>' | b',' | b';') {
            b -= 1;
        }
        let mut cand = a;
        if bytes.get(cand) == Some(&b'-')
            && let Some(equal) = bytes[cand..b].iter().position(|&c| c == b'=')
        {
            cand += equal + 1;
        }
        while cand < b && matches!(bytes[cand], b'"' | b'\'') {
            cand += 1;
        }
        if cand >= b {
            continue;
        }
        let Ok(token) = std::str::from_utf8(&bytes[cand..b]) else {
            continue;
        };
        if looks_like_file_ref(token) {
            out.push(cand..b);
        }
    }
    out
}

fn strip_line_suffix(token: &str) -> &str {
    let mut path = token;
    if let Some((head, tail)) = path.rsplit_once(':')
        && !tail.is_empty()
        && tail.chars().all(|c| c.is_ascii_digit())
    {
        path = head;
        if let Some((head, col)) = path.rsplit_once(':')
            && !col.is_empty()
            && col.chars().all(|c| c.is_ascii_digit())
        {
            path = head;
        }
    }
    path
}

fn looks_like_file_ref(token: &str) -> bool {
    if token.is_empty()
        || token.starts_with('-')
        || token.contains("://")
        || token.starts_with("mailto:")
        || token.starts_with('$')
        || token.contains("${")
    {
        return false;
    }
    let path = strip_line_suffix(token);
    if path.len() <= 1 || path == "." || path == ".." || path.contains('*') {
        return false;
    }
    if path.starts_with("./") || path.starts_with("../") || path.starts_with("~/") {
        return true;
    }
    if path.contains('/') || path.contains('\\') {
        return true;
    }
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && !ext.is_empty()
            && ext.len() <= 8
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

fn override_fg(
    fg: Vec<(Range<usize>, Color)>,
    target: Range<usize>,
    color: Color,
) -> Vec<(Range<usize>, Color)> {
    let mut out = Vec::with_capacity(fg.len() + 2);
    for (range, ink) in fg {
        if range.end <= target.start || range.start >= target.end {
            out.push((range, ink));
            continue;
        }
        if range.start < target.start {
            out.push((range.start..target.start, ink));
        }
        if range.end > target.end {
            out.push((target.end..range.end, ink));
        }
    }
    out.push((target, color));
    out
}

fn highlighted_code_spans(p: &Pal, lang: &str, source: &str, refs: &[Range<usize>]) -> Vec<Span> {
    let k = kit(p);
    let theme = p.syntax.syntax(
        rune_kit::syntax::SyntaxTheme::from_kit(&k),
        p.diff_add,
        p.diff_del,
    );
    let tokens = rune_kit::syntax::Highlighter::builtin().highlight(Some(lang), source);
    let mut fg: Vec<(Range<usize>, Color)> = tokens
        .iter()
        .map(|(range, paint)| (range.clone(), theme.paint(*paint)))
        .collect();
    if fg.is_empty() && !refs.is_empty() {
        fg.push((0..source.len(), p.syntax.parameter));
    }
    for range in refs {
        fg = override_fg(fg, range.clone(), p.v2.text_code_path);
    }
    if !refs.is_empty() {
        // `override_fg` is order-independent; one final stable sort replaces one sort per path.
        fg.sort_by_key(|(range, _)| range.start);
    }
    // File references keep only the theme's code-path ink, like Markdown code links. A filled
    // block behind every path looked like a text selection and fought the syntax colours.
    opencode_code_view::layer_spans(source.len(), &fg, &[])
}

fn permission_code(permission: &PermissionAsk) -> (&'static str, String) {
    match permission.kind {
        PermissionKind::Shell | PermissionKind::UserShell => ("bash", permission.detail.clone()),
        PermissionKind::Tool => match serde_json::from_str::<serde_json::Value>(&permission.detail) {
            Ok(value) => (
                "json",
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| permission.detail.clone()),
            ),
            Err(_) => ("text", permission.detail.clone()),
        },
        PermissionKind::File => ("text", permission.detail.clone()),
    }
}

fn permission_code_block(p: &Pal, permission: &PermissionAsk) -> El {
    let (lang, display) = permission_code(permission);
    let refs = file_reference_ranges(&display);
    let spans = highlighted_code_spans(p, lang, &display, &refs);
    let copy_text = display.clone();
    let mut code_el = text(display)
        .key("permission-code-text")
        .font(CODE)
        .color(p.syntax.parameter)
        .wrap()
        .wrap_anywhere()
        .selectable(true);
    if !spans.is_empty() {
        code_el = code_el.spans(spans);
    }
    col()
        .key("permission-code")
        .w_full()
        .fill(p.code_bg)
        .border(1.0, p.border)
        .radius(6.0)
        .child(
            row()
                .key("permission-code-head")
                .w_full()
                .h(28.0)
                .pl(10.0)
                .pr(4.0)
                .gap(6.0)
                .center_y()
                .child(
                    text(lang)
                        .key("permission-code-lang")
                        .font(UI_SMALL)
                        .color(p.muted),
                )
                .child(el().grow(1.0))
                .child(
                    row()
                        .key("permission-copy")
                        .role("button")
                        .label(crate::i18n::t("Copy"))
                        .help(crate::i18n::t("Copy"))
                        .size(24.0, 24.0)
                        .center()
                        .radius(6.0)
                        .hover(p.hover)
                        .hit()
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            tx.copy(copy_text.clone());
                            s.note_said("Copied", "");
                        })
                        .child(icon(&ic::COPY, 16.0).color(p.icon_muted)),
                ),
        )
        .child(
            session_view::scroller::scroller("permission-code-body")
                .bar(session_view::scroller::Bar::ScrollView)
                .always_visible()
                .build::<State>(
                    p,
                    col().w_full().max_h(160.0).shrink().min_h(0.0).px(10.0).pt(4.0).pb(10.0),
                    code_el,
                ),
        )
}

fn permission_file_block(p: &Pal, permission: &PermissionAsk) -> El {
    let full = permission.detail.clone();
    let display = relative_in_workspace(permission.workspace.as_deref(), &full)
        .unwrap_or_else(|| shorten_home_path(&full));
    row()
        .key("permission-file-ref")
        .w_full()
        .h(36.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .fill(p.code_bg)
        .border(1.0, p.border)
        .help(full)
        .child(icon(&ic::OPEN_FILE, 16.0).color(p.v2.text_code_path))
        .child(
            text(display)
                .key("permission-file-path")
                .font(CODE)
                .color(p.v2.text_code_path)
                .truncate_fade()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
}

fn permission_meta(p: &Pal, permission: &PermissionAsk) -> El {
    let mut meta = row().key("permission-meta").w_full().gap(8.0).center_y();
    if let Some(workspace) = &permission.workspace {
        meta = meta
            .child(icon(&ic::FOLDER, 14.0).color(p.faint))
            .child(
                text(shorten_home_path(workspace))
                    .key("permission-workspace")
                    .font(UI_SMALL)
                    .color(p.muted)
                    .truncate_fade()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .help(workspace.clone()),
            );
    } else {
        meta = meta.child(el().grow(1.0));
    }
    if permission.outside {
        meta = meta.child(
            row()
                .key("permission-outside")
                .gap(4.0)
                .center_y()
                .shrink()
                .child(icon(&ic::WARNING, 12.0).color(p.warning))
                .child(
                    text(crate::i18n::t("Outside workspace"))
                        .font(UI_SMALL)
                        .color(p.warning),
                ),
        );
    }
    if permission.sensitive {
        meta = meta.child(
            row()
                .key("permission-sensitive")
                .gap(4.0)
                .center_y()
                .shrink()
                .child(icon(&ic::WARNING, 12.0).color(p.danger))
                .child(
                    text(crate::i18n::t("Sensitive location"))
                        .font(UI_SMALL)
                        .color(p.danger),
                ),
        );
    }
    meta
}

fn permission_raw_toggle(p: &Pal, state: &State, display: &str) -> El {
    let open = state.permission_raw_open;
    let label = crate::i18n::t(if open { "Hide raw JSON" } else { "View raw JSON" });
    let copy_text = display.to_owned();
    row()
        .key("permission-raw-row")
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            row()
                .key("permission-raw-toggle")
                .role("button")
                .label(label.clone())
                .help(label.clone())
                .h(24.0)
                .px(4.0)
                .gap(4.0)
                .center_y()
                .radius(5.0)
                .hover(p.hover)
                .hit()
                .on_press(|s: &mut State, _tx: &mut Tx| {
                    s.permission_raw_open = !s.permission_raw_open;
                    s.touch_chrome();
                })
                .child(text(if open { "▾" } else { "▸" }).font(UI_SMALL).color(p.faint))
                .child(text(label).font(UI_SMALL).color(p.muted)),
        )
        .child(el().grow(1.0))
        .child(
            row()
                .key("permission-raw-copy")
                .role("button")
                .label(crate::i18n::t("Copy"))
                .help(crate::i18n::t("Copy"))
                .size(24.0, 24.0)
                .center()
                .radius(5.0)
                .hover(p.hover)
                .hit()
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.copy(copy_text.clone());
                    s.note_said("Copied", "");
                })
                .child(icon(&ic::COPY, 14.0).color(p.icon_muted)),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PermTodoStatus {
    Pending,
    InProgress,
    Completed,
}

impl PermTodoStatus {
    fn parse(text: &str) -> Self {
        match text.to_ascii_lowercase().as_str() {
            "completed" | "complete" | "done" => Self::Completed,
            "in_progress" | "in-progress" | "active" | "doing" => Self::InProgress,
            _ => Self::Pending,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::InProgress => "In progress",
            Self::Completed => "Completed",
        }
    }
}

struct PermTodo {
    content: String,
    status: PermTodoStatus,
}

fn parse_permission_todos(detail: &str) -> Option<Vec<PermTodo>> {
    let value: serde_json::Value = serde_json::from_str(detail).ok()?;
    let items = value
        .get("todos")
        .or_else(|| value.get("items"))
        .and_then(serde_json::Value::as_array)
        .or_else(|| value.as_array())?;
    let mut out = Vec::new();
    for item in items.iter().take(200) {
        let content = item
            .get("content")
            .or_else(|| item.get("text"))
            .or_else(|| item.get("title"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if content.is_empty() {
            continue;
        }
        out.push(PermTodo {
            content,
            status: PermTodoStatus::parse(item.get("status").and_then(serde_json::Value::as_str).unwrap_or("")),
        });
    }
    Some(out)
}

fn permission_todo_block(state: &State, p: &Pal, permission: &PermissionAsk) -> Option<El> {
    let items = parse_permission_todos(&permission.detail)?;
    let (_, display) = permission_code(permission);
    let total = items.len();
    let inflight = items.iter().filter(|t| t.status == PermTodoStatus::InProgress).count();
    let done = items.iter().filter(|t| t.status == PermTodoStatus::Completed).count();
    let pending = total.saturating_sub(inflight + done);
    let mut counts = Vec::new();
    if inflight > 0 {
        counts.push(format!("{inflight} {}", crate::i18n::t("In progress")));
    }
    if pending > 0 {
        counts.push(format!("{pending} {}", crate::i18n::t("Pending")));
    }
    if done > 0 {
        counts.push(format!("{done} {}", crate::i18n::t("Completed")));
    }
    let summary = counts.join(" · ");
    let mut list = col().key("permission-todo-list").w_full().gap(1.0).padding(4.0);
    if items.is_empty() {
        list = list.child(
            text(crate::i18n::t("No todos yet. Ask the agent to plan tasks or add one above."))
                .font(UI_SMALL)
                .color(p.faint)
                .padding(8.0),
        );
    }
    for (index, item) in items.iter().enumerate() {
        let (color, mark): (Color, El) = match item.status {
            PermTodoStatus::Completed => (p.success, icon(&ic::CHECK, 12.0).color(p.success)),
            PermTodoStatus::InProgress => (p.accent, el().size(7.0, 7.0).radius(4.0).fill(p.accent)),
            PermTodoStatus::Pending => (p.faint, el().size(9.0, 9.0).radius(5.0).border(1.0, p.faint)),
        };
        let mut row_el = row()
            .key(format!("permission-todo-{index}"))
            .w_full()
            .min_h(28.0)
            .px(6.0)
            .py(3.0)
            .gap(7.0)
            .center_y()
            .child(el().size(14.0, 14.0).center().child(mark))
            .child(
                text(item.content.clone())
                    .font(UI)
                    .color(if item.status == PermTodoStatus::Completed { p.faint } else { p.text })
                    .wrap()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            );
        row_el = row_el.child(text(crate::i18n::t(item.status.label())).font(UI_SMALL).color(color).shrink());
        list = list.child(row_el);
    }
    let list_h = (items.len().max(1) as f32 * 32.0).min(180.0);
    let rows = session_view::scroller::scroller("permission-todo-scroll")
        .bar(session_view::scroller::Bar::ScrollView)
        .always_visible()
        .build::<State>(
            p,
            col().w_full().max_h(list_h).shrink().min_h(0.0),
            list,
        );
    let mut out = col()
        .key("permission-todos")
        .w_full()
        .gap(6.0)
        .child(
            col()
                .key("permission-todos-card")
                .w_full()
                .radius(6.0)
                .fill(p.code_bg)
                .border(1.0, p.border)
                .child(
                    row()
                        .key("permission-todos-head")
                        .w_full()
                        .h(28.0)
                        .pl(10.0)
                        .pr(10.0)
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(format!("{} · {total}", crate::i18n::t("Update todos")))
                                .font(UI_SMALL)
                                .color(p.muted)
                                .shrink(),
                        )
                        .child(el().grow(1.0))
                        .children((!summary.is_empty()).then(|| {
                            text(summary)
                                .font(UI_SMALL)
                                .color(p.faint)
                                .truncate_fade()
                                .shrink()
                                .min_w(0.0)
                        })),
                )
                .child(rows),
        )
        .child(permission_raw_toggle(p, state, &display));
    if state.permission_raw_open {
        out = out.child(permission_code_block(p, permission));
    }
    Some(out)
}

struct PermSubagent {
    agent: Option<String>,
    label: String,
    task: String,
}

fn first_line_of(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    line.chars().take(160).collect()
}

fn parse_permission_subagents(detail: &str) -> Option<(Option<String>, Vec<PermSubagent>)> {
    let value: serde_json::Value = serde_json::from_str(detail).ok()?;
    let obj = value.as_object()?;
    let workflow = obj
        .get("workflow")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let tasks = obj
        .get("args")
        .and_then(|args| args.get("tasks"))
        .or_else(|| obj.get("tasks"))
        .and_then(serde_json::Value::as_array);
    let mut out = Vec::new();
    if let Some(tasks) = tasks {
        for task in tasks.iter().take(100) {
            let agent = task
                .get("agent")
                .or_else(|| task.get("subagent_type"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            let prompt = task.get("task").and_then(serde_json::Value::as_str).unwrap_or("").to_owned();
            let label = task
                .get("label")
                .or_else(|| task.get("description"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    let first = first_line_of(&prompt);
                    (!first.is_empty()).then_some(first)
                });
            if let Some(label) = label {
                out.push(PermSubagent { agent, label, task: prompt });
            }
        }
    } else {
        let agent = obj.get("agent").and_then(serde_json::Value::as_str).map(str::to_owned);
        let prompt = obj.get("task").and_then(serde_json::Value::as_str).unwrap_or("").to_owned();
        let label = obj
            .get("label")
            .or_else(|| obj.get("description"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                let first = first_line_of(&prompt);
                (!first.is_empty()).then_some(first)
            });
        if let Some(label) = label {
            out.push(PermSubagent { agent, label, task: prompt });
        }
    }
    (!out.is_empty()).then_some((workflow, out))
}

fn permission_subagent_block(state: &State, p: &Pal, permission: &PermissionAsk) -> Option<El> {
    let (workflow, tasks) = parse_permission_subagents(&permission.detail)?;
    let (_, display) = permission_code(permission);
    let title = match workflow.as_deref() {
        Some(name) => format!("{} · {name}", crate::i18n::t("Run workflow")),
        None => crate::i18n::t("Start subagent").into_owned(),
    };
    let mut list = col().key("permission-subagent-list").w_full().gap(1.0).padding(4.0);
    for (index, task) in tasks.iter().enumerate() {
        let mut row_el = row()
            .key(format!("permission-subagent-{index}"))
            .w_full()
            .min_h(30.0)
            .px(6.0)
            .py(3.0)
            .gap(6.0)
            .center_y();
        if let Some(agent) = task.agent.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
            let name = opencode_kit::model::capitalize(agent);
            row_el = row_el.child(session_view::popover::badge(p, &name).key("agent"));
        }
        let tip = if task.task.trim().is_empty() { task.label.clone() } else { task.task.clone() };
        row_el = row_el.child(
            text(task.label.clone())
                .font(UI)
                .color(p.text)
                .truncate_fade()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .help(tip),
        );
        list = list.child(row_el);
    }
    let list_h = (tasks.len().max(1) as f32 * 34.0).min(180.0);
    let rows = session_view::scroller::scroller("permission-subagent-scroll")
        .bar(session_view::scroller::Bar::ScrollView)
        .always_visible()
        .build::<State>(
            p,
            col().w_full().max_h(list_h).shrink().min_h(0.0),
            list,
        );
    let count_label = format!("{} {}", tasks.len(), crate::i18n::t("Subtasks"));
    let mut out = col()
        .key("permission-subagents")
        .w_full()
        .gap(6.0)
        .child(
            col()
                .key("permission-subagents-card")
                .w_full()
                .radius(6.0)
                .fill(p.code_bg)
                .border(1.0, p.border)
                .child(
                    row()
                        .key("permission-subagents-head")
                        .w_full()
                        .h(28.0)
                        .pl(10.0)
                        .pr(10.0)
                        .gap(8.0)
                        .center_y()
                        .child(text(title).font(UI_SMALL).color(p.muted).shrink())
                        .child(el().grow(1.0))
                        .child(text(count_label).font(UI_SMALL).color(p.faint).shrink()),
                )
                .child(rows),
        )
        .child(permission_raw_toggle(p, state, &display));
    if state.permission_raw_open {
        out = out.child(permission_code_block(p, permission));
    }
    Some(out)
}

fn compact_value_summary(value: &serde_json::Value) -> (String, String, Color) {
    // (shown, help/full, color)
    match value {
        serde_json::Value::Null => ("null".into(), "null".into(), crate::view::palette().faint),
        serde_json::Value::Bool(b) => (b.to_string(), b.to_string(), crate::view::palette().text),
        serde_json::Value::Number(n) => (n.to_string(), n.to_string(), crate::view::palette().text),
        serde_json::Value::String(s) => {
            let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
            let shown: String = collapsed.chars().take(160).collect();
            let help: String = s.chars().take(2000).collect();
            (shown, help, crate::view::palette().text)
        }
        serde_json::Value::Array(items) => {
            let summary = format!("[{} {}]", items.len(), crate::i18n::t("items"));
            let help = serde_json::to_string(items).unwrap_or_default();
            (summary, help, crate::view::palette().muted)
        }
        serde_json::Value::Object(obj) => {
            let summary = format!("{} {}", obj.len(), crate::i18n::t("fields"));
            let help = serde_json::to_string(obj).unwrap_or_default();
            (summary, help, crate::view::palette().muted)
        }
    }
}

fn permission_json_summary(state: &State, p: &Pal, permission: &PermissionAsk) -> Option<El> {
    let value: serde_json::Value = serde_json::from_str(&permission.detail).ok()?;
    let obj = value.as_object()?;
    let (_, display) = permission_code(permission);
    let total = obj.len();
    let mut card = col()
        .key("permission-params")
        .w_full()
        .radius(6.0)
        .fill(p.code_bg)
        .border(1.0, p.border)
        .padding(8.0)
        .gap(5.0);
    if total == 0 {
        card = card.child(text(crate::i18n::t("Parameters")).font(UI_SMALL).color(p.faint));
    }
    for (index, (key, value)) in obj.iter().take(8).enumerate() {
        let (shown, help, color) = compact_value_summary(value);
        card = card.child(
            row()
                .key(format!("permission-param-{index}"))
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(key.clone())
                        .font(CODE)
                        .color(p.muted)
                        .max_w(120.0)
                        .truncate_fade()
                        .shrink(),
                )
                .child(
                    text(shown)
                        .font(CODE)
                        .color(color)
                        .truncate_fade()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .help(help),
                ),
        );
    }
    if total > 8 {
        card = card.child(
            text(format!("+{} {}", total - 8, crate::i18n::t("fields")))
                .font(UI_SMALL)
                .color(p.faint),
        );
    }
    let mut out = col().key("permission-json-summary").w_full().gap(6.0).child(card).child(permission_raw_toggle(p, state, &display));
    if state.permission_raw_open {
        out = out.child(permission_code_block(p, permission));
    }
    Some(out)
}

fn permission_tool_detail(state: &State, p: &Pal, permission: &PermissionAsk) -> Option<El> {
    match permission.tool.as_str() {
        "todowrite" => permission_todo_block(state, p, permission),
        "subagent" | "subagent_launch" => permission_subagent_block(state, p, permission),
        _ => permission_json_summary(state, p, permission),
    }
}

fn permission_face(state: &State, p: &Pal, permission: &PermissionAsk) -> El {
    let title_font = rune::TextStyle::new(13.0, 530.0).lh(20.0).tracking(-0.04);
    let hint_font = rune::TextStyle::new(13.0, 440.0).lh(20.0).tracking(-0.04);
    let selected = state.menu_index.min(permission.options.len().saturating_sub(1));
    let question = if permission.question.is_empty() {
        crate::i18n::t("Permission request").into_owned()
    } else {
        permission.question.clone()
    };
    let kind = crate::i18n::t(permission.kind.label());
    let context = if permission.tool.is_empty() {
        kind
    } else {
        format!("{kind} · {}", permission.tool).into()
    };
    let header = row()
        .key("permission-header")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            el().key("permission-icon").size(20.0, 20.0).center().child(
                icon(&ic::WARNING, 16.0).color(p.warning),
            ),
        )
        .child(
            text(crate::i18n::t("Permission required"))
                .key("permission-title")
                .font(title_font)
                .color(p.text)
                .shrink(),
        );
    let queued = state.pending_dialogs.len();
    let header = if queued > 0 {
        header
            .child(spacer())
            .child(
                text(format!("1 / {}", queued + 1))
                    .key("permission-queue-count")
                    .font(LABEL)
                    .color(p.muted),
            )
    } else {
        header
    };
    // Body starts on the same left edge as the warning icon (the card's 16 pt inset); the title
    // sits beside the icon, but the content column is flush left with it.
    let mut body = col()
        .key("permission-body")
        .w_full()
        .gap(4.0)
        .child(
            text(context)
                .key("permission-hint")
                .font(hint_font)
                .color(p.muted)
                .wrap(),
        )
        .child(
            text(question)
                .key("permission-question")
                .font(hint_font)
                .color(p.muted)
                .wrap(),
        );
    if permission.kind == PermissionKind::File {
        body = body.child(col().w_full().pt(4.0).child(permission_file_block(p, permission)));
    } else if !permission.detail.is_empty() {
        let detail = if permission.kind == PermissionKind::Tool {
            permission_tool_detail(state, p, permission).unwrap_or_else(|| permission_code_block(p, permission))
        } else {
            permission_code_block(p, permission)
        };
        body = body.child(col().w_full().pt(4.0).child(detail));
    }
    body = body.child(permission_meta(p, permission));

    let mut actions = row().key("permission-actions").gap(8.0).center_y();
    for slot in 0..permission.options.len() {
        let index = permission.option_for_slot(slot);
        let label = permission.options.get(index).cloned().unwrap_or_default();
        let variant = match index {
            0 => ButtonVariant::Contrast,
            3 => ButtonVariant::Ghost,
            _ => ButtonVariant::Neutral,
        };
        let key = match index {
            0 => "permission-action-once",
            1 => "permission-action-session",
            2 => "permission-action-always",
            3 => "permission-action-deny",
            _ => "permission-action",
        };
        actions = actions.child(permission_action(
            p,
            key,
            &label,
            variant,
            slot == selected,
            crate::i18n::t(permission_option_note(index)).into_owned(),
            index,
        ));
    }
    let footer = row()
        .key("permission-footer")
        .w_full()
        .padding(8.0)
        .center_y()
        .child(spacer())
        .child(actions);

    col()
        .key("permission")
        .w_full()
        .child(
            col()
                .key("permission-main")
                .w_full()
                .px(16.0)
                .pt(14.0)
                .pb(12.0)
                .gap(12.0)
                .child(header)
                .child(body),
        )
        .child(footer)
}

/// An option the user may answer by typing instead (`Other…`, `其他`, `自定义`).
///
/// pi's `select` has no "custom" flag, so this is a **convention** the client honours: an
/// extension that offers one of these labels gets a field in the same dock, and the typed text is
/// returned as the select's value. A server-side `custom` flag would retire it.
pub fn is_other(option: &str) -> bool {
    let head = option
        .split(['—', '–', '：', ':'])
        .next()
        .unwrap_or(option)
        .trim();
    matches!(
        head.to_ascii_lowercase().as_str(),
        "other" | "other..." | "other…" | "custom" | "custom..." | "custom…" | "something else"
    ) || matches!(head, "其他" | "其它" | "其他…" | "自定义" | "其他选项")
}

/// `label — description` split for a two-part row. The separators are the ones prose uses; a path
/// like `fix/jitter` has none, so it stays one part.
pub fn split_option(option: &str) -> (String, String) {
    for sep in [" — ", " – ", " - ", "：", ": "] {
        if let Some((head, note)) = option.split_once(sep) {
            return (head.trim().to_owned(), note.trim().to_owned());
        }
    }
    (option.trim().to_owned(), String::new())
}

/// What a press on a dialog control means.
#[derive(Clone, Debug)]
pub enum Answer {
    Confirmed(bool),
    /// Back from a typed answer to the list it came from.
    Back,
    /// A rich question's Continue: the ticks and the field become one JSON value.
    Submit,
    /// The option at this index of a `select`.
    Option(usize),
    /// `input` / `editor`: send the field's text.
    Value,
    Cancelled,
}

pub(crate) fn ghost(p: &Pal, key: &str, label: &str, answer: Answer, autofocus: bool) -> El {
    let k = kit(p);
    let mut b = button(crate::i18n::t(label).into_owned(), ButtonVariant::Ghost)
        .on_press(move |s: &mut State, tx: &mut Tx| crate::dialog::answer(s, answer.clone(), tx))
        .build(&k)
        .key(key);
    if autofocus {
        b = b.autofocus();
    }
    b
}

pub(crate) fn filled(p: &Pal, key: &str, label: &str, answer: Answer) -> El {
    let k = kit(p);
    button(crate::i18n::t(label).into_owned(), ButtonVariant::Contrast)
        .on_press(move |s: &mut State, tx: &mut Tx| crate::dialog::answer(s, answer.clone(), tx))
        .build(&k)
        .key(key)
}

/// A `text-input-v2` field: 32 tall, 8 in from each side, 6 pt corners, `layer-02` on a hairline.
/// Multi-line (`editor`) grows instead, to the same `180 pt` cap the composer uses.
fn field_box(p: &Pal, edit: &rune::TextEdit, multiline: bool, hint: Option<&str>) -> El {
    let input = opencode_ui::style::field(edit, BODY)
        .key("pi-dialog-field")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .color(p.text)
        .caret(p.text, p.selection)
        .selection_style(p.field_selection)
        // Route edits back to the request's answer. `on_edit_opt` rather than `on_edit`: the
        // card can close under a keystroke that was already queued, and the closure must not
        // panic on a dialog that is gone.
        .on_edit_opt(|s: &mut State| s.dialog.as_mut().map(|dialog| &mut dialog.answer))
        .return_inserts_newline(multiline)
        .on_submit(|s: &mut State, tx: &mut Tx| answer(s, Answer::Value, tx));
    let input = match hint {
        Some(hint) if !hint.is_empty() => input.placeholder(hint, p.faint),
        _ => input,
    };
    if multiline {
        col()
            .w_full()
            .min_h(120.0)
            .max_h(180.0)
            .padding(8.0)
            .radius(6.0)
            .fill(p.layer2)
            .border(1.0, p.border)
            .clip_soft(6.0)
            .scroll(rune::ScrollSpec { stick_bottom: false })
            .child(input)
    } else {
        row()
            .w_full()
            .h(32.0)
            .px(8.0)
            .radius(6.0)
            .fill(p.layer2)
            .border(1.0, p.border)
            .center_y()
            .child(input)
    }
}

/// The reply a dialog's control produces, owned so it can be inspected and sent separately.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Value(String),
    Confirmed(bool),
    Cancelled,
}

impl Reply {
    /// The wire form pi reads.
    pub fn wire(&self) -> pi_protocol::ui::UiResponse<'_> {
        match self {
            Reply::Value(value) => pi_protocol::ui::UiResponse::Value(value),
            Reply::Confirmed(confirmed) => pi_protocol::ui::UiResponse::Confirmed(*confirmed),
            Reply::Cancelled => pi_protocol::ui::UiResponse::Cancelled,
        }
    }
}

/// Closes the open dialog and says what to send: the request `id` and the reply.
///
/// Every path produces a reply. Dropping the request instead would leave pi's extension blocked
/// until its own timeout, so a `select` with a stale index answers `cancelled` rather than nothing.
pub fn take_answer(state: &mut State, answer: Answer) -> Option<(String, Reply)> {
    let mut dialog = state.dialog.take()?;
    let reply = match answer {
        Answer::Confirmed(confirmed) => Reply::Confirmed(confirmed),
        Answer::Submit => match &dialog.rich {
            Some(rich) => Reply::Value(rich.answer(dialog.answer.text.as_str())),
            None => Reply::Value(dialog.answer.text.clone()),
        },
        // Back to the options: the card stays up, the field goes away.
        Answer::Back => {
            dialog.typing = false;
            state.dialog = Some(dialog);
            return None;
        }
        Answer::Option(at) => match &dialog.request.body {
            UiBody::Select { options, .. } => {
                options.get(at).cloned().map_or(Reply::Cancelled, Reply::Value)
            }
            _ => Reply::Cancelled,
        },
        // An empty answer is still an answer: pi's `input` accepts `""`, and only the user can
        // say whether that means "nothing" or "clear it".
        Answer::Value => Reply::Value(dialog.answer.text.clone()),
        Answer::Cancelled => Reply::Cancelled,
    };
    if state.dialog.is_none()
        && let Some(next) = state.pending_dialogs.pop_front()
    {
        state.dialog = Some(next);
        state.permission_raw_open = false;
        state.menu_index = 0;
    }
    crate::remote_web::notify_ui_resolved(&dialog.request.id);
    Some((dialog.request.id.clone(), reply))
}

/// Switches a `select` dock from its list to a field ("Other…"). The caller settles the frame.
/// Closes an open (or queued) extension dialog by id after the reply was already sent elsewhere
/// (e.g. answered from the web live mirror), without writing a second response.
pub fn dismiss_by_id(state: &mut State, id: &str) -> bool {
    let before_q = state.pending_dialogs.len();
    state.pending_dialogs.retain(|d| d.request.id != id);
    if state.dialog.as_ref().map(|d| d.request.id.as_str()) == Some(id) {
        state.dialog = state.pending_dialogs.pop_front();
        state.permission_raw_open = false;
        state.menu_index = 0;
        state.touch_chrome();
        return true;
    }
    let changed_q = state.pending_dialogs.len() != before_q;
    if changed_q {
        state.touch_chrome();
    }
    changed_q
}

pub fn start_typing(state: &mut State) {
    if let Some(dialog) = state.dialog.as_mut() {
        dialog.typing = true;
        dialog.answer = rune::TextEdit::default();
    }
    state.menu_index = 0;
    state.touch_chrome();
}

/// Answers the open dialog: writes the response pi is blocked on, then closes the card.
pub fn answer(state: &mut State, answer: Answer, tx: &mut Tx) {
    let Some((id, reply)) = take_answer(state, answer) else {
        return;
    };
    if let Some(supervisor) = state.supervisor.as_mut() {
        supervisor.reply_ui(&id, reply.wire());
    }
    // A surface that is going away takes no travel.
    tx.instant();
    state.touch_chrome();
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_protocol::ui::UiRequest;
    use serde_json::json;

    fn request(value: serde_json::Value) -> UiRequest {
        UiRequest::from_value(&value).expect("a routable request")
    }

    #[test]
    fn a_confirmation_fits_its_content_at_the_normal_size() {
        let r = request(json!({
            "type":"extension_ui_request","id":"u1","method":"confirm",
            "title":"Allow running tests?","message":"This runs `cargo test`."
        }));
        assert_eq!(size(&r), (DialogSize::Normal, Fit::Content));
        assert!(matches!(kind(&r), DialogKind::Form));
    }

    #[test]
    fn a_marked_select_parses_as_a_structured_permission_request() {
        let r = request(json!({
            "type":"extension_ui_request","id":"p1","method":"select",
            "title": format!("允许写入文件？\npi-rune:permission:v1\n{}", json!({
                "kind":"file","tool":"write","workspace":"/ws","path":"/etc/passwd",
                "outside":true,"sensitive":true
            })),
            "options":["允许一次","本次会话允许","总是允许","拒绝"]
        }));
        let ask = PermissionAsk::parse(&r).expect("structured permission");
        assert_eq!(ask.kind, PermissionKind::File);
        assert_eq!(ask.question, "允许写入文件？");
        assert_eq!(ask.tool, "write");
        assert_eq!(ask.workspace.as_deref(), Some("/ws"));
        assert_eq!(ask.detail, "/etc/passwd");
        assert!(ask.outside && ask.sensitive);
        assert_eq!(ask.option_for_slot(0), 3, "slot 0 is Deny, the safe default");
        assert_eq!(ask.option_for_slot(1), 2, "slot 1 is Always allow");
        assert_eq!(ask.option_for_slot(3), 0, "slot 3 is Allow once");
        let plain = request(json!({
            "type":"extension_ui_request","id":"p2","method":"select",
            "title":"Pick one","options":["A","B"]
        }));
        assert!(PermissionAsk::parse(&plain).is_none());
    }

    #[test]
    fn file_references_are_recognised_without_touching_urls_or_flags() {
        let src = "cargo run --manifest-path apps/desktop/Cargo.toml; cat ./src/main.rs:12:4 /etc/passwd https://example.com/a.rs --out=/tmp/log.txt";
        let ranges = file_reference_ranges(src);
        let texts: Vec<&str> = ranges.iter().map(|r| &src[r.clone()]).collect();
        assert!(texts.contains(&"apps/desktop/Cargo.toml"), "{texts:?}");
        assert!(texts.contains(&"./src/main.rs:12:4"), "{texts:?}");
        assert!(texts.contains(&"/etc/passwd"), "{texts:?}");
        assert!(texts.contains(&"/tmp/log.txt"), "{texts:?}");
        assert!(!texts.iter().any(|text| text.contains("https://")));
        assert!(!texts.contains(&"--manifest-path"));
    }

    #[test]
    fn code_highlighting_uses_syntax_theme_and_marks_file_refs() {
        let pal = crate::view::palette();
        let src = "cargo test --workspace; cat apps/desktop/src/dialog.rs";
        let refs = file_reference_ranges(src);
        assert_eq!(refs.len(), 1);
        let spans = highlighted_code_spans(&pal, "bash", src, &refs);
        assert!(spans.len() > 2, "syntax tokens should be coloured: {spans:?}");
        let path = &src[refs[0].clone()];
        assert_eq!(path, "apps/desktop/src/dialog.rs");
        let target = refs[0].clone();
        let path_span = spans
            .iter()
            .find(|span| span.start as usize <= target.start && span.end as usize >= target.end)
            .expect("file reference span");
        assert_eq!(path_span.color, Some(pal.v2.text_code_path));
        assert_eq!(path_span.bg, None, "file references use ink, not a selected-looking block");
        let json_src = "{\n  \"path\": \"/etc/passwd\"\n}";
        let json_spans = highlighted_code_spans(&pal, "json", json_src, &file_reference_ranges(json_src));
        assert!(json_spans.len() > 2);
    }

    #[test]
    fn a_select_takes_the_large_list_card() {
        let r = request(json!({
            "type":"extension_ui_request","id":"u2","method":"select",
            "title":"Pick one","options":["a","b"]
        }));
        assert_eq!(size(&r), (DialogSize::Large, Fit::Fixed));
        assert!(matches!(kind(&r), DialogKind::List));
    }

    fn rich_request(kind: &str, allow_input: bool) -> UiRequest {
        let payload = json!({
            "kind": kind,
            "question": "采用哪种实施方式？",
            "note": "选择之后我会按这个方案推进。",
            "options": ["A — 快速开始", "B — 平衡推进", {"label":"C","description":"稳妥实施"}],
            "allow_input": allow_input,
            "input_label": "补充说明"
        });
        request(json!({
            "type":"extension_ui_request","id":"r1","method":"editor",
            "title":"pi:ui:v1","prefill":payload.to_string()
        }))
    }

    #[test]
    fn a_rich_question_is_unpacked_from_an_editor() {
        let rich = RichAsk::parse(&rich_request("multi", true)).expect("the convention");
        assert_eq!(rich.kind, RichKind::Multi);
        assert!(rich.allow_input);
        assert_eq!(rich.options.len(), 3);
        assert_eq!(rich.options[0].label, "A");
        assert_eq!(rich.options[0].description, "快速开始");
        assert_eq!(rich.options[2].description, "稳妥实施", "object options carry a description");
        assert_eq!(rich.input_label, "补充说明");
        assert!(docked(&rich_request("multi", true)), "a rich question docks");
    }

    #[test]
    fn an_ordinary_editor_is_not_the_convention() {
        let plain = request(json!({
            "type":"extension_ui_request","id":"e1","method":"editor","title":"Edit notes","prefill":"x"
        }));
        assert!(RichAsk::parse(&plain).is_none());
        assert!(!docked(&plain), "a plain editor keeps the modal");
    }

    #[test]
    fn single_replaces_the_choice_and_multi_toggles_it() {
        let mut rich = RichAsk::parse(&rich_request("single", false)).expect("the convention");
        rich.toggle(0);
        rich.toggle(2);
        assert_eq!(rich.selected, vec![2], "single keeps one");

        let mut rich = RichAsk::parse(&rich_request("multi", false)).expect("the convention");
        rich.toggle(0);
        rich.toggle(2);
        rich.toggle(2);
        assert_eq!(rich.selected, vec![0], "multi toggles");
    }

    #[test]
    fn the_answer_carries_the_ticks_and_the_field_as_json() {
        let mut rich = RichAsk::parse(&rich_request("multi", true)).expect("the convention");
        rich.toggle(0);
        rich.toggle(2);
        let value: serde_json::Value = serde_json::from_str(&rich.answer("  补充一点 ")).expect("json");
        assert_eq!(value["kind"], json!("multi"));
        assert_eq!(value["selected"], json!(["A", "C"]));
        assert_eq!(value["text"], json!("补充一点"), "the field is trimmed");
        // Continue sends nothing until something is ticked — or typed, when the question offers
        // a field. Without `allow_input` there is no field to type into.
        let empty = RichAsk::parse(&rich_request("multi", false)).expect("the convention");
        assert!(!empty.ready(""));
        assert!(!empty.ready("只说一句"), "no field is offered here");
        let with_field = RichAsk::parse(&rich_request("multi", true)).expect("the convention");
        assert!(with_field.ready("只说一句"));
    }

    #[test]
    fn an_option_splits_into_a_label_and_its_description() {
        assert_eq!(
            split_option("A — 方案 A：快速开始，优先验证核心流程。"),
            ("A".to_owned(), "方案 A：快速开始，优先验证核心流程。".to_owned())
        );
        assert_eq!(split_option("main"), ("main".to_owned(), String::new()));
        // A path's slash is not a separator.
        assert_eq!(split_option("fix/jitter"), ("fix/jitter".to_owned(), String::new()));
    }

    #[test]
    fn the_other_row_is_recognised_in_every_shape_a_model_writes() {
        for option in [
            "Other…",
            "Other...",
            "Other — type your own",
            "Custom…",
            "其他",
            "自定义 — 我来说明",
        ] {
            assert!(is_other(option), "{option} should offer typing");
        }
        for option in ["main", "A — 方案 A", "fix/jitter", "Otherwise"] {
            assert!(!is_other(option), "{option} is a normal choice");
        }
    }

    #[test]
    fn taking_other_switches_the_dock_to_a_field() {
        let mut state = State::default();
        state.dialog = Some(crate::state::Dialog {
            request: request(json!({
                "type":"extension_ui_request","id":"u9","method":"select",
                "title":"Pick","options":["A","Other…"]
            })),
            answer: rune::TextEdit::default(),
            typing: false,
            rich: None,
        });
        // The row is the last option; the dock turns into a field without answering.
        start_typing(&mut state);
        let dialog = state.dialog.as_ref().expect("still open");
        assert!(dialog.typing);

        state.dialog.as_mut().expect("open").answer = rune::TextEdit::new("我想选 D");
        let (id, reply) = take_answer(&mut state, Answer::Value).expect("an answer");
        assert_eq!(id, "u9");
        assert_eq!(reply, Reply::Value("我想选 D".into()));
    }

    #[test]
    fn the_typed_text_reaches_the_extension_through_the_wire_reply() {
        // The chain the user asked about: the field → the dock's answer JSON → pi's
        // `extension_ui_response` → the extension's tool result → the model's context.
        let mut state = State::default();
        state.dialog = Some(crate::state::Dialog {
            request: request(json!({
                "type":"extension_ui_request","id":"wire-1","method":"editor","title":"pi:ui:v1",
                "prefill": json!({
                    "kind":"single",
                    "question":"接下来你想让我重点讲解哪一类内容？",
                    "options":["项目代码与架构梳理","报错原因与调试思路"],
                    "allow_input":true,
                    "input_label":"也可以直接输入具体的问题"
                }).to_string()
            })),
            answer: rune::TextEdit::new("test test 1"),
            typing: false,
            rich: None,
        });
        let rich = RichAsk::parse(&state.dialog.as_ref().expect("open").request).expect("convention");
        state.dialog.as_mut().expect("open").rich = Some(rich);

        let (id, reply) = take_answer(&mut state, Answer::Submit).expect("an answer");
        assert_eq!(id, "wire-1");
        let Reply::Value(json) = reply else { panic!("expected a value reply") };
        let value: serde_json::Value = serde_json::from_str(&json).expect("json");
        assert_eq!(value["text"], json!("test test 1"), "the field is what pi receives");
        assert_eq!(value["selected"], json!([]), "nothing was ticked");
    }

    #[test]
    fn back_returns_to_the_list_without_answering() {
        let mut state = State::default();
        state.dialog = Some(crate::state::Dialog {
            request: request(json!({
                "type":"extension_ui_request","id":"u10","method":"select","title":"Pick","options":["A"]
            })),
            answer: rune::TextEdit::default(),
            typing: true,
            rich: None,
        });
        assert!(take_answer(&mut state, Answer::Back).is_none());
        let dialog = state.dialog.as_ref().expect("the list is back");
        assert!(!dialog.typing);
    }

    #[test]
    fn a_confirmation_answers_yes_or_no() {
        let mut state = State::default();
        state.dialog = Some(crate::state::Dialog {
            request: request(json!({
                "type":"extension_ui_request","id":"u1","method":"confirm","title":"Sure?","message":""
            })),
            answer: rune::TextEdit::default(),
            typing: false,
            rich: None,
        });
        let (id, reply) = take_answer(&mut state, Answer::Confirmed(true)).expect("an open dialog");
        assert_eq!(id, "u1");
        assert_eq!(reply, Reply::Confirmed(true));
        assert!(state.dialog.is_none(), "the card must close");
    }

    #[test]
    fn a_select_answers_with_the_chosen_label_by_value() {
        let mut state = State::default();
        state.dialog = Some(crate::state::Dialog {
            request: request(json!({
                "type":"extension_ui_request","id":"u2","method":"select",
                "title":"Pick","options":["main","feat/dialog"]
            })),
            answer: rune::TextEdit::default(),
            typing: false,
            rich: None,
        });
        let (_, reply) = take_answer(&mut state, Answer::Option(1)).expect("an open dialog");
        assert_eq!(reply, Reply::Value("feat/dialog".into()));
    }

    #[test]
    fn a_stale_select_index_answers_cancelled_not_nothing() {
        let mut state = State::default();
        state.dialog = Some(crate::state::Dialog {
            request: request(json!({
                "type":"extension_ui_request","id":"u2","method":"select","title":"Pick","options":["a"]
            })),
            answer: rune::TextEdit::default(),
            typing: false,
            rich: None,
        });
        let (_, reply) = take_answer(&mut state, Answer::Option(9)).expect("an open dialog");
        assert_eq!(reply, Reply::Cancelled);
    }

    #[test]
    fn an_input_answers_with_its_field_text() {
        let mut state = State::default();
        state.dialog = Some(crate::state::Dialog {
            request: request(json!({
                "type":"extension_ui_request","id":"u3","method":"input","title":"Name"
            })),
            answer: rune::TextEdit::new("feat/dialog"),
            typing: false,
            rich: None,
        });
        let (_, reply) = take_answer(&mut state, Answer::Value).expect("an open dialog");
        assert_eq!(reply, Reply::Value("feat/dialog".into()));
    }

    #[test]
    fn an_editor_gets_the_tall_card() {
        let r = request(json!({
            "type":"extension_ui_request","id":"u3","method":"editor","title":"Edit","prefill":"x"
        }));
        assert_eq!(size(&r), (DialogSize::Tall, Fit::Content));
    }
}
