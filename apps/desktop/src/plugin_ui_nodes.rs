//! Native `ui.*` controls for PsychoScript plugins, registered on the VM's `@rune/ui`
//! module (and therefore also on `@opencode/ui`, which aliases it during `setup`).
//! Props mirror OpenCode's `contract.json` (`UiButtonProps`, `UiSwitchProps`, …);
//! JS callbacks (`onPress`, `onChange`) are wired through `NodeArgs::on_press*` so
//! presses run inside the VM's normal write/task cycle.

use opencode_ui::palette::{kit, pal};
use opencode_ui::style::UI_MED;
use opencode_ui::widgets::{self, LABEL};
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
    ]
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
        a.on_press(el, "onPress")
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
