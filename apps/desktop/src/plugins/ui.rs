//! Declarative JSON UI tree → Rune El for plugin panels.

use opencode_ui::palette::Pal;
use opencode_ui::style::{CODE, UI};
use opencode_ui::widgets::{BODY, LABEL, button};
use rune::{El, TextEdit, Tx, col, el, row, text};
use serde_json::Value;

use crate::state::State;

fn tone(p: &Pal, name: &str) -> rune::Color {
    match name {
        "muted" => p.muted,
        "faint" => p.faint,
        "accent" => p.accent,
        "danger" => p.danger,
        "success" => p.success,
        "warning" => p.warning,
        "info" => p.info,
        _ => p.text,
    }
}

/// Initial input/switches/select values from a tree (preserving keys when re-rendering).
pub fn collect_fields(
    node: &Value,
    forms: &mut std::collections::BTreeMap<String, TextEdit>,
    bools: &mut std::collections::BTreeMap<String, bool>,
    strings: &mut std::collections::BTreeMap<String, String>,
) {
    match node.get("type").and_then(Value::as_str) {
        Some("input") => {
            if let Some(key) = node.get("key").and_then(Value::as_str)
                && !forms.contains_key(key)
            {
                let initial = node.get("value").and_then(Value::as_str).unwrap_or("");
                forms.insert(key.to_owned(), TextEdit::new(initial));
            }
        }
        Some("switch") => {
            if let Some(key) = node.get("key").and_then(Value::as_str)
                && !bools.contains_key(key)
            {
                bools.insert(key.to_owned(), node.get("checked").and_then(Value::as_bool).unwrap_or(false));
            }
        }
        Some("select") => {
            if let Some(key) = node.get("key").and_then(Value::as_str)
                && !strings.contains_key(key)
            {
                let initial = node
                    .get("value")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        node.get("options")
                            .and_then(Value::as_array)
                            .and_then(|opts| opts.first())
                            .and_then(|o| o.get("value"))
                            .and_then(Value::as_str)
                    })
                    .unwrap_or("")
                    .to_owned();
                strings.insert(key.to_owned(), initial);
            }
        }
        _ => {}
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            collect_fields(child, forms, bools, strings);
        }
    }
}

pub fn render(state: &State, p: &Pal, panel_key: &str, node: &Value, depth: usize) -> Option<El> {
    if depth > 32 {
        return None;
    }
    let kind = node.get("type").and_then(Value::as_str)?;
    let pad = node.get("padding").and_then(Value::as_f64).unwrap_or(0.0) as f32;
    let gap = node.get("gap").and_then(Value::as_f64).unwrap_or(0.0) as f32;
    match kind {
        "col" => {
            let mut el = col().w_full().gap(gap);
            if pad > 0.0 {
                el = el.padding(pad);
            }
            let children = node.get("children").and_then(Value::as_array).cloned().unwrap_or_default();
            for (index, child) in children.iter().take(500).enumerate() {
                if let Some(rendered) = render(state, p, panel_key, child, depth + 1) {
                    el = el.child(rendered.key(format!("node-{index}")));
                }
            }
            Some(el)
        }
        "row" => {
            let mut el = row().w_full().gap(gap).center_y();
            if pad > 0.0 {
                el = el.padding(pad);
            }
            let children = node.get("children").and_then(Value::as_array).cloned().unwrap_or_default();
            for (index, child) in children.iter().take(500).enumerate() {
                if let Some(rendered) = render(state, p, panel_key, child, depth + 1) {
                    el = el.child(rendered.key(format!("node-{index}")));
                }
            }
            Some(el)
        }
        "text" => {
            let content = node.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
            let mut body = text(content).font(if node.get("mono").and_then(Value::as_bool).unwrap_or(false) { CODE } else { UI })
                .color(tone(p, node.get("tone").and_then(Value::as_str).unwrap_or("text")))
                .wrap()
                .w_full();
            if let Some(max_lines) = node.get("maxLines").and_then(Value::as_u64) {
                body = body.max_lines(max_lines as usize);
            }
            Some(body)
        }
        "button" => {
            let label = node.get("label").and_then(Value::as_str).unwrap_or("").to_owned();
            let action = node.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
            let enabled = node.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let variant = match node.get("variant").and_then(Value::as_str).unwrap_or("ghost") {
                "contrast" => rune_kit::ButtonVariant::Contrast,
                "danger" => rune_kit::ButtonVariant::Danger,
                "neutral" => rune_kit::ButtonVariant::Neutral,
                _ => rune_kit::ButtonVariant::Ghost,
            };
            let key = panel_key.to_owned();
            let mut control = button(label, variant)
                .on_press(move |s: &mut State, _tx: &mut Tx| {
                    if enabled {
                        super::send_action(s, &key, &action, None, None);
                    }
                })
                .build(&opencode_ui::palette::kit(p));
            if !enabled {
                control = control.opacity(0.45);
            }
            Some(control)
        }
        "input" => {
            let key = node.get("key").and_then(Value::as_str).unwrap_or("").to_owned();
            let panel = panel_key.to_owned();
            let key_for_edit = key.clone();
            let form = state
                .plugins
                .panels
                .get(panel_key)
                .and_then(|ps| ps.forms.get(&key));
            let fallback = TextEdit::new(
                node.get("value").and_then(Value::as_str).unwrap_or(""),
            );
            let edit = form.unwrap_or(&fallback);
            let multiline = node.get("multiline").and_then(Value::as_bool).unwrap_or(false);
            let placeholder = node.get("placeholder").and_then(Value::as_str).unwrap_or("").to_owned();
            let field = opencode_ui::style::field(edit, if multiline { BODY } else { UI })
                .key(format!("plugin-input-{}-{key}", panel_key.replace('/', "-")))
                .w_full()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .color(p.text)
                .caret(p.text, p.selection)
                .placeholder(placeholder, p.faint)
                .on_edit_opt(move |s: &mut State| {
                    s.plugins
                        .panels
                        .get_mut(&panel)?
                        .forms
                        .get_mut(&key_for_edit)
                });
            let field = if multiline {
                field.wrap().wrap_anywhere().return_inserts_newline(true).min_h(48.0)
            } else {
                field
            };
            Some(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .radius(6.0)
                    .fill(p.layer2.alpha(0.45))
                    .px(8.0)
                    .py(5.0)
                    .child(field),
            )
        }
        "switch" => {
            let key = node.get("key").and_then(Value::as_str).unwrap_or("").to_owned();
            let checked = state
                .plugins
                .panels
                .get(panel_key)
                .and_then(|ps| ps.bools.get(&key).copied())
                .unwrap_or_else(|| node.get("checked").and_then(Value::as_bool).unwrap_or(false));
            let panel = panel_key.to_owned();
            let key2 = key.clone();
            Some(
                rune_kit::Switch::new(checked)
                    .web()
                    .on_toggle(move |s: &mut State| {
                        let next = !s
                            .plugins
                            .panels
                            .get(&panel)
                            .and_then(|ps| ps.bools.get(&key2).copied())
                            .unwrap_or(false);
                        if let Some(panel_state) = s.plugins.panels.get_mut(&panel) {
                            panel_state.bools.insert(key2.clone(), next);
                        }
                        super::send_change(s, &panel, &key2, serde_json::json!(next));
                        s.touch_chrome();
                    })
                    .build(&opencode_ui::palette::kit(p))
                    .key(format!("plugin-switch-{}-{key}", panel_key.replace('/', "-"))),
            )
        }
        "select" => {
            let key = node.get("key").and_then(Value::as_str).unwrap_or("").to_owned();
            let options: Vec<(String, String)> = node
                .get("options")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|o| {
                            let value = o.get("value").and_then(Value::as_str)?.to_owned();
                            let label = o
                                .get("label")
                                .and_then(Value::as_str)
                                .unwrap_or(&value)
                                .to_owned();
                            Some((value, label))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let current = state
                .plugins
                .panels
                .get(panel_key)
                .and_then(|ps| ps.strings.get(&key).cloned())
                .unwrap_or_else(|| options.first().map(|(v, _)| v.clone()).unwrap_or_default());
            let label = options
                .iter()
                .find(|(value, _)| value == &current)
                .map(|(_, label)| label.clone())
                .unwrap_or_else(|| current.clone());
            let anchor = format!("plugin-select-{}-{key}", panel_key.replace('/', "-"));
            let anchor_key = anchor.clone();
            let label_for_press = label.clone();
            let panel = panel_key.to_owned();
            let key2 = key.clone();
            Some(
                row()
                    .key(anchor.clone())
                    .role("button")
                    .label(label.clone())
                    .h(28.0)
                    .px(9.0)
                    .gap(6.0)
                    .center_y()
                    .radius(6.0)
                    .fill(p.layer2.alpha(0.55))
                    .hover(p.hover.alpha(0.6))
                    .hit()
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        let mut menu = opencode_ui::popup::Menu::new(label_for_press.clone());
                        for (value, option_label) in &options {
                            menu = menu.item(
                                opencode_ui::popup::Item::new(value.clone(), option_label.clone())
                                    .checked(*value == current),
                            );
                        }
                        let panel = panel.clone();
                        let key = key2.clone();
                        opencode_ui::popup::open_drawn(
                            s,
                            menu,
                            opencode_ui::popup::PopupAnchor::Key(anchor_key.clone()),
                            tx,
                            move |s, picked, _tx| {
                                let Some(value) = picked.map(str::to_owned) else { return };
                                if let Some(panel_state) = s.plugins.panels.get_mut(&panel) {
                                    panel_state.strings.insert(key.clone(), value.clone());
                                }
                                super::send_change(s, &panel, &key, serde_json::json!(value));
                                s.touch_chrome();
                            },
                        );
                    })
                    .child(text(label).font(UI).color(p.text))
                    .child(text("▾").font(LABEL).color(p.muted)),
            )
        }
        "list" => {
            let action = node.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
            let selected = node.get("selected").and_then(Value::as_str).unwrap_or("").to_owned();
            let items = node.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut list = col().w_full().gap(2.0);
            for (index, item) in items.iter().take(200).enumerate() {
                let id = item.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                let title = item.get("title").and_then(Value::as_str).unwrap_or("").to_owned();
                let note = item.get("note").and_then(Value::as_str).unwrap_or("").to_owned();
                let on = !selected.is_empty() && selected == id;
                let panel = panel_key.to_owned();
                let action = action.clone();
                let id_for_press = id.clone();
                let mut r = row()
                    .key(format!("plugin-list-{}-{index}", panel_key.replace('/', "-")))
                    .w_full()
                    .min_h(34.0)
                    .px(8.0)
                    .py(5.0)
                    .gap(8.0)
                    .radius(6.0)
                    .center_y()
                    .fill(if on { p.row_active.alpha(0.4) } else { rune::Color::TRANSPARENT })
                    .hover(p.hover.alpha(0.4))
                    .hit()
                    .on_press(move |s: &mut State, _tx: &mut Tx| {
                        super::send_action(s, &panel, &action, Some(id_for_press.clone()), None);
                    })
                    .child(text(title).font(UI).color(p.text).grow(1.0).shrink().min_w(0.0).truncate_fade());
                if !note.is_empty() {
                    r = r.child(text(note).font(LABEL).color(p.muted));
                }
                list = list.child(r);
            }
            Some(list)
        }
        "code" => {
            let content = node.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
            Some(
                col()
                    .w_full()
                    .radius(6.0)
                    .fill(p.layer1.alpha(0.5))
                    .border(1.0, p.border)
                    .padding(8.0)
                    .child(text(content).font(CODE).color(p.text).wrap().w_full()),
            )
        }
        "progress" => {
            let value = node.get("value").and_then(Value::as_f64).unwrap_or(0.0);
            let max = node.get("max").and_then(Value::as_f64).unwrap_or(1.0).max(1.0);
            let frac = (value / max).clamp(0.0, 1.0) as f32;
            Some(
                row()
                    .w_full()
                    .h(6.0)
                    .radius(3.0)
                    .fill(p.layer2)
                    .child(el().w_frac(frac).h(6.0).radius(3.0).fill(p.accent)),
            )
        }
        "image" => {
            // Image nodes are not decoded in M1; show a quiet placeholder path instead.
            let src = node.get("src").and_then(Value::as_str).unwrap_or("");
            Some(text(format!("[image: {src}]")).font(LABEL).color(p.faint))
        }
        "divider" => Some(rune::rule(0.5, p.border)),
        "spacer" => Some(el().grow(1.0).h(1.0)),
        _ => None,
    }
}
