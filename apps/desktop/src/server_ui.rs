//! Shared UI for multi-server profiles: edit modal (used by quick entry AND Settings), settings
//! list section, quick-entry popup menus and per-remote-row context menu.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use opencode_ui::dialog::DialogSize;
use opencode_ui::palette::{Pal, kit};
use opencode_ui::popup::{self, Item, Menu, PopupAnchor};
use opencode_ui::style::{UI, UI_MED, UI_SMALL};
use opencode_ui::widgets::{BODY, DialogKind, Fit, button, dialog_card, sized_modal};
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};

use crate::servers::{self, ServerProfile, SessionTarget};
use crate::state::{Confirm, ConfirmAction, State};

fn t(key: &str) -> String {
    crate::i18n::t(key).into_owned()
}

pub struct ServerProfileModal {
    pub editing_id: Option<String>,
    pub name: TextEdit,
    pub url: TextEdit,
    pub token: TextEdit,
    pub workspace: TextEdit,
    pub token_reveal: bool,
    pub show_workspaces: bool,
    pub workspaces: Vec<String>,
    pub testing: bool,
    pub test_message: Option<String>,
    pub test_ok: bool,
    pub error: Option<String>,
    test_rx: Option<mpsc::Receiver<TestOutcome>>,
}

type TestOutcome = Result<(Vec<String>, String, String, u64), String>;

fn clean_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) || trimmed.len() < 9 {
        return Err(crate::i18n::t("URL must start with http:// or https://").into_owned());
    }
    Ok(trimmed.to_owned())
}

fn run_connection_test(base_url: &str, token: &str) -> TestOutcome {
    let started = Instant::now();
    let base = clean_url(base_url)?;
    let agent = {
        let mut config = net_trust::with_external_buffers(net_trust::agent_config_for(&base));
        config = config.timeout_global(Some(Duration::from_secs(10)));
        net_trust::build_agent(config.build())
    };
    let health_url = format!("{base}/api/health");
    let mut resp = agent.get(&health_url).call().map_err(|e| format!("{e}"))?;
    if resp.status().as_u16() != 200 {
        return Err(format!("health HTTP {}", resp.status().as_u16()));
    }
    let htext = resp.body_mut().read_to_string().unwrap_or_default();
    let policy = serde_json::from_str::<serde_json::Value>(&htext)
        .ok()
        .and_then(|v| v.get("policy").and_then(|p| p.as_str()).map(str::to_owned))
        .unwrap_or_default();
    let rp = crate::remote_backend::RemoteServerProfile { base_url: base, token: token.to_owned(), workspace: String::new() };
    match crate::remote_backend::fetch_overview(&rp, Duration::from_secs(10)) {
        Ok(ov) => {
            let latency = started.elapsed().as_millis() as u64;
            Ok((ov.workspaces, ov.default_cwd, policy, latency))
        }
        Err(err) => {
            if err.contains("401") {
                Err(format!("{} ({err})", t("401 invalid token or insufficient scope")))
            } else if err.contains("forbidden host") || err.contains("403") {
                Err(format!("{} ({err})", t("Host allowlist rejected (server needs --public-base or --extra-host)")))
            } else {
                Err(err)
            }
        }
    }
}

impl ServerProfileModal {
    fn poll_test(&mut self) -> bool {
        let result = self.test_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        let Some(outcome) = result else { return false };
        self.testing = false;
        self.test_rx = None;
        match outcome {
            Ok((workspaces, default_cwd, policy, latency)) => {
                self.test_ok = true;
                if self.workspace.text.trim().is_empty() {
                    self.workspace = TextEdit::new(default_cwd);
                }
                self.workspaces = workspaces;
                self.show_workspaces = !self.workspaces.is_empty();
                self.test_message = Some(format!("{} · policy {policy} · {latency} ms", t("Connected")));
            }
            Err(err) => {
                self.test_ok = false;
                self.test_message = Some(format!("{}: {err}", t("Connection failed")));
            }
        }
        true
    }
}

pub fn open_add_modal(state: &mut State) {
    state.server_modal = Some(ServerProfileModal {
        editing_id: None,
        name: TextEdit::new(""),
        url: TextEdit::new(""),
        token: TextEdit::new(""),
        workspace: TextEdit::new(""),
        token_reveal: true,
        show_workspaces: false,
        workspaces: Vec::new(),
        testing: false,
        test_message: None,
        test_ok: false,
        error: None,
        test_rx: None,
    });
    state.touch_chrome();
}

pub fn open_edit_modal(state: &mut State, server_id: &str) {
    let Some(p) = state.server_profiles.iter().find(|p| p.id == server_id) else { return };
    state.server_modal = Some(ServerProfileModal {
        editing_id: Some(p.id.clone()),
        name: TextEdit::new(p.name.clone()),
        url: TextEdit::new(p.base_url.clone()),
        token: TextEdit::new(p.token.clone()),
        workspace: TextEdit::new(p.default_workspace.clone()),
        token_reveal: false,
        show_workspaces: false,
        workspaces: Vec::new(),
        testing: false,
        test_message: None,
        test_ok: false,
        error: None,
        test_rx: None,
    });
    state.touch_chrome();
}

pub fn poll_modal(state: &mut State) -> bool {
    let mut changed = false;
    if let Some(m) = state.server_modal.as_mut() {
        changed |= m.poll_test();
    }
    changed
}

pub fn modal_keys(state: &mut State, ev: &KeyEvent) -> bool {
    if state.server_modal.is_none() {
        return false;
    }
    if ev.key == Key::Escape && state.confirm.is_none() {
        state.server_modal = None;
        state.touch_chrome();
        return true;
    }
    false
}

fn start_modal_test(state: &mut State) {
    let Some(m) = state.server_modal.as_mut() else { return };
    if m.testing {
        return;
    }
    let base = match clean_url(&m.url.text) {
        Ok(b) => b,
        Err(e) => {
            m.error = Some(e);
            return;
        }
    };
    let token = m.token.text.clone();
    let (tx, rx) = mpsc::channel();
    m.test_rx = Some(rx);
    m.testing = true;
    m.error = None;
    m.test_message = None;
    let waker = state.pi_waker.clone();
    let spawned = std::thread::Builder::new()
        .name("pi-server-test".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            let res = run_connection_test(&base, &token);
            let _ = tx.send(res);
            if let Some(w) = waker {
                w();
            }
        });
    if spawned.is_err() {
        m.testing = false;
        m.test_message = Some(t("Could not start connection test worker"));
    }
}

fn save_modal(state: &mut State) {
    let Some(m) = state.server_modal.as_ref() else { return };
    if m.testing {
        // Allow saving while a test is still running; it finishes harmlessly on its own thread.
    }
    let url = match clean_url(&m.url.text) {
        Ok(u) => u,
        Err(e) => {
            if let Some(mm) = state.server_modal.as_mut() { mm.error = Some(e); }
            state.touch_chrome();
            return;
        }
    };
    if m.token.text.trim().is_empty() {
        if let Some(mm) = state.server_modal.as_mut() {
            mm.error = Some(t("Access token must not be empty"));
        }
        state.touch_chrome();
        return;
    }
    let name = m.name.text.trim().to_owned();
    let name = if name.is_empty() { servers::default_name_from_url(&url) } else { name };
    let workspace = m.workspace.text.trim().to_owned();
    let dir = crate::projects::config_dir();
    let editing_id = m.editing_id.clone();
    let new_id = match &editing_id {
        Some(id) => id.clone(),
        None => servers::new_profile_id(&state.server_profiles),
    };
    let profile = ServerProfile {
        id: new_id.clone(),
        name,
        base_url: url,
        token: m.token.text.trim().to_owned(),
        default_workspace: workspace,
    };
    let mut list = state.server_profiles.clone();
    match editing_id {
        Some(id) => {
            if let Some(slot) = list.iter_mut().find(|p| p.id == id) {
                *slot = profile.clone();
            } else {
                list.push(profile.clone());
            }
        }
        None => list.push(profile.clone()),
    }
    if let Err(err) = servers::save_profiles(&dir, &list) {
        if let Some(mm) = state.server_modal.as_mut() {
            mm.error = Some(format!("{}: {err}", t("Save failed")))
        }
        state.touch_chrome();
        return;
    }
    state.server_profiles = list;
    state.server_profiles_loaded = true;
    // Force overview/health refresh for this profile now.
    state.server_overviews.remove(&new_id);
    state.server_last_fetch.remove(&new_id);
    servers::spawn_overview_fetch(state, &profile);
    state.server_modal = None;
    state.note_said(crate::i18n::t("Server saved"), profile.name);
    state.touch_chrome();
}

fn form_field(
    state: &State,
    p: &Pal,
    title: &str,
    placeholder: &str,
    key: &str,
    which: FieldSlot,
) -> El {
    let te = match which {
        FieldSlot::Name => state.server_modal.as_ref().map(|m| &m.name),
        FieldSlot::Url => state.server_modal.as_ref().map(|m| &m.url),
        FieldSlot::Token => state.server_modal.as_ref().map(|m| &m.token),
        FieldSlot::Workspace => state.server_modal.as_ref().map(|m| &m.workspace),
    };
    let Some(te) = te else { return el() };
    let input = opencode_ui::style::field(te, BODY)
        .key(format!("{key}-input"))
        .w_full()
        .color(p.text)
        .caret(p.text, p.selection)
        .placeholder(placeholder.to_owned(), p.faint)
        .on_edit_opt(move |s: &mut State| match (which, s.server_modal.as_mut()) {
            (FieldSlot::Name, Some(m)) => Some(&mut m.name),
            (FieldSlot::Url, Some(m)) => Some(&mut m.url),
            (FieldSlot::Token, Some(m)) => Some(&mut m.token),
            (FieldSlot::Workspace, Some(m)) => Some(&mut m.workspace),
            _ => None,
        });
    let input = if matches!(which, FieldSlot::Name | FieldSlot::Url | FieldSlot::Token) {
        input.on_submit(|s: &mut State, _tx| save_modal(s))
    } else {
        input
    };
    col()
        .w_full()
        .gap(4.0)
        .child(text(title.to_owned()).font(UI_SMALL).color(p.muted))
        .child(
            row()
                .w_full()
                .min_h(34.0)
                .px(8.0)
                .radius(6.0)
                .fill(p.layer2)
                .border(1.0, p.border)
                .center_y()
                .child(input),
        )
}

#[derive(Clone, Copy)]
enum FieldSlot {
    Name,
    Url,
    Token,
    Workspace,
}

pub fn modal_layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let m = state.server_modal.as_ref()?;
    let colors = *crate::view::palette();
    let p: &Pal = &colors;
    let win = cx.layout_size("window").unwrap_or([1100.0, 780.0]);

    let card_title = if m.editing_id.is_some() { t("Edit remote server") } else { t("Add remote server") };

    // Token row: masked summary by default (never write bullet chars into TextEdit.text).
    let token_block = if m.token_reveal {
        form_field(state, p, &t("Access token (full / admin)"), &t("Paste pi-rune-server token"), "srv-modal-token", FieldSlot::Token)
    } else {
        let masked = if m.token.text.is_empty() { t("Not set (click Show / edit)") } else { format!("{} ({} {})", t("Set"), m.token.text.trim().chars().count(), t("chars")) };
        col().w_full().gap(4.0).child(text(t("Access token (full / admin)")).font(UI_SMALL).color(p.muted)).child(
            row().w_full().min_h(34.0).px(8.0).gap(8.0).radius(6.0).fill(p.layer2).border(1.0, p.border).center_y()
                .child(text(masked).font(UI).color(p.text).grow(1.0).shrink().truncate_fade())
                .child(
                    row().h(24.0).px(8.0).radius(5.0).fill(p.layer1).border(1.0, p.border).center_y().hit()
                        .on_press(|s: &mut State| {
                            if let Some(mm) = s.server_modal.as_mut() { mm.token_reveal = true; }
                            s.touch_chrome();
                        })
                        .child(text(t("Show / edit")).font(UI_SMALL).color(p.text)),
                ),
        )
    };

    // Optional workspace choices fetched from server overview/test.
    let mut ws_choices = row().w_full().gap(6.0);
    if m.show_workspaces && !m.workspaces.is_empty() {
        for (i, ws) in m.workspaces.iter().take(5).enumerate() {
            let w = ws.clone();
            ws_choices = ws_choices.child(
                row().key(format!("srv-ws-choice-{i}")).h(22.0).px(6.0).radius(4.0).fill(p.layer2).border(0.5, p.border).hit()
                    .help(ws.clone())
                    .on_press(move |s: &mut State| {
                        if let Some(mm) = s.server_modal.as_mut() { mm.workspace = TextEdit::new(w.clone()); }
                        s.touch_chrome();
                    })
                    .child(text(ws.as_str()).font(UI_SMALL).color(p.accent).truncate()),
            );
        }
    }

    let test_line = m.test_message.as_ref().map(|msg| {
        text(msg.clone()).font(UI_SMALL).color(if m.test_ok { p.success } else { p.danger }).wrap()
    });
    let err_line = m.error.as_ref().map(|msg| {
        text(msg.clone()).font(UI_SMALL).color(p.danger).wrap()
    });

    let buttons = row().w_full().gap(8.0).justify_end().center_y()
        .child(button(t("Cancel"), rune_kit::ButtonVariant::Ghost).on_press(|s: &mut State| {
            s.server_modal = None;
            s.touch_chrome();
        }).build(&kit(p)).key("srv-modal-cancel"))
        .child(button(if m.testing { t("Testing…") } else { t("Test connection") }, rune_kit::ButtonVariant::Ghost).on_press(|s: &mut State| start_modal_test(s)).build(&kit(p)).key("srv-modal-test"))
        .child(button(t("Save"), rune_kit::ButtonVariant::Contrast).on_press(|s: &mut State| save_modal(s)).build(&kit(p)).key("srv-modal-save"));

    let card = dialog_card(p, DialogKind::Form)
        .border(1.5, p.text.alpha(0.24))
        .key("server-profile-modal-card")
        .role("dialog")
        .label(card_title.as_str())
        .clip_soft(0.0)
        .modal_tx(true, |s: &mut State, _tx| {
            s.server_modal = None;
            s.touch_chrome();
        })
        .child(
            col().w_full().px(18.0).pt(16.0).pb(8.0).gap(4.0)
                .child(text(card_title.clone()).font(opencode_ui::dialog::TITLE).color(p.text))
                .child(text(t("Saved to remote-servers.json (mode 0600)")).font(UI_SMALL).color(p.muted)),
        )
        .child(
            col().w_full().px(18.0).py(8.0).gap(12.0)
                .child(form_field(state, p, &t("Name (optional, defaults to host)"), &t("e.g. VPS main"), "srv-modal-name", FieldSlot::Name))
                .child(form_field(state, p, &t("Server URL"), "https://pi.example.com or http://100.x.y.z:4179", "srv-modal-url", FieldSlot::Url))
                .child(token_block)
                .child(form_field(state, p, &t("Default workspace (optional, inside server --workspace)"), &t("Optional; defaults to server defaultCwd"), "srv-modal-ws", FieldSlot::Workspace))
                .children((m.show_workspaces && !m.workspaces.is_empty()).then_some(ws_choices))
                .children(test_line)
                .children(err_line),
        )
        .child(col().w_full().px(18.0).py(14.0).child(buttons));

    let children = sized_modal("server-profile-modal", p, DialogSize::Normal, Fit::Content, win, card);
    Some(col().key("server-profile-overlay").absolute(0.0, 0.0).w_full().h_full().children(children))
}

// ---- Settings section -------------------------------------------------------------------------

fn sbtn(p: &Pal, key: &str, label: &str, f: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    button(label.to_owned(), rune_kit::ButtonVariant::Ghost)
        .on_press(f)
        .build(&kit(p))
        .key(key.to_owned())
}

pub fn settings_section(state: &State, p: &Pal) -> El {
    let mut rows: Vec<El> = Vec::new();

    // Global new-session default target: Local / Last used.
    let default_mode = state.prefs.new_session_target.as_str();
    let local_active = default_mode == "local";
    let last_active = default_mode == "last";
    let chip_row = |key: &'static str, label: String, active: bool, help: String| {
        row()
            .key(key)
            .h(26.0)
            .px(11.0)
            .radius(6.0)
            .gap(6.0)
            .center_y()
            .fill(if active { p.accent.alpha(0.22) } else { p.layer2 })
            .border(1.0, if active { p.accent.alpha(0.6) } else { p.border })
            .help(help)
            .hit()
            .child(text(label).font(UI_SMALL).color(if active { p.accent } else { p.text }))
    };
    let chips = row().gap(8.0)
        .child(
            chip_row("default-target-local", crate::i18n::t("Local").into_owned(), local_active, t("New sessions run on this computer by default"))
                .on_press(|s: &mut State| {
                    s.prefs.new_session_target = "local".into();
                    crate::settings::save_prefs(s);
                    s.touch_chrome();
                }),
        )
        .child(
            chip_row("default-target-last", t("Last used"), last_active, t("New sessions use the last chosen run target (local or remote)"))
                .on_press(|s: &mut State| {
                    s.prefs.new_session_target = "last".into();
                    crate::settings::save_prefs(s);
                    s.touch_chrome();
                }),
        )
        .children((!local_active && !last_active).then(|| {
            text(crate::i18n::t("Specific server default")).font(UI_SMALL).color(p.accent)
        }));
    rows.push(crate::settings::setting(
        p,
        "new-session-default-target",
        &t("Default target for new sessions"),
        &t("Used for projects without their own default target."),
        chips,
    ));

    // Current project default target picker (menu button).
    if let Some(proj) = crate::runtime::active_project(state) {
        let proj_label = crate::projects::display_name(&proj, &state.projects.list);
        let cur_spec = state
            .project_target_defaults
            .get(&proj.to_string_lossy().into_owned())
            .cloned();
        let cur_text = match cur_spec.as_deref() {
            None => t("Follow global"),
            Some(spec) => SessionTarget::from_spec(spec, &state.server_profiles).map(|t| t.label(&state.server_profiles)).unwrap_or_else(|| spec.to_owned()),
        };
        rows.push(crate::settings::setting(
            p,
            "project-default-target",
            &format!("{} ({proj_label})", t("Current project default")),
            &t("Default new-session target for this project; click to change."),
            sbtn(p, "project-target-menu-btn", &cur_text, open_project_target_menu),
        ));
    }

    for profile in &state.server_profiles {
        let id = profile.id.clone();
        let id_new = id.clone();
        let id_test = id.clone();
        let id_edit = id.clone();
        let id_del = id.clone();
        let status = match state.server_health.get(&id) {
            Some(Ok(ms)) => {
                let policy = state.server_policies.get(&id).map(String::as_str).unwrap_or("");
                format!("{} · {} · {} ms", t("Online"), if policy.is_empty() { "?" } else { policy }, ms)
            }
            Some(Err(e)) => format!("{}: {e}", t("Offline / error")),
            None => t("Connection not tested yet"),
        };
        let color = match state.server_health.get(&id) {
            Some(Ok(_)) => p.success,
            Some(Err(_)) => p.danger,
            None => p.muted,
        };
        let ws = if profile.default_workspace.trim().is_empty() { t("Workspace: server defaultCwd") } else { format!("{}: {}", t("Workspace"), profile.default_workspace) };
        let btns = row().gap(6.0).center_y()
            .child(sbtn(p, &format!("srv-new-{id}"), &t("New session here"), move |s, _tx| {
                crate::pi::new_session_with_target(s, None, SessionTarget::Server { server_id: id_new.clone(), workspace: String::new() });
            }))
            .child(sbtn(p, &format!("srv-test-{id}"), &t("Test / refresh"), move |s, _tx| {
                if let Some(pr) = s.server_profiles.iter().find(|p| p.id == id_test) {
                    let pr = pr.clone();
                    crate::servers::spawn_overview_fetch(s, &pr);
                    s.touch_chrome();
                }
            }))
            .child(sbtn(p, &format!("srv-edit-{id}"), &t("Edit"), move |s, _tx| open_edit_modal(s, &id_edit)))
            .child(sbtn(p, &format!("srv-del-{id}"), &t("Delete"), move |s, _tx| request_delete_server(s, &id_del)));
        rows.push(
            row()
                .key(format!("server-row-{id}"))
                .w_full()
                .px(20.0)
                .py(12.0)
                .gap(12.0)
                .center_y()
                .child(
                    col().grow(1.0).shrink().min_w(0.0).gap(3.0)
                        .child(text(profile.display_name().to_owned()).font(UI_MED).color(p.text).truncate())
                        .child(text(profile.base_url.clone()).font(UI_SMALL).color(p.muted).truncate())
                        .child(text(format!("{status} · {ws}")).font(UI_SMALL).color(color)),
                )
                .child(btns),
        );
    }

    rows.push(
        row().w_full().px(20.0).py(10.0).gap(8.0)
            .child(sbtn(p, "srv-settings-add", &t("Add remote server"), |s, _tx| open_add_modal(s)))
            .child(sbtn(p, "srv-settings-refresh-all", &t("Refresh all connections"), |s, _tx| {
                let list = s.server_profiles.clone();
                for pr in &list {
                    crate::servers::spawn_overview_fetch(s, pr);
                }
                s.touch_chrome();
            })),
    );

    crate::settings::section(
        p,
        &t("Remote servers (pi-rune-server)"),
        crate::settings::list(p, "remote-servers-list", rows),
    )
}

fn request_delete_server(state: &mut State, id: &str) {
    let Some(profile) = state.server_profiles.iter().find(|p| p.id == id) else { return };
    let bg_count = state
        .runtimes
        .keys()
        .filter(|k| matches!(k, crate::runtime::SessionKey::Remote { server_id, .. } if server_id == id))
        .count();
    state.confirm = Some(Confirm {
        title: t("Delete remote server profile?"),
        subject: profile.display_name().to_owned(),
        detail: profile.base_url.clone(),
        note: format!("{} ({bg_count}): {}", t("Disconnect background client views"), t("Server session files are not deleted and local sessions are unaffected")),
        ok: t("Delete"),
        danger: true,
        action: ConfirmAction::RemoteServerDelete(id.to_owned()),
    });
    state.touch_chrome();
}

pub fn confirm_delete_server(state: &mut State, id: &str) {
    let mut list = state.server_profiles.clone();
    list.retain(|p| p.id != id);
    let dir = crate::projects::config_dir();
    if let Err(err) = servers::save_profiles(&dir, &list) {
        state.note_fault(format!("保存配置失败：{err}"), None);
        return;
    }
    state.server_profiles = list;
    state.server_overviews.remove(id);
    state.server_policies.remove(id);
    state.server_health.remove(id);
    // Disconnect parked remote runtimes belonging to this server id.
    let keys: Vec<_> = state
        .runtimes
        .iter()
        .filter(|(k, _)| matches!(k, crate::runtime::SessionKey::Remote { server_id, .. } if server_id == id))
        .map(|(k, _)| k.clone())
        .collect();
    for k in keys {
        if let Some(rt) = state.runtimes.get_mut(&k)
            && let Some(mut sup) = rt.state.supervisor.take() {
                sup.shutdown();
            }
        state.runtimes.remove(&k);
    }
    state.touch_chrome();
}

fn open_project_target_menu(state: &mut State, tx: &mut Tx) {
    let Some(proj) = crate::runtime::active_project(state) else { return };
    let mut menu = Menu::new(t("Current project default target"));
    menu = menu.item(Item::new("inherit", t("Follow global default"))).item(Item::new("spec:local", t("Local")));
    if crate::ssh::lookup(&proj).is_some() {
        menu = menu.item(Item::new("spec:ssh", "SSH"));
    }
    for p in &state.server_profiles {
        menu = menu.item(Item::new(format!("spec:server:{}", p.id), format!("{} · {}", t("Remote"), p.display_name())));
    }
    let key_anchor = "project-target-menu-btn".to_owned();
    popup::open_drawn(state, menu, PopupAnchor::Key(key_anchor), tx, move |s, picked, _tx| {
        let Some(p) = picked else { return };
        let spec = if p == "inherit" { "" } else { p.trim_start_matches("spec:") };
        let dir = crate::projects::config_dir();
        let mut tmap = crate::servers::load_string_map(&crate::servers::project_targets_path(&dir));
        if spec.is_empty() { tmap.remove(&proj.to_string_lossy().into_owned()); } else { tmap.insert(proj.to_string_lossy().into_owned(), spec.to_owned()); }
        if crate::servers::write_private_json(&crate::servers::project_targets_path(&dir), &tmap).is_ok() {
            s.project_target_defaults = tmap;
            s.project_targets_loaded = true;
        }
        s.touch_chrome();
    });
}

// ---- Quick entry menus ------------------------------------------------------------------------

/// Header cloud/server button menu: create on a server, edit any server in place, add new server
/// (same modal, no page navigation), or jump to Settings › General management list.
pub fn open_header_server_menu(state: &mut State, tx: &mut Tx) {
    let mut menu = Menu::new(t("Remote servers (pi-rune-server)"));
    for p in &state.server_profiles {
        let dot = match state.server_health.get(&p.id) {
            Some(Ok(_)) => "● ",
            Some(Err(_)) => "○ ",
            None => "◌ ",
        };
        menu = menu.item(Item::new(format!("new:{}", p.id), format!("{dot}{} · {}", t("New session"), p.display_name())));
        menu = menu.item(Item::new(format!("edit:{}", p.id), format!("   {} · {}", t("Edit server"), p.display_name())));
    }
    menu = menu.separator()
        .item(Item::new("add", t("Add remote server…")))
        .item(Item::new("manage", t("Manage all servers (Settings › General)…")));
    popup::open_drawn(state, menu, PopupAnchor::Key("header-remote-servers-btn".into()), tx, move |s, picked, _tx| {
        let Some(p) = picked else { return };
        if let Some(id) = p.strip_prefix("new:") {
            crate::pi::new_session_with_target(s, None, SessionTarget::Server { server_id: id.to_owned(), workspace: String::new() });
            s.prefs.last_session_target = format!("server:{id}");
            crate::settings::save_prefs(s);
        } else if let Some(id) = p.strip_prefix("edit:") {
            open_edit_modal(s, id);
        } else if p == "add" {
            open_add_modal(s);
        } else if p == "manage" {
            s.settings_page = Some(crate::settings::Page::General);
            s.touch_chrome();
        }
    });
}


/// Target dropdown for the composer chip on an unstarted draft.
pub fn open_draft_target_menu(state: &mut State, anchor: &str, tx: &mut Tx) {
    let mut menu = Menu::new(t("Choose run target (changeable before first message)"));
    menu = menu.item(Item::new("dt:local", crate::i18n::t("Local").to_string()));
    if crate::ssh::lookup(&crate::runtime::active_project(state).unwrap_or_default()).is_some() {
        menu = menu.item(Item::new("dt:ssh", t("SSH remote (project host)")));
    }
    for p in &state.server_profiles {
        menu = menu.item(Item::new(format!("dt:server:{}", p.id), format!("{} · {}", t("Remote"), p.display_name())));
    }
    menu = menu.separator().item(Item::new("srv:add", t("Add remote server…")));
    popup::open_drawn(state, menu, PopupAnchor::Key(anchor.to_owned()), tx, move |s, picked, _tx| {
        let Some(p) = picked else { return };
        if p == "srv:add" {
            open_add_modal(s);
        } else if let Some(spec) = p.strip_prefix("dt:")
            && let Some(t) = SessionTarget::from_spec(spec, &s.server_profiles) {
                let spec_saved = t.spec_string();
                if crate::pi::set_draft_target(s, t) {
                    s.prefs.last_session_target = spec_saved;
                    crate::settings::save_prefs(s);
                }
            }
        s.touch_chrome();
    });
}

/// New-session `+▾` target picker menu for `project`.
pub fn open_new_session_target_menu(state: &mut State, project: &Path, anchor: &str, tx: &mut Tx) {
    let mut menu = Menu::new(t("New session run target"));
    menu = menu.item(Item::new("target:local", crate::i18n::t("Local").to_string()));
    if crate::ssh::lookup(project).is_some() {
        menu = menu.item(Item::new("target:ssh", t("SSH remote (project host)").to_owned()));
    }
    for p in &state.server_profiles {
        menu = menu.item(Item::new(format!("target:server:{}", p.id), format!("{} · {}", t("Remote"), p.display_name())));
    }
    menu = menu.separator()
        .item(Item::new("srv:add", t("Add remote server…")))
        .item(Item::new("srv:manage", t("Manage remote servers…")));
    let proj = project.to_path_buf();
    popup::open_drawn(state, menu, PopupAnchor::Key(anchor.to_owned()), tx, move |s, picked, _tx| {
        let Some(p) = picked else { return };
        if p == "srv:add" {
            open_add_modal(s);
        } else if p == "srv:manage" {
            s.settings_page = Some(crate::settings::Page::General);
            s.touch_chrome();
        } else if let Some(spec) = p.strip_prefix("target:")
            && let Some(t) = SessionTarget::from_spec(spec, &s.server_profiles) {
                s.prefs.last_session_target = t.spec_string();
                crate::settings::save_prefs(s);
                crate::pi::new_session_with_target(s, Some(proj.clone()), t);
            }
    });
}

/// Context menu for a `Remote` row in the sidebar: never touches local `.jsonl` files or local hidden.json.
pub fn open_remote_row_menu(state: &mut State, key: crate::runtime::SessionKey, title: String, at: [f32; 2], tx: &mut Tx) {
    let crate::runtime::SessionKey::Remote { server_id, remote_path, .. } = &key else { return };
    let is_active = state.active_session.as_ref() == Some(&key);
    let mut menu = Menu::new(title.clone());
    menu = menu.item(Item::new("open", t("Open session")));
    if is_active && state.supervisor.is_some() {
        menu = menu.item(Item::new("rename", t("Rename current remote session…")));
    }
    menu = menu.item(Item::new("hide", t("Hide from list (keep server file)")))
        .item(Item::new("close", t("Close / disconnect remote session")))
        .item(Item::new("copy", t("Copy remote session path")));
    let k = key.clone();
    let sid = server_id.clone();
    let rpath = remote_path.clone();
    popup::open_drawn(state, menu, PopupAnchor::Point(at[0], at[1]), tx, move |s, picked, cb_tx| {
        let Some(action) = picked else { return };
        match action {
            "open" => crate::pi::open_session_key(s, k.clone()),
            "rename" => {
                s.rename = Some(crate::session_menu::Rename {
                    id: rpath.clone(),
                    path: PathBuf::from(&rpath),
                    open: true,
                    title: title.clone(),
                    name: TextEdit::new(if s.identity.session_name.as_deref().unwrap_or("").is_empty() { &title } else { s.identity.session_name.as_deref().unwrap_or("") }),
                });
                s.touch_chrome();
            }
            "hide" => {
                let hkey = servers::remote_hidden_key(&sid, &rpath);
                let mut next = s.remote_hidden.clone();
                next.insert(hkey);
                if servers::save_remote_hidden(&crate::projects::config_dir(), &next).is_ok() {
                    s.remote_hidden = next;
                    s.remote_hidden_loaded = true;
                    s.note_said("已隐藏远端会话", "服务端会话文件未改动");
                    // Reload local visibility separately; remote hidden filter applied in sidebar rows.
                    s.touch_chrome();
                }
            }
            "close" => { crate::pi::close_session_key(s, &k); }
            "copy" => {
                cb_tx.copy(&rpath);
                s.note_said("已复制远端路径", rpath.clone());
            }
            _ => {}
        }
        s.touch_chrome();
    });
}
