//! The window: the shell's frame, the session column (header + timeline + composer), and the
//! overlays that sit above it.
//!
//! Nothing here re-implements a component that `session_view` or `opencode_ui` already own:
//!
//! * **frame** — Desktop's shell: `bg_deep` ground, an 8 pt inset, and the panel as a `bg_base`
//!   card with the raised elevation and 10 pt corners (`shell/view/mod.rs`).
//! * **session column** — `timeline_area` (sticky header, timeline, jump-to-latest) followed by
//!   the composer dock, exactly the sibling order the desktop uses so composer keystrokes never
//!   touch the timeline's region.
//! * **composer** — `session_view::composer::composer`: the real box with its attachment chips,
//!   scrollable editor, toolbar and send/stop glyph, and the picker's model chip inside it.
//! * **pickers** — `pickers::view::layer`, OpenCode's own model dialog.

use std::cell::{Cell, RefCell};

use opencode_ui::palette::{kit, pal, Pal};
use opencode_ui::style::UI;
use opencode_ui::widgets::{button, LABEL};
use rune::{Cx, El, Tx, col, el, row, text};
use rune_kit::ButtonVariant;

use crate::pi;
use crate::state::State;

/// Desktop's shell inset (`--shell-inline-inset`, 8 pt) and the panel's corner radius.
const SHELL_INSET: f32 = 8.0;
/// The conversation column never shrinks below this while the terminal grows.
const MIN_SESSION_W: f32 = 440.0;
const PANEL_RADIUS: f32 = 10.0;

thread_local! {
    /// The appearance this frame is drawing, so `'static` callbacks can ask for the palette.
    static DARK: Cell<bool> = const { Cell::new(true) };
    /// A plugin theme's palette for this frame (cleared when no custom theme is active).
    static OVERRIDE: RefCell<Option<std::sync::Arc<Pal>>> = const { RefCell::new(None) };
}

/// The active palette. `pal` memoizes per appearance, so this is a cached `Arc` clone; a plugin
/// theme override, when active, wins for `'static` callbacks too.
pub(crate) fn palette() -> std::sync::Arc<Pal> {
    if let Some(palette) = OVERRIDE.with(|slot| slot.borrow().clone()) {
        return palette;
    }
    pal(DARK.with(Cell::get))
}

// The last width class built, so a resize logs once instead of every frame.
thread_local! {
    static NARROW_SEEN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Below this the session list goes behind a drawer: 240 pt of aside on a 600 pt window is a
/// sidebar with a conversation behind it.
pub const NARROW_W: f32 = 720.0;

pub fn view(state: &State, cx: &mut Cx<State>) -> El {
    // The theme pref decides the palette: System follows the desktop, Dark/Light override it.
    let dark = state.prefs.theme.dark(cx.system_dark());
    // The window in points, and the one fact the reused views need to know about it: a narrow
    // window takes the timeline's wide paddings away (`session_view::style::set_narrow`, which
    // the reference's own host calls before building them).
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    // Whole-window zoom like Chromium's setZoomFactor (opencode-rune `shell/view/mod.rs`):
    // composited with the OS accessibility text scale so every size, border and icon follows.
    let text_scale = cx.system_text_scale();
    cx.zoom((state.prefs.ui_zoom * text_scale).clamp(0.6, 2.0));
    let narrow = win[0] < NARROW_W;
    session_view::style::set_narrow(narrow);
    if NARROW_SEEN.with(|seen| seen.replace(Some(narrow))) != Some(narrow) {
        // One line per change, on the log the supervisor already writes: a layout that flips at a
        // width boundary must be checkable without a debugger.
        eprintln!("pi-client: window {:.0}×{:.0} pt, narrow={narrow}", win[0], win[1]);
    }
    DARK.with(|slot| slot.set(dark));
    state.reduced_motion.set(cx.is_reduced_motion());
    // Every string built this frame goes through the catalog in the chosen language.
    crate::i18n::apply(&state.prefs);
    let base_pal = pal(dark);
    let pal_arc = match state.prefs.custom_theme.as_deref().and_then(|key| crate::plugins::theme_for(state, key)) {
        Some(theme) => {
            let themed = std::sync::Arc::new(crate::plugins::apply_theme(*base_pal, &theme));
            OVERRIDE.with(|slot| *slot.borrow_mut() = Some(themed.clone()));
            themed
        }
        None => {
            OVERRIDE.with(|slot| *slot.borrow_mut() = None);
            base_pal
        }
    };
    let p: &Pal = &pal_arc;

    // The session column: the timeline area (with its sticky header and jump-to-latest pill) above
    // the composer dock. `timeline_area` keeps the header as an overlay with `HEADER_H` clearance,
    // so the timeline scrolls under it.
    // The aside is in flow only in a wide window that has not collapsed it; otherwise the list
    // lives behind a drawer and the header carries the way in.
    let aside = !narrow && !state.sidebar_collapsed;
    let has_tabs = !state.open_files.is_empty() && state.settings_page.is_none();
    let side_open = state.git_panel.open && state.settings_page.is_none();
    // Panel widths: clamped every frame so the session column keeps MIN_SESSION_W, while the
    // handles drag the Live values without rebuilding the view.
    let left_reserve = if aside { state.prefs.sidebar_width.clamp(180.0, 420.0) } else { 0.0 };
    let side_max = (win[0] - MIN_SESSION_W - 3.0 * SHELL_INSET - left_reserve)
        .clamp(crate::settings::SIDE_PANEL_MIN_W, crate::settings::SIDE_PANEL_MAX_W);
    let side_w = if side_open {
        state.prefs.side_panel_width.clamp(crate::settings::SIDE_PANEL_MIN_W, side_max)
    } else {
        0.0
    };
    let sidebar_max = (win[0] - MIN_SESSION_W - 3.0 * SHELL_INSET - side_w).clamp(180.0, 420.0);
    let sidebar_w = if aside {
        state.prefs.sidebar_width.clamp(180.0, sidebar_max)
    } else {
        SIDEBAR_W
    };
    if state.side_panel_drag_start.is_none() {
        state
            .side_panel_w_live
            .set(if side_open { side_w } else { state.prefs.side_panel_width.clamp(crate::settings::SIDE_PANEL_MIN_W, crate::settings::SIDE_PANEL_MAX_W) });
    }
    if state.sidebar_drag_start.is_none() {
        state.sidebar_w_live.set(sidebar_w);
    }
    // With file tabs open the tab strip doubles as the session header: stacking the usual 48 pt
    // header overlay above it pushed the conversation down for an almost empty band.
    let header = (!has_tabs).then(|| header(state, p, narrow, aside));
    // The timeline paints its stage with the palette's own `bg_base`; give it the session
    // column's surface instead, at the panel's alpha, so the column is one surface.
    let (ground_top, ground_bottom) = crate::settings::ground(&state.prefs, p.bg_deep, state.clock);
    // The timeline's fades sit at the **bottom** of the column (above the composer), so the
    // composite they blend into is the ground *there* — using the top stop left the fade a shade
    // brighter than the gradient behind it, which read as a line.
    let session_pal = crate::settings::session_palette(p, &state.prefs, ground_bottom);
    // The composer is glass like the panels: the same translucent palette and the same backdrop
    // blur, so it reads as part of the column rather than as a lighter card laid on it.
    let composer_blur = if state.prefs.panel_alpha >= 0.999 {
        0.0
    } else {
        state.prefs.panel_blur.clamp(0.0, crate::settings::PANEL_BLUR_MAX)
    };
    let activity_pills = crate::subagents::capsule(state, p).into_iter().collect();
    let session = session_view::timeline_area(
        state,
        &session_pal,
        &state.session_id,
        Some(&state.transcript),
        activity_pills,
        header,
    );

    // `composer_dock_with` puts the composer in its own full-width, centred column: the composer
    // caps at `dock_w` (696 + 12 either side), so centring is what keeps it on the session column's
    // axis instead of hugging its left edge.
    let dock = col()
        .key("composer-dock")
        .w_full()
        .px(12.0)
        .pb(8.0)
        .gap(8.0)
        .child(
            col()
                .key("queue-room")
                .w_full()
                .center()
                .child(
                    col()
                        .key("queue-column")
                        .w_full()
                        .max_w(opencode_ui::style::dock_w())
                        .gap(4.0)
                        .child(queue_strip(state, p))
                        .child(follow_up_bar(state, p)),
                ),
        )
        .children(widget_block(state, p, pi_protocol::ui::WidgetPlacement::AboveEditor))
        .child(
            col()
                .key("composer-body")
                .w_full()
                .center()
                .child(
                    col()
                        .key("composer-stack")
                        // Exactly the composer's own width, so a menu child starts at the
                        // composer's left edge rather than the session column's.
                        .w_full()
                        .max_w(opencode_ui::style::dock_w())
                        .gap(6.0)
                        .children(crate::menu::view(state, p))
                        // A docked request replaces the composer (`composer_face`), so answering it
                        // never covers the conversation.
                        // The timeline stage is translucent glass, but the composer is a reading
                        // and typing surface: at `panel_alpha = 0.55` the shared palette washed out
                        // the placeholder, model chip, `+` icon and hairline border over bright
                        // wallpapers. Keep full-contrast ink/icons and a nearly opaque field with
                        // its own visible outline, while keeping the backdrop blur.
                        .child(
                            {
                                let mut composer_pal = *p;
                                if state.prefs.panel_alpha < 0.999 {
                                    let surface_alpha = (state.prefs.panel_alpha + 0.08).clamp(0.45, 0.85);
                                    composer_pal.layer1 = p.layer1.alpha(surface_alpha);
                                    composer_pal.layer2 = p.layer2.alpha(surface_alpha);
                                }
                                let composer = session_view::composer::request_dock(state, &composer_pal)
                                    .unwrap_or_else(|| session_view::composer::composer(state, &composer_pal))
                                    .border(1.0, p.muted.alpha(0.35));
                                if composer_blur > 0.5 {
                                    composer.backdrop_blur(composer_blur)
                                } else {
                                    composer
                                }
                            },
                        )
                        .child(session_target_chip_row(state, p)),
                ),
        )
        .children(widget_block(state, p, pi_protocol::ui::WidgetPlacement::BelowEditor));

    // Settings takes the session column, not the window: the swimlane keeps its sessions beside
    // it, as the reference's panel-sized settings screen does.
    let panel_body = if state.settings_page.is_some() {
        crate::settings::view(state, p, win, aside)
    } else if let Some(at) = state.active_file.filter(|&i| i < state.open_files.len()) {
        file_tab_workspace(state, p, at, cx)
    } else {
        col()
            .key("session-column")
            .w_full()
            // Fill the panel body below the tab strip, rather than a full 100% height that ignores
            // the strip and pushes the composer 34.5 pt past the panel's bottom edge.
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .child(if state.projects.active.is_none() { no_project_session_view(p) } else { session.grow(1.0).shrink().min_h(0.0) })
            .child(dock)
    };
    let base = crate::settings::session_base(&state.prefs, p.bg_base);
    let (surface, blur) = crate::settings::panel_look(&state.prefs, base);
    let mut panel = col()
        .key("panel-frame")
        .w_full()
        .h_full()
        .radius(PANEL_RADIUS)
        .fill(surface)
        .clip_soft(PANEL_RADIUS)
        // Capture-phase key routing in `keys.rs` sends every key to the PTY while the terminal
        // holds `terminal_focused`; release it on pointer-down in the session column so the
        // composer receives keys again immediately (waiting for `composer_on_key` was too late).
        .on_press(|s: &mut State| {
            if s.terminal_focused {
                s.terminal_focused = false;
                s.terminal_sel_anchor = None;
                s.touch_chrome();
            }
        });
    if blur > 0.0 {
        panel = panel.backdrop_blur(blur);
    }
    let panel_body = if has_tabs {
        col()
            .w_full()
            .h_full()
            .child(file_tab_strip(state, p, narrow, aside))
            .child(rune::el().w_full().h(0.5).fill(p.border))
            .child(panel_body)
    } else {
        panel_body
    };
    let mut panel = panel.child(panel_body);
    if state.history_pending && state.transcript.messages.is_empty() && state.supervisor.is_some() {
        panel = panel.child(
            row()
                .key("session-loading")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .child(
                    text(crate::i18n::t("Loading session…"))
                        .font(opencode_ui::style::UI)
                        .color(p.muted),
                ),
        );
    }

    // The swimlane: the session list beside the session column, both on the shell's card. Desktop
    // puts the list in its own 240 pt aside (`SIDEBAR_W`) and the padding between them is the card's.
    // No project yet: the window is the welcome page, which is where one is chosen. A composer
    // with nothing behind it would be a prompt that goes nowhere.

    // Wide: the list is the shell's first column. Narrow: it is a drawer over the session
    // column, and the panel takes the whole width.
    let panel = if state.terminal_open
        && state.prefs.terminal == crate::settings::TerminalPlacement::Bottom
    {
        // `[session (grow) | 8 pt grab strip | terminal (fixed height)]`: no negative margins,
        // so the terminal's bottom edge keeps the exact same 8 pt inset as the session card.
        let max_h = (win[1] - 240.0 - 3.0 * SHELL_INSET).max(164.5);
        let term_h = state.prefs.terminal_height.clamp(164.5, max_h);
        if state.terminal_drag_start_h.is_none() {
            state.terminal_h_live.set(term_h);
        }
        col()
            .w_full()
            .h_full()
            .gap(0.0)
            .child(panel.grow(1.0).shrink().min_w(0.0).min_h(0.0))
            .child(
                rune::el()
                    .key("terminal-splitter-h")
                    .w_full()
                    .h(SHELL_INSET)
                    .cursor(rune::Cursor::ResizeRow)
                    .hit()
                    .on_drag(move |s: &mut State, drag, tx: &mut Tx| match drag.phase {
                        rune::Phase::Down => {
                            s.terminal_drag_start_h = Some(s.terminal_h_live.get());
                        }
                        rune::Phase::Move => {
                            if let Some(start) = s.terminal_drag_start_h {
                                let h = (start - drag.dy).round().clamp(164.5, max_h);
                                s.terminal_h_live.set(h);
                                tx.live_only();
                            }
                        }
                        rune::Phase::Up => {
                            s.terminal_drag_start_h = None;
                            s.prefs.terminal_height = s.terminal_h_live.get();
                            crate::settings::save_prefs(s);
                            s.touch_chrome();
                        }
                    }),
            )
            .child(
                col()
                    .key("terminal-slot-bottom")
                    .w_full()
                    .live_height(&state.terminal_h_live)
                    .children(crate::term::panel(state, p, win, cx)),
            )
    } else {
        panel
    };
    // The splitter is a normal 6 pt strip beside the side panel: an absolute overlay positions
    // against the window, not this row, and dragging it did nothing. Drag right -> narrower.
    // Clamp on every frame, not only inside the drag handler: opening the terminal with a saved
    // width, or shrinking the window, must not squeeze the conversation column below MIN_SESSION_W.
    let aside_w = if aside { sidebar_w } else { 0.0 };
    let term_room = (win[0] - aside_w - side_w - MIN_SESSION_W - 3.0 * SHELL_INSET).clamp(200.0, 720.0);
    let term_w = state.prefs.terminal_width.clamp(200.0, term_room);
    if state.terminal_drag_start.is_none() {
        state.terminal_w_live.set(term_w);
    }
    let shell = row()
        .key("shell")
        .w_full()
        .h_full()
        // Two cards side by side, not one card with a seam: the inset that separates them from
        // the window is the same 8 pt that separates them from each other.
        .gap(SHELL_INSET)
        .children(aside.then(|| {
            if state.settings_page.is_some() {
                crate::settings::rail(state, p)
            } else {
                sidebar(state, p, Some(sidebar_max))
            }
        }))
        .child(panel.grow(1.0).shrink().min_w(0.0))
        .children(side_open.then(|| crate::git_panel::panel(state, p, side_max)))
        .children(
            (state.terminal_open
                && state.prefs.terminal == crate::settings::TerminalPlacement::Side)
                .then(|| {
                    row()
                        .key("terminal-slot-side")
                        // Overlap the grab strip into the gap so the visible gap between the
                        // session column and the terminal is the same 8 pt as between sidebar
                        // and session column (it used to be 8 + 8 = 16 pt).
                        .live_width(&state.terminal_w_live)
                        .h_full()
                        .child(
                            rune::el()
                                .key("terminal-splitter")
                                .w(8.0)
                                .ml(-8.0)
                                .h_full()
                                .cursor(rune::Cursor::ResizeColumn)
                                .hit()
                                .on_drag(move |s: &mut State, drag, tx: &mut Tx| match drag.phase {
                                    rune::Phase::Down => {
                                        s.terminal_drag_start = Some(s.terminal_w_live.get());
                                    }
                                    rune::Phase::Move => {
                                        if let Some(start) = s.terminal_drag_start {
                                            // Live width + `live_only`: zero `view()` rebuilds per pixel.
                                            let w = (start - drag.dx).round().clamp(200.0, term_room);
                                            s.terminal_w_live.set(w);
                                            tx.live_only();
                                        }
                                    }
                                    rune::Phase::Up => {
                                        s.terminal_drag_start = None;
                                        s.prefs.terminal_width = s.terminal_w_live.get();
                                        crate::settings::save_prefs(s);
                                        s.touch_chrome();
                                    }
                                }),
                        )
                        .child(
                            col()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .h_full()
                                .children(crate::term::panel(state, p, win, cx)),
                        )
                }),
        );

    // Two keys, both load-bearing: `window` is what the reference's own overlays measure
    // themselves against (`rune::memo::layout_with("window", …)` — the toast stack lifts clear of
    // the composer with it), and `root` is the inset the shell is drawn inside.
    // The window's ground: the theme's deep colour, a chosen colour, or that colour breathing.
    let mut root = col()
        .key("window")
        .role("window")
        .w_full()
        .h_full()
        // CSS convention: 0 is bottom-to-top, PI top-to-bottom. The preference is in degrees.
        .linear_gradient(
            state.prefs.background_angle.to_radians(),
            [(0.0, ground_top), (1.0, ground_bottom)],
        );
    // A bright ground under translucent panels lifts their text toward the background: dim the
    // backdrop (not the panels) so contrast holds, and let the preference decide how much. The
    // dim goes **under** the effect layers: dust and light sit on the dimmed ground, not behind
    // its black wash, or a starfield is dimmed out of existence.
    let dim = state.prefs.background_dim.clamp(0.0, crate::settings::BACKGROUND_DIM_MAX);
    if dim > 0.001 {
        root = root.child(
            rune::el()
                .key("background-dim")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(rune::Color::BLACK.alpha(dim)),
        );
    }
    // Effect presets paint their own layers over that ground.
    if state.background_media.is_none() {
        for layer in crate::settings::effect_layers(state, p, win) {
            root = root.child(layer);
        }
    }
    // An image or video replaces the colour ground (the gradient stays underneath, so a decode
    // that is still running shows the colour rather than a hole).
    root = root.children(crate::background::element(state));
    let root = root
        .child(
            col()
                .key("root")
                .w_full()
                .h_full()
                .padding(SHELL_INSET)
                .child(shell),
        );

    // The subagent activity list over the composer (opencode-rune's popover), below modals/dialogs.
    let root = crate::subagents::layers(state, p).into_iter().fold(root, El::child);
    // Overlays, in the desktop's order: timeline-owned modals, then the picker, then pi's dialog.
    let root = session_view::overlays(state, p, cx).into_iter().fold(root, El::child);
    let root = opencode_pickers::view::layer(state, p).into_iter().fold(root, El::child);
    // ⌘K's box sits under pi's own requests: a request is the task, the palette is a detour.
    let root = crate::palette::layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::font_picker::layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::git_panel::diff_layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::ssh::layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::file_ops::prompt_layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::tasks_ui::editor_layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::ext_ui::editor_layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::plugins::dialog_layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::plugins::approval_layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::git_ops::prompt_layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::term::rename_layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::git_history::layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::session_tree::layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::code_ref_links::modal_layer(state, p).into_iter().fold(root, El::child);
    let root = crate::script_plugin_m4::plugin_dialog_layer(state, p).into_iter().fold(root, El::child);
    let root = crate::diagnostics::layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::usage::layer(state, cx).into_iter().fold(root, El::child);
    // Remote high-speed / access manual modal (above Settings & palette, below confirmations/notices).
    let root = crate::settings::docs_layer(state, p, win).into_iter().fold(root, El::child);
    // The client's own confirmation card, over everything but the notices.
    let root = crate::project_ui::confirm_layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::trust::layer(state, cx).into_iter().fold(root, El::child);
    // The narrow drawer, over the session column and under the menus.
    let root = crate::view::drawer(state, p, !aside).into_iter().fold(root, El::child);
    // Notices: the reference's bottom-right toast stack, last so it sits over everything.
    let root = toast_layer(state, p).into_iter().fold(root, El::child);
    // Context menus are popup surfaces, drawn above the window by the reference's own system.
    let root = opencode_ui::popup::view(state, p).into_iter().fold(root, El::child);
    let root = crate::session_menu::rename_layer(state, cx).into_iter().fold(root, El::child);
    let root = crate::server_ui::modal_layer(state, cx).into_iter().fold(root, El::child);
    let root = match crate::dialog::layer(state, cx) {
        Some(children) => root.child(
            col()
                .key("pi-dialog-overlay")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .children(children),
        ),
        None => root,
    };
    // The close confirmation is the topmost layer: a native close must be answered even when a
    // pi request or the palette is up.
    crate::tray::close_layer(state, cx).into_iter().fold(root, El::child)
}

/// The session list (`SIDEBAR_W` 240), newest first.
///
/// Rows are 28 tall with 8 pt insets and 6 pt corners (`sidebar/rows.rs`); the open session's row
/// carries `p.row_active`, everything else `p.hover` under the pointer.
pub const SIDEBAR_W: f32 = 240.0;

/// A session row's height plus the list's gap: what one row of drag travel means.
const ROW_PITCH: f32 = 30.0;

/// The one glyph a session's badge shows.
fn initial(title: &str) -> String {
    title
        .chars()
        .find(|ch| !ch.is_whitespace())
        .map(|ch| ch.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "·".to_owned())
}

/// One of the sidebar's own rows: a leading 16 pt glyph, then whatever the caller adds. The
/// reference's menu rows (`menu-v2`) are the same shape — 30 pt, `px(8)`, `radius 6`, a hover
/// fill, no frame.
fn nav_row(p: &Pal, key: &'static str, glyph: &'static rune::Icon) -> El {
    row()
        .key(key)
        .role("button")
        .w_full()
        .h(30.0)
        .px(8.0)
        .gap(8.0)
        .radius(6.0)
        .center_y()
        .hover(p.hover)
        .hit()
        .child(rune::icon(glyph, 16.0).color(p.icon_muted))
}

/// The sessions the filter keeps, in list order.
pub fn filtered_sessions(state: &State) -> Vec<&crate::sessions::Session> {
    let needle = state.session_filter.text.trim().to_lowercase();
    state
        .sessions
        .iter()
        .filter(|session| {
            needle.is_empty() || session.title.to_lowercase().contains(&needle)
        })
        .collect()
}

/// The normal sidebar nav: filter, new session, import. Batch management lives in a session
/// row's context menu (right-click → Select sessions…) instead of a permanent nav button.
fn session_nav(state: &State, p: &Pal) -> El {
    col()
        .key("sidebar-nav")
        .w_full()
        .gap(2.0)
        .child(
            nav_row(p, "session-filter", &rune_theme_opencode::icons::MAGNIFYING_GLASS).child(
                opencode_ui::style::field(&state.session_filter, UI)
                    .key("session-filter-field")
                    .label(crate::i18n::t("Filter sessions…"))
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .color(p.text)
                    .caret(p.text, p.selection)
                    .selection_style(p.field_selection)
                    .placeholder(crate::i18n::t("Filter sessions…"), p.faint)
                    .on_edit_opt(|s: &mut State| Some(&mut s.session_filter)),
            ),
        )
        .child(
            nav_row(p, "open-project", &rune_theme_opencode::icons::FOLDER_ADD_LEFT)
                .child(text(crate::i18n::t("Open project")).font(UI).color(p.muted))
                .child(el().grow(1.0))
                .child(text("Ctrl+O").font(opencode_ui::style::UI_SMALL).color(p.faint))
                .help(crate::i18n::t("Open project folder (Ctrl+O)"))
                .on_press(|_s: &mut State, tx: &mut Tx| crate::project_ui::add_project(tx)),
        )
        .child(
            nav_row(p, "import-session", &rune_theme_opencode::icons::ARROW_DOWN_TO_LINE)
                .child(text(crate::i18n::t("Import session…")).font(UI).color(p.muted))
                .on_press(|_s: &mut State, tx: &mut Tx| crate::host::import_sessions(tx)),
        )
        .child(origin_filter_row(state, p))
}

fn origin_filter_row(state: &State, p: &Pal) -> El {
    let cur = state.prefs.session_origin_filter.as_str();
    let mut r = row().w_full().px(4.0).py(2.0).gap(4.0);
    for (val, label) in [("all", crate::i18n::t("All").to_string()), ("local", crate::i18n::t("Local").to_string()), ("remote", crate::i18n::t("Remote").to_string())] {
        let active = cur == val;
        r = r.child(
            row()
                .key(format!("origin-filter-{val}"))
                .h(22.0)
                .px(8.0)
                .radius(5.0)
                .center()
                .fill(if active { p.accent.alpha(0.18) } else { p.layer2 })
                .hit()
                .on_press(move |s: &mut State| {
                    s.prefs.session_origin_filter = val.to_owned();
                    crate::settings::save_prefs(s);
                    s.touch_chrome();
                })
                .child(text(label).font(opencode_ui::style::UI_SMALL).color(if active { p.accent } else { p.muted })),
        );
    }
    r
}

/// The multi-select top bar: Done on the left, selected count, Select all / Clear on the right.
/// The old nav folds away while selecting so the list keeps its room.
fn session_batch_header(state: &State, p: &Pal) -> El {
    let filtered = filtered_sessions(state);
    let total = filtered.len();
    let selected_count = state.session_selection.len();
    let all_selected = total > 0
        && filtered
            .iter()
            .all(|session| state.session_selection.contains(&session.path));
    let filtered_paths: Vec<std::path::PathBuf> =
        filtered.iter().map(|session| session.path.clone()).collect();
    row()
        .key("session-batch")
        .w_full()
        .h(30.0)
        .px(4.0)
        .gap(6.0)
        .center_y()
        .child(
            text(crate::i18n::t("Done"))
                .key("session-batch-done")
                .role("button")
                .label(crate::i18n::t("Done"))
                .font(opencode_ui::style::UI_MED)
                .color(p.accent)
                .px(6.0)
                .py(2.0)
                .radius(4.0)
                .hover(p.hover)
                .hit()
                .on_press(|s: &mut State, _tx: &mut Tx| {
                    s.session_selecting = false;
                    s.session_selection.clear();
                    s.touch_chrome();
                }),
        )
        .child(
            text(format!("{} {selected_count}", crate::i18n::t("Selected")))
                .font(UI)
                .color(if selected_count > 0 { p.text } else { p.muted }),
        )
        .child(el().grow(1.0))
        .child(
            text(crate::i18n::t(if all_selected {
                "Clear selection"
            } else {
                "Select all"
            }))
            .key("session-batch-all")
            .role("button")
            .label(crate::i18n::t(if all_selected {
                "Clear selection"
            } else {
                "Select all"
            }))
            .font(opencode_ui::style::UI_SMALL)
            .color(p.accent)
            .px(6.0)
            .py(2.0)
            .radius(4.0)
            .hover(p.hover)
            .hit()
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                if all_selected {
                    for path in &filtered_paths {
                        s.session_selection.remove(path);
                    }
                } else {
                    for path in &filtered_paths {
                        s.session_selection.insert(path.clone());
                    }
                }
                s.touch_chrome();
            }),
        )
}

/// The sticky actions above Settings while selecting: remove from list or delete permanently.
fn session_batch_footer(state: &State, p: &Pal) -> El {
    let selected_count = state.session_selection.len();
    let kit = opencode_ui::palette::kit(p);
    let disabled_alpha = if selected_count == 0 { 0.45 } else { 1.0 };
    col()
        .key("session-batch-footer")
        .w_full()
        .gap(6.0)
        .child(el().w_full().h(0.5).fill(p.border))
        .child(
            row()
                .key("session-batch-actions")
                .w_full()
                .gap(6.0)
                .child(
                    button(crate::i18n::t("Remove from list"), ButtonVariant::Neutral)
                        .on_press(|s: &mut State, _tx: &mut Tx| {
                            open_batch_confirm(s, false);
                        })
                        .build(&kit)
                        .key("session-batch-remove")
                        .grow(1.0)
                        .opacity(disabled_alpha),
                )
                .child(
                    button(crate::i18n::t("Delete permanently"), ButtonVariant::Danger)
                        .on_press(|s: &mut State, _tx: &mut Tx| {
                            open_batch_confirm(s, true);
                        })
                        .build(&kit)
                        .key("session-batch-delete")
                        .grow(1.0)
                        .opacity(disabled_alpha),
                ),
        )
}

/// Builds the confirmation card for selected sessions (`permanent == false` hides them from the
/// list, leaving the files; `permanent == true` deletes the `.jsonl` files).
fn open_batch_confirm(state: &mut State, permanent: bool) {
    if state.session_selection.is_empty() {
        return;
    }
    let paths: Vec<std::path::PathBuf> = state.session_selection.iter().cloned().collect();
    let count = paths.len();
    let mut titles: Vec<String> = Vec::new();
    for session in state
        .project_sessions
        .values()
        .flat_map(|sessions| sessions.iter())
        .chain(state.sessions.iter())
    {
        if state.session_selection.contains(&session.path)
            && !titles.contains(&session.title)
        {
            titles.push(session.title.clone());
        }
    }
    let mut detail = titles
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(" · ");
    if titles.len() > 3 {
        detail.push_str(" · …");
    }
    if detail.is_empty() {
        detail = format!("{} {}", count, crate::i18n::t("sessions"));
    }
    let open_selected = state.identity.session_file.as_deref().is_some_and(|open| {
        paths
            .iter()
            .any(|path| path.to_string_lossy() == open)
    });
    let (title, note, ok, danger, action) = if permanent {
        (
            "Delete selected sessions permanently?".to_owned(),
            if open_selected {
                "The .jsonl files are deleted. This cannot be undone. The open session is skipped."
            } else {
                "The .jsonl files are deleted. This cannot be undone."
            }
            .to_owned(),
            "Delete".to_owned(),
            true,
            crate::state::ConfirmAction::DeleteSessions(paths),
        )
    } else {
        (
            "Remove selected sessions from the list?".to_owned(),
            "The session files stay on disk. Settings › General can restore hidden sessions."
                .to_owned(),
            "Remove".to_owned(),
            false,
            crate::state::ConfirmAction::HideSessions(paths),
        )
    };
    state.confirm = Some(crate::state::Confirm {
        title,
        subject: format!("{count} {}", crate::i18n::t("sessions")),
        detail,
        note,
        ok,
        danger,
        action,
    });
    state.touch_chrome();
}

/// One unified sidebar row (local `.jsonl`, remote server `.jsonl`, or lazy draft).
#[derive(Clone)]
pub struct SidebarRowView {
    pub key: crate::runtime::SessionKey,
    pub origin: crate::servers::SessionOrigin,
    pub title: String,
    pub updated: std::time::SystemTime,
    pub status: crate::runtime::SessionStatus,
    pub is_draft: bool,
    pub draft_id: u64,
    pub local_id: String,
    pub local_path: Option<std::path::PathBuf>,
    pub local_index: Option<usize>,
    pub is_remote_server: bool,
    pub server_id: String,
    pub remote_path: String,
}

/// One project row in the sidebar tree, with its filtered local + remote sessions.
pub struct SessionGroup<'a> {
    pub path: std::path::PathBuf,
    pub name: String,
    pub sessions: Vec<&'a crate::sessions::Session>,
    pub rows: Vec<SidebarRowView>,
    pub collapsed: bool,
    pub is_remote_unassigned: bool,
}

pub const UNASSIGNED_GROUP_SENTINEL: &str = "__pi_remote_unassigned__";

/// Stable sidebar project identity tag (hash of canonical path), independent of list position
/// so adding/removing one project never remounts the rows of unrelated projects below it.
pub fn project_sidebar_tag(path: &std::path::Path) -> String {
    if path.as_os_str() == UNASSIGNED_GROUP_SENTINEL {
        "unassigned".to_owned()
    } else {
        format!("{:016x}", fnv_hex(&path.to_string_lossy()))
    }
}

fn fnv_hex(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() { h ^= u64::from(*b); h = h.wrapping_mul(0x100000001b3); }
    h
}

fn origin_badge_el(p: &Pal, origin: &crate::servers::SessionOrigin, key: &str) -> El {
    let label = crate::i18n::t(origin.badge_label());
    let (fill, ink) = match origin {
        crate::servers::SessionOrigin::Local => (p.layer2, p.muted),
        crate::servers::SessionOrigin::Server { .. } => (p.accent.alpha(0.18), p.accent),
        crate::servers::SessionOrigin::Ssh { .. } => (p.success.alpha(0.16), p.success),
    };
    row()
        .key(key.to_owned())
        .h(18.0)
        .px(4.0)
        .radius(4.0)
        .fill(fill)
        .shrink_by(0.0)
        .center_y()
        .help(origin.detail_tooltip())
        .child(text(label).font(opencode_ui::style::UI_SMALL).color(ink))
}

/// Builds the project → mixed local & remote sessions tree.
pub fn session_groups(state: &State) -> Vec<SessionGroup<'_>> {
    let query = state.session_filter.text.trim().to_lowercase();
    let origin_filter = state.prefs.session_origin_filter.as_str();
    let active_path = state
        .cwd
        .as_deref()
        .map(std::path::PathBuf::from)
        .or_else(|| state.projects.active.clone());
    let collapsed: std::collections::BTreeSet<std::path::PathBuf> = state
        .prefs
        .collapsed_projects
        .iter()
        .map(std::path::PathBuf::from)
        .collect();
    let mut projects: Vec<(std::path::PathBuf, String)> = state
        .projects
        .list
        .iter()
        .map(|project| (project.path.clone(), project.name.clone()))
        .collect();
    let synthetic = projects.is_empty();
    if projects.is_empty() {
        let name = active_path
            .as_deref()
            .map(|path| crate::projects::display_name(path, &[]))
            .unwrap_or_else(|| crate::i18n::t("Sessions").into_owned());
        projects.push((active_path.clone().unwrap_or_default(), name));
    }

    // Collect merged remote entries per project path (deduped by SessionKey).
    let mut remote_by_proj: std::collections::BTreeMap<std::path::PathBuf, Vec<SidebarRowView>> = std::collections::BTreeMap::new();
    let mut unassigned_remote: Vec<SidebarRowView> = Vec::new();
    if origin_filter != "local" {
        for profile in &state.server_profiles {
            let Some(ov) = state.server_overviews.get(&profile.id) else { continue };
            struct Entry { title: String, cwd: String, mtime_ms: u64, busy: bool }
            let mut map: std::collections::BTreeMap<String, Entry> = std::collections::BTreeMap::new();
            for r in &ov.recent {
                map.entry(r.path.clone()).or_insert(Entry {
                    title: r.title.clone(),
                    cwd: r.cwd.clone(),
                    mtime_ms: r.mtime_ms,
                    busy: false,
                });
            }
            for l in &ov.live {
                if let Some(sf) = l.session_file.as_deref() {
                    let e = map.entry(sf.to_owned()).or_insert(Entry {
                        title: l.title.clone(),
                        cwd: l.cwd.clone(),
                        mtime_ms: 0,
                        busy: l.busy,
                    });
                    if !l.title.trim().is_empty() && e.title.starts_with("20") { e.title = l.title.clone(); }
                    if e.cwd.is_empty() { e.cwd = l.cwd.clone(); }
                    e.busy = l.busy;
                }
            }
            let mut entries: Vec<(String, Entry)> = map.into_iter().collect();
            entries.sort_by_key(|e| std::cmp::Reverse(e.1.mtime_ms));
            for (remote_path, entry) in entries {
                if state.remote_hidden.contains(&crate::servers::remote_hidden_key(&profile.id, &remote_path)) {
                    continue;
                }
                if !query.is_empty() && !entry.title.to_lowercase().contains(&query) {
                    continue;
                }
                let target_proj = crate::servers::project_for_server_cwd(state, &profile.id, &entry.cwd);
                let updated = std::time::UNIX_EPOCH + std::time::Duration::from_millis(entry.mtime_ms);
                let title = if entry.title.trim().is_empty() { remote_path.clone() } else { entry.title.clone() };
                match target_proj {
                    Some(proj) => {
                        let key = crate::runtime::SessionKey::Remote { server_id: profile.id.clone(), remote_path: remote_path.clone() };
                        let st = crate::runtime::status_for_key(state, &key);
                        let rv = SidebarRowView {
                            key,
                            origin: crate::servers::SessionOrigin::Server {
                                server_id: profile.id.clone(),
                                server_name: profile.display_name().to_owned(),
                                server_url: profile.base_url.clone(),
                            },
                            title,
                            updated,
                            status: if entry.busy && st == crate::runtime::SessionStatus::Idle { crate::runtime::SessionStatus::Working } else { st },
                            is_draft: false,
                            draft_id: 0,
                            local_id: String::new(),
                            local_path: None,
                            local_index: None,
                            is_remote_server: true,
                            server_id: profile.id.clone(),
                            remote_path: remote_path.clone(),
                        };
                        let list = remote_by_proj.entry(proj).or_default();
                        if list.len() < 50 { list.push(rv); }
                    }
                    None => {
                        let key = crate::runtime::SessionKey::Remote { server_id: profile.id.clone(), remote_path: remote_path.clone() };
                        let st = crate::runtime::status_for_key(state, &key);
                        unassigned_remote.push(SidebarRowView {
                            key,
                            origin: crate::servers::SessionOrigin::Server {
                                server_id: profile.id.clone(),
                                server_name: profile.display_name().to_owned(),
                                server_url: profile.base_url.clone(),
                            },
                            title,
                            updated,
                            status: if entry.busy && st == crate::runtime::SessionStatus::Idle { crate::runtime::SessionStatus::Working } else { st },
                            is_draft: false,
                            draft_id: 0,
                            local_id: String::new(),
                            local_path: None,
                            local_index: None,
                            is_remote_server: true,
                            server_id: profile.id.clone(),
                            remote_path: remote_path.clone(),
                        });
                    }
                }
            }
        }
    }

    let mut out = Vec::new();
    for (path, name) in projects {
        let is_active = active_path.as_deref() == Some(path.as_path())
            || (synthetic && path.as_os_str().is_empty());
        let mut sessions: Vec<&crate::sessions::Session> =
            if let Some(cached) = state.project_sessions.get(&path) {
                cached.iter().collect()
            } else if is_active {
                state.sessions.iter().collect()
            } else {
                Vec::new()
            };
        let name_matches = query.is_empty() || name.to_lowercase().contains(&query);
        if !name_matches {
            sessions.retain(|session| session.title.to_lowercase().contains(&query));
        }
        let is_collapsed = collapsed.contains(&path);
        let mut rows: Vec<SidebarRowView> = Vec::new();
        if origin_filter != "remote" {
            for (local_index, session) in sessions.iter().enumerate() {
                let key = crate::runtime::SessionKey::File(session.path.clone());
                rows.push(SidebarRowView {
                    key: key.clone(),
                    origin: crate::servers::SessionOrigin::Local,
                    title: session.title.clone(),
                    updated: session.updated,
                    status: crate::runtime::status_for_key(state, &key),
                    is_draft: false,
                    draft_id: 0,
                    local_id: session.id.clone(),
                    local_path: Some(session.path.clone()),
                    local_index: Some(local_index),
                    is_remote_server: false,
                    server_id: String::new(),
                    remote_path: String::new(),
                });
            }
        }
        if origin_filter != "local"
            && let Some(rrows) = remote_by_proj.get(&path) {
                rows.extend(rrows.iter().cloned());
            }
        // Include active Draft row for this project (and any open background Draft runtime).
        let mut draft_seen = std::collections::BTreeSet::new();
        let mut push_draft = |key: crate::runtime::SessionKey, origin: crate::servers::SessionOrigin, status: crate::runtime::SessionStatus, is_active_draft: bool| {
            if let crate::runtime::SessionKey::Draft { id, .. } = &key {
                if !draft_seen.insert(*id) { return; }
                if origin_filter == "local" && !matches!(origin, crate::servers::SessionOrigin::Local) { return; }
                if origin_filter == "remote" && matches!(origin, crate::servers::SessionOrigin::Local) { return; }
                let title = if is_active_draft {
                    crate::i18n::t("New session").to_string()
                } else {
                    format!("{} · {}", crate::i18n::t("New session"), origin.badge_label())
                };
                rows.push(SidebarRowView {
                    key: key.clone(),
                    origin,
                    title,
                    updated: std::time::SystemTime::now(),
                    status,
                    is_draft: true,
                    draft_id: *id,
                    local_id: String::new(),
                    local_path: None,
                    local_index: None,
                    is_remote_server: false,
                    server_id: String::new(),
                    remote_path: String::new(),
                });
            }
        };
        if let Some(crate::runtime::SessionKey::Draft { project: dp, .. }) = state.active_session.as_ref()
            && dp == &path
            && let Some(active_key) = state.active_session.clone()
        {
            push_draft(active_key, state.session_origin.clone(), crate::runtime::SessionStatus::of_active(state), true);
        }
        for (k, rt) in &state.runtimes {
            if matches!(k, crate::runtime::SessionKey::Draft { project: dp, .. } if dp == &path) {
                push_draft(k.clone(), rt.state.origin.clone(), rt.status(), false);
            }
        }

        let has_anything = !rows.is_empty();
        if !name_matches && !has_anything {
            continue;
        }
        out.push(SessionGroup {
            path,
            name,
            sessions,
            rows,
            collapsed: is_collapsed,
            is_remote_unassigned: false,
        });
    }

    if (!unassigned_remote.is_empty() || origin_filter == "remote")
        && !unassigned_remote.is_empty() {
            let spath = std::path::PathBuf::from(UNASSIGNED_GROUP_SENTINEL);
            let is_collapsed = collapsed.contains(&spath);
            out.push(SessionGroup {
                path: spath,
                name: crate::i18n::t("Remote sessions (other folders)").to_string(),
                sessions: Vec::new(),
                rows: unassigned_remote,
                collapsed: is_collapsed,
                is_remote_unassigned: true,
            });
        }
    out
}

fn server_menu_button(p: &Pal) -> El {
    row()
        .key("header-remote-servers-btn")
        .role("button")
        .size(28.0, 28.0)
        .radius(8.0)
        .center()
        .hover(p.hover)
        .hit()
        .help(crate::i18n::t("Remote servers: new session, add/edit config, or manage servers"))
        .on_press(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            crate::server_ui::open_header_server_menu(s, tx);
        })
        .child(rune::icon(&rune_theme_opencode::icons::SERVER, 16.0).color(p.icon_muted))
}

fn session_target_chip_row(state: &State, p: &Pal) -> El {
    let is_unlocked_draft = !state.supervisor.is_some()
        && state.identity.session_file.is_none()
        && state.transcript.messages.is_empty();
    let target_label = if is_unlocked_draft {
        state.session_target.label(&state.server_profiles)
    } else {
        match &state.session_origin {
            crate::servers::SessionOrigin::Local => crate::i18n::t("Local").to_string(),
            crate::servers::SessionOrigin::Ssh { host } => if host.is_empty() { "SSH".to_owned() } else { format!("SSH · {host}") },
            crate::servers::SessionOrigin::Server { server_name, .. } => server_name.clone(),
        }
    };
    let is_remote = if is_unlocked_draft {
        matches!(state.session_target, crate::servers::SessionTarget::Server { .. })
    } else {
        matches!(state.session_origin, crate::servers::SessionOrigin::Server { .. } | crate::servers::SessionOrigin::Ssh { .. })
    };
    let chip_bg = if is_remote { p.accent.alpha(0.15) } else { p.layer2 };
    let chip_ink = if is_remote { p.accent } else { p.text };
    let mut chip = row()
        .h(22.0)
        .px(8.0)
        .radius(5.0)
        .fill(chip_bg)
        .border(0.5, if is_remote { p.accent.alpha(0.45) } else { p.border })
        .gap(4.0)
        .center_y()
        .help(if is_unlocked_draft { crate::i18n::t("Session not started: click to choose Local or a remote server") } else { crate::i18n::t("Run target locked for this session; choose at new session") });
    chip = chip.child(text(if is_unlocked_draft { format!("{target_label} ▾") } else { target_label }).font(opencode_ui::style::UI_SMALL).color(chip_ink));
    if is_unlocked_draft {
        chip = chip.key("session-target-chip").hit().on_press(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            crate::server_ui::open_draft_target_menu(s, "session-target-chip", tx);
        });
    } else {
        chip = chip.key("session-target-chip-locked");
    }

    let mut info = String::new();
    if let crate::servers::SessionOrigin::Server { server_id, .. } = &state.session_origin {
        if let Some(cwd) = state.remote_cwd.as_deref().filter(|c| !c.is_empty()) {
            info.push_str(&format!("远端 cwd: {cwd}"));
        }
        if let Some(policy) = state.server_policies.get(server_id).filter(|p| !p.is_empty()) {
            if !info.is_empty() { info.push_str(" · "); }
            info.push_str(&format!("策略 {policy}"));
        }
    }

    // Run target and the context meter share ONE compact strip below the composer: target on the
    // left (chip click edits draft target), context tokens / cache hit / cost on the right (meter
    // click opens usage details). Info text yields space on narrow panes so the meter never wraps.
    let mut strip = row()
        .key("session-target-strip")
        .w_full()
        .h(26.0)
        .px(2.0)
        .gap(8.0)
        .center_y()
        .child(text(crate::i18n::t("Run target")).font(opencode_ui::style::UI_SMALL).color(p.faint))
        .child(chip);
    if info.is_empty() {
        strip = strip.child(el().grow(1.0));
    } else {
        strip = strip.child(text(info).font(opencode_ui::style::UI_SMALL).color(p.faint).truncate_fade().grow(1.0).shrink().min_w(0.0));
    }
    strip.child(context_meter(state, p))
}

/// The active session status glyph: animated three-dot spinner for Working, pulsing amber dot for
/// WaitingInput, a solid dot for Unread/Error, and nothing when Idle.
fn session_status_icon(p: &Pal, status: crate::runtime::SessionStatus, clock: f64, key: &str) -> Option<El> {
    match status {
        crate::runtime::SessionStatus::Idle => None,
        crate::runtime::SessionStatus::Working => {
            let mut row = row().key(format!("session-spinner-{key}")).gap(1.5).center_y();
            for i in 0..3 {
                let phase = (clock * 4.0 + i as f64 * 0.7).sin() * 0.5 + 0.5;
                row = row.child(
                    el()
                        .size(3.0, 3.0)
                        .radius(1.5)
                        .fill(p.accent)
                        .opacity(0.25 + 0.75 * phase as f32),
                );
            }
            Some(row)
        }
        crate::runtime::SessionStatus::WaitingInput => {
            let phase = (clock * 2.5).sin() * 0.5 + 0.5;
            Some(
                el()
                    .key(format!("session-waiting-{key}"))
                    .size(6.0, 6.0)
                    .radius(3.0)
                    .fill(p.warning)
                    .opacity(0.35 + 0.65 * phase as f32),
            )
        }
        crate::runtime::SessionStatus::Unread => Some(
            el()
                .key(format!("session-unread-{key}"))
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(p.accent),
        ),
        crate::runtime::SessionStatus::Error => Some(
            el()
                .key(format!("session-error-{key}"))
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(p.danger),
        ),
    }
}
fn sidebar(state: &State, p: &Pal, max_w: Option<f32>) -> El {
    // `sessions` is the content; the bar belongs to the reference's scroller, kept visible so
    // "are there more?" is answerable without a wheel.
    let mut list = col().key("sessions").w_full().gap(2.0);
    let groups = session_groups(state);
    let any_sessions = groups.iter().any(|group| !group.rows.is_empty());
    if !any_sessions && !state.session_filter.text.trim().is_empty() {
        list = list.child(
            text("No session matches")
                .font(UI)
                .color(p.faint)
                .wrap()
                .w_full()
                .padding(8.0),
        );
    }
    if !any_sessions && state.session_filter.text.trim().is_empty() {
        list = list.child(
            text("No sessions yet")
                .font(UI)
                .color(p.faint)
                .wrap()
                .w_full()
                .padding(8.0),
        );
    }
    let selecting = state.session_selecting;
    for group in groups.iter() {
        let project_tag = project_sidebar_tag(&group.path);
        let project_key = format!("project-{project_tag}");
        let status = crate::runtime::project_status(state, &group.path);
        let working = crate::runtime::working_count(state, &group.path);
        let mut project_row = row()
            .key(project_key.clone())
            .role("button")
            .label(group.name.clone())
            .w_full()
            .h(30.0)
            .px(8.0)
            .gap(4.0)
            .center_y()
            .radius(6.0)
            .hover(p.hover.alpha(state.prefs.panel_alpha * 0.35))
            .hit()
            .on_secondary_press({
                let menu_path = group.path.clone();
                move |s: &mut State, press, tx: &mut Tx| {
                    if menu_path.as_os_str() != UNASSIGNED_GROUP_SENTINEL {
                        crate::project_ui::open_project_menu(s, &menu_path, [press.x, press.y], tx);
                    }
                }
            });
        // Left chevron + folder icon: expand/collapse only (option 1).
        project_row = project_row.child(
            row()
                .key(format!("project-toggle-{project_tag}"))
                .h(30.0)
                .gap(4.0)
                .center_y()
                .hit()
                .on_press({
                    let path = group.path.to_string_lossy().into_owned();
                    move |s: &mut State, _tx: &mut Tx| {
                        let collapsed = s.prefs.collapsed_projects.contains(&path);
                        if collapsed {
                            s.prefs.collapsed_projects.remove(&path);
                        } else {
                            s.prefs.collapsed_projects.insert(path.clone());
                        }
                        crate::settings::save_prefs(s);
                        s.touch_chrome();
                    }
                })
                .child(
                    rune::icon(
                        if group.collapsed { &rune_theme_opencode::icons::CHEVRON_RIGHT } else { &rune_theme_opencode::icons::CHEVRON_DOWN },
                        14.0,
                    )
                    .color(p.icon_muted),
                )
                .child(
                    row()
                        .size(18.0, 18.0)
                        .radius(5.0)
                        .fill(p.layer2)
                        .center()
                        .child(text(initial(&group.name)).font(opencode_ui::style::UI_SMALL).color(p.muted)),
                ),
        );
        // Project name: switch to this project; `+` button: new draft in this project.
        project_row = project_row.child(
            text(group.name.clone())
                .key(format!("project-name-{project_tag}"))
                .font(opencode_ui::style::UI_MED)
                .color(p.text)
                .truncate_fade()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .hit()
                .on_press({
                    let path = group.path.clone();
                    move |s: &mut State, _tx: &mut Tx| {
                        if path.as_os_str() == UNASSIGNED_GROUP_SENTINEL {
                            let key = UNASSIGNED_GROUP_SENTINEL.to_owned();
                            if !s.prefs.collapsed_projects.remove(&key) { s.prefs.collapsed_projects.insert(key); }
                            crate::settings::save_prefs(s);
                            s.touch_chrome();
                        } else {
                            crate::pi::switch_project(s, &path);
                        }
                    }
                }),
        );
        if let Some(status) = status {
            project_row = project_row.child(
                row().key("project-status").gap(4.0).center_y()
                    .children(session_status_icon(p, status, state.clock, &format!("project-{project_tag}")))
                    .children((working > 1).then(|| {
                        text(format!("{working}")).font(LABEL).color(p.accent)
                    })),
            );
        }
        if !group.is_remote_unassigned {
            project_row = project_row.child(
                row()
                    .key(format!("project-new-{project_tag}"))
                    .size(22.0, 22.0)
                    .radius(5.0)
                    .center()
                    .hover(p.hover)
                    .hit()
                    .help(crate::i18n::t("New session (project/global default target)"))
                    .on_press({
                        let path = group.path.clone();
                        move |s: &mut State, _tx: &mut Tx| crate::pi::new_session_in_project(s, &path)
                    })
                    .child(rune::icon(&rune_theme_opencode::icons::PLUS, 14.0).color(p.icon_muted)),
            )
            .child(
                row()
                    .key(format!("project-new-target-{project_tag}"))
                    .w(16.0)
                    .h(22.0)
                    .radius(4.0)
                    .center()
                    .hover(p.hover)
                    .hit()
                    .help(crate::i18n::t("New session target: Local / remote servers…"))
                    .on_press({
                        let path = group.path.clone();
                        let anchor = format!("project-new-target-{project_tag}");
                        move |s: &mut State, tx: &mut Tx| crate::server_ui::open_new_session_target_menu(s, &path, &anchor, tx)
                    })
                    .child(text("▾").font(opencode_ui::style::UI_SMALL).color(p.muted)),
            );
        }
        list = list.child(project_row);
        if group.collapsed {
            continue;
        }
        for row_view in &group.rows {
            let index_opt = row_view.local_index;
            let active_path = state
                .cwd
                .as_deref()
                .map(std::path::PathBuf::from)
                .or_else(|| state.projects.active.clone());
            let active_group = active_path.as_deref() == Some(group.path.as_path());
            if let Some(drag) = state.session_drag.as_ref()
                && let Some(local_idx) = index_opt
                && drag.to == local_idx
                && drag.from != local_idx
                && active_group
            {
                list = list.child(el().key("session-drop-line").w_full().h(2.0).radius(1.0).fill(p.accent));
            }
            let local_idx = row_view.local_index.unwrap_or(usize::MAX);
            let dragged = active_group
                && row_view.local_index.is_some()
                && state.session_drag.as_ref().is_some_and(|drag| drag.from == local_idx && drag.to != local_idx);
            let open = state.active_session.as_ref() == Some(&row_view.key)
                || (row_view.local_path.is_some()
                    && state.active_session.is_none()
                    && state.identity.session_file.as_deref() == row_view.local_path.as_ref().and_then(|p| p.to_str()));
            let selecting_row = selecting && row_view.local_path.is_some();
            let selected = selecting_row && row_view.local_path.as_ref().is_some_and(|p| state.session_selection.contains(p));
            let key_label = if row_view.is_draft {
                format!("session-draft-{}", row_view.draft_id)
            } else if row_view.is_remote_server {
                format!("session-remote-{}-{}", row_view.server_id, row_view.title.len())
            } else {
                format!("session-{}", row_view.local_id)
            };
            let key_label = match &row_view.key {
                crate::runtime::SessionKey::Remote { server_id, remote_path, .. } => {
                    format!("session-remote-{server_id}-{:016x}", fnv_hex(remote_path))
                }
                _ => key_label,
            };
            let badge_key = format!("badge-{key_label}");
            let help_text = if let Some(lp) = &row_view.local_path {
                format!("{}
{}", row_view.title, lp.display())
            } else if row_view.is_remote_server {
                format!("{}
{}", row_view.title, crate::i18n::t("Remote pi-rune-server session"))
            } else {
                format!("{}
{}", row_view.title, row_view.origin.detail_tooltip())
            };
            let title = row_view.title.clone();
            let row_key = row_view.key.clone();
            let row_key_press = row_view.key.clone();
            let local_path_opt = row_view.local_path.clone();
            let local_id = row_view.local_id.clone();
            let is_draft = row_view.is_draft;
            let status = row_view.status;
            let origin_for_badge = row_view.origin.clone();

            let mut item = row()
                .opacity(if dragged { 0.45 } else { 1.0 })
                .key(key_label)
                .role("option")
                .label(if selecting { format!("{}, {}", title, crate::i18n::t(if selected { "selected" } else { "not selected" })) } else { title.clone() })
                .w_full()
                .h(28.0)
                .pl(30.0)
                .pr(8.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .fill(if selected {
                    p.accent.alpha(0.16)
                } else if open {
                    p.row_active.alpha(state.prefs.panel_alpha * 0.55)
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover(p.hover.alpha(state.prefs.panel_alpha * 0.35))
                .help(help_text);
            if selecting_row {
                item = item.child(
                    row()
                        .key("select-box")
                        .size(18.0, 18.0)
                        .radius(5.0)
                        .border(1.0, if selected { p.accent } else { p.border })
                        .fill(if selected { p.accent } else { rune::Color::TRANSPARENT })
                        .center()
                        .children(selected.then(|| rune::icon(&rune_theme_opencode::icons::CHECK, 12.0).color(p.bg_base))),
                );
            } else {
                let lead_key = "lead";
                let lead: El = if is_draft {
                    row().key(lead_key).size(18.0, 18.0).center().child(text("+").font(opencode_ui::style::UI_MED).color(p.accent))
                } else {
                    row().key(lead_key).size(18.0, 18.0).radius(5.0).fill(p.layer2).center()
                        .child(text(initial(&title)).font(opencode_ui::style::UI_SMALL).color(p.muted))
                };
                item = item.child(lead);
            }
            item = item
                .child(
                    text(title.clone())
                        .font(if open || selected { opencode_ui::style::UI_MED } else { UI })
                        .color(if open || selected { p.text } else { p.muted })
                        .truncate_fade()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(origin_badge_el(p, &origin_for_badge, &badge_key))
                .children(session_status_icon(p, status, state.clock, &if row_view.is_draft { format!("draft-{}", row_view.draft_id) } else if !row_view.local_id.is_empty() { row_view.local_id.clone() } else { format!("remote-{:016x}", fnv_hex(&row_view.remote_path)) }));
            if !is_draft {
                item = item.child(text(relative(row_view.updated)).font(LABEL).color(p.faint).shrink_by(0.0));
            }
            let path_for_select = local_path_opt.clone();
            let id_for_menu = local_id.clone();
            let title_for_menu = title.clone();
            let is_local_file = row_view.local_path.is_some() && !is_draft;
            let is_remote = row_view.is_remote_server;
            item = item.on_press(move |s: &mut State| {
                if selecting && path_for_select.is_some() {
                    if let Some(path) = &path_for_select {
                        if s.session_selection.contains(path) { s.session_selection.remove(path); } else { s.session_selection.insert(path.clone()); }
                        s.touch_chrome();
                    }
                    return;
                }
                crate::pi::open_session_key(s, row_key_press.clone());
                if s.sidebar_open {
                    s.sidebar_open = false;
                }
                s.touch_chrome();
            });
            if let Some(local_idx) = index_opt.filter(|_| active_group) {
                item = item.child(
                    el().size(0.0, 0.0).on_drag(move |s: &mut State, drag, _tx| match drag.phase {
                        rune::Phase::Down => {
                            s.session_drag = Some(crate::state::SessionDrag { from: local_idx, to: local_idx });
                            s.touch_chrome();
                        }
                        rune::Phase::Move => {
                            let Some(active) = s.session_drag.clone() else { return };
                            let rows = (drag.dy / ROW_PITCH).round() as isize;
                            let to = (active.from as isize + rows).clamp(0, s.sessions.len().saturating_sub(1) as isize) as usize;
                            if active.to != to {
                                s.session_drag = Some(crate::state::SessionDrag { from: active.from, to });
                                s.touch_chrome();
                            }
                        }
                        rune::Phase::Up => {
                            let Some(active) = s.session_drag.take() else { return };
                            s.touch_chrome();
                            if !drag.cancelled() {
                                crate::pi::reorder_session(s, active.from, active.to);
                            }
                        }
                    }),
                );
            }
            item = item.on_secondary_press(move |s: &mut State, press, tx: &mut Tx| {
                if is_local_file && let Some(lp) = &local_path_opt {
                    crate::session_menu::open(s, lp.clone(), id_for_menu.clone(), title_for_menu.clone(), [press.x, press.y], tx);
                } else if is_remote {
                    crate::server_ui::open_remote_row_menu(s, row_key.clone(), title_for_menu.clone(), [press.x, press.y], tx);
                }
            });
            list = list.child(item);
        }
    }

    // Same panel surface as the session column: a solid session colour paints the left sidebar
    // too, so all three cards of the shell share one surface.
    let base = crate::settings::session_base(&state.prefs, p.bg_base);
    let (surface, blur) = crate::settings::panel_look(&state.prefs, base);
    let mut card = col()
        .key("sidebar")
        .live_width(&state.sidebar_w_live)
        .h_full()
        // A card like the session column: all four corners and a hairline, not a bare column that
        // runs off the bottom edge of the window.
        .radius(PANEL_RADIUS)
        .fill(surface)
        .border(1.0, p.border)
        .clip_soft(PANEL_RADIUS);
    if blur > 0.0 {
        card = card.backdrop_blur(blur);
    }
    let nav = if state.session_selecting {
        session_batch_header(state, p)
    } else {
        session_nav(state, p)
    };
    let mut card = card
        .padding(8.0)
        .gap(8.0)
        .child(
            // The project is the list's heading: switching it switches the sessions under it. The
            // count is a badge, not a column of digits, and the collapse button ends the row so
            // both stay glued to the same edge.
            row()
                .key("sidebar-header")
                .w_full()
                .h(28.0)
                .gap(6.0)
                .center_y()
                .child(
                    crate::project_ui::brand(state, p)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .children((!state.session_selecting).then(|| session_sort_button(state, p)))
                .child(sidebar_toggle(state, p, false)),
        )
        // Normal navigation, or the multi-select top bar while batch managing.
        .child(nav)
        // The reference's scroller with an overlay thumb (`Bar::ScrollView`): a gutter bar takes
        // 8 pt off the rows' right edge, so a list would read as 8 in on the left and 16 on the
        // right.
        .child(
            opencode_ui::scroller::scroller("sessions-scroll")
                .bar(opencode_ui::scroller::Bar::ScrollView)
                .always_visible()
                .build::<State>(
                    p,
                    col().key("sessions-viewport").w_full().grow(1.0).shrink().min_h(0.0),
                    list,
                ),
        )
        .children(state.session_selecting.then(|| session_batch_footer(state, p)))
        // Settings sits at the list's foot, as a rail's own entry does.
        .child(
            row()
                .key("sidebar-settings")
                .role("button")
                .label(crate::i18n::t("Settings"))
                .w_full()
                .h(30.0)
                .px(8.0)
                .gap(8.0)
                .radius(6.0)
                .center_y()
                .hover(p.hover)
                .hit()
                .on_press(|s: &mut State, _tx: &mut Tx| {
                    crate::settings::open(s, crate::settings::Page::General)
                })
                .child(
                    rune::icon(&rune_theme_opencode::icons::SETTINGS_GEAR, 16.0).color(p.icon_muted),
                )
                .child(text(crate::i18n::t("Settings")).font(UI).color(p.muted)),
        );
    if let Some(max_w) = max_w {
        card = card.child(
            el()
                .key("sidebar-resize")
                .pin(None, Some(0.0), Some(0.0), Some(0.0))
                .w(8.0)
                .h_full()
                .cursor(rune::Cursor::ResizeColumn)
                .hit()
                .on_drag(move |s: &mut State, drag, tx: &mut Tx| match drag.phase {
                    rune::Phase::Down => s.sidebar_drag_start = Some(s.sidebar_w_live.get()),
                    rune::Phase::Move => {
                        if let Some(start) = s.sidebar_drag_start {
                            let w = (start + drag.dx).round().clamp(180.0, max_w);
                            s.sidebar_w_live.set(w);
                            tx.live_only();
                        }
                    }
                    rune::Phase::Up => {
                        s.sidebar_drag_start = None;
                        s.prefs.sidebar_width = s.sidebar_w_live.get();
                        crate::settings::save_prefs(s);
                        s.touch_chrome();
                    }
                }),
        );
    }
    card
}

/// "now", "5m", "3h", "2d" — the sidebar's trailing stamp.
fn relative(at: std::time::SystemTime) -> String {
    let Ok(age) = std::time::SystemTime::now().duration_since(at) else {
        return String::new();
    };
    // `age` is truncated to whole seconds; `pi::poll` ticks a frame every second so this stays live.
    relative_secs(age.as_secs(), crate::i18n::active() == crate::i18n::Language::SimplifiedChinese)
}

fn relative_secs(secs: u64, zh: bool) -> String {
    let minutes = secs / 60;
    if zh {
        match minutes {
            0 if secs < 10 => "刚刚".into(),
            0 => format!("{secs}秒"),
            1..=59 => format!("{minutes}分"),
            60..=1439 => format!("{}小时", minutes / 60),
            _ => format!("{}天", minutes / 1440),
        }
    } else {
        match minutes {
            0 if secs < 10 => "now".into(),
            0 => format!("{secs}s"),
            1..=59 => format!("{minutes}m"),
            60..=1439 => format!("{}h", minutes / 60),
            _ => format!("{}d", minutes / 1440),
        }
    }
}

/// The session header that sits over the timeline: identity, live state, and the model pi reports.
///
/// `timeline_area` pins this inside a 48 pt band (`--session-header-height`) with the panel's top
/// corners, so it has to be exactly header-shaped: one row, 48 tall, 16 in from the sides.
/// The welcome page: what this window is, and the three ways to start.
/// Main-window file tabs (`Settings › General › Open files in: Main window tab`).
fn file_tab_workspace(state: &State, p: &Pal, active: usize, cx: &mut Cx<State>) -> El {
    let view = &state.open_files[active];
    let mut actions = crate::file_viewer::header_actions(view, state, p);
    let head = row()
        .key("file-tab-head")
        .w_full()
        .h(32.0)
        .pl(12.0)
        .pr(8.0)
        .gap(8.0)
        .center_y()
        .child(text(view.rel.clone()).font(UI).color(p.muted).grow(1.0).shrink().truncate_fade())
        .children(actions.drain(..));
    col()
        .key("file-tab-workspace")
        .w_full()
        .h_full()
        .shrink()
        .min_h(0.0)
        .child(head)
        .child(rune::el().w_full().h(0.5).fill(p.border))
        .child(col().key("file-tab-body").w_full().grow(1.0).shrink().min_h(0.0).child(crate::file_viewer::body(view, p, state, cx)))
}

fn file_tab_strip(state: &State, p: &Pal, narrow: bool, aside: bool) -> El {
    let active = state.active_file;
    // Underline tabs (VS Code style): the Session tab is pinned on the left behind a hairline
    // divider, file tabs scroll horizontally with a soft fade at the right edge, and the chevron
    // menu lists every open file for quick jumps when the strip overflows.
    let session_on = active.is_none();
    let session_tab = col()
        .key("file-tab-session")
        .h_full()
        .shrink()
        .child(
            row()
                .h(32.0)
                .px(12.0)
                .center_y()
                .hover(p.hover.alpha(0.45))
                .hit()
                .on_press(|s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.active_file = None;
                    s.touch_chrome();
                })
                .child(
                    text(crate::i18n::t("Session"))
                        .font(if session_on { opencode_ui::style::UI_MED } else { UI })
                        .color(if session_on { p.text } else { p.muted }),
                ),
        )
        .child(
            el()
                .key("file-tab-session-rule")
                .w_full()
                .h(2.0)
                .fill(if session_on { p.accent } else { rune::Color::TRANSPARENT }),
        );

    let mut strip = row().key("file-tab-strip").h_full().gap(2.0).center_y();
    for (i, file) in state.open_files.iter().enumerate() {
        let on = active == Some(i);
        let name = file.rel.rsplit('/').next().unwrap_or(&file.rel).to_owned();
        let title = if file.is_dirty() { format!("{name} •") } else { name };
        let close = row()
            .key(format!("file-tab-close-{i}"))
            .w(18.0)
            .h(18.0)
            .justify_center()
            .center_y()
            .pb(2.0)
            .radius(4.0)
            .hover(p.hover)
            .hit()
            .on_press(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                if i < s.open_files.len() {
                    s.open_files.remove(i);
                    s.active_file = match (s.open_files.len(), s.active_file) {
                        (0, _) => None,
                        (len, Some(cur)) if cur >= len => Some(len - 1),
                        (_, cur) => cur,
                    };
                    s.touch_chrome();
                }
            })
            .child(text("×").font(UI).color(p.faint));
        // Close is always shown on the active tab and revealed on hover for the rest.
        let close = if on { close } else { opencode_ui::style::hover_reveal(close) };
        strip = strip.child(
            col()
                .key(format!("file-tab-{i}"))
                .h_full()
                .shrink()
                .child(
                    row()
                        .h(32.0)
                        .pl(10.0)
                        .pr(4.0)
                        .gap(4.0)
                        .center_y()
                        .hover(p.hover.alpha(0.45))
                        .hover_group()
                        .hit()
                        .help(file.rel.clone())
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            tx.instant();
                            s.active_file = Some(i);
                            tx.scroll_into_view_in("file-tab-strip-bar", format!("file-tab-{i}"));
                            s.touch_chrome();
                        })
                        .on_secondary_press(move |s: &mut State, press, tx: &mut Tx| {
                            open_file_tab_menu(s, i, [press.x, press.y], tx);
                        })
                        .child(
                            text(title)
                                .font(if on { opencode_ui::style::UI_MED } else { UI })
                                .color(if on { p.text } else { p.muted }),
                        )
                        .child(close),
                )
                .child(
                    el()
                        .w_full()
                        .h(2.0)
                        .fill(if on { p.accent } else { rune::Color::TRANSPARENT }),
                ),
        );
    }

    let base = crate::settings::session_base(&state.prefs, p.bg_base);
    let (surface, _) = crate::settings::panel_look(&state.prefs, base);
    let fade = el()
        .key("file-tab-fade")
        .inert()
        .pin(None, Some(0.0), Some(0.0), Some(0.0))
        .w(28.0)
        .h_full()
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0.0, surface.alpha(0.0)), (1.0, surface)],
        );

    let viewport = col()
        .key("file-tab-viewport")
        .w_full()
        .h_full()
        .scroll_xy()
        .on_wheel(|s: &mut State, ev: rune::WheelEvent, tx: &mut Tx| {
            // Horizontal wheel / trackpad swipe (`dx`), or plain wheel, scrolls the strip.
            let sign = if s.prefs.invert_horizontal_scroll { -1.0 } else { 1.0 };
            let delta = sign * if ev.dx.abs() >= 0.01 { ev.dx } else { ev.dy };
            if delta.abs() < 0.01 {
                return false;
            }
            let next = (s.file_tab_scroll_x + delta).max(0.0);
            if (next - s.file_tab_scroll_x).abs() < 0.01 {
                return false;
            }
            s.file_tab_scroll_x = next;
            tx.instant();
            tx.scroll_to_x("file-tab-viewport", next);
            true
        })
        .child(strip);

    let more = row()
        .key("file-tab-more")
        .w(32.0)
        .h_full()
        .justify_center()
        .center_y()
        .hover(p.hover.alpha(0.45))
        .hit()
        .on_press(|s: &mut State, tx: &mut Tx| {
            let mut menu = opencode_ui::popup::Menu::new(crate::i18n::t("Open files"));
            for (i, file) in s.open_files.iter().enumerate() {
                let name = file.rel.rsplit('/').next().unwrap_or(&file.rel).to_owned();
                menu = menu.item(
                    opencode_ui::popup::Item::new(format!("file-tab-pick-{i}"), name)
                        .checked(s.active_file == Some(i)),
                );
            }
            opencode_ui::popup::open_drawn(
                s,
                menu,
                opencode_ui::popup::PopupAnchor::Key("file-tab-more".into()),
                tx,
                |s, picked, tx| {
                    if let Some(i) = picked
                        .and_then(|id| id.strip_prefix("file-tab-pick-"))
                        .and_then(|n| n.parse::<usize>().ok())
                        && i < s.open_files.len()
                    {
                        tx.instant();
                        s.active_file = Some(i);
                        tx.scroll_into_view_in("file-tab-strip-bar", format!("file-tab-{i}"));
                        s.touch_chrome();
                    }
                },
            );
        })
        .child(rune::icon(&rune_theme_opencode::icons::CHEVRON_DOWN, 16.0).color(p.muted));

    // Session status that normally rides in the 48 pt session header: moved here so the strip
    // replaces that header instead of stacking above it.
    let lazy_draft = state.supervisor.is_none()
        && matches!(state.active_session, Some(crate::runtime::SessionKey::Draft { .. }));
    let live = state.streaming;
    let status = state.supervisor.as_ref().map(|s| s.status().clone());
    let healthy = lazy_draft || matches!(status, Some(pi_supervisor::Status::Running));
    let breath = if live && healthy { breath(state.clock) } else { 1.0 };
    let dot = el()
        .key("file-tab-dot")
        .size(7.0, 7.0)
        .radius(3.5)
        .opacity(breath)
        .fill(if !healthy { p.danger } else if live { p.accent } else { p.success });
    let trouble: Option<(&str, bool)> = if lazy_draft {
        None
    } else {
        match &status {
            Some(pi_supervisor::Status::Running) => None,
            Some(pi_supervisor::Status::Starting) => Some(("starting", false)),
            Some(pi_supervisor::Status::Retrying { .. }) => Some(("reconnecting…", false)),
            Some(pi_supervisor::Status::Exited { .. }) => Some(("disconnected", true)),
            Some(pi_supervisor::Status::Stopped) => Some(("stopped", true)),
            None => Some(("not running", true)),
        }
    };
    let title = state
        .window_title
        .clone()
        .or_else(|| state.identity.session_name.clone());
    let mut info = row().key("file-tab-status").gap(8.0).center_y().child(dot);
    if !narrow && let Some(title) = title {
        info = info.child(text(title).font(opencode_ui::style::UI_MED).color(p.text).truncate());
    }
    info = info
        .children(trouble.map(|trouble| trouble_bits(p, trouble)))
        .child(status_chips(state, p))
        .children((!state.faults.is_empty()).then(|| diagnostics_badge(state, p)))
        .children((state.evicted > 0).then(|| {
            text(format!("{} older hidden", state.evicted)).font(UI).color(p.faint)
        }));

    let mut bar = row().key("file-tab-strip-bar").w_full().h(34.0).center_y();
    if !aside {
        bar = bar
            .child(sidebar_toggle(state, p, narrow))
            .child(crate::project_ui::label(state, p, "file-tab-project-label").shrink().min_w(0.0));
    }
    bar
        .child(session_tab)
        .child(el().key("file-tab-divider").w(1.0).h(14.0).fill(p.border))
        .child(
            col()
                .key("file-tab-viewport-wrap")
                .h_full()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(viewport)
                .child(fade),
        )
        .child(more)
        .child(
            row()
                .key("file-tab-controls")
                .gap(0.0)
                .center_y()
                .mr(16.0)
                .child(el().w(1.0).h(14.0).fill(p.border))
                .child(info)
                .child(el().w(1.0).h(14.0).fill(p.border))
                .child(terminal_toggle(state, p))
            .child(remote_toggle(state, p))
                .child(session_tree_toggle(state, p))
                .child(right_sidebar_toggle(state, p)),
        )
}

/// File-tab context menu: close this tab, the others, either side, or every tab.
fn open_file_tab_menu(state: &mut State, index: usize, at: [f32; 2], tx: &mut Tx) {
    use opencode_ui::popup::{Item, Menu, PopupAnchor};
    let len = state.open_files.len();
    let mut menu = Menu::new(crate::i18n::t("Tab actions"));
    menu = menu.item(Item::new("close-current", crate::i18n::t("Close current")));
    menu = menu.item(Item::new("close-others", crate::i18n::t("Close others")).enabled(len > 1));
    menu = menu.item(Item::new("close-left", crate::i18n::t("Close to the left")).enabled(index > 0));
    menu = menu.item(Item::new("close-right", crate::i18n::t("Close to the right")).enabled(index + 1 < len));
    menu = menu.item(Item::new("close-all", crate::i18n::t("Close all")));
    opencode_ui::popup::open_drawn(state, menu, PopupAnchor::Point(at[0], at[1]), tx, move |s, picked, _tx| {
        match picked {
            Some("close-current") => close_tabs_where(s, |i, _| i == index),
            Some("close-others") => close_tabs_where(s, |i, _| i != index),
            Some("close-left") => close_tabs_where(s, |i, _| i < index),
            Some("close-right") => close_tabs_where(s, |i, _| i > index),
            Some("close-all") => close_tabs_where(s, |_, _| true),
            _ => {}
        }
    });
}

/// Closes every open file tab matching the predicate and keeps/falls back to a sensible active
/// tab: the nearest remaining one, or the Session tab when none are left.
fn close_tabs_where(state: &mut State, should_close: impl Fn(usize, usize) -> bool) {
    let len = state.open_files.len();
    let active = state.active_file;
    let mut kept = Vec::with_capacity(len);
    let mut active_new = None;
    for (i, file) in std::mem::take(&mut state.open_files).into_iter().enumerate() {
        if should_close(i, len) {
            continue;
        }
        if active == Some(i) {
            active_new = Some(kept.len());
        }
        kept.push(file);
    }
    if active.is_some() && active_new.is_none() && !kept.is_empty() {
        active_new = Some(active.unwrap_or(0).min(kept.len() - 1));
    }
    state.open_files = kept;
    state.active_file = if state.open_files.is_empty() { None } else { active_new };
    state.touch_chrome();
}

fn no_project_session_view(p: &Pal) -> El {
    let kit = opencode_ui::palette::kit(p);
    let mark = col()
        .size(48.0, 48.0)
        .radius(14.0)
        .fill(p.accent.alpha(0.16))
        .border(1.0, p.accent.alpha(0.3))
        .center()
        .child(text("π").font(rune::TextStyle::new(24.0, 600.0)).color(p.accent));
    let open_btn = opencode_ui::widgets::button(crate::i18n::t("Open project…"), rune_kit::ButtonVariant::Contrast)
        .on_press(|_s: &mut State, tx: &mut Tx| crate::project_ui::add_project(tx))
        .build(&kit)
        .key("empty-open-project");
    col()
        .key("empty-session-state")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .center()
        .gap(12.0)
        .child(mark)
        .child(text(crate::i18n::t("Open a project to start chatting")).font(UI).color(p.muted))
        .child(open_btn)
        .child(text("Ctrl+O").font(LABEL).color(p.faint))
}

/// The session list as a drawer: absolute, 240 wide, over the panel, dismissed by the button,
/// Escape, or a press outside it.
pub fn drawer(state: &State, p: &Pal, narrow: bool) -> Option<El> {
    if !narrow || !state.sidebar_open {
        return None;
    }
    Some(
        col()
            .key("sidebar-drawer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            // The scrim, not the sheet, is what closes the drawer: a press that lands on a row
            // belongs to the row.
            .child(
                el()
                    .key("sidebar-scrim")
                    .absolute(0.0, 0.0)
                    .w_full()
                    .h_full()
                    .fill(p.scrim)
                    .on_press(|s: &mut State| {
                        s.sidebar_open = false;
                        s.touch_chrome();
                    }),
            )
            .child(
                col()
                    .key("sidebar-sheet")
                    .absolute(SHELL_INSET, SHELL_INSET)
                    .w(SIDEBAR_W)
                    .h_full()
                    .child(sidebar(state, p, None).box_shadow(opencode_ui::palette::Pal::ring_out(p.ring))),
            ),
    )
}

fn header(state: &State, p: &Pal, narrow: bool, aside: bool) -> El {
    let lazy_draft = state.supervisor.is_none()
        && matches!(state.active_session, Some(crate::runtime::SessionKey::Draft { .. }));
    let live = state.streaming;
    let status = state.supervisor.as_ref().map(|s| s.status().clone());
    // Green means "it works"; the word for it was noise. A failure is the only state that earns
    // text, because it is the only one that asks something of the user.
    let healthy = lazy_draft || matches!(status, Some(pi_supervisor::Status::Running));
    // While a turn is streaming the dot breathes: a 1.2 s sine on its opacity, read off the frame
    // clock. The timeline's Working indicator already keeps frames coming while streaming, so the
    // pulse costs no extra wakeups; a still frame catches it at whatever phase the clock holds.
    let breath = if live && healthy { breath(state.clock) } else { 1.0 };
    let dot = el()
        .key("dot")
        .size(7.0, 7.0)
        .radius(3.5)
        .opacity(breath)
        .fill(if !healthy {
            p.danger
        } else if live {
            p.accent
        } else {
            p.success
        });
    let trouble: Option<(&str, bool)> = if lazy_draft {
        None
    } else {
        match &status {
            Some(pi_supervisor::Status::Running) => None,
            Some(pi_supervisor::Status::Starting) => Some(("starting", false)),
            Some(pi_supervisor::Status::Retrying { .. }) => Some(("reconnecting…", false)),
            Some(pi_supervisor::Status::Exited { .. }) => Some(("disconnected", true)),
            Some(pi_supervisor::Status::Stopped) => Some(("stopped", true)),
            None => Some(("not running", true)),
        }
    };
    // The header names the session only when it has a name: the window is already pi, so a bare
    // "pi" beside the dot said nothing. An extension's `setTitle` outranks it: that is the name
    // the agent itself chose for this window.
    let title = state
        .window_title
        .clone()
        .or_else(|| state.identity.session_name.clone());
    let hidden = state.evicted;

    let mut head = row().key("header").w_full().h(48.0).px(16.0).gap(10.0).center_y();
    // Without an aside the header carries the way back to the list — and, in a narrow window, the
    // project it lists.
    if !aside {
        // Whatever hid the aside — a narrow window or a collapse — the same button that collapsed
        // it sits here, so the click that closed it is the click that opens it.
        head = head
            .child(sidebar_toggle(state, p, narrow))
            .child(crate::project_ui::label(state, p, "header-project-label").shrink().min_w(0.0));
    }
    head = head.child(dot);
    head = head.child(origin_badge_el(p, &state.session_origin, "header-origin-badge"));
    if narrow {
        // Two facts only: which session, and how much context it has used.
        head = head
            .children(title.map(|title| {
                text(title)
                    .font(opencode_ui::style::UI_MED)
                    .color(p.text)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
            }))
            .children(trouble.map(|trouble| trouble_bits(p, trouble)))
            .child(status_chips(state, p))
            .children((!state.faults.is_empty()).then(|| diagnostics_badge(state, p)))
            .child(terminal_toggle(state, p))
            .child(server_menu_button(p))
            .child(remote_toggle(state, p))
            .child(session_tree_toggle(state, p))
            .child(right_sidebar_toggle(state, p));
    } else {
        head = head
            .children(title.map(|title| {
                text(title)
                    .font(opencode_ui::style::UI_MED)
                    .color(p.text)
                    .truncate()
            }))
            .children(trouble.map(|trouble| trouble_bits(p, trouble)))
            .child(el().grow(1.0))
            .child(status_chips(state, p))
            .children((!state.faults.is_empty()).then(|| diagnostics_badge(state, p)))
            .child(terminal_toggle(state, p))
            .child(server_menu_button(p))
            .child(remote_toggle(state, p))
            .child(session_tree_toggle(state, p))
            .child(right_sidebar_toggle(state, p))
            .child(if hidden > 0 {
                text(format!("{hidden} older hidden")).font(UI).color(p.faint)
            } else {
                el().size(0.0, 0.0)
            });
    }
    head
}

/// `ctx.ui.setWidget` text, above or below the composer. pi draws these as plain lines in the
/// terminal; here they are a quiet mono card in the same column as everything else the composer
/// carries (`dock_w`), so a widget never widens the session column.
fn widget_block(
    state: &State,
    p: &Pal,
    placement: pi_protocol::ui::WidgetPlacement,
) -> Option<El> {
    let mut lines: Vec<&String> = Vec::new();
    for (key, widget) in &state.widgets {
        if key == crate::subagents::ASYNC_WIDGET_KEY || key == crate::subagents::INSPECT_WIDGET_KEY {
            continue;
        }
        if widget.placement == placement
            && !widget.lines.iter().any(|line| {
                line.starts_with(crate::subagents::ASYNC_WIDGET_PREFIX)
                    || line.starts_with(crate::subagents::INSPECT_WIDGET_PREFIX)
            })
        {
            lines.extend(widget.lines.iter());
        }
    }
    if lines.is_empty() {
        // Nothing to show: add no element at all, so an extension that never sets a widget does
        // not shift the composer (and the notice stack above it) by a dock gap.
        return None;
    }
    let mut block = col()
        .key(match placement {
            pi_protocol::ui::WidgetPlacement::AboveEditor => "widget-above",
            pi_protocol::ui::WidgetPlacement::BelowEditor => "widget-below",
        })
        .w_full()
        .center()
        .max_w(opencode_ui::style::dock_w())
        .padding(8.0)
        .gap(2.0)
        .radius(8.0)
        .fill(p.layer2);
    for line in lines {
        // A widget is someone's text: tabs and alignment matter, so mono and no wrapping.
        block = block.child(
            text(line.clone())
                .font(opencode_ui::style::CODE)
                .color(p.muted)
                .truncate(),
        );
    }
    Some(block)
}

/// Extension status entries (`ctx.ui.setStatus`), as one quiet line at the header's end.
fn status_chips(state: &State, p: &Pal) -> El {
    if state.statuses.is_empty() {
        return el().size(0.0, 0.0);
    }
    let joined = state.statuses.values().cloned().collect::<Vec<_>>().join(" · ");
    text(joined)
        .key("statuses")
        .font(opencode_ui::style::UI_SMALL)
        .color(p.muted)
        .truncate()
        .max_w(220.0)
}

/// The working dot's opacity at `clock` seconds: a 1.2 s sine between 0.35 and 1.
pub fn breath(clock: f64) -> f32 {
    let phase = (clock * std::f64::consts::TAU / 1.2).sin() as f32;
    0.35 + 0.65 * (phase * 0.5 + 0.5)
}

/// What the header says when pi is not running, and the way back: a restart is the user's call,
/// not something to wait out.
fn trouble_bits(p: &Pal, trouble: (&'static str, bool)) -> El {
    let (what, dead) = trouble;
    let mut row = row().key("trouble").gap(8.0).center_y().child(
        text(format!("· {what}"))
            .font(UI)
            .color(if dead { p.danger } else { p.muted }),
    );
    if dead {
        row = row.child(
            text("Restart")
                .key("restart")
                .role("button")
                .font(UI)
                .color(p.text)
                .px(6.0)
                .py(2.0)
                .radius(6.0)
                .border(1.0, p.border)
                .hover(p.hover)
                .hit()
                .on_press(|s: &mut State| crate::pi::restart(s)),
        );
    }
    row
}

/// The sort button: the label of the current key, so the list says how it is ordered without
/// opening anything; the menu behind it picks key and direction.
fn session_sort_button(state: &State, p: &Pal) -> El {
    let sort = state.session_sort;
    let (key, arrow) = if sort.key == crate::sessions::SortKey::Custom {
        (crate::i18n::t("Custom"), "")
    } else {
        let label = crate::i18n::t(sort.key.label());
        (label, if sort.ascending { "↑" } else { "↓" })
    };
    // Three bars, each shorter than the one above: the sort glyph, drawn rather than looked up
    // (the icon set has no `sort-desc`).
    let bars = col()
        .key("sort-glyph")
        .w(14.0)
        .gap(2.5)
        .child(el().w(14.0).h(1.5).radius(0.75).fill(p.icon_muted))
        .child(el().w(9.5).h(1.5).radius(0.75).fill(p.icon_muted))
        .child(el().w(5.0).h(1.5).radius(0.75).fill(p.icon_muted));
    el()
        .key("session-sort")
        .role("button")
        .label(format!("{}: {key} {arrow}", crate::i18n::t("Sort sessions by")))
        .help(format!("{} — {key} {arrow}", crate::i18n::t("Sort sessions by")))
        .h(22.0)
        .px(6.0)
        .radius(6.0)
        .center_y()
        .gap(5.0)
        .hover(p.hover)
        .hit()
        .on_press(|s: &mut State, tx: &mut Tx| crate::session_menu::open_sort_menu(s, tx))
        .child(bars)
        .children((!arrow.is_empty()).then(|| {
            text(arrow.to_owned()).font(LABEL).color(p.muted)
        }))
}

/// The reference's sidebar toggle (`sidebar-toggle.tsx`): a 28 pt square with the `LAYOUT_LEFT`
/// glyph, filled when the list is open and outlined when it is closed. It is the same control in
/// the aside's header and in the head of a window without an aside, so the click that closes the
/// list is the click that opens it again.
fn diagnostics_badge(state: &State, p: &Pal) -> El {
    row()
        .key("diagnostics-badge")
        .h(22.0)
        .px(7.0)
        .gap(4.0)
        .center_y()
        .radius(11.0)
        .fill(p.danger.alpha(0.14))
        .hover(p.hover)
        .hit()
        .on_press(|s: &mut State| crate::diagnostics::open(s))
        .child(text("⚠").font(UI).color(p.danger))
        .child(text(state.faults.len().to_string()).font(LABEL).color(p.danger))
}


static REMOTE_GLOBE_ICON: rune::Icon = rune::Icon {
    name: "pi-remote-globe",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M3 12h18M12 3c2.8 2.6 4 5.6 4 9s-1.2 6.4-4 9c-2.8-2.6-4-5.6-4-9s1.2-6.4 4-9z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};

static REMOTE_ARC_ICON: rune::Icon = rune::Icon {
    name: "pi-remote-spin-arc",
    view: 24.0,
    body: r#"<path d="M12 3.5a8.5 8.5 0 1 1-8.5 8.5" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"/>"#,
};

/// Pure color + opacity for the header globe (Preparing pulses amber; Ready states are solid).
pub(crate) fn remote_icon_visual(
    kind: crate::remote_web::RemoteLinkState,
    clock: f64,
    p: &Pal,
) -> (rune::Color, f32) {
    use crate::remote_web::RemoteLinkState::*;
    match kind {
        Preparing => {
            let wave = ((clock * 4.5).sin() * 0.5 + 0.5) as f32;
            (p.warning, 0.35 + 0.65 * wave)
        }
        PublicReady => (p.accent, 1.0),
        LanReady => (p.success, 1.0),
        Off => (p.icon_muted, 1.0),
    }
}

/// Conversation header real-time remote switch: left-click toggles live connect/disconnect;
/// right-click opens link copy & public tunnel menu. Indicator always reflects live server state.
fn remote_toggle(state: &State, p: &Pal) -> El {
    use crate::remote_web::RemoteLinkState::*;
    let kind = crate::remote_web::remote_link_state(state);
    let tun_st = crate::cf_tunnel::status();
    let clock = state.clock;
    let (ink, alpha) = remote_icon_visual(kind, clock, p);

    let tip = match kind {
        Preparing if tun_st.installing => "远程准备中：正在安装 cloudflared 组件…就绪后变为蓝色（点击取消）".to_owned(),
        Preparing if tun_st.running && tun_st.public_base.is_none() => format!("公网隧道准备中（第 {}/2 次尝试）：正在分配域名并验证公网可访问性，变蓝后即可打开（点击取消）", tun_st.probe_attempt),
        Preparing => "远程服务启动准备中…就绪后变为绿色（点击取消）".to_owned(),
        PublicReady => "公网远程已连接（域名已就绪，图标静止为蓝）· 点击关闭全部（右键复制外网链接）".to_owned(),
        LanReady => "局域网远程已连接（已就绪，图标静止为绿）· 点击关闭（右键复制链接 / 开公网隧道）".to_owned(),
        Off => {
            if let Some(err) = &tun_st.error {
                format!("公网隧道未成功：{}（点开设置查看，或右键重试公网隧道）", err.chars().take(90).collect::<String>())
            } else {
                "开启手机远程连接（点击开启；右键更多选项）".to_owned()
            }
        },
    };

    let wave = ((clock * 4.5).sin() * 0.5 + 0.5) as f32;
    let mut btn = el()
        .key("remote-quick-toggle")
        .role("button")
        .label(tip.as_str())
        .help(tip)
        .size(28.0, 28.0)
        .radius(8.0)
        .center()
        .fill(match kind {
            Preparing => p.warning.alpha(0.10 + 0.14 * wave),
            PublicReady | LanReady => p.row_active.alpha(0.45),
            Off => rune::Color::TRANSPARENT,
        })
        .hover(p.hover)
        .hit()
        .on_press(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            crate::remote_web::toggle_chat_connection(s);
        })
        .on_secondary_press(|s: &mut State, press, tx: &mut Tx| {
            open_remote_quick_menu(s, [press.x, press.y], tx);
        });

    match kind {
        Preparing => {
            btn = btn.border(1.2, p.warning.alpha(0.3 + 0.55 * wave));
            // Breathing amber globe centered + continuously rotating amber progress arc around it.
            btn = btn.child(rune::icon(&REMOTE_GLOBE_ICON, 13.0).color(ink).opacity(alpha).absolute(7.5, 7.5));
            btn = btn.child(
                rune::icon(&REMOTE_ARC_ICON, 26.0)
                    .color(p.warning)
                    .opacity(0.65 + 0.35 * wave)
                    .absolute(1.0, 1.0)
                    .rotate((clock * 5.2) as f32),
            );
            btn
        }
        _ => btn.child(rune::icon(&REMOTE_GLOBE_ICON, 16.0).color(ink)),
    }
}

fn open_remote_quick_menu(state: &mut State, at: [f32; 2], tx: &mut Tx) {
    use opencode_ui::popup::{Item, Menu, PopupAnchor};
    let server_on = crate::remote_web::status().running || state.prefs.remote_enabled;
    let web_running = crate::remote_web::status().running;
    let ext_url = crate::cf_tunnel::external_pairing_url(&state.prefs.remote_token);
    let lan_url = if web_running { crate::remote_web::status().pairing_url() } else { String::new() };
    let tunnel_on = crate::cf_tunnel::status().running;

    let mut menu = Menu::new("手机远程连接");
    menu = menu.item(Item::new("toggle", if server_on { "立即关闭远程连接" } else { "立即开启远程连接（局域网可访问）" }));
    menu = menu.separator();
    menu = menu.item(Item::new("copy-lan", "复制局域网配对链接").enabled(web_running && !lan_url.is_empty()));
    let pub_label = if crate::cf_tunnel::status().running && ext_url.is_none() { "公网域名分配准备中，请稍候…" } else { "复制公网配对链接" };
    menu = menu.item(Item::new("copy-public", pub_label).enabled(ext_url.is_some()));
    menu = menu.item(Item::new("copy-token", "复制访问令牌（纯密码）"));
    menu = menu.separator();
    if tunnel_on {
        menu = menu.item(Item::new("stop-tunnel", "停止公网隧道（保留局域网服务）"));
    } else {
        menu = menu.item(Item::new("start-tunnel", "启动公网临时隧道（Cloudflare）"));
    }
    menu = menu.separator();
    menu = menu.item(Item::new("open-docs", "打开设置与详细操作文档"));

    opencode_ui::popup::open_drawn(state, menu, PopupAnchor::Point(at[0], at[1]), tx, move |s, picked, tx| {
        match picked {
            Some("toggle") => crate::remote_web::toggle_chat_connection(s),
            Some("copy-lan") => {
                let u = crate::remote_web::status().pairing_url();
                if !u.is_empty() {
                    tx.copy(u);
                    s.note_said("已复制局域网配对链接", "手机同一 Wi-Fi 打开即自动登录");
                }
            }
            Some("copy-token") => {
                if s.prefs.remote_token.is_empty() {
                    s.prefs.remote_token = crate::remote_web::random_token();
                    crate::settings::save_prefs(s);
                }
                let t = s.prefs.remote_token.clone();
                tx.copy(t);
                s.note_said("已复制访问令牌", "纯密码已进剪贴板，可粘贴到手机令牌输入框");
            }
            Some("copy-public") => {
                if let Some(u) = crate::cf_tunnel::external_pairing_url(&s.prefs.remote_token) {
                    tx.copy(u);
                    s.note_said("已复制公网配对链接", "可直接发到手机浏览器打开");
                }
            }
            Some("start-tunnel") => match crate::remote_web::start_quick_public_tunnel(s) {
                Ok(()) => s.note_said("正在启动公网临时隧道", "约 5~15 秒分配域名，之后右键表头图标复制公网链接"),
                Err(e) => s.note_fault(e, None),
            },
            Some("stop-tunnel") => {
                crate::cf_tunnel::stop_tunnel();
                s.note_said("已停止公网隧道", "局域网远程连接仍保留");
            }
            Some("open-docs") => {
                // Open the manual directly as a modal over the current screen (no page switch needed).
                s.remote_docs_open = true;
                s.touch_chrome();
            }
            _ => {}
        }
        s.touch_chrome();
    });
}

fn terminal_toggle(state: &State, p: &Pal) -> El {
    let tip = crate::i18n::t(if state.terminal_open { "Hide terminal" } else { "Show terminal (Ctrl+Shift+T)" });
    el()
        .key("terminal-quick-toggle")
        .role("button")
        .label(tip.clone())
        .help(tip)
        .size(28.0, 28.0)
        .radius(6.0)
        .center()
        .fill(if state.terminal_open { p.row_active.alpha(0.35) } else { rune::Color::TRANSPARENT })
        .hover(p.hover)
        .hit()
        .on_press(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            crate::term::toggle(s);
        })
        .child(
            rune::icon(&rune_theme_opencode::icons::TERMINAL, 16.0)
                .color(if state.terminal_open { p.text } else { p.icon_muted }),
        )
}

fn session_tree_toggle(state: &State, p: &Pal) -> El {
    let tip = crate::i18n::t("Session tree");
    el()
        .key("session-tree-toggle")
        .role("button")
        .label(tip.clone())
        .help(tip)
        .size(28.0, 28.0)
        .radius(6.0)
        .center()
        .fill(if state.session_tree.open { p.row_active.alpha(0.35) } else { rune::Color::TRANSPARENT })
        .hover(p.hover)
        .hit()
        .on_press(|s: &mut State| crate::session_tree::open(s))
        .child(
            rune::icon(&rune_theme_opencode::icons::FORK, 16.0)
                .color(if state.session_tree.open { p.text } else { p.icon_muted }),
        )
}

/// Collapses or expands the right-hand Files & Git panel, mirroring the left sidebar toggle.
fn right_sidebar_toggle(state: &State, p: &Pal) -> El {
    let open = state.git_panel.open;
    let glyph = if open {
        &rune_theme_opencode::icons::LAYOUT_RIGHT_FULL
    } else {
        &rune_theme_opencode::icons::LAYOUT_RIGHT
    };
    let tip = crate::i18n::t(if open { "Collapse the side panel" } else { "Show the side panel" });
    el()
        .key("right-sidebar-toggle")
        .mr(-14.0)
        .role("button")
        .label(tip.clone())
        .help(tip)
        .size(28.0, 28.0)
        .radius(6.0)
        .center()
        .fill(if open { p.row_active.alpha(0.35) } else { rune::Color::TRANSPARENT })
        .hover(p.hover)
        .hit()
        .on_press(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            crate::git_panel::toggle(s);
        })
        .child(rune::icon(glyph, 16.0).color(if open { p.text } else { p.icon_muted }))
}

fn sidebar_toggle(state: &State, p: &Pal, narrow: bool) -> El {
    let open = if narrow { state.sidebar_open } else { !state.sidebar_collapsed };
    let glyph = if open {
        &rune_theme_opencode::icons::LAYOUT_LEFT_FULL
    } else {
        &rune_theme_opencode::icons::LAYOUT_LEFT
    };
    el()
        .key("sidebar-toggle")
        .role("button")
        .label(if open { "Collapse the session list" } else { "Show the session list" })
        .help(if open { "Collapse the session list" } else { "Show the session list" })
        .size(28.0, 28.0)
        .radius(6.0)
        .center()
        .hover(p.hover)
        .hit()
        .on_press(move |s: &mut State| {
            if narrow {
                s.sidebar_open = !s.sidebar_open;
            } else {
                s.sidebar_collapsed = !s.sidebar_collapsed;
                if s.sidebar_collapsed {
                    s.sidebar_open = false;
                }
            }
            s.touch_chrome();
        })
        .child(rune::icon(glyph, 16.0).color(p.icon_muted))
}

static CONTEXT_MONITOR_ICON: rune::Icon = rune::Icon {
    name: "pi-context-monitor",
    view: 24.0,
    body: r#"<rect x="3" y="4" width="18" height="12" rx="2" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="M8 20h8M12 16v4" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"#,
};

fn compact_token_count(n: u64) -> String {
    fn trim_one(v: f64) -> String {
        let s = format!("{v:.1}");
        s.strip_suffix(".0").map(str::to_owned).unwrap_or(s)
    }
    if n >= 1_000_000 {
        format!("{}M", trim_one(n as f64 / 1_000_000.0))
    } else if n >= 1_000 {
        format!("{}K", trim_one(n as f64 / 1_000.0))
    } else {
        n.to_string()
    }
}

fn context_meter_values(state: &State) -> (String, String, String, f64, bool, String) {
    let cu = state.session_stats.as_ref().and_then(|s| s.context_usage);
    let used = cu.and_then(|c| c.tokens);
    let window = cu.and_then(|c| c.context_window);
    // Right after compaction Pi returns tokens/percent = null until a fresh post-compaction
    // assistant response (Pi's own TUI footer renders "?" there, NOT 0%). Never fall back to a
    // stale pre-compaction percent in that case.
    let known_percent = if used.is_none() {
        cu.and_then(|c| c.percent)
    } else {
        cu.and_then(|c| c.percent)
            .or(state.identity.context_percent)
            .or(match (used, window) {
                (Some(u), Some(w)) if w > 0 => Some(u as f64 * 100.0 / w as f64),
                _ => None,
            })
    };
    let percent = known_percent.unwrap_or(0.0);
    let tokens_text = match (used, window) {
        (Some(u), Some(w)) if w > 0 => format!("{}/{}", compact_token_count(u), compact_token_count(w)),
        (None, Some(w)) if w > 0 => format!("?/{}", compact_token_count(w)),
        (Some(u), _) => compact_token_count(u),
        _ => known_percent.map(|p| format!("{p:.0}%")).unwrap_or_else(|| "?".into()),
    };
    // Primary label is last valid turn's cache hit (denominator input+cacheRead+cacheWrite is
    // correct because Pi's usage.input excludes cache tokens). Only when transcript has no valid
    // assistant usage yet (e.g. history not loaded) fall back to session totals and label it in tip.
    // Use the EXACT same session-wide cache-hit figure and two-decimal precision as the usage
    // modal ("Prompt cache hit"), so the strip and popup can never disagree or pin at rounded 100%.
    let session_hit = crate::usage::session_cache_hit_pct(state);
    let last_turn_hit = crate::usage::last_turn_cache_hit(state);
    let hit = session_hit.or(last_turn_hit);
    let is_zh = state.prefs.language.id() == "zh-CN";
    let hit_label = match hit {
        Some(h) if is_zh => format!("命中 {h:.2}%"),
        Some(h) => format!("hit {h:.2}%"),
        None if is_zh => "命中 --".into(),
        None => "hit --".into(),
    };
    let cost = state.identity.cost.unwrap_or_else(|| state.session_stats.as_ref().map(|s| s.cost).unwrap_or(0.0));
    let cost_text = format!("${cost:.2}");
    let last_tip = last_turn_hit.map(|h| format!("{h:.2}%")).unwrap_or_else(|| "—".into());
    let scope_tip = if session_hit.is_some() {
        if is_zh {
            format!("命中率 = 会话平均缓存命中率（与弹窗一致）；上一轮单轮命中率：{last_tip}")
        } else {
            format!("Cache hit = session average (matches popup); last-turn rate: {last_tip}")
        }
    } else if is_zh {
        format!("暂用最近单轮命中率（会话统计未加载）；{last_tip}")
    } else {
        format!("Using last-turn hit (session stats not loaded yet); {last_tip}")
    };
    (tokens_text, hit_label, cost_text, percent, known_percent.is_some(), scope_tip)
}

/// Below-composer context status row (`[icon] [bar] 678K/1M  命中 NN%  $0.00`), matching the
/// reference strip. Clicking still opens the full context & cost modal.
fn context_meter(state: &State, p: &Pal) -> El {
    let (tokens_text, hit_label, cost_text, percent, known, scope_tip) = context_meter_values(state);
    let filled = if known { (percent as f32 / 100.0).clamp(0.0, 1.0) } else { 0.0 };
    let bar_ink = if !known {
        p.muted
    } else if percent >= 95.0 {
        p.danger
    } else if percent >= 80.0 {
        p.warning
    } else {
        p.accent
    };
    let font = rune::TextStyle::new(12.0, 440.0).lh(16.0);
    let tip = format!(
        "{} · {}% · {} · {}\n{}\n{}",
        tokens_text,
        format_args!("{percent:.1}"),
        hit_label,
        cost_text,
        scope_tip,
        crate::i18n::t("Context & cost details")
    );

    row()
        .key("context-meter")
        .role("button")
        .label(tip.clone())
        .help(tip)
        .h(22.0)
        .px(4.0)
        .gap(10.0)
        .center_y()
        .radius(5.0)
        .hover(p.hover.alpha(0.35))
        .hit()
        .on_press(|s: &mut State| crate::usage::open(s))
        .child(rune::icon(&CONTEXT_MONITOR_ICON, 15.0).color(p.icon_muted))
        .child(
            el()
                .key("context-meter-bar")
                .w(34.0)
                .h(4.0)
                .radius(2.0)
                .fill(p.layer2)
                .child(
                    el()
                        .w((34.0 * filled).max(0.0))
                        .h(4.0)
                        .radius(2.0)
                        .fill(bar_ink),
                ),
        )
        .child(
            text(tokens_text)
                .key("context-meter-percent")
                .font(font)
                .color(p.muted),
        )
        .child(
            text(hit_label)
                .key("context-meter-hit")
                .font(font)
                .color(p.muted),
        )
        .child(
            text(cost_text)
                .key("context-meter-cost")
                .font(font)
                .color(p.muted),
        )
}

#[cfg(test)]
mod context_meter_unit_tests {
    use super::*;

    #[test]
    fn compaction_unknown_usage_shows_question_mark_not_zero_percent() {
        let mut state = State::default();
        state.prefs.language = crate::i18n::Language::SimplifiedChinese;
        // Simulate stale pre-compaction identity percent lingering: must NOT be used.
        state.identity.context_percent = Some(80.0);
        state.session_stats = Some(pi_protocol::response::SessionStats {
            context_usage: Some(pi_protocol::response::ContextUsage {
                tokens: None,
                context_window: Some(200_000),
                percent: None,
            }),
            ..Default::default()
        });
        let (tokens, _hit, _cost, _pct, known, _tip) = context_meter_values(&state);
        assert_eq!(tokens, "?/200K");
        assert!(!known, "unknown post-compaction usage is not treated as 0% known bar");
    }

    #[test]
    fn strip_cache_hit_matches_usage_modal_value_to_two_decimals() {
        let mut state = State::default();
        state.prefs.language = crate::i18n::Language::SimplifiedChinese;
        state.session_stats = Some(pi_protocol::response::SessionStats {
            tokens: pi_protocol::response::Tokens {
                input: 2_512_006,
                cache_read: 109_995_727,
                cache_write: 0,
                output: 1000,
                total: 113_508_733,
            },
            ..Default::default()
        });
        let (_t, hit, _c, _p, _k, tip) = context_meter_values(&state);
        // Popup computes identical value and formats {:.2}%.
        let popup_val = crate::usage::session_cache_hit_pct(&state).unwrap();
        assert_eq!(hit, format!("命中 {popup_val:.2}%"));
        assert_eq!(hit, "命中 97.77%");
        assert!(tip.contains("上一轮单轮命中率") || tip.contains("last-turn rate"));
    }

    #[test]
    fn normal_usage_formats_compact_tokens_and_exact_cost() {
        let mut state = State::default();
        state.prefs.language = crate::i18n::Language::SimplifiedChinese;
        state.identity.cost = Some(0.42);
        state.session_stats = Some(pi_protocol::response::SessionStats {
            context_usage: Some(pi_protocol::response::ContextUsage {
                tokens: Some(678_000),
                context_window: Some(1_000_000),
                percent: Some(67.8),
            }),
            ..Default::default()
        });
        let (tokens, _hit, cost, pct, known, _) = context_meter_values(&state);
        assert_eq!(tokens, "678K/1M");
        assert_eq!(cost, "$0.42");
        assert!(known && (pct - 67.8).abs() < 1e-9);
    }
}

/// Prompts pi has queued behind the running turn.
///
/// pi exposes no per-item removal, so the strip keeps Clear (returns text to the composer) and
/// adds two compact mode chips for Pi's `steeringMode` / `followUpMode` (`one-at-a-time` vs `all`).
/// While a turn is running, offer explicit Follow-up queueing above the composer. Enter keeps
/// steering immediately; this button (or Ctrl/Cmd+Enter) delivers the draft once the turn stops.
/// Rendered directly in the dock (outside upstream's toolbar memo) so visibility tracks `streaming`.
fn follow_up_bar(state: &State, p: &Pal) -> El {
    if !state.streaming {
        return el().h(0.0);
    }
    let k = kit(p);
    row()
        .key("follow-up-bar")
        .w_full()
        .py(2.0)
        .gap(8.0)
        .center_y()
        .child(
            text(crate::i18n::t("Enter steers now; queue a follow-up for after this turn:"))
                .font(LABEL)
                .color(p.faint)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(el().grow(1.0))
        .child(
            button(crate::i18n::t("Queue follow-up"), ButtonVariant::Ghost)
                .on_press(|s: &mut State| crate::pi::submit_follow_up(s))
                .build(&k)
                .help(crate::i18n::t("Queue after current turn (Ctrl/Cmd+Enter)"))
                .key("composer-follow-up"),
        )
}

fn queue_strip(state: &State, p: &Pal) -> El {
    if state.queue.is_empty() {
        return el().h(0.0);
    }
    let k = kit(p);
    let steer_word = crate::i18n::t("steering");
    let follow_word = crate::i18n::t("follow-up");
    let counts = match (state.queue.steering.len(), state.queue.follow_up.len()) {
        (steering, 0) => format!("{steering} {steer_word}"),
        (0, follow) => format!("{follow} {follow_word}"),
        (steering, follow) => format!("{steering} {steer_word} · {follow} {follow_word}"),
    };

    let mut list = col().key("queue").w_full().gap(3.0).child(
        row()
            .key("queue-header")
            .w_full()
            .h(30.0)
            .gap(6.0)
            .center_y()
            .child(text(counts).font(LABEL).color(p.muted).shrink().min_w(0.0).truncate())
            .child(el().grow(1.0))
            .child({
                let raw = if state.identity.steering_mode.is_empty() { "one-at-a-time" } else { &state.identity.steering_mode };
                button(format!("{}: {}", crate::i18n::t("Steer"), crate::i18n::t(raw)), ButtonVariant::Ghost)
                    .control_size(rune_kit::ControlSize::Small)
                    .on_press(|s: &mut State| crate::pi::cycle_steering_mode(s))
                    .build(&k)
                    .shrink_by(0.0)
                    .help(crate::i18n::t("Cycle steering delivery mode (one-at-a-time vs all)"))
                    .key("queue-mode-steer")
            })
            .child({
                let raw = if state.identity.follow_up_mode.is_empty() { "one-at-a-time" } else { &state.identity.follow_up_mode };
                button(format!("{}: {}", crate::i18n::t("Follow-up"), crate::i18n::t(raw)), ButtonVariant::Ghost)
                    .control_size(rune_kit::ControlSize::Small)
                    .on_press(|s: &mut State| crate::pi::cycle_follow_up_mode(s))
                    .build(&k)
                    .shrink_by(0.0)
                    .help(crate::i18n::t("Cycle follow-up delivery mode (one-at-a-time vs all)"))
                    .key("queue-mode-follow")
            })
            .child(
                button(crate::i18n::t("Clear"), ButtonVariant::Ghost)
                    .control_size(rune_kit::ControlSize::Small)
                    .on_press(|s: &mut State| pi::clear_queue_from_ui(s))
                    .build(&k)
                    .shrink_by(0.0)
                    .key("queue-clear"),
            ),
    );

    for (index, item) in state.queue.steering.iter().enumerate() {
        list = list.child(queue_row(p, format!("queue-s-{index}"), steer_word.as_ref(), item));
    }
    for (index, item) in state.queue.follow_up.iter().enumerate() {
        list = list.child(queue_row(p, format!("queue-f-{index}"), follow_word.as_ref(), item));
    }
    list
}

fn queue_row(p: &Pal, key: String, tag: &str, text_of_item: &str) -> El {
    row()
        .key(key)
        .w_full()
        .h(32.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .fill(p.layer2)
        .child(text(text_of_item.to_owned()).font(UI).color(p.text).truncate().grow(1.0).shrink().min_w(0.0))
        .child(text(tag).font(LABEL).color(p.faint).shrink_by(0.0))
}


/// Upstream's wide-screen toast stack pins to the window bottom (`bottom = 48.0`) and only
/// computes composer clearance in narrow windows. pi-rune keeps its non-overlap guarantee by
/// re-pinning above `composer-dock` (unless a bottom terminal occupies that edge).
fn toast_layer(state: &State, p: &opencode_ui::palette::Pal) -> Option<El> {
    opencode_ui::toast::view(state, p).map(|stack| {
        fn rect(r: [f32; 4]) -> [f32; 4] {
            r
        }
        let window = rune::memo::layout_with("window", rect);
        let dock_top = rune::memo::layout_with("composer-dock", |r| r[1])
            .or_else(|| rune::memo::layout_with("dock", |r| r[1]));
        let bottom = match (window, dock_top) {
            (Some([_, wy, _, wh]), Some(top))
                if !(state.terminal_open && state.prefs.terminal == crate::settings::TerminalPlacement::Bottom) =>
            {
                (wy + wh - top + 8.0).max(16.0)
            }
            _ => 48.0,
        };
        stack.pin(None, None, Some(32.0), Some(bottom))
    })
}

#[cfg(test)]
mod relative_time_tests {
    #[test]
    fn localises_sidebar_stamps() {
        assert_eq!(super::relative_secs(5, true), "刚刚");
        assert_eq!(super::relative_secs(45, true), "45秒");
        assert_eq!(super::relative_secs(7 * 3600, true), "7小时");
        assert_eq!(super::relative_secs(2 * 86400, true), "2天");
        assert_eq!(super::relative_secs(2 * 86400, false), "2d");
    }
}

#[cfg(test)]
mod remote_icon_visual_tests {
    use super::remote_icon_visual;
    use crate::remote_web::RemoteLinkState::*;

    #[test]
    fn preparing_is_amber_and_animated_while_ready_states_are_solid_and_distinct() {
        let p = opencode_ui::palette::pal(true);
        let (c_prep, a0) = remote_icon_visual(Preparing, 0.0, &p);
        let (_, a1) = remote_icon_visual(Preparing, 0.35, &p);
        assert_eq!(c_prep, p.warning, "preparing color is amber warning");
        assert!((a0 - a1).abs() > 0.2, "preparing opacity animates over clock: {a0} vs {a1}");
        assert!((0.34..=1.01).contains(&a0) && (0.34..=1.01).contains(&a1));

        let (c_pub, ap0) = remote_icon_visual(PublicReady, 0.0, &p);
        let (_, ap1) = remote_icon_visual(PublicReady, 0.35, &p);
        let (c_lan, al0) = remote_icon_visual(LanReady, 0.0, &p);
        assert_eq!(c_pub, p.accent);
        assert_eq!(c_lan, p.success);
        assert_ne!(c_pub, c_prep);
        assert_ne!(c_lan, c_prep);
        assert_ne!(c_pub, c_lan);
        assert_eq!(ap0, 1.0);
        assert_eq!(ap1, 1.0, "ready state never pulses");
        assert_eq!(al0, 1.0);
    }
}
