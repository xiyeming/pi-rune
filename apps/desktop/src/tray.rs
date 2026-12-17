//! System tray and the window-close confirmation.
//!
//! Rune owns the platform backends: StatusNotifierItem + `com.canonical.dbusmenu` over D-Bus on
//! Linux (KDE, waybar, XFCE, Cinnamon, …; GNOME needs the AppIndicator extension), `NSStatusBar`
//! on macOS and `Shell_NotifyIcon` on Windows. On Linux a tray host is optional, so
//! [`Tray::host_shown`](rune::Tray::host_shown) / [`TrayEvent::HostChanged`] decide whether
//! Minimize hides the window to the tray or falls back to an ordinary taskbar minimize; a hidden
//! window with no way back would be unreachable on a desktop without a tray host.
//!
//! Closing the window is intercepted by [`on_close_request`]:
//! * `Ask` opens the two-button Minimize / Close card with "Don't ask again";
//! * `Minimize` hides to the tray (or minimizes normally without a tray host);
//! * `Close` shuts pi and tasks down and quits.
//!
//! Checking "Don't ask again" persists the chosen behavior as `settings.json.close_behavior`,
//! which Settings › General also exposes.

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use opencode_ui::dialog::DialogSize;
use opencode_ui::palette::Pal;
use opencode_ui::widgets::{dialog_card, sized_modal, DialogKind, Fit, BODY};
use rune::{Cx, CloseResponse, El, Key, KeyEvent, Tray, TrayError, TrayEvent, TrayIcon, TrayItem, TraySpec, Tx, col, el, row, text};
use rune_kit::ButtonVariant;

use crate::i18n::Language;
use crate::settings::CloseBehavior;
use crate::state::State;

/// The live tray icon and the queue its callback feeds; drained by [`poll`].
pub struct TrayState {
    tray: Tray,
    events: Receiver<TrayEvent>,
}

/// State of the window-close confirmation card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClosePrompt {
    /// "Don't ask again": persist the chosen action when a button is pressed.
    pub remember: bool,
}

/// Which button the user chose in the close confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseChoice {
    Minimize,
    Close,
}

fn tray_icon() -> Result<TrayIcon, TrayError> {
    #[cfg(target_os = "macos")]
    {
        // A template image uses only its alpha in the menu bar, so AppKit recolours it for light
        // and dark menu bars and it never shows a dark square.
        Ok(TrayIcon::from_png_resized(include_bytes!("../assets/tray-icon.png"), 22)?
            .with_representation(TrayIcon::from_png_resized(include_bytes!("../assets/tray-icon.png"), 44)?)
            .point_size(22.0, 22.0)
            .template(true))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(TrayIcon::from_png_resized(include_bytes!("../assets/icon.png"), 22)?
            .with_representation(TrayIcon::from_png_resized(include_bytes!("../assets/icon.png"), 44)?))
    }
}

fn menu_items(language: Language) -> Vec<TrayItem> {
    vec![
        TrayItem::action("show", crate::i18n::t_in(language, "Show window")),
        TrayItem::Separator,
        TrayItem::action("quit", crate::i18n::t_in(language, "Quit pi-rune")),
    ]
}

fn tooltip(state: &State) -> String {
    match state.window_title.as_deref().map(str::trim).filter(|title| !title.is_empty()) {
        Some(title) => format!("pi-rune — {title}"),
        None => "pi-rune".to_owned(),
    }
}

/// Creates the tray once the window exists (on the UI thread, as AppKit requires). Failure is not
/// fatal: the close dialog still works and Minimize falls back to the taskbar.
pub fn init(state: &mut State) {
    if state.tray.is_some() {
        return;
    }
    let icon = match tray_icon() {
        Ok(icon) => icon,
        Err(error) => {
            eprintln!("pi-client: could not load tray icon: {error}");
            state.tray_host = Some(false);
            return;
        }
    };
    let language = state.prefs.language;
    let spec = TraySpec::new("pi-rune", "pi-rune", icon)
        .tooltip(tooltip(state))
        .menu(menu_items(language));
    let (sender, events) = mpsc::channel::<TrayEvent>();
    let sender = Arc::new(Mutex::new(sender));
    let waker = state
        .pi_waker
        .clone()
        .unwrap_or_else(|| Arc::new(|| {}) as rune::Waker);
    match Tray::new(spec, move |event| {
        if let Ok(queue) = sender.lock() {
            let _ = queue.send(event);
        }
        waker();
    }) {
        Ok(tray) => {
            // Linux resolves host_shown asynchronously (HostChanged follows); macOS is always
            // true; Windows reports pending/registered.
            state.tray_host = tray.host_shown();
            state.tray_menu_language = Some(language);
            state.tray_tooltip = Some(tooltip(state));
            state.tray = Some(TrayState { tray, events });
        }
        Err(error) => {
            eprintln!("pi-client: system tray unavailable: {error}");
            state.tray_host = Some(false);
        }
    }
}

/// Whether hiding the window leaves a tray icon the user can click to restore it. On Linux without
/// a StatusNotifier host (plain GNOME, some minimal WMs) this is false and Minimize falls back to
/// the taskbar.
pub fn tray_available(state: &State) -> bool {
    match state.tray_host {
        Some(shown) => shown,
        None => state.tray.is_some() && cfg!(any(target_os = "macos", target_os = "windows")),
    }
}

fn refresh_tray(state: &mut State) {
    // Use the persisted preference rather than the thread-local active language: the tray may be
    // refreshed from a poll before or after the frame applies `language`, and the menu must follow
    // Settings live.
    let language = state.prefs.language;
    let next_tooltip = tooltip(state);
    let Some(tray) = state.tray.as_ref() else { return };
    if state.tray_menu_language != Some(language) {
        tray.tray.set_menu(menu_items(language));
        state.tray_menu_language = Some(language);
    }
    if state.tray_tooltip.as_deref() != Some(next_tooltip.as_str()) {
        tray.tray.set_tooltip(next_tooltip.clone());
        state.tray_tooltip = Some(next_tooltip);
    }
}

/// Drains tray events and updates the menu/tooltip; called from `pi::poll` so it also runs while
/// the window is hidden.
pub fn poll(state: &mut State, tx: &mut Tx) -> bool {
    let events = match state.tray.as_ref() {
        Some(tray) => {
            let mut drained = Vec::new();
            while let Ok(event) = tray.events.try_recv() {
                drained.push(event);
            }
            drained
        }
        None => return false,
    };
    let mut changed = false;
    for event in events {
        match event {
            TrayEvent::Activate { token } => {
                show_window(state, token.as_deref());
                changed = true;
            }
            TrayEvent::Menu(id) => match id.as_str() {
                "show" => {
                    show_window(state, None);
                    changed = true;
                }
                "quit" => {
                    quit(state, tx);
                    changed = true;
                }
                _ => {}
            },
            TrayEvent::MenuOpened => refresh_tray(state),
            TrayEvent::HostChanged(shown) => {
                state.tray_host = Some(shown);
                changed = true;
            }
            TrayEvent::FilesDropped(_) => {}
            _ => {}
        }
    }
    refresh_tray(state);
    changed
}

fn show_window(state: &State, token: Option<&str>) {
    let Some(window) = state.window_handle.clone() else { return };
    match token.map(str::trim).filter(|token| !token.is_empty()) {
        Some(token) => window.activate(token),
        None => window.open(),
    }
}

fn minimize_window(state: &mut State, tx: &mut Tx) {
    if tray_available(state) && state.window_handle.is_some() {
        if let Some(window) = state.window_handle.clone() {
            window.hide();
        }
    } else {
        // No usable tray host: an ordinary minimize keeps the window reachable from the taskbar
        // or dock instead of hiding it somewhere with no icon to restore it.
        tx.minimize();
        if state.tray.is_some() && !state.tray_warned {
            state.tray_warned = true;
            state.note_said(
                "System tray unavailable",
                "the window was minimized to the taskbar instead",
            );
        }
    }
}

fn quit(state: &mut State, tx: &mut Tx) {
    // Quitting is the one path that must stop the pi child and task runners; the app's `on_quit`
    // hook covers system quits, and doing it here as well makes the tray/close path explicit.
    crate::pi::shutdown(state, tx);
    tx.quit();
}

/// The native close button / Alt+F4 / ⌘W route through here (see `App::on_close_request`).
pub fn on_close_request(state: &mut State, tx: &mut Tx) -> CloseResponse {
    if state.close_prompt.is_some() {
        return CloseResponse::Defer;
    }
    match state.prefs.close_behavior {
        CloseBehavior::Ask => {
            state.close_prompt = Some(ClosePrompt::default());
            state.touch_chrome();
        }
        CloseBehavior::Minimize => minimize_window(state, tx),
        CloseBehavior::Close => quit(state, tx),
    }
    CloseResponse::Defer
}

/// Applies a choice from the close confirmation. `remember` persists it as the close behavior.
pub fn choose_close(state: &mut State, choice: CloseChoice, tx: &mut Tx) {
    let remember = state.close_prompt.take().is_some_and(|prompt| prompt.remember);
    if remember {
        state.prefs.close_behavior = match choice {
            CloseChoice::Minimize => CloseBehavior::Minimize,
            CloseChoice::Close => CloseBehavior::Close,
        };
        crate::settings::save_prefs(state);
    }
    match choice {
        CloseChoice::Minimize => minimize_window(state, tx),
        CloseChoice::Close => quit(state, tx),
    }
    state.touch_chrome();
}

/// Escape / clicking outside: stay in the app.
pub fn cancel_close(state: &mut State) {
    state.close_prompt = None;
    state.touch_chrome();
}

/// The close card is modal: it swallows every key while open. Enter minimizes (the safe default),
/// Space toggles "Don't ask again", Escape cancels.
pub fn close_prompt_keys(state: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if state.close_prompt.is_none() {
        return false;
    }
    match &ev.key {
        Key::Escape => cancel_close(state),
        Key::Enter => choose_close(state, CloseChoice::Minimize, tx),
        Key::Text(text) if text == " " => {
            if let Some(prompt) = state.close_prompt.as_mut() {
                prompt.remember = !prompt.remember;
            }
            state.touch_chrome();
        }
        _ => {}
    }
    true
}

fn button(p: &Pal, key: &str, label: &str, primary: bool, danger: bool, choice: CloseChoice) -> El {
    let k = opencode_ui::palette::kit(p);
    let variant = if danger {
        ButtonVariant::Danger
    } else if primary {
        ButtonVariant::Contrast
    } else {
        ButtonVariant::Ghost
    };
    opencode_ui::widgets::button(label, variant)
        .on_press(move |s: &mut State, tx: &mut Tx| choose_close(s, choice, tx))
        .build(&k)
        .key(key)
}

/// The Minimize / Close card, drawn above every other layer.
pub fn close_layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let prompt = state.close_prompt.as_ref()?;
    let colors = *crate::view::palette();
    let p: &Pal = &colors;
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let win = [win[0].max(0.0), win[1].max(0.0)];
    let label = crate::i18n::t("Don't ask again");
    let card = dialog_card(p, DialogKind::Form)
        .border(1.5, p.text.alpha(0.28))
        .key("close-prompt")
        .role("dialog")
        .label(crate::i18n::t("Close pi-rune?"))
        .clip_soft(0.0)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| cancel_close(s))
        .child(
            col()
                .key("close-prompt-head")
                .w_full()
                .padding(16.0)
                .gap(4.0)
                .child(
                    text(crate::i18n::t("Close pi-rune?"))
                        .font(opencode_ui::dialog::TITLE)
                        .color(p.text),
                )
                .child(
                    text(crate::i18n::t("Minimize keeps pi running in the background. Close stops all sessions and tasks."))
                        .font(BODY)
                        .color(p.muted)
                        .wrap(),
                )
                .child(
                    row()
                        .key("close-prompt-remember")
                        .role("checkbox")
                        .label(label.clone())
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .mt(6.0)
                        .hit()
                        .on_press(|s: &mut State| {
                            if let Some(prompt) = s.close_prompt.as_mut() {
                                prompt.remember = !prompt.remember;
                            }
                            s.touch_chrome();
                        })
                        .child(
                            row()
                                .size(16.0, 16.0)
                                .radius(4.0)
                                .center()
                                .border(1.0, if prompt.remember { p.accent.alpha(0.55) } else { p.border })
                                .fill(if prompt.remember { p.accent.alpha(0.18) } else { rune::Color::TRANSPARENT })
                                .children(prompt.remember.then(|| {
                                    text("✓").font(opencode_ui::style::UI_SMALL).color(p.accent)
                                })),
                        )
                        .child(
                            text(label)
                                .font(opencode_ui::style::UI_SMALL)
                                .color(p.muted),
                        ),
                ),
        )
        .child(
            row()
                .key("close-prompt-foot")
                .w_full()
                .padding(16.0)
                .gap(8.0)
                .child(el().grow(1.0))
                .child(button(
                    p,
                    "close-prompt-minimize",
                    &crate::i18n::t("Minimize"),
                    true,
                    false,
                    CloseChoice::Minimize,
                ))
                .child(button(
                    p,
                    "close-prompt-close",
                    &crate::i18n::t("Close"),
                    false,
                    true,
                    CloseChoice::Close,
                )),
        );
    let children = sized_modal("close-prompt-modal", p, DialogSize::Normal, Fit::Content, win, card);
    Some(
        col()
            .key("close-prompt-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(children),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolated(prefix: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        crate::projects::set_config_dir_override(Some(dir.clone()));
        dir
    }

    #[test]
    fn close_behaviors_round_trip_and_parse() {
        assert_eq!(CloseBehavior::parse("ask"), Some(CloseBehavior::Ask));
        assert_eq!(CloseBehavior::parse("minimize"), Some(CloseBehavior::Minimize));
        assert_eq!(CloseBehavior::parse("close"), Some(CloseBehavior::Close));
        assert_eq!(CloseBehavior::parse("bogus"), None);
        assert_eq!(CloseBehavior::default(), CloseBehavior::Ask);
        let dir = isolated("pi-close-behavior");
        let prefs = crate::settings::Prefs {
            close_behavior: CloseBehavior::Minimize,
            ..crate::settings::Prefs::default()
        };
        crate::settings::save(&dir, &prefs).unwrap();
        assert_eq!(crate::settings::load(&dir).close_behavior, CloseBehavior::Minimize);
    }

    #[test]
    fn asking_then_remembering_minimize_persists_and_skips_the_next_prompt() {
        let dir = isolated("pi-close-prompt");
        let mut state = State::default();
        let mut tx = Tx::default();
        assert_eq!(on_close_request(&mut state, &mut tx), CloseResponse::Defer);
        assert_eq!(state.close_prompt, Some(ClosePrompt { remember: false }));
        // Space ticks the remember box.
        let space = KeyEvent { key: Key::Text(" ".into()), mods: rune::Mods::default() };
        assert!(close_prompt_keys(&mut state, &space, &mut tx));
        assert_eq!(state.close_prompt, Some(ClosePrompt { remember: true }));
        // Enter chooses Minimize (the safe default) and persists it because remember is ticked.
        let enter = KeyEvent { key: Key::Enter, mods: rune::Mods::default() };
        assert!(close_prompt_keys(&mut state, &enter, &mut tx));
        assert!(state.close_prompt.is_none());
        assert_eq!(state.prefs.close_behavior, CloseBehavior::Minimize);
        assert_eq!(crate::settings::load(&dir).close_behavior, CloseBehavior::Minimize);
        // Next close request minimizes directly, without another card.
        assert_eq!(on_close_request(&mut state, &mut tx), CloseResponse::Defer);
        assert!(state.close_prompt.is_none());
    }

    #[test]
    fn escape_cancels_without_changing_the_close_behavior() {
        let _dir = isolated("pi-close-escape");
        let mut state = State::default();
        let mut tx = Tx::default();
        on_close_request(&mut state, &mut tx);
        let escape = KeyEvent { key: Key::Escape, mods: rune::Mods::default() };
        assert!(close_prompt_keys(&mut state, &escape, &mut tx));
        assert!(state.close_prompt.is_none());
        assert_eq!(state.prefs.close_behavior, CloseBehavior::Ask);
    }

    #[test]
    fn remember_close_persists_quit_and_skips_the_next_prompt() {
        let dir = isolated("pi-close-remember");
        let mut state = State::default();
        let mut tx = Tx::default();
        on_close_request(&mut state, &mut tx);
        state.close_prompt.as_mut().unwrap().remember = true;
        choose_close(&mut state, CloseChoice::Close, &mut tx);
        assert!(state.close_prompt.is_none());
        assert_eq!(state.prefs.close_behavior, CloseBehavior::Close);
        assert_eq!(crate::settings::load(&dir).close_behavior, CloseBehavior::Close);
        assert_eq!(on_close_request(&mut state, &mut tx), CloseResponse::Defer);
        assert!(state.close_prompt.is_none());
    }

    #[test]
    fn tray_menu_and_close_card_strings_are_translated() {
        crate::i18n::set(Language::SimplifiedChinese);
        assert_eq!(crate::i18n::t("Minimize"), "最小化");
        assert_eq!(crate::i18n::t("Don't ask again"), "不再提示");
        assert_eq!(crate::i18n::t("Close pi-rune?"), "关闭 pi-rune？");
        assert_eq!(crate::i18n::t("Show window"), "显示窗口");
        assert_eq!(crate::i18n::t("Quit pi-rune"), "退出 pi-rune");
        crate::i18n::set(Language::English);
        // The tray menu itself follows the persisted language, not just the close card.
        let labels = |language: Language| -> Vec<String> {
            menu_items(language)
                .into_iter()
                .filter_map(|item| match item {
                    TrayItem::Action { label, .. } => Some(label),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(labels(Language::English), vec!["Show window", "Quit pi-rune"]);
        assert_eq!(labels(Language::SimplifiedChinese), vec!["显示窗口", "退出 pi-rune"]);
    }

    #[test]
    fn tray_availability_tracks_the_host_state() {
        let mut state = State::default();
        assert!(!tray_available(&state), "no tray means fall back to a taskbar minimize");
        state.tray_host = Some(false);
        assert!(!tray_available(&state));
        state.tray_host = Some(true);
        assert!(tray_available(&state));
    }
}
