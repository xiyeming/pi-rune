//! Native `ui.*` controls for PsychoScript plugins, registered on the VM's `@rune/ui`
//! module (and therefore also on `@opencode/ui`, which aliases it during `setup`).
//! Props mirror OpenCode's `contract.json` (`UiButtonProps`, `UiSwitchProps`, …);
//! JS callbacks (`onPress`, `onChange`) are wired through `NodeArgs::on_press*` so
//! presses run inside the VM's normal write/task cycle.

use opencode_ui::palette::{kit, pal};
use std::cell::RefCell;
use std::collections::HashMap;
use opencode_ui::style::{field, UI_MED};
use opencode_ui::widgets::{self, BODY, LABEL};
use rune::{row, text, El, Icon};
use rune_kit::{ButtonVariant, ControlSize};
use rune_psychoscript::{Data, HostNode, NodeArgs};
use rune_theme_opencode::icons;

pub fn all() -> Vec<HostNode> {
    vec![
        HostNode::new("button", build_button).props(is_button_prop),
        HostNode::new("iconButton", build_icon_button)
            .props(|k| matches!(k, "icon" | "variant" | "size" | "disabled" | "pressed" | "active" | "onPress" | "label" | "title")),
        HostNode::new("switch", build_switch)
            .props(|k| matches!(k, "checked" | "disabled" | "onChange" | "label")),
        HostNode::new("badge", build_badge)
            .props(|k| matches!(k, "text" | "tone" | "variant" | "color")),
        HostNode::new("table", build_table)
            .props(|k| matches!(k, "columns" | "rows" | "onRowPress" | "replyField" | "striped" | "compact")),
        HostNode::new("progress", build_progress)
            .props(|k| matches!(k, "value" | "max" | "label" | "tone" | "color" | "showValue")),
        HostNode::new("checkbox", build_checkbox)
            .props(|k| matches!(k, "checked" | "disabled" | "label" | "onChange")),
        HostNode::new("textInput", build_text_input)
            .props(|k| matches!(k, "id" | "name" | "value" | "placeholder" | "label" | "disabled" | "onChange" | "onSubmit" | "sendOnSubmit")),
        HostNode::new("tabs", build_tabs)
            .props(|k| matches!(k, "tabs" | "active" | "onChange")),
    ]
}

thread_local! {
    /// Initial `ui.textInput` buffers registered during VM render; synced into `State` by `sync_input_edits`.
    static INPUT_INITS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

/// Drains pending `ui.textInput` buffers into `State` so `.on_edit_opt` has owned `TextEdit` slots.
/// Runs on every `pi::poll` tick; returns true when a buffer changed (triggers next render).
pub fn sync_input_edits(state: &mut crate::state::State) -> bool {
    INPUT_INITS.with(|q| {
        let mut q = q.borrow_mut();
        if q.is_empty() {
            return false;
        }
        let mut changed = false;
        for (key, value) in q.drain() {
            if state.plugin_inputs.len() > 512 && !state.plugin_inputs.contains_key(&key) {
                continue;
            }
            match state.plugin_inputs.get_mut(&key) {
                None => {
                    state.plugin_inputs.insert(key, rune::TextEdit::new(value));
                    changed = true;
                }
                Some(edit) if !edit.focused && edit.text != value => {
                    edit.text = value;
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    })
}

/// Opt-in message sent to the current session when a user really clicks a button carrying
/// `reply` / `sendToSession` / `sendMessage` (string, or `true` to send the button label).
/// Never invocable by plugin code in the background: it rides on `El::chain_on_press`.
fn reply_message(a: &NodeArgs) -> Option<String> {
    for key in ["reply", "sendToSession", "sendMessage"] {
        match a.data(key) {
            Some(Data::String(s)) if !s.trim().is_empty() => return Some(s),
            Some(Data::Bool(true)) => {
                let fallback = a
                    .string("text")
                    .or_else(|| a.string("label"))
                    .or_else(|| a.content())
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                if !fallback.is_empty() {
                    return Some(fallback);
                }
            }
            _ => {}
        }
    }
    None
}

fn attach_session_reply(el: El, reply: Option<String>) -> El {
    match reply {
        Some(message) => el.chain_on_press(move |s: &mut crate::state::State, _tx: &mut rune::Tx| {
            let _ = crate::pi::send_prompt_text(s, message.clone());
        }),
        None => el,
    }
}

fn data_display(d: &Data) -> String {
    match d {
        Data::Nil => String::new(),
        Data::Bool(b) => b.to_string(),
        Data::Integer(n) => n.to_string(),
        Data::Number(n) => {
            if n.fract() == 0.0 { format!("{n:.0}") } else { format!("{n:.2}") }
        }
        Data::String(s) => s.clone(),
        Data::Bytes(_) => "[bytes]".into(),
        Data::List(items) => items.iter().map(data_display).collect::<Vec<_>>().join(", "),
        Data::Map(_) => "[object]".into(),
    }
}

#[derive(Clone)]
struct ColSpec {
    key: String,
    label: String,
    width: Option<f32>,
}

fn col_specs(a: &NodeArgs, rows: &[Data]) -> Vec<ColSpec> {
    let mut out = Vec::new();
    if let Some(Data::List(cols)) = a.data("columns") {
        for c in &cols {
            match c {
                Data::String(s) => out.push(ColSpec { key: s.clone(), label: s.clone(), width: None }),
                Data::Map(m) => {
                    let label = m.get("label").and_then(Data::as_str).or_else(|| m.get("key").and_then(Data::as_str)).unwrap_or("").to_owned();
                    let key = m.get("key").and_then(Data::as_str).unwrap_or(&label).to_owned();
                    let width = m.get("width").and_then(Data::as_f64).map(|w| (w as f32).clamp(32.0, 1200.0));
                    if !label.is_empty() || !key.is_empty() {
                        out.push(ColSpec { key, label, width });
                    }
                }
                _ => {}
            }
        }
    }
    if out.is_empty()
        && let Some(Data::Map(m)) = rows.first() {
            for (k, _) in m.iter().filter(|(k, _)| !k.starts_with('_') && k.as_str() != "reply") {
                out.push(ColSpec { key: k.clone(), label: k.clone(), width: None });
            }
        }
    out
}

fn build_table(a: &mut NodeArgs) -> Result<El, String> {
    let pal = *pal(a.dark());
    let compact = a.flag("compact");
    let striped = match a.data("striped") {
        Some(Data::Bool(b)) => b,
        _ => true,
    };
    let rows: Vec<Data> = match a.data("rows") {
        Some(Data::List(items)) => items.into_iter().take(200).collect(),
        _ => Vec::new(),
    };
    let cols = col_specs(a, &rows);
    let reply_field = a.string("replyField").unwrap_or("reply").to_owned();
    let row_press = a.press_later("onRowPress");

    let mut root = rune::col().w_full().radius(8.0).border(1.0, pal.border).clip_rounded(8.0);
    if !cols.is_empty() {
        let mut head = rune::row().w_full().min_h(28.0).fill(pal.layer2);
        for col in &cols {
            let cell = rune::row().px(8.0).center_y().child(text(&col.label).font(LABEL).color(pal.muted));
            head = head.child(if let Some(w) = col.width { cell.w(w) } else { cell.grow(1.0).w(0.0) });
        }
        root = root.child(head);
    }

    for (idx, row_data) in rows.iter().enumerate() {
        let mut r = rune::row().w_full().min_h(if compact { 26.0 } else { 32.0 });
        if striped && idx % 2 == 1 {
            r = r.fill(pal.layer2.alpha(0.45));
        }
        if !cols.is_empty() {
            for col in &cols {
                let val = match row_data {
                    Data::Map(m) => m.get(&col.key).map(data_display).unwrap_or_default(),
                    Data::List(items) => {
                        let ci = cols.iter().position(|c| c.key == col.key).unwrap_or(0);
                        items.get(ci).map(data_display).unwrap_or_default()
                    }
                    _ => String::new(),
                };
                let cell = rune::row().px(8.0).center_y().child(text(val).font(LABEL).color(pal.text));
                r = r.child(if let Some(w) = col.width { cell.w(w) } else { cell.grow(1.0).w(0.0) });
            }
        }
        let is_clickable = row_press.is_some() || matches!(row_data.get(&reply_field), Data::String(s) if !s.trim().is_empty());
        if is_clickable {
            r = r.role("button").hover(pal.hover);
        }
        if let Some(p) = &row_press {
            let fields = vec![("index", Data::Integer(idx as i64)), ("row", row_data.clone())];
            r = p.attach(r, fields);
        }
        let reply = match row_data.get(&reply_field) {
            Data::String(s) if !s.trim().is_empty() => Some(s.clone()),
            _ => None,
        };
        r = attach_session_reply(r, reply);
        root = root.child(r);
    }
    Ok(root)
}

fn build_progress(a: &mut NodeArgs) -> Result<El, String> {
    let pal = *pal(a.dark());
    let value = a.number("value").unwrap_or(0.0).max(0.0);
    let max = a.number("max").unwrap_or(100.0).max(0.001);
    let ratio = ((value / max) as f32).clamp(0.0, 1.0);
    let show_value = match a.data("showValue") {
        Some(Data::Bool(b)) => b,
        _ => true,
    };
    let ink = a.color("color").unwrap_or_else(|| match a.string("tone") {
        Some("success") => pal.success,
        Some("warning") => pal.warning,
        Some("danger") | Some("error") => pal.danger,
        Some("muted") | Some("neutral") => pal.muted,
        _ => pal.accent,
    });

    let mut bar_track = rune::row().w_full().h(6.0).radius(3.0).fill(pal.layer2).clip_rounded(3.0);
    if ratio >= 1.0 {
        bar_track = bar_track.child(rune::row().w_full().h_full().fill(ink));
    } else if ratio > 0.0 {
        bar_track = bar_track
            .child(rune::row().w(0.0).h_full().fill(ink).grow(ratio))
            .child(rune::row().w(0.0).h_full().grow(1.0 - ratio));
    }

    let label = a.string("label").filter(|s| !s.is_empty());
    let mut out = rune::col().w_full().gap(4.0);
    if label.is_some() || show_value {
        let mut top = rune::row().w_full().center_y().gap(8.0);
        if let Some(l) = label {
            top = top.child(text(l).font(LABEL).color(pal.muted));
        }
        if show_value {
            top = top.child(rune::row().grow(1.0).w(0.0).child(rune::text(""))).child(
                text(format!("{:.0}%", ratio as f64 * 100.0)).font(LABEL).color(pal.text),
            );
        }
        out = out.child(top);
    }
    Ok(out.child(bar_track))
}

fn build_checkbox(a: &mut NodeArgs) -> Result<El, String> {
    let pal = *pal(a.dark());
    let checked = a.flag("checked");
    let disabled = a.flag("disabled");
    let mut box_el = rune::row()
        .size(18.0, 18.0)
        .center()
        .radius(4.0)
        .border(1.0, if checked { pal.accent } else { pal.border });
    if checked {
        box_el = box_el.fill(pal.accent.alpha(0.18)).child(text("✓").font(UI_MED).color(pal.accent));
    }
    let mut row_el = rune::row().center_y().gap(8.0).min_h(24.0).child(box_el);
    if let Some(label) = a.string("label").filter(|s| !s.is_empty()) {
        row_el = row_el.child(text(label).font(LABEL).color(pal.text));
    }
    Ok(if disabled {
        row_el.layer_opacity(0.5)
    } else {
        a.on_press_with(row_el, "onChange", vec![("checked", Data::Bool(!checked))])
    })
}

fn build_text_input(a: &mut NodeArgs) -> Result<El, String> {
    let pal = *pal(a.dark());
    let value = a.string("value").unwrap_or("").to_owned();
    let key = a
        .string("id")
        .or_else(|| a.string("name"))
        .or_else(|| a.string("label"))
        .unwrap_or("default")
        .to_owned();
    INPUT_INITS.with(|q| q.borrow_mut().insert(key.clone(), value.clone()));

    let placeholder = a.string("placeholder").unwrap_or("").to_owned();
    let disabled = a.flag("disabled");
    let change_press = a.press_later("onChange");
    let submit_press = a.press_later("onSubmit");
    let send_on_submit = a.flag("sendOnSubmit");

    let edit_snap = rune::TextEdit::new(value);
    let k_edit = key.clone();
    let k_change = key.clone();
    let k_submit = key;
    let mut input = field(&edit_snap, BODY)
        .key(format!("ui-input-{k_submit}"))
        .w_full()
        .min_h(28.0)
        .color(pal.text)
        .caret(pal.text, pal.selection)
        .placeholder(placeholder, pal.faint)
        .on_edit_opt(move |s: &mut crate::state::State| s.plugin_inputs.get_mut(&k_edit));
    if !disabled {
        input = input
            .on_input_change(move |s: &mut crate::state::State, tx: &mut rune::Tx| {
                if let Some(p) = &change_press {
                    let v = s.plugin_inputs.get(&k_change).map(|t| t.text.clone()).unwrap_or_default();
                    p.run(s, tx, vec![("value", Data::String(v.clone())), ("text", Data::String(v))]);
                }
            })
            .on_submit(move |s: &mut crate::state::State, tx: &mut rune::Tx| {
                let v = s.plugin_inputs.get(&k_submit).map(|t| t.text.clone()).unwrap_or_default();
                if let Some(p) = &submit_press {
                    p.run(s, tx, vec![("value", Data::String(v.clone())), ("text", Data::String(v.clone()))]);
                }
                if send_on_submit && !v.trim().is_empty() {
                    let _ = crate::pi::send_prompt_text(s, v);
                }
            });
    }
    let mut out = rune::col().w_full().gap(4.0);
    if let Some(label) = a.string("label").filter(|s| !s.is_empty()) {
        out = out.child(text(label).font(LABEL).color(pal.muted));
    }
    let mut framed = rune::row()
        .w_full()
        .radius(6.0)
        .border(1.0, pal.border)
        .fill(pal.bg_base)
        .padding(4.0)
        .child(input);
    if disabled {
        framed = framed.layer_opacity(0.55);
    }
    Ok(out.child(framed))
}

fn build_tabs(a: &mut NodeArgs) -> Result<El, String> {
    let pal = *pal(a.dark());
    let items: Vec<(String, String)> = match a.data("tabs") {
        Some(Data::List(list)) => list
            .iter()
            .filter_map(|d| match d {
                Data::String(s) => Some((s.clone(), s.clone())),
                Data::Map(m) => {
                    let label = m.get("label").and_then(Data::as_str).unwrap_or("").to_owned();
                    let value = m.get("value").and_then(Data::as_str).unwrap_or(&label).to_owned();
                    if value.is_empty() { None } else { Some((value, label)) }
                }
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let active_idx = match a.data("active") {
        Some(Data::String(s)) => items.iter().position(|(v, l)| v == &s || l == &s).unwrap_or(0),
        Some(Data::Integer(i)) => (i.max(0) as usize).min(items.len().saturating_sub(1)),
        _ => 0,
    };
    let press = a.press_later("onChange").or_else(|| a.press_later("onPress"));
    let mut bar = rune::row().gap(4.0).padding(3.0).radius(7.0).fill(pal.layer2);
    for (i, (value, label)) in items.iter().enumerate() {
        let selected = i == active_idx;
        let mut tab = rune::row()
            .px(10.0)
            .min_h(26.0)
            .center_y()
            .radius(5.0)
            .child(text(label).font(LABEL).color(if selected { pal.text } else { pal.muted }));
        if selected {
            tab = tab.fill(pal.bg_base);
        } else {
            tab = tab.hover(pal.hover);
        }
        if let Some(p) = &press {
            let fields = vec![
                ("index", Data::Integer(i as i64)),
                ("value", Data::String(value.clone())),
                ("label", Data::String(label.clone())),
            ];
            tab = p.attach(tab, fields);
        }
        bar = bar.child(tab);
    }
    Ok(bar)
}

fn is_button_prop(k: &str) -> bool {
    matches!(
        k,
        "text"
            | "icon"
            | "variant"
            | "size"
            | "disabled"
            | "loading"
            | "pressed"
            | "onPress"
            | "children"
            | "reply"
            | "sendToSession"
            | "sendMessage"
    )
}

fn button_variant(name: Option<&str>) -> ButtonVariant {
    match name {
        Some("contrast") => ButtonVariant::Contrast,
        Some("primary" | "submit") => ButtonVariant::Submit,
        Some("ghost") => ButtonVariant::Ghost,
        Some("ghost-muted") => ButtonVariant::GhostMuted,
        Some("outline") => ButtonVariant::Outline,
        Some("danger") => ButtonVariant::Danger,
        _ => ButtonVariant::Neutral,
    }
}

fn named_icon(name: &str) -> Option<&'static Icon> {
    Some(match name {
        "plus" | "add" => &icons::PLUS,
        "check" => &icons::CHECK,
        "copy" => &icons::COPY,
        "close" | "x" => &icons::CLOSE,
        "code" => &icons::CODE,
        "eye" => &icons::EYE,
        "fork" => &icons::FORK,
        "terminal" => &icons::TERMINAL,
        "arrow-up" => &icons::ARROW_UP,
        "arrow-down" => &icons::CHEVRON_DOWN,
        "chevron-down" => &icons::CHEVRON_DOWN,
        "chevron-right" => &icons::CHEVRON_RIGHT,
        _ => return None,
    })
}

fn build_button(a: &mut NodeArgs) -> Result<El, String> {
    let pal = *pal(a.dark());
    let kit = kit(&pal);
    let words = a
        .string("text")
        .map(str::to_owned)
        .or_else(|| a.content().map(str::to_owned))
        .unwrap_or_default();
    let (disabled, loading) = (a.flag("disabled"), a.flag("loading"));
    let size = match a.string("size") {
        Some("small") => ControlSize::Small,
        Some("large") => ControlSize::Large,
        _ => ControlSize::Regular,
    };
    let variant = button_variant(a.string("variant"));
    let mut b = widgets::button(words.clone(), variant)
        .control_size(size)
        .disabled(disabled || loading);
    if !loading
        && let Some(ic) = a.string("icon").and_then(named_icon)
    {
        b = b.leading(rune::icon(ic, 14.0));
    }
    if words.is_empty() && !a.children.is_empty() {
        let kids = std::mem::take(&mut a.children);
        b = b.label_with(move |_style, _ink| {
            row().gap(4.0).center_y().children(kids)
        });
    }
    let el = b.build(&kit);
    Ok(if disabled || loading {
        el.layer_opacity(if disabled { 0.6 } else { 1.0 })
    } else {
        let reply = reply_message(a);
        let el = a.on_press(el, "onPress");
        attach_session_reply(el, reply)
    })
}

fn build_icon_button(a: &mut NodeArgs) -> Result<El, String> {
    let pal = *pal(a.dark());
    let small = a.string("size") == Some("small");
    let side = if small { 24.0 } else { 28.0 };
    let disabled = a.flag("disabled");
    let active = a.flag("pressed") || a.flag("active");
    let mut el = row()
        .role("button")
        .size(side, side)
        .center()
        .radius(6.0)
        .hover(pal.hover)
        .press(pal.pressed);
    if active {
        el = el.fill(pal.pressed);
    }
    let ink = a.color("color").unwrap_or(if active { pal.text } else { pal.icon_muted });
    if let Some(ic) = a.string("icon").and_then(named_icon) {
        el = el.child(rune::icon(ic, 16.0).color(ink));
    } else {
        let label = a
            .string("icon")
            .map(str::to_owned)
            .or_else(|| a.content().map(str::to_owned))
            .unwrap_or_else(|| "•".into());
        el = el.child(text(label).font(UI_MED).color(ink));
    }
    if let Some(tip) = a.string("title") {
        el = el.help(tip);
    }
    Ok(if disabled {
        el.layer_opacity(0.5)
    } else {
        a.on_press(el, "onPress")
    })
}

fn build_switch(a: &mut NodeArgs) -> Result<El, String> {
    let pal = *pal(a.dark());
    let kit = kit(&pal);
    let checked = a.flag("checked");
    let disabled = a.flag("disabled");
    let a11y_label = a
        .string("label")
        .map(str::to_owned)
        .or_else(|| a.content().map(str::to_owned))
        .unwrap_or_else(|| "Switch".to_owned());
    let sw = rune_kit::Switch::new(checked).label(a11y_label).hide_label().build(&kit);
    let mut row_el = row().center_y().min_h(20.0).child(sw);
    if let Some(label) = a.string("label").filter(|s| !s.is_empty()) {
        row_el = row_el.gap(8.0).child(text(label).font(LABEL).color(pal.text));
    }
    Ok(if disabled {
        row_el.layer_opacity(0.5)
    } else {
        a.on_press_with(
            row_el,
            "onChange",
            vec![("checked", Data::Bool(!checked))],
        )
    })
}

fn build_badge(a: &mut NodeArgs) -> Result<El, String> {
    let pal = *pal(a.dark());
    let words = a
        .string("text")
        .map(str::to_owned)
        .or_else(|| a.content().map(str::to_owned))
        .unwrap_or_default();
    let tone = a
        .string("tone")
        .or_else(|| a.string("variant"))
        .unwrap_or("accent");
    let ink = match tone {
        "success" => pal.success,
        "warning" => pal.warning,
        "danger" | "error" => pal.danger,
        "neutral" | "muted" => pal.muted,
        "info" => pal.info,
        _ => pal.accent,
    };
    let badge = row()
        .px(6.0)
        .min_h(20.0)
        .center_y()
        .radius(5.0)
        .fill(pal.layer2)
        .child(text(words).font(LABEL).color(ink));
    Ok(a.on_press(badge, "onPress"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_display_formats_cells_cleanly() {
        assert_eq!(data_display(&Data::Integer(42)), "42");
        assert_eq!(data_display(&Data::Number(2.0)), "2");
        assert_eq!(data_display(&Data::String("ok".into())), "ok");
        assert_eq!(data_display(&Data::Bool(true)), "true");
    }
}
