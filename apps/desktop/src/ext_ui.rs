//! The Extensions settings page: searchable, filterable MCP / extension / skill lists with
//! warnings, expandable descriptions, row menus, an MCP editor with templates, bulk toggles,
//! snapshot import/export and copy-to-project support.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use opencode_ui::dialog::DialogSize;
use opencode_ui::palette::Pal;
use opencode_ui::popup::{self, Item, Menu, PopupAnchor};
use opencode_ui::style::{CODE, UI, UI_MED};
use opencode_ui::widgets::{BODY, DialogKind, Fit, LABEL, button, dialog_card, sized_modal};
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};

use crate::state::State;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SourceFilter {
    #[default]
    All,
    Global,
    Project,
    Builtin,
}

impl SourceFilter {
    pub const ALL: [SourceFilter; 4] = [
        SourceFilter::All,
        SourceFilter::Global,
        SourceFilter::Project,
        SourceFilter::Builtin,
    ];
    pub fn label(self) -> &'static str {
        match self {
            SourceFilter::All => "All",
            SourceFilter::Global => "Global",
            SourceFilter::Project => "Project",
            SourceFilter::Builtin => "Builtin",
        }
    }
    pub fn parse(label: &str) -> Option<Self> {
        match label {
            "all" => Some(SourceFilter::All),
            "global" => Some(SourceFilter::Global),
            "project" => Some(SourceFilter::Project),
            "builtin" => Some(SourceFilter::Builtin),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ExtUi {
    pub query: TextEdit,
    pub filter: SourceFilter,
    pub collapsed: HashSet<String>,
    pub expanded: HashSet<String>,
    pub editor: Option<McpEditor>,
}

#[derive(Clone, Debug)]
pub struct McpEditor {
    pub original_name: Option<String>,
    pub original_project: bool,
    pub project: bool,
    pub transport: crate::mcp::Transport,
    pub name: TextEdit,
    pub endpoint: TextEdit,
    pub args: TextEdit,
    pub env: TextEdit,
    pub headers: TextEdit,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
enum RowTarget {
    Mcp {
        server: crate::mcp::McpServer,
        tools: Vec<(String, usize)>,
    },
    Resource {
        kind: &'static str,
        name: String,
        command: String,
        path: String,
        target: String,
    },
}

const TEMPLATES: [(&str, &str, &str, &str); 3] = [
    ("fetch", "fetch", "uvx", "mcp-server-fetch"),
    ("playwright", "playwright", "npx", "-y\n@playwright/mcp@latest"),
    ("filesystem", "filesystem", "npx", "-y\n@modelcontextprotocol/servers\n."),
];

fn t(s: &str) -> String {
    crate::i18n::t(s).into_owned()
}

fn origin_of_path(path: &str, cwd: Option<&str>) -> &'static str {
    if path.is_empty() || path.starts_with("builtin:") {
        "builtin"
    } else if let Some(cwd) = cwd
        && Path::new(path).starts_with(cwd)
    {
        "project"
    } else {
        "global"
    }
}

fn origin_label(origin: &str) -> String {
    t(match origin {
        "project" => "Project",
        "builtin" => "Builtin",
        "session" => "Session",
        _ => "Global",
    })
}

fn matches_filter(filter: SourceFilter, origin: &str) -> bool {
    filter == SourceFilter::All || filter.label().eq_ignore_ascii_case(origin)
}

fn matches_query(query: &str, fields: &[&str]) -> bool {
    query.is_empty() || fields.iter().any(|f| f.to_lowercase().contains(query))
}

fn pill(p: &Pal, key: &str, label: &str, active: bool, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(26.0)
        .px(9.0)
        .center_y()
        .radius(6.0)
        .fill(if active { p.row_active.alpha(0.45) } else { rune::Color::TRANSPARENT })
        .hover(p.hover.alpha(0.45))
        .hit()
        .on_press(press)
        .child(
            text(label.to_owned())
                .font(if active { UI } else { opencode_ui::style::UI_SMALL })
                .color(if active { p.text } else { p.muted }),
        )
}

fn ghost(p: &Pal, key: &str, label: &str, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(26.0)
        .px(9.0)
        .center_y()
        .radius(6.0)
        .hover(p.hover.alpha(0.45))
        .hit()
        .on_press(press)
        .child(text(label.to_owned()).font(opencode_ui::style::UI_SMALL).color(p.muted))
}

pub(crate) fn tag(_p: &Pal, key: &str, label: String, color: rune::Color) -> El {
    row()
        .key(key.to_owned())
        .h(18.0)
        .px(5.0)
        .center_y()
        .radius(4.0)
        .fill(color.alpha(0.14))
        .child(text(label).font(LABEL).color(color))
}

fn menu_btn(p: &Pal, key: &str, target: RowTarget) -> El {
    let anchor_key = key.to_owned();
    row()
        .key(key.to_owned())
        .role("button")
        .label(t("Actions"))
        .w(24.0)
        .h(24.0)
        .justify_center()
        .center_y()
        .pb(4.0)
        .radius(5.0)
        .hover(p.hover)
        .hit()
        .on_press(move |s: &mut State, tx: &mut Tx| {
            open_row_menu(s, tx, PopupAnchor::Key(anchor_key.clone()), target.clone());
        })
        .child(text("⋯").font(UI_MED).color(p.muted))
}

fn desc_block(state: &State, p: &Pal, id: &str, description: &str) -> El {
    let expanded = state.ext.expanded.contains(id);
    let long = description.chars().count() > 100;
    let mut body = text(description.to_owned()).font(UI).color(p.muted);
    body = if expanded {
        body.wrap().w_full()
    } else if long {
        body.wrap().w_full().max_lines(2)
    } else {
        body.wrap().w_full()
    };
    let mut block = col().key(format!("ext-desc-{id}")).w_full().child(body);
    if long {
        let key = id.to_owned();
        block = block
            .hit()
            .cursor(rune::Cursor::Pointer)
            .help(description.to_owned())
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                if !s.ext.expanded.remove(&key) {
                    s.ext.expanded.insert(key.clone());
                }
                s.touch_chrome();
            });
    } else {
        block = block.help(description.to_owned());
    }
    block
}

fn section_head(
    state: &State,
    p: &Pal,
    key: &str,
    title: &str,
    count: usize,
    actions: Vec<El>,
) -> El {
    let collapsed = state.ext.collapsed.contains(key);
    let toggle_key = format!("ext-toggle-{key}");
    let key_owned = key.to_owned();
    let mut head = row()
        .key(format!("ext-section-{key}"))
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            row()
                .key(toggle_key)
                .role("button")
                .label(t(title))
                .gap(6.0)
                .center_y()
                .hit()
                .hover(p.hover.alpha(0.4))
                .radius(6.0)
                .px(4.0)
                .py(2.0)
                .on_press(move |s: &mut State, _tx: &mut Tx| {
                    if !s.ext.collapsed.remove(&key_owned) {
                        s.ext.collapsed.insert(key_owned.clone());
                    }
                    s.touch_chrome();
                })
                .child(
                    rune::icon(
                        if collapsed {
                            &rune_theme_opencode::icons::CHEVRON_RIGHT
                        } else {
                            &rune_theme_opencode::icons::CHEVRON_DOWN
                        },
                        14.0,
                    )
                    .color(p.icon_muted),
                )
                .child(text(t(title)).font(UI_MED).color(p.text))
                .child(
                    text(count.to_string())
                        .font(LABEL)
                        .color(p.faint)
                        .px(5.0)
                        .py(1.0)
                        .radius(4.0)
                        .fill(p.layer2.alpha(0.5)),
                ),
        )
        .child(el().grow(1.0));
    for action in actions {
        head = head.child(action);
    }
    head
}

fn section_card(p: &Pal, state: &State, key: &str, rows: Vec<El>) -> El {
    let n = rows.len().max(1);
    let body = rows.into_iter().enumerate().fold(
        col().key(format!("ext-rows-{key}")).w_full(),
        |list, (at, item)| list.child(item).children((at + 1 < n).then(|| rune::rule(0.5, p.border))),
    );
    col()
        .key(format!("ext-list-{key}"))
        .w_full()
        .px(20.0)
        .radius(8.0)
        .fill(p.layer1.alpha(state.prefs.panel_alpha.clamp(0.35, 1.0)))
        .box_shadow(Pal::ring_in(p.border_muted))
        .max_h(360.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .child(body)
}

fn empty_row(p: &Pal, text_str: String) -> El {
    row().w_full().min_h(48.0).py(10.0).center_y().child(text(text_str).font(UI).color(p.muted).wrap())
}

#[allow(clippy::too_many_arguments)]
fn row_shell(
    p: &Pal,
    key: &str,
    title: &str,
    desc: El,
    tags: Vec<El>,
    target: RowTarget,
    menu_key: &str,
    toggle: El,
) -> El {
    let row_target = target.clone();
    let mut right = row().key(format!("ext-right-{key}")).gap(6.0).center_y();
    for item in tags {
        right = right.child(item);
    }
    right = right.child(menu_btn(p, menu_key, target)).child(toggle);
    row()
        .key(key.to_owned())
        .w_full()
        .min_h(56.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .on_secondary_press(move |s: &mut State, press, tx: &mut Tx| {
            open_row_menu(s, tx, PopupAnchor::Point(press.x, press.y), row_target.clone());
        })
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(text(title.to_owned()).font(UI_MED).color(p.text).truncate_fade().w_full())
                .child(desc),
        )
        .child(right)
}

fn switch(p: &Pal, key: &str, on: bool, toggle: impl Fn(&mut State) + 'static) -> El {
    rune_kit::Switch::new(on)
        .web()
        .on_toggle(toggle)
        .build(&opencode_ui::palette::kit(p))
        .key(key.to_owned())
}

fn open_row_menu(state: &mut State, tx: &mut Tx, anchor: PopupAnchor, target: RowTarget) {
    let title = match &target {
        RowTarget::Mcp { server, .. } => server.name.clone(),
        RowTarget::Resource { name, .. } => name.clone(),
    };
    let mut menu = Menu::new(title);
    match &target {
        RowTarget::Mcp { server, tools } => {
            let cwd = state.cwd.clone();
            let config = if server.origin == crate::mcp::Origin::Project {
                crate::mcp::project_path(cwd.as_deref())
            } else {
                Some(crate::mcp::global_path())
            };
            let tool_count = tools.len();
            menu = menu.item(Item::new("edit", t("Edit server…")).enabled(server.origin != crate::mcp::Origin::Session));
            menu = menu.item(Item::new("copy-name", t("Copy name")));
            menu = menu.item(Item::new("copy-command", t("Copy command")));
            menu = menu.item(Item::new("copy-tools", t("Copy tools")).enabled(tool_count > 0));
            menu = menu.item(Item::new("reveal-config", t("Reveal config")).enabled(config.is_some()));
            menu = menu.item(Item::new("open-config", t("Open config")).enabled(config.is_some()));
            if server.transport == crate::mcp::Transport::Http {
                menu = menu.separator();
                let oauth_idle = state.mcp_live.job.is_none();
                menu = menu.item(Item::new("oauth-login", t("Sign in with OAuth…")).enabled(oauth_idle));
                menu = menu.item(Item::new("oauth-logout", t("Sign out OAuth")).enabled(oauth_idle));
            }
            if server.origin != crate::mcp::Origin::Session {
                menu = menu.separator();
                menu = menu.item(Item::new("remove", t("Remove from config")).danger(true));
            }
        }
        RowTarget::Resource { kind, path, target, .. } => {
            let managed = crate::toggle::is_managed(kind, target);
            let exists = !path.is_empty() && !path.starts_with("builtin:") && Path::new(path).exists();
            menu = menu.item(Item::new("copy-command", t("Copy command")));
            menu = menu.item(Item::new("copy-path", t("Copy path")));
            menu = menu.item(Item::new("reveal", t("Show in folder")).enabled(exists));
            menu = menu.separator();
            menu = menu.item(Item::new("remove", t("Remove from config")).enabled(managed).danger(true));
        }
    }
    popup::open_drawn(state, menu, anchor, tx, move |s, picked, tx| {
        let Some(picked) = picked else { return };
        match (&target, picked) {
            (RowTarget::Mcp { server, .. }, "edit") => open_editor(s, Some(server)),
            (RowTarget::Mcp { server, .. }, "oauth-login") => {
                let project = server.origin == crate::mcp::Origin::Project;
                crate::mcp_live::start_oauth(s, &server.name, project, crate::mcp_live::OAuthKind::Login);
            }
            (RowTarget::Mcp { server, .. }, "oauth-logout") => {
                let project = server.origin == crate::mcp::Origin::Project;
                crate::mcp_live::start_oauth(s, &server.name, project, crate::mcp_live::OAuthKind::Logout);
            }
            (RowTarget::Mcp { server, .. }, "copy-name") => {
                tx.copy(server.name.clone());
                s.note_said(t("Copied"), server.name.clone());
            }
            (RowTarget::Mcp { server, .. }, "copy-command") => {
                let summary = crate::mcp::mask_secrets(&server.summary);
                tx.copy(summary.clone());
                s.note_said(t("Copied"), summary);
            }
            (RowTarget::Mcp { tools, .. }, "copy-tools") => {
                let list = tools
                    .iter()
                    .map(|(name, count)| format!("{name} ×{count}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                tx.copy(list.clone());
                s.note_said(t("Copied"), list);
            }
            (RowTarget::Mcp { server, .. }, "reveal-config") => {
                let cwd = s.cwd.clone();
                let path = if server.origin == crate::mcp::Origin::Project {
                    crate::mcp::project_path(cwd.as_deref())
                } else {
                    Some(crate::mcp::global_path())
                };
                if let Some(path) = path {
                    if path.exists() {
                        let _ = tx.reveal_path(&path);
                    } else {
                        let _ = tx.reveal_path(path.parent().unwrap_or(&path));
                    }
                }
            }
            (RowTarget::Mcp { server, .. }, "open-config") => {
                let cwd = s.cwd.clone();
                let path = if server.origin == crate::mcp::Origin::Project {
                    crate::mcp::project_path(cwd.as_deref())
                } else {
                    Some(crate::mcp::global_path())
                };
                if let Some(path) = path
                    && path.exists()
                {
                    let _ = tx.open_path(&path);
                }
            }
            (RowTarget::Mcp { server, .. }, "remove") => {
                let project = server.origin == crate::mcp::Origin::Project;
                s.confirm = Some(crate::state::Confirm {
                    title: t("Remove MCP server?"),
                    subject: server.name.clone(),
                    detail: if project {
                        s.cwd.clone().map(|c| format!("{c}/.pi/mcp.json")).unwrap_or_default()
                    } else {
                        crate::mcp::global_path().display().to_string()
                    },
                    note: t("The server is removed from pi's MCP configuration."),
                    ok: t("Remove"),
                    danger: true,
                    action: crate::state::ConfirmAction::McpRemove { project, name: server.name.clone() },
                });
                s.touch_chrome();
            }
            (RowTarget::Resource { command, .. }, "copy-command") => {
                let text = format!("/{command}");
                tx.copy(text.clone());
                s.note_said(t("Copied"), text);
            }
            (RowTarget::Resource { path, target, .. }, "copy-path") => {
                let text = if !path.is_empty() { path.clone() } else { target.clone() };
                tx.copy(text.clone());
                s.note_said(t("Copied"), text);
            }
            (RowTarget::Resource { path, .. }, "reveal") => {
                if Path::new(path).exists() {
                    let _ = tx.reveal_path(Path::new(path));
                }
            }
            (RowTarget::Resource { kind, target, .. }, "remove") => {
                let kind_owned = (*kind).to_owned();
                let target_owned = target.clone();
                let label = if *kind == "skills" { "skill" } else { "extension" };
                s.confirm = Some(crate::state::Confirm {
                    title: t("Remove from config?"),
                    subject: format!("{label}: {target_owned}"),
                    detail: String::new(),
                    note: t("The entry is removed from pi's settings.json; the file on disk stays."),
                    ok: t("Remove"),
                    danger: true,
                    action: crate::state::ConfirmAction::ResourceRemove { kind: kind_owned, target: target_owned },
                });
                s.touch_chrome();
            }
            _ => {}
        }
    });
}

fn collect_mcp_tools(state: &State) -> BTreeMap<String, BTreeMap<String, usize>> {
    let mut map: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for message in &state.transcript.messages {
        let opencode_kit::model::Message::Assistant(assistant) = message else { continue };
        for part in &assistant.parts {
            let opencode_kit::model::Part::Tool(tool) = part else { continue };
            if let Some(rest) = tool.name.strip_prefix("mcp__")
                && let Some((server, name)) = rest.split_once("__")
            {
                *map.entry(server.to_owned())
                    .or_default()
                    .entry(name.to_owned())
                    .or_insert(0) += 1;
            }
        }
    }
    map
}

fn command_usage(state: &State) -> BTreeMap<String, usize> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for message in &state.transcript.messages {
        let text = match message {
            opencode_kit::model::Message::User { text, .. } => text.as_cow(),
            opencode_kit::model::Message::Assistant(assistant) => {
                let mut joined = String::new();
                for part in &assistant.parts {
                    if let opencode_kit::model::Part::Text { text } = part {
                        joined.push_str(&text.as_cow());
                        joined.push('\n');
                    }
                }
                std::borrow::Cow::Owned(joined)
            }
            _ => continue,
        };
        for command in &state.commands {
            let needle = format!("/{}", command.name);
            let count = text.matches(&needle).count();
            if count > 0 {
                *counts.entry(command.name.clone()).or_insert(0) += count;
            }
        }
    }
    counts
}

pub fn view(state: &State, p: &Pal) -> El {
    let query = state.ext.query.text.trim().to_lowercase();
    let filter = state.ext.filter;
    let cwd = state.cwd.as_deref();
    let mcp_tools = collect_mcp_tools(state);
    let usage = command_usage(state);
    let used_servers: Vec<String> = mcp_tools.keys().cloned().collect();
    let servers = crate::mcp::load(cwd, &used_servers);
    let mut warnings = crate::mcp::config_warnings(cwd);
    let mut untrusted_trust_notice = false;
    if let Some(cwd_str) = cwd {
        let project_dir = std::path::Path::new(cwd_str);
        let st = crate::trust::status_for_project(project_dir, &state.trust_overrides);
        if !st.resources.is_empty() && !st.effective_trusted() {
            untrusted_trust_notice = true;
            warnings.push(crate::i18n::t("Project trust not granted: pi skipped this folder's local settings, MCP servers, extensions or skills.").into_owned());
        }
    }

    // ----- toolbar -----
    let mut toolbar = col().key("ext-toolbar").w_full().gap(8.0);
    toolbar = toolbar.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                row()
                    .h(30.0)
                    .px(8.0)
                    .radius(6.0)
                    .fill(p.layer2.alpha(0.45))
                    .center_y()
                    .gap(6.0)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(rune::icon(&rune_theme_opencode::icons::MAGNIFYING_GLASS, 14.0).color(p.faint))
                    .child(
                        opencode_ui::style::field(&state.ext.query, UI)
                            .key("ext-search")
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .color(p.text)
                            .caret(p.text, p.selection)
                            .placeholder(t("Search MCP, extensions, skills, codemode…"), p.faint)
                            .on_edit(|s: &mut State| &mut s.ext.query),
                    ),
            )
            .child(ghost(p, "ext-refresh", &t("Refresh"), |s, _tx| {
                s.codemode = crate::toggle::codemode_settings();
                crate::toggle::load_disabled(s);
                crate::toggle::reload_pi(s);
                s.note_said(t("Reloaded"), t("Resources refreshed."));
            }))
            .child(ghost(p, "ext-export", &t("Export"), |s, tx| export_snapshot(s, tx)))
            .child(ghost(p, "ext-import", &t("Import"), |_s, tx| import_snapshot(tx))),
    );
    let mut filters = row().w_full().gap(4.0).center_y();
    for option in SourceFilter::ALL {
        let active = filter == option;
        let id = option.label().to_ascii_lowercase();
        filters = filters.child(pill(
            p,
            &format!("ext-filter-{id}"),
            &t(option.label()),
            active,
            move |s, _tx| {
                s.ext.filter = option;
                s.touch_chrome();
            },
        ));
    }
    filters = filters
        .child(el().grow(1.0))
        .child(ghost(p, "ext-enable-all", &t("Enable all"), |s, _tx| enable_all(s)))
        .child(ghost(p, "ext-disable-all", &t("Disable all"), |s, _tx| {
            s.confirm = Some(crate::state::Confirm {
                title: t("Disable all extensions?"),
                subject: t("MCP, extensions and skills"),
                detail: String::new(),
                note: t("Every configured MCP server, extension and skill is disabled in pi's config."),
                ok: t("Disable all"),
                danger: true,
                action: crate::state::ConfirmAction::DisableAllExtensions,
            });
            s.touch_chrome();
        }));
    toolbar = toolbar.child(filters);

    // ----- MCP rows -----
    let mut mcp_rows: Vec<El> = Vec::new();
    if let Some(job) = state.mcp_live.job.as_ref() {
        let kit = opencode_ui::palette::kit(p);
        let title = match job.kind {
            crate::mcp_live::OAuthKind::Login => t("OAuth sign-in in progress…"),
            crate::mcp_live::OAuthKind::Logout => t("Signing out of MCP server…"),
        };
        let tail = state.mcp_live.last_log_tail.trim().to_owned();
        let label = if tail.is_empty() {
            format!("{title} {}", job.server)
        } else {
            format!("{title} {} · {}", job.server, tail.chars().take(80).collect::<String>())
        };
        mcp_rows.push(
            row()
                .key("mcp-oauth-job-banner")
                .w_full()
                .py(8.0)
                .gap(8.0)
                .center_y()
                .child(rune::icon(&rune_theme_opencode::icons::WARNING, 14.0).color(p.info))
                .child(text(label).font(LABEL).color(p.info).grow(1.0).shrink().min_w(0.0).wrap())
                .child(
                    button("Cancel", rune_kit::ButtonVariant::Ghost)
                        .on_press(|s: &mut State| crate::mcp_live::cancel_oauth(s))
                        .build(&kit)
                        .key("mcp-oauth-cancel"),
                ),
        );
    }
    for err in state.mcp_live.errors.clone().into_iter().chain(state.mcp_live.last_error.clone())
        .chain(state.mcp_live.note.clone())
    {
        mcp_rows.push(
            row()
                .key(format!("ext-mcp-live-note-{}", mcp_rows.len()))
                .w_full()
                .py(4.0)
                .center_y()
                .child(text(err).font(LABEL).color(p.warning).wrap()),
        );
    }
    for warning in &warnings {
        mcp_rows.push(
            row()
                .key(format!("ext-mcp-warning-{}", mcp_rows.len()))
                .w_full()
                .py(8.0)
                .gap(8.0)
                .center_y()
                .child(rune::icon(&rune_theme_opencode::icons::WARNING, 14.0).color(p.warning))
                .child(text(warning.clone()).font(LABEL).color(p.warning).grow(1.0).shrink().min_w(0.0).wrap()),
        );
    }
    if untrusted_trust_notice {
        let kit = opencode_ui::palette::kit(p);
        mcp_rows.push(
            row()
                .key("ext-mcp-trust-review")
                .w_full()
                .py(4.0)
                .center_y()
                .child(rune::el().grow(1.0))
                .child(
                    opencode_ui::widgets::button(t("Review project trust…"), rune_kit::ButtonVariant::Contrast)
                        .on_press(|s: &mut State| crate::trust::open_prompt_for_current_project(s))
                        .build(&kit),
                ),
        );
    }
    let mut visible_mcp = 0usize;
    for (index, server) in servers.iter().enumerate() {
        let origin = match server.origin {
            crate::mcp::Origin::Global => "global",
            crate::mcp::Origin::Project => "project",
            crate::mcp::Origin::Session => "session",
        };
        let tool_map = mcp_tools.get(&server.name);
        let tool_list: Vec<(String, usize)> = tool_map
            .map(|m| m.iter().map(|(k, v)| (k.clone(), *v)).collect())
            .unwrap_or_default();
        let summary = crate::mcp::mask_secrets(&server.summary);
        let desc_str = summary.clone();
        if !matches_filter(filter, origin) {
            continue;
        }
        if !matches_query(&query, &[&server.name, &summary]) {
            continue;
        }
        visible_mcp += 1;
        let mut tags: Vec<El> = Vec::new();
        tags.push(tag(
            p,
            &format!("ext-mcp-origin-{index}"),
            origin_label(origin),
            if origin == "project" { p.accent } else { p.muted },
        ));
        tags.push(tag(
            p,
            &format!("ext-mcp-transport-{index}"),
            t(server.transport.label()),
            match server.transport {
                crate::mcp::Transport::Command => p.muted,
                crate::mcp::Transport::Http => p.info,
                crate::mcp::Transport::Sse => p.accent,
            },
        ));
        if server.override_only {
            tags.push(tag(
                p,
                &format!("ext-mcp-ov-{index}"),
                t("Project enable override"),
                p.info,
            ));
        }
        if server.shadowed_global {
            tags.push(tag(
                p,
                &format!("ext-mcp-shadow-{index}"),
                t("Overrides global"),
                p.info,
            ));
        }
        if let Some(live) = state.mcp_live.statuses.get(&server.name) {
            tags.push(crate::mcp_live::live_chip(p, live, index));
        }
        if let Some(command) = &server.command
            && (command.contains('/') || command.contains('\\'))
            && !Path::new(command).exists()
        {
            tags.push(tag(p, &format!("ext-mcp-missing-{index}"), t("Command not found"), p.danger));
        }
        if !tool_list.is_empty() {
            let names: Vec<String> = tool_list.iter().map(|(n, c)| format!("{n} ×{c}")).collect();
            let help = format!("{}:\n{}", t("Tools discovered"), names.join("\n"));
            let chip = tag(
                p,
                &format!("ext-mcp-tools-{index}"),
                format!("{} · {}", tool_list.len(), t("tools")),
                p.success,
            )
            .help(help);
            tags.push(chip);
        }
        let target = RowTarget::Mcp { server: server.clone(), tools: tool_list };
        let key = format!("ext-mcp-{index}");
        let menu_key = format!("ext-menu-mcp-{index}");
        let desc = col()
            .key(format!("ext-desc-mcp-{index}"))
            .w_full()
            .child(text(desc_str.clone()).font(CODE).color(p.muted).truncate_fade().w_full())
            .help(summary);
        let toggle = switch(
            p,
            &format!("mcp-switch-{}", server.name),
            server.enabled,
            {
                let cwd = state.cwd.clone();
                let name = server.name.clone();
                let on = server.enabled;
                move |s| {
                    let _ = crate::toggle::set_mcp_enabled(cwd.as_deref(), &name, !on);
                    crate::toggle::reload_pi(s);
                }
            },
        );
        mcp_rows.push(row_shell(p, &key, &server.name, desc, tags, target, &menu_key, toggle));
    }
    if visible_mcp == 0 {
        if servers.is_empty() {
            mcp_rows.push(empty_row(p, t("No MCP server configured. Add servers to ~/.pi/agent/mcp.json or the project's .pi/mcp.json.")));
        } else {
            mcp_rows.push(empty_row(p, t("No matching entries")));
        }
    }

    // ----- extensions & skills -----
    let mut extension_map: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut skills_src: Vec<(String, String, String, String)> = Vec::new(); // name, description, path, target
    let mut ext_src: Vec<(String, String, String, String)> = Vec::new(); // name, path, target, command
    for command in &state.commands {
        match command.source.as_deref() {
            Some("skill") => {
                let target = command
                    .source_info
                    .as_ref()
                    .and_then(|info| info.get("path"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(&command.name)
                    .to_owned();
                skills_src.push((
                    command.name.clone(),
                    command.description.clone().unwrap_or_default(),
                    target.clone(),
                    target,
                ));
            }
            Some("extension") => {
                let path = command
                    .source_info
                    .as_ref()
                    .and_then(|info| info.get("path"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if !path.is_empty() {
                    extension_map
                        .entry(path.clone())
                        .or_insert_with(|| (crate::mcp::extension_name(&path), command.name.clone()));
                }
            }
            _ => {}
        }
    }
    for (path, (name, command_name)) in &extension_map {
        ext_src.push((name.clone(), path.clone(), path.clone(), command_name.clone()));
    }

    let count_visible = |kind_name: &str, kind: &str, path: &str, target: &str, desc: &str| -> bool {
        let origin = origin_of_path(path, cwd);
        if !matches_filter(filter, origin) {
            return false;
        }
        matches_query(&query, &[kind_name, path, target, desc, kind])
    };

    let mut extension_rows: Vec<El> = Vec::new();
    let mut visible_ext = 0usize;
    let mut ext_entries: Vec<(String, String, String, String, Vec<El>)> = Vec::new();
    for (name, path, target, command_name) in &ext_src {
        if !count_visible(name, "extension", path, target, "") {
            continue;
        }
        visible_ext += 1;
        ext_entries.push((name.clone(), path.clone(), target.clone(), command_name.clone(), Vec::new()));
    }
    for (index, (name, path, target, command_name, _)) in ext_entries.iter().enumerate() {
        let origin = origin_of_path(path, cwd);
        let mut tags: Vec<El> = vec![tag(
            p,
            &format!("ext-ext-origin-{index}"),
            origin_label(origin),
            if origin == "project" { p.accent } else { p.muted },
        )];
        let missing = origin != "builtin" && !Path::new(path).exists();
        if missing {
            tags.push(tag(p, &format!("ext-ext-missing-{index}"), t("Path not found"), p.danger));
        }
        let used = usage.get(command_name).copied().unwrap_or(0);
        if used > 0 {
            tags.push(tag(
                p,
                &format!("ext-ext-used-{index}"),
                format!("{} ×{}", t("used"), used),
                p.muted,
            ));
        }
        let desc = col()
            .key(format!("ext-desc-ext-{index}"))
            .w_full()
            .child(text(path.clone()).font(CODE).color(if missing { p.danger } else { p.muted }).truncate_fade().w_full())
            .help(path.clone());
        let target_info = RowTarget::Resource {
            kind: "extensions",
            name: name.clone(),
            command: command_name.clone(),
            path: path.clone(),
            target: target.clone(),
        };
        let toggle_target = target.clone();
        let enabled = !state.disabled_extensions.contains(&toggle_target);
        let toggle = switch(p, &format!("ext-switch-{name}"), enabled, move |s| {
            let on = !s.disabled_extensions.contains(&toggle_target);
            if on {
                s.disabled_extensions.insert(toggle_target.clone());
            } else {
                s.disabled_extensions.remove(&toggle_target);
            }
            let _ = crate::toggle::set_resource_enabled("extensions", &toggle_target, !on);
            crate::toggle::reload_pi(s);
        });
        let key = format!("ext-item-ext-{index}");
        let menu_key = format!("ext-menu-ext-{index}");
        extension_rows.push(row_shell(p, &key, name, desc, tags, target_info, &menu_key, toggle));
    }
    if visible_ext == 0 {
        if ext_src.is_empty() {
            extension_rows.push(empty_row(p, t("No extensions registered.")));
        } else {
            extension_rows.push(empty_row(p, t("No matching entries")));
        }
    }

    let mut skill_rows: Vec<El> = Vec::new();
    let mut visible_skill = 0usize;
    for (index, (command_name, description, path, target)) in skills_src.iter().enumerate() {
        if !count_visible(command_name, "skill", path, target, description) {
            continue;
        }
        visible_skill += 1;
        let origin = origin_of_path(path, cwd);
        let title = format!("/{command_name}");
        let mut tags: Vec<El> = vec![tag(
            p,
            &format!("ext-skill-origin-{index}"),
            origin_label(origin),
            if origin == "project" { p.accent } else { p.muted },
        )];
        if origin != "builtin" && !Path::new(path).exists() {
            tags.push(tag(p, &format!("ext-skill-missing-{index}"), t("Path not found"), p.danger));
        }
        let used = usage.get(command_name).copied().unwrap_or(0);
        if used > 0 {
            tags.push(tag(
                p,
                &format!("ext-skill-used-{index}"),
                format!("{} ×{}", t("used"), used),
                p.muted,
            ));
        }
        let desc = desc_block(state, p, &format!("skill-{index}"), description);
        let target_info = RowTarget::Resource {
            kind: "skills",
            name: command_name.clone(),
            command: command_name.clone(),
            path: path.clone(),
            target: target.clone(),
        };
        let toggle_target = target.clone();
        let enabled = !state.disabled_skills.contains(&toggle_target);
        let toggle = switch(
            p,
            &format!("skill-switch-{}", command_name),
            enabled,
            move |s| {
                let on = !s.disabled_skills.contains(&toggle_target);
                if on {
                    s.disabled_skills.insert(toggle_target.clone());
                } else {
                    s.disabled_skills.remove(&toggle_target);
                }
                let _ = crate::toggle::set_resource_enabled("skills", &toggle_target, !on);
                crate::toggle::reload_pi(s);
            },
        );
        let key = format!("ext-item-skill-{index}");
        let menu_key = format!("ext-menu-skill-{index}");
        skill_rows.push(row_shell(p, &key, &title, desc, tags, target_info, &menu_key, toggle));
    }
    if visible_skill == 0 {
        if skills_src.is_empty() {
            skill_rows.push(empty_row(p, t("No skills registered.")));
        } else {
            skill_rows.push(empty_row(p, t("No matching entries")));
        }
    }

    // ----- plugins (M1) -----
    let plugin_view: Vec<crate::plugins::PluginEntry> = state
        .plugins
        .entries
        .iter()
        .filter(|_entry| matches_filter(filter, "global"))
        .filter(|entry| {
            matches_query(
                &query,
                &[
                    &entry.id,
                    &entry.name,
                    &entry.description,
                    &entry.author,
                    entry.error.as_deref().unwrap_or(""),
                ],
            )
        })
        .cloned()
        .collect();
    let visible_plugins = plugin_view.len();
    let mut plugin_rows: Vec<El> = Vec::new();
    for entry in &plugin_view {
        let id = entry.id.clone();
        let enabled = crate::plugins::is_enabled(state, &id);
        let status = crate::plugins::status_of(state, &id);
        let (status_color, status_detail) = match &status {
            crate::plugins::supervisor::Status::Running => (p.success, String::new()),
            crate::plugins::supervisor::Status::Stopped => (p.muted, String::new()),
            crate::plugins::supervisor::Status::Failed(reason) => {
                let stderr = crate::plugins::stderr_tail(state, &id);
                let logs = crate::plugins::logs(state, &id);
                let detail = [reason.clone(), stderr, logs]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                (p.danger, detail)
            }
        };
        let permissions: Vec<String> = entry
            .manifest
            .as_ref()
            .map(|manifest| manifest.permissions.clone())
            .unwrap_or_default();
        let mut desc = col()
            .key(format!("plugin-desc-{id}"))
            .w_full()
            .gap(2.0);
        if let Some(error) = &entry.error {
            desc = desc.child(text(error.clone()).font(UI).color(p.danger).wrap().w_full());
        } else if !entry.description.is_empty() {
            desc = desc.child(
                text(entry.description.clone())
                    .font(UI)
                    .color(p.muted)
                    .wrap()
                    .w_full()
                    .max_lines(2),
            );
        }
        desc = desc.child(
            text(entry.dir.display().to_string())
                .font(CODE)
                .color(p.faint)
                .truncate_fade()
                .w_full(),
        );
        let mut right = row().key(format!("plugin-right-{id}")).gap(6.0).center_y();
        // Rebuild tags into the right cluster in a deterministic order.
        right = right
            .child(tag(p, &format!("plugin-status-{id}-r"), {
                match &status {
                    crate::plugins::supervisor::Status::Running => t("Running"),
                    crate::plugins::supervisor::Status::Stopped => t("Stopped"),
                    crate::plugins::supervisor::Status::Failed(_) => t("Failed"),
                }
            }, status_color).help(status_detail));
        if entry.error.is_some() {
            right = right.child(tag(p, &format!("plugin-invalid-{id}-r"), t("Invalid"), p.danger).help(entry.error.clone().unwrap_or_default()));
        }
        if !permissions.is_empty() {
            right = right.child(
                tag(
                    p,
                    &format!("plugin-perms-{id}-r"),
                    format!("{} {}", permissions.len(), t("permissions")),
                    p.muted,
                )
                .help(permissions.join("\n")),
            );
        }
        if !entry.version.is_empty() {
            right = right.child(tag(p, &format!("plugin-version-{id}-r"), format!("v{}", entry.version), p.muted));
        }
        if enabled || !matches!(status, crate::plugins::supervisor::Status::Stopped) {
            let refresh_id = id.clone();
            right = right.child(ghost(p, &format!("plugin-restart-{id}"), &t("Restart"), move |s, _tx| {
                crate::plugins::restart_plugin(s, &refresh_id);
            }));
        }
        let reveal_dir = entry.dir.clone();
        right = right.child(ghost(p, &format!("plugin-reveal-{id}"), &t("Reveal"), move |_s, tx| {
            let _ = tx.reveal_path(&reveal_dir);
        }));
        {
            let uninstall_id = id.clone();
            let uninstall_name = entry.name.clone();
            let uninstall_dir = entry.dir.clone();
            let version_text = entry.version.clone();
            right = right.child(ghost(p, &format!("plugin-uninstall-{id}"), &t("Uninstall"), move |s, _tx| {
                let mut subject = uninstall_name.clone();
                if !version_text.is_empty() {
                    subject.push_str(&format!(" v{version_text}"));
                }
                s.confirm = Some(crate::state::Confirm {
                    title: t("Uninstall plugin?"),
                    subject,
                    detail: uninstall_dir.display().to_string(),
                    note: t("The plugin folder is removed; its data stays under plugins-data."),
                    ok: t("Uninstall"),
                    danger: true,
                    action: crate::state::ConfirmAction::PluginUninstall {
                        id: uninstall_id.clone(),
                        dir: uninstall_dir.clone(),
                    },
                });
                s.touch_chrome();
            }));
        }
        let switch_id = id.clone();
        right = right.child(switch(p, &format!("plugin-switch-{id}"), enabled, move |s| {
            crate::plugins::set_enabled(s, &switch_id, !enabled);
        }));
        plugin_rows.push(
            row()
                .key(format!("plugin-row-{id}"))
                .w_full()
                .min_h(56.0)
                .py(10.0)
                .gap(12.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(entry.name.clone()).font(UI_MED).color(p.text).truncate_fade().w_full())
                        .child(desc),
                )
                .child(right),
        );
    }
    if plugin_rows.is_empty() {
        plugin_rows.push(empty_row(
            p,
            if state.plugins.entries.is_empty() {
                t("No plugins installed. Place plugin folders with plugin.json in ~/.config/pi-rune/plugins/.")
            } else {
                t("No matching entries")
            },
        ));
    }
    let plugins_dir = crate::projects::config_dir().join("plugins");
    let plugin_actions = vec![
        ghost(p, "ext-plugin-install", &t("Install plugin…"), |_s, tx| {
            let options = rune::FileDialogOptions {
                title: t("Install plugin folder"),
                ..Default::default()
            };
            tx.open_folder(options, |s: &mut State, answer, _tx: &mut Tx| {
                let Ok(Some(source)) = answer else { return };
                match crate::plugins::preview_install(&source) {
                    Ok((id, exists)) => {
                        if exists {
                            s.confirm = Some(crate::state::Confirm {
                                title: t("Replace plugin?"),
                                subject: id,
                                detail: source.display().to_string(),
                                note: t("The existing plugin folder is replaced."),
                                ok: t("Replace"),
                                danger: true,
                                action: crate::state::ConfirmAction::PluginInstall { source: source.clone() },
                            });
                            s.touch_chrome();
                        } else {
                            match crate::plugins::install_from_folder(s, &source, false) {
                                Ok(id) => s.note_said(t("Plugin installed"), id),
                                Err(err) => s.note_fault(format!("plugin: {err}"), None),
                            }
                        }
                    }
                    Err(err) => s.note_fault(format!("plugin: {err}"), None),
                }
            });
        }),
        ghost(p, "ext-plugins-dir", &t("Open plugin folder"), move |_s, tx| {
            let _ = std::fs::create_dir_all(&plugins_dir);
            let _ = tx.reveal_path(&plugins_dir);
        }),
    ];

    // Plugin settings contributions (rendered for enabled plugins).
    let mut setting_rows: Vec<El> = Vec::new();
    let mut setting_count = 0usize;
    for entry in &state.plugins.entries {
        if !crate::plugins::is_enabled(state, &entry.id)
            || !matches_filter(filter, "global")
        {
            continue;
        }
        let Some(manifest) = &entry.manifest else { continue };
        for group in &manifest.contributes.settings {
            for row_def in &group.rows {
                if !matches_query(
                    &query,
                    &[
                        &entry.name,
                        &entry.id,
                        &row_def.label,
                        &row_def.description,
                        &row_def.id,
                    ],
                ) {
                    continue;
                }
                setting_count += 1;
                let key_pair = (entry.id.clone(), row_def.id.clone());
                let sanitized = format!("{}-{}", entry.id, row_def.id)
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .collect::<String>();
                let current =
                    crate::plugins::setting_value(state, &entry.id, &row_def.id).unwrap_or(serde_json::Value::Null);
                let control = match row_def.kind.as_str() {
                    "switch" => {
                        let on = current.as_bool().unwrap_or(false);
                        let plugin = entry.id.clone();
                        let rid = row_def.id.clone();
                        switch(p, &format!("plugin-setting-switch-{sanitized}"), on, move |s| {
                            crate::plugins::set_setting_value(s, &plugin, &rid, serde_json::json!(!on));
                        })
                    }
                    "select" => {
                        let selected = current.as_str().unwrap_or("").to_owned();
                        let selected_label = row_def
                            .options
                            .iter()
                            .find(|option| option.value == selected)
                            .map(|option| {
                                if option.label.is_empty() {
                                    option.value.clone()
                                } else {
                                    option.label.clone()
                                }
                            })
                            .unwrap_or_else(|| selected.clone());
                        let anchor = format!("plugin-setting-select-{sanitized}");
                        let anchor_key = anchor.clone();
                        let plugin = entry.id.clone();
                        let rid = row_def.id.clone();
                        let options = row_def.options.clone();
                        row()
                            .key(anchor)
                            .role("button")
                            .label(selected_label.clone())
                            .h(28.0)
                            .px(9.0)
                            .gap(6.0)
                            .center_y()
                            .radius(6.0)
                            .fill(p.layer2.alpha(0.55))
                            .hover(p.hover.alpha(0.6))
                            .hit()
                            .on_press(move |s: &mut State, tx: &mut Tx| {
                                let mut menu = opencode_ui::popup::Menu::new(t("Select an option"));
                                for option in &options {
                                    let label = if option.label.is_empty() {
                                        option.value.clone()
                                    } else {
                                        option.label.clone()
                                    };
                                    menu = menu.item(
                                        opencode_ui::popup::Item::new(option.value.clone(), label)
                                            .checked(option.value == selected),
                                    );
                                }
                                let plugin = plugin.clone();
                                let rid = rid.clone();
                                opencode_ui::popup::open_drawn(
                                    s,
                                    menu,
                                    opencode_ui::popup::PopupAnchor::Key(anchor_key.clone()),
                                    tx,
                                    move |s, picked, _tx| {
                                        let Some(value) = picked.map(str::to_owned) else { return };
                                        crate::plugins::set_setting_value(s, &plugin, &rid, serde_json::json!(value));
                                    },
                                );
                            })
                            .child(text(selected_label).font(UI).color(p.text))
                            .child(text("▾").font(LABEL).color(p.muted))
                    }
                    _ => {
                        let fallback = TextEdit::new(current.as_str().unwrap_or(""));
                        let edit = state
                            .plugins
                            .setting_forms
                            .get(&key_pair)
                            .unwrap_or(&fallback);
                        let pair = key_pair.clone();
                        row()
                            .h(28.0)
                            .px(8.0)
                            .radius(6.0)
                            .fill(p.layer2.alpha(0.45))
                            .center_y()
                            .child(
                                opencode_ui::style::field(edit, UI)
                                    .key(format!("plugin-setting-input-{sanitized}"))
                                    .grow(1.0)
                                    .shrink()
                                    .min_w(0.0)
                                    .color(p.text)
                                    .caret(p.text, p.selection)
                                    .placeholder(row_def.placeholder.clone(), p.faint)
                                    .on_edit_opt(move |s: &mut State| s.plugins.setting_forms.get_mut(&pair)),
                            )
                    }
                };
                let title = if row_def.label.is_empty() {
                    row_def.id.clone()
                } else {
                    row_def.label.clone()
                };
                let description = if row_def.description.is_empty() {
                    format!("{} · {}", entry.name, row_def.id)
                } else {
                    format!("{} · {}", entry.name, row_def.description)
                };
                setting_rows.push(crate::settings::setting(
                    p,
                    &format!("plugin-setting-{sanitized}"),
                    &title,
                    &description,
                    control,
                ));
            }
        }
    }

    // ----- Codemode (pi's built-in extension tool, off by default) -----
    let codemode_match = query.is_empty()
        || "codemode".contains(&query)
        || t("Codemode").to_lowercase().contains(&query);
    let show_codemode = matches!(filter, SourceFilter::All | SourceFilter::Builtin) && codemode_match;
    let codemode = state.codemode;
    let mut codemode_rows = Vec::new();
    if show_codemode {
        codemode_rows.push(crate::settings::setting(
            p,
            "codemode-enabled",
            &t("Codemode tool"),
            &t("Let the model run JavaScript in a QuickJS sandbox that calls pi's other tools. Off by default. Written to ~/.pi/agent/settings.json and reloaded; disabling an already active tool may need a new session."),
            switch(p, "codemode-switch", codemode.enabled, |s| {
                let next = !s.codemode.enabled;
                match crate::toggle::set_codemode_enabled(next) {
                    Ok(()) => {
                        s.codemode = crate::toggle::codemode_settings();
                        crate::toggle::reload_pi(s);
                        s.note_said(
                            t(if next { "Codemode enabled" } else { "Codemode disabled" }),
                            t("Written to pi settings and reloaded."),
                        );
                    }
                    Err(error) => s.note_fault(format!("codemode: {error}"), None),
                }
            }),
        ));
        let mut mode_chips = row().key("codemode-mode-chips").gap(4.0).center_y();
        for (only, label) in [(false, "On"), (true, "Only")] {
            let active = codemode.only == only;
            mode_chips = mode_chips.child(pill(
                p,
                if only { "codemode-mode-only" } else { "codemode-mode-on" },
                &t(label),
                active,
                move |s, _tx| {
                    if s.codemode.only == only {
                        return;
                    }
                    match crate::toggle::set_codemode_mode(only) {
                        Ok(()) => {
                            s.codemode = crate::toggle::codemode_settings();
                            crate::toggle::reload_pi(s);
                            s.note_said(t("Codemode mode updated"), t("Written to pi settings and reloaded."));
                        }
                        Err(error) => s.note_fault(format!("codemode: {error}"), None),
                    }
                },
            ));
        }
        codemode_rows.push(crate::settings::setting(
            p,
            "codemode-mode",
            &t("Codemode mode"),
            &t("On: keep tools declared and add notes for calling them from scripts. Only: hide normal tools from the model and reach them through codemode."),
            mode_chips,
        ));
        let mut budget_chips = row().key("codemode-budget-chips").gap(4.0).center_y();
        for (budget, label) in [(0u64, "0"), (500, "500"), (1000, "1k"), (2000, "2k")] {
            let active = codemode.inline_budget == budget;
            budget_chips = budget_chips.child(pill(
                p,
                &format!("codemode-budget-{budget}"),
                label,
                active,
                move |s, _tx| {
                    if s.codemode.inline_budget == budget {
                        return;
                    }
                    match crate::toggle::set_codemode_inline_budget(budget) {
                        Ok(()) => {
                            s.codemode = crate::toggle::codemode_settings();
                            crate::toggle::reload_pi(s);
                            s.note_said(t("Codemode budget updated"), t("Written to pi settings and reloaded."));
                        }
                        Err(error) => s.note_fault(format!("codemode: {error}"), None),
                    }
                },
            ));
        }
        codemode_rows.push(crate::settings::setting(
            p,
            "codemode-budget",
            &t("Inline tool declarations"),
            &format!(
                "{} ({})",
                t("Estimated tokens codemode may spend inlining tool declarations in the system prompt; 0 lists names only."),
                codemode.inline_budget
            ),
            budget_chips,
        ));
    }

    let mcp_actions = vec![
        ghost(p, "ext-mcp-add", &t("Add server…"), |s, _tx| open_editor(s, None)),
        ghost(p, "ext-mcp-copy-to", &t("Copy to…"), open_copy_menu),
        ghost(p, "ext-mcp-live-refresh", &t("Refresh status"), |s, _tx| crate::mcp_live::refresh_now(s)),
    ];
    let extension_actions = vec![ghost(p, "ext-add-extension", &t("Add extension…"), |_s, tx| {
        pick_extension(tx);
    })];
    let skill_actions = vec![ghost(p, "ext-add-skill", &t("Add skill…"), |_s, tx| {
        pick_skill(tx);
    })];

    let mut page = col()
        .key("extensions-page")
        .w_full()
        .gap(18.0)
        .child(
            text(t("What this project's pi can load: MCP servers, extensions, skills, codemode."))
                .font(UI)
                .color(p.muted)
                .wrap(),
        )
        .child(toolbar);

    if !state.ext.collapsed.contains("mcp") {
        page = page
            .child(section_head(state, p, "mcp", "MCP", visible_mcp, mcp_actions))
            .child(section_card(p, state, "mcp", mcp_rows));
    } else {
        page = page.child(section_head(state, p, "mcp", "MCP", visible_mcp, mcp_actions));
    }
    if !state.ext.collapsed.contains("extensions") {
        page = page
            .child(section_head(state, p, "extensions", "Extensions", visible_ext, extension_actions.clone()))
            .child(section_card(p, state, "extensions", extension_rows));
    } else {
        page = page.child(section_head(state, p, "extensions", "Extensions", visible_ext, extension_actions.clone()));
    }
    if !state.ext.collapsed.contains("skills") {
        page = page
            .child(section_head(state, p, "skills", "Skills", visible_skill, skill_actions.clone()))
            .child(section_card(p, state, "skills", skill_rows));
    } else {
        page = page.child(section_head(state, p, "skills", "Skills", visible_skill, skill_actions.clone()));
    }
    if show_codemode {
        if !state.ext.collapsed.contains("codemode") {
            page = page
                .child(section_head(state, p, "codemode", "Codemode", 3, Vec::new()))
                .child(section_card(p, state, "codemode", codemode_rows));
        } else {
            page = page.child(section_head(state, p, "codemode", "Codemode", 3, Vec::new()));
        }
    }
    if !state.ext.collapsed.contains("plugins") {
        page = page
            .child(section_head(state, p, "plugins", "Plugins", visible_plugins, plugin_actions.clone()))
            .child(section_card(p, state, "plugins", plugin_rows));
    } else {
        page = page.child(section_head(state, p, "plugins", "Plugins", visible_plugins, plugin_actions.clone()));
    }
    if setting_count > 0 {
        if !state.ext.collapsed.contains("plugin-settings") {
            page = page
                .child(section_head(state, p, "plugin-settings", "Plugin settings", setting_count, Vec::new()))
                .child(section_card(p, state, "plugin-settings", setting_rows));
        } else {
            page = page.child(section_head(state, p, "plugin-settings", "Plugin settings", setting_count, Vec::new()));
        }
    }
    let script_count = state.script_plugins.instances.len();
    let script_actions = vec![
        ghost(p, "script-plugins-install", &t("Install / update…"), |_s, tx| {
            let options = rune::FileDialogOptions { title: t("Select PsychoScript plugin folder"), ..Default::default() };
            tx.open_folder(options, |s: &mut State, answer, _tx| {
                if let Ok(Some(dir)) = answer {
                    if let Err(err) = crate::script_plugins::request_install_review(s, &dir) {
                        s.note_fault(format!("plugin review: {err}"), None);
                    } else {
                        s.ext.collapsed.remove("script-plugins");
                        s.touch_chrome();
                    }
                }
            });
        }),
        ghost(p, "script-plugins-verify", &t("Verify signatures"), |s, _tx| {
            crate::script_plugins::verify_plugin_trust(s);
        }),
        ghost(p, "script-plugins-rescan", &t("Rescan"), |s, _tx| crate::script_plugins::refresh_discovery(s)),
        ghost(p, "script-plugins-demo", &t("Load demo"), |s, _tx| {
            let root = crate::projects::config_dir().join("plugins");
            let _ = crate::script_plugins::ensure_demo(&root);
            crate::script_plugins::scan_root(s, &root);
        }),
    ];
    let script_rows: Vec<El> = if state.script_plugins.instances.is_empty() {
        vec![empty_row(p, t("No PsychoScript plugins found. Use Load demo to add one, or place plugin.toml in a folder under plugins."))]
    } else {
        state.script_plugins.instances.iter().enumerate().map(|(index, inst)| {
            let id = inst.id.clone();
            let id_open = id.clone();
            let compat_label = match inst.compat {
                opencode_plugin_spec::Compat::Supported => t("supported"),
                opencode_plugin_spec::Compat::NewerMinor => t("newer minor"),
                opencode_plugin_spec::Compat::Unsupported => t("unsupported"),
            };
            let n_panels = inst.panels.borrow().len();
            let n_cmds = inst.commands.borrow().len();
            let psbc_tag = if inst.used_psbc { " · .psbc" } else { "" };
            let mut status_line = if let Some(err) = inst.error_message() {
                err
            } else {
                format!(
                    "contract {} · {} · {} {} KiB · {n_panels}P/{n_cmds}C{psbc_tag}",
                    inst.contract,
                    compat_label,
                    inst.memory_kb(),
                    t("VM mem")
                )
            };
            let unimpl = inst.unsupported.borrow();
            if !unimpl.is_empty() {
                status_line = format!("{} · 未桥接: {}", status_line, unimpl.iter().take(4).cloned().collect::<Vec<_>>().join(", "));
            }
            let logs_tip = inst.logs.borrow().iter().rev().take(5).cloned().collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            let mut sub = col().w_full().child(text(status_line).font(CODE).color(if inst.error_message().is_some() { p.danger } else { p.muted }).wrap());
            if !logs_tip.is_empty() { sub = sub.help(logs_tip); }

            let (sig_status, sig_fp, sig_detail) = {
                let sig = inst.signature.borrow();
                (sig.status, sig.key_fingerprint.clone(), sig.detail.clone())
            };
            let (sig_text, sig_color) = match sig_status {
                crate::plugins::signature::SignatureStatus::Unsigned => (t("Signature: unsigned"), p.muted),
                crate::plugins::signature::SignatureStatus::Invalid => (format!("{}: {sig_detail}", t("Signature: INVALID")), p.danger),
                crate::plugins::signature::SignatureStatus::ValidUntrusted => (format!("{} · fp {sig_fp}", t("Signature: valid (untrusted key)")), p.warning),
                crate::plugins::signature::SignatureStatus::ValidTrusted => (format!("{} · fp {sig_fp}", t("Signature: trusted")), p.success),
            };
            sub = sub.child(text(sig_text).font(CODE).color(sig_color));

            let n_hooks = inst.event_hooks.borrow().len();
            if n_hooks > 0 {
                let audit = inst.audit.borrow();
                let audit_tip = audit.iter().rev().take(15).cloned().collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
                let audit_line = format!(
                    "{}: {n_hooks} · {} {}",
                    t("Event hooks"),
                    t("audit entries"),
                    audit.len()
                );
                sub = sub.child(text(audit_line).font(CODE).color(p.muted).help(audit_tip));
            }

            let mut mini_actions = row().w_full().gap(6.0).py(2.0);
            let mut has_mini = false;
            if sig_status == crate::plugins::signature::SignatureStatus::ValidUntrusted {
                has_mini = true;
                let pid = inst.id.clone();
                let fp_help = format!("{}: {sig_fp}", t("Key fingerprint (verify before trusting)"));
                mini_actions = mini_actions.child(
                    ghost(p, &format!("script-trust-key-{index}"), &t("Trust signer key"), move |s, _tx| {
                        match crate::script_plugins::trust_signer_of(s, &pid) {
                            Ok(fp) => s.note_said(t("Publisher key trusted"), fp.to_string()),
                            Err(e) => s.note_fault(e, None),
                        }
                    }).help(fp_help),
                );
            }
            if n_hooks > 0 {
                has_mini = true;
                let pid = inst.id.clone();
                let allowed = state.script_plugin_hooks_allowed.contains(&inst.id);
                let label = if allowed { format!("{}: ON", t("Hooks")) } else { format!("{}: OFF", t("Hooks")) };
                mini_actions = mini_actions.child(
                    ghost(p, &format!("script-hooks-toggle-{index}"), &label, move |s, _tx| {
                        let next = !s.script_plugin_hooks_allowed.contains(&pid);
                        if let Err(e) = crate::script_plugins::set_plugin_hooks_allowed(s, &pid, next) {
                            s.note_fault(e, None);
                        }
                    }).help(t("Allow or revoke OnEvent tool/message hooks for this plugin (default off).")),
                );
            }
            let has_guard_cap = inst.m4.host_caps.declares(crate::script_plugin_perms::CAP_TOOL_GUARD);
            if has_guard_cap {
                has_mini = true;
                let pid = inst.id.clone();
                let g_on = state.plugin_host_perms.guards.contains(&inst.id);
                let label = if g_on { format!("{}: ON", t("Guard")) } else { format!("{}: OFF", t("Guard")) };
                mini_actions = mini_actions.child(
                    ghost(p, &format!("script-guard-toggle-{index}"), &label, move |s, _tx| {
                        crate::script_plugins::toggle_host_guard(s, &pid);
                    }).help(t("Allow this plugin's OnToolCall guard to block or terminate risky tool calls (default off).")),
                );
            }
            if has_mini {
                sub = sub.child(mini_actions);
            }
            if !inst.m4.host_caps.capabilities.is_empty() {
                let mut perm_row = row().w_full().gap(4.0).py(2.0).child(text(t("Host perms")).font(opencode_ui::style::UI_SMALL).color(p.faint));
                for cap in &inst.m4.host_caps.capabilities {
                    let pid = inst.id.clone();
                    let cap_s = cap.clone();
                    let on = state.plugin_host_perms.granted.get(&inst.id).is_some_and(|set| set.contains(cap));
                    let label = format!("{}: {}", cap, if on { "ON" } else { "OFF" });
                    perm_row = perm_row.child(
                        ghost(p, &format!("script-perm-{index}-{cap}"), &label, move |s, _tx| {
                            crate::script_plugins::toggle_host_cap(s, &pid, &cap_s);
                        }).help(t("Toggle user authorisation for this declared host capability (default off).")),
                    );
                }
                sub = sub.child(perm_row);
            }
            let open_btn = {
                let kit = opencode_ui::palette::kit(p);
                opencode_ui::widgets::button(t("Open panel"), rune_kit::ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| {
                        // Open in the main session view's right rail (leave Settings so user isn't left on settings page).
                        s.settings_page = None;
                        s.active_file = None;
                        s.git_panel.open = true;
                        s.git_panel.plugin_tab = crate::script_plugins::tab_key_for_instance(s, &id_open);
                        s.touch_chrome();
                    })
                    .build(&kit)
                    .key(format!("script-open-{index}"))
            };
            let reload_btn = {
                let kit = opencode_ui::palette::kit(p);
                opencode_ui::widgets::button(t("Reload"), rune_kit::ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| crate::script_plugins::reload_instance(s, &id))
                    .build(&kit)
                    .key(format!("script-row-reload-{index}"))
            };
            let uninstall_btn = {
                let id_u = inst.id.clone();
                let title_u = inst.title.clone();
                let dir_u = inst.dir.clone();
                let kit = opencode_ui::palette::kit(p);
                opencode_ui::widgets::button(t("Uninstall"), rune_kit::ButtonVariant::Ghost)
                    .on_press(move |s: &mut State, _tx: &mut rune::Tx| {
                        s.confirm = Some(crate::state::Confirm {
                            title: t("Uninstall plugin?"),
                            subject: title_u.clone(),
                            detail: dir_u.display().to_string(),
                            note: t("The plugin folder is removed; its data stays under plugins-data."),
                            ok: t("Uninstall"),
                            danger: true,
                            action: crate::state::ConfirmAction::ScriptPluginUninstall {
                                id: id_u.clone(),
                                dir: dir_u.clone(),
                            },
                        });
                        s.touch_chrome();
                    })
                    .build(&kit)
                    .key(format!("script-uninstall-{index}"))
            };
            row()
                .key(format!("script-plugin-row-{index}"))
                .w_full()
                .py(8.0)
                .gap(8.0)
                .center_y()
                .child(text(inst.title.clone()).font(LABEL).color(p.text).shrink().min_w(0.0).w(160.0).truncate())
                .child(sub.grow(1.0).min_w(0.0))
                .child({
                    let id_pc = inst.id.clone();
                    let kit = opencode_ui::palette::kit(p);
                    opencode_ui::widgets::button(t(".psbc"), rune_kit::ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| crate::script_plugins::start_precompile(s, &id_pc))
                        .build(&kit)
                        .help(t("Precompile .psbc bytecode cache in background"))
                        .key(format!("script-precompile-{index}"))
                })
                .child(open_btn)
                .child(reload_btn)
                .child(uninstall_btn)
        }).collect()
    };
    let mut script_rows = script_rows;
    if let Some(pending) = state.pending_plugin_install.as_ref() {
        script_rows.insert(0, pending_install_review_card(p, pending));
    }
    if !state.ext.collapsed.contains("script-plugins") {
        page = page
            .child(section_head(state, p, "script-plugins", "Script plugins (PsychoScript)", script_count, script_actions))
            .child(section_card(p, state, "script-plugins", script_rows));
    } else {
        page = page.child(section_head(state, p, "script-plugins", "Script plugins (PsychoScript)", script_count, script_actions));
    }
    page
}

fn pending_install_review_card(p: &Pal, pending: &crate::script_plugins::PendingPluginInstall) -> El {
    use crate::plugins::signature::SignatureStatus;
    let r = &pending.review;
    let border = if r.requires_reapproval { p.warning } else { p.accent };
    let title = if pending.review.old_version.is_some() {
        format!("{} v{} → v{}", t("Update review"), r.old_version.as_deref().unwrap_or("?"), r.new_version.as_deref().unwrap_or("?"))
    } else {
        format!("{} v{}", t("Install review"), r.new_version.as_deref().unwrap_or("?"))
    };
    let (sig_note, sig_color) = match r.after.status {
        SignatureStatus::ValidTrusted => (t("Signature: trusted"), p.success),
        SignatureStatus::ValidUntrusted => (t("Signature: valid but signer key is NOT trusted yet"), p.warning),
        SignatureStatus::Invalid => (t("Signature: INVALID (do not install unless you trust source)"), p.danger),
        SignatureStatus::Unsigned => (t("Signature: unsigned"), p.warning),
    };
    let mut buttons = row().gap(8.0);
    let kit = opencode_ui::palette::kit(p);
    buttons = buttons
        .child(
            opencode_ui::widgets::button(t("Confirm install/update"), rune_kit::ButtonVariant::Contrast)
                .on_press(|s: &mut State| {
                    match crate::script_plugins::apply_pending_plugin_install(s) {
                        Ok(_) => s.note_said(t("Plugin installed / updated"), ""),
                        Err(err) => s.note_fault(err, None),
                    }
                })
                .build(&kit)
                .key("script-install-confirm"),
        )
        .child(
            opencode_ui::widgets::button(t("Cancel"), rune_kit::ButtonVariant::Ghost)
                .on_press(|s: &mut State| crate::script_plugins::cancel_pending_plugin_install(s))
                .build(&kit)
                .key("script-install-cancel"),
        );
    col()
        .key("script-pending-review")
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(8.0)
        .border(1.0, border)
        .child(text(title).font(LABEL).color(p.text))
        .child(text(r.summary.clone()).font(CODE).color(p.text).wrap())
        .child(text(sig_note).font(LABEL).color(sig_color).wrap())
        .children(r.requires_reapproval.then(|| {
            text(t("Caution: this update adds permissions/capabilities, changes plugin id, or lacks a trusted signature."))
                .font(LABEL).color(p.warning).wrap()
        }))
        .child(buttons)
}

fn open_copy_menu(state: &mut State, tx: &mut Tx) {
    let mut menu = Menu::new(t("Copy MCP config to…"));
    menu = menu.item(Item::new("global", t("Global config")));
    for project in &state.projects.list {
        menu = menu.item(Item::new(
            project.path.to_string_lossy().into_owned(),
            project.name.clone(),
        ));
    }
    popup::open_drawn(
        state,
        menu,
        PopupAnchor::Key("ext-mcp-copy-to".into()),
        tx,
        |s, picked, _tx| {
            let Some(picked) = picked else { return };
            let target = if picked == "global" {
                crate::mcp::global_path()
            } else {
                PathBuf::from(picked).join(".pi/mcp.json")
            };
            let cwd = s.cwd.clone();
            match crate::mcp::copy_servers_to(cwd.as_deref(), &target) {
                Ok(count) => s.note_said(t("Copied MCP config"), format!("{count} → {}", target.display())),
                Err(err) => s.note_fault(format!("copy MCP config: {err}"), None),
            }
            crate::toggle::reload_pi(s);
        },
    );
}

fn pick_extension(tx: &mut Tx) {
    let options = rune::FileDialogOptions {
        title: t("Add extension"),
        filters: vec![("Extensions".into(), vec!["ts".into(), "js".into(), "mjs".into(), "cjs".into()])],
        ..Default::default()
    };
    tx.open_files(options, |s: &mut State, answer: rune::FileDialogFilesResult, _tx: &mut Tx| {
        let Ok(Some(paths)) = answer else { return };
        for path in paths {
            let target = path.display().to_string();
            match crate::toggle::add_resource("extensions", &target) {
                Ok(()) => {
                    s.disabled_extensions.remove(&target);
                    s.note_said(t("Extension added"), target);
                }
                Err(err) => s.note_fault(format!("extensions: {err}"), None),
            }
        }
        crate::toggle::reload_pi(s);
    });
}

fn pick_skill(tx: &mut Tx) {
    let options = rune::FileDialogOptions {
        title: t("Add skill folder"),
        ..Default::default()
    };
    tx.open_folder(options, |s: &mut State, answer: rune::FileDialogResult, _tx: &mut Tx| {
        let Ok(Some(path)) = answer else { return };
        let target = path.display().to_string();
        match crate::toggle::add_resource("skills", &target) {
            Ok(()) => {
                s.disabled_skills.remove(&target);
                s.note_said(t("Skill added"), target);
            }
            Err(err) => s.note_fault(format!("skills: {err}"), None),
        }
        crate::toggle::reload_pi(s);
    });
}

pub fn open_editor(state: &mut State, server: Option<&crate::mcp::McpServer>) {
    let editor = match server {
        Some(server) => McpEditor {
            original_name: Some(server.name.clone()),
            original_project: server.origin == crate::mcp::Origin::Project,
            project: server.origin == crate::mcp::Origin::Project,
            transport: server.transport,
            name: TextEdit::new(&server.name),
            endpoint: TextEdit::new(
                server
                    .url
                    .as_deref()
                    .or(server.command.as_deref())
                    .unwrap_or(""),
            ),
            args: TextEdit::new(server.args.join("\n")),
            env: TextEdit::new(
                server
                    .env
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            headers: TextEdit::new(
                server
                    .headers
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            error: None,
        },
        None => McpEditor {
            original_name: None,
            original_project: false,
            project: false,
            transport: crate::mcp::Transport::Command,
            name: TextEdit::default(),
            endpoint: TextEdit::default(),
            args: TextEdit::default(),
            env: TextEdit::default(),
            headers: TextEdit::default(),
            error: None,
        },
    };
    state.ext.editor = Some(editor);
    state.touch_chrome();
}

fn save_editor(state: &mut State) {
    let Some(ed) = state.ext.editor.clone() else { return };
    let name = ed.name.text.trim().to_owned();
    let endpoint = ed.endpoint.text.trim().to_owned();
    if name.is_empty() || name.chars().any(char::is_whitespace) {
        if let Some(editor) = state.ext.editor.as_mut() {
            editor.error = Some(t("Server name is required and cannot contain spaces."));
        }
        state.touch_chrome();
        return;
    }
    if endpoint.is_empty() {
        if let Some(editor) = state.ext.editor.as_mut() {
            editor.error = Some(t("Command or URL is required."));
        }
        state.touch_chrome();
        return;
    }
    let is_command = ed.transport == crate::mcp::Transport::Command;
    if !is_command && !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
        if let Some(editor) = state.ext.editor.as_mut() {
            editor.error = Some(t("URL must start with http:// or https://."));
        }
        state.touch_chrome();
        return;
    }
    let args: Vec<String> = if is_command {
        ed.args
            .text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        Vec::new()
    };
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    if is_command {
        for (line_no, line) in ed.env.text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match line.split_once('=') {
                Some((key, value)) if !key.trim().is_empty() => {
                    env.insert(key.trim().to_owned(), value.trim().to_owned());
                }
                _ => {
                    if let Some(editor) = state.ext.editor.as_mut() {
                        editor.error = Some(format!("{} {}", t("Line"), line_no + 1) + ": " + &t("Expected KEY=VALUE"));
                    }
                    state.touch_chrome();
                    return;
                }
            }
        }
    }
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    if !is_command {
        for (line_no, line) in ed.headers.text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let parsed = line
                .split_once(':')
                .or_else(|| line.split_once('='))
                .map(|(key, value)| (key.trim(), value.trim()))
                .filter(|(key, _)| !key.is_empty());
            match parsed {
                Some((key, value)) => {
                    headers.insert(key.to_owned(), value.to_owned());
                }
                None => {
                    if let Some(editor) = state.ext.editor.as_mut() {
                        editor.error = Some(format!("{} {}", t("Line"), line_no + 1) + ": " + &t("Expected NAME: value"));
                    }
                    state.touch_chrome();
                    return;
                }
            }
        }
    }
    let cwd = state.cwd.clone();
    if let Some(original) = ed.original_name.as_deref()
        && ed.project != ed.original_project
    {
        let _ = crate::mcp::remove_server(cwd.as_deref(), ed.original_project, original);
    }
    let preserve_original = if ed.original_name.as_deref().is_some()
        && ed.project == ed.original_project
    {
        ed.original_name.as_deref()
    } else {
        None
    };
    let entry = crate::mcp::ServerEntry {
        transport: ed.transport,
        endpoint: endpoint.clone(),
        args,
        env,
        headers,
    };
    match crate::mcp::save_server(
        cwd.as_deref(),
        ed.project,
        preserve_original,
        &name,
        &entry,
    ) {
        Ok(()) => {
            state.ext.editor = None;
            crate::toggle::reload_pi(state);
            state.note_said(t("MCP server saved"), name);
        }
        Err(err) => {
            if let Some(editor) = state.ext.editor.as_mut() {
                editor.error = Some(err);
            }
            state.touch_chrome();
        }
    }
}

pub fn keys(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if state.ext.editor.is_none() {
        return false;
    }
    if ev.key == Key::Escape {
        state.ext.editor = None;
        state.touch_chrome();
        return true;
    }
    if ev.key == Key::Enter && (ev.mods.ctrl || ev.mods.cmd) {
        save_editor(state);
        return true;
    }
    false
}

fn editor_field(
    p: &Pal,
    key: &str,
    label: &str,
    edit: &TextEdit,
    hint: &str,
    multiline: bool,
    set: impl Fn(&mut State) -> Option<&mut TextEdit> + 'static,
) -> El {
    let input = opencode_ui::style::field(edit, BODY)
        .key(format!("{key}-input"))
        .w_full()
        .color(p.text)
        .caret(p.text, p.selection)
        .placeholder(hint.to_owned(), p.faint)
        .on_edit_opt(set);
    let input = if multiline {
        input.wrap().wrap_anywhere().return_inserts_newline(true).min_h(56.0)
    } else {
        input
    };
    col()
        .key(format!("{key}-group"))
        .w_full()
        .shrink()
        .gap(4.0)
        .child(text(label.to_owned()).font(LABEL).color(p.muted))
        .child(
            col()
                .w_full()
                .radius(6.0)
                .fill(p.layer1)
                .border(1.0, p.border)
                .px(8.0)
                .py(5.0)
                .child(input),
        )
}

pub fn editor_layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let editor = state.ext.editor.as_ref()?;
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let editing = editor.original_name.is_some();
    let title = if editing { t("Edit MCP server") } else { t("Add MCP server") };
    let has_cwd = state.cwd.is_some();

    let mut scope = row().key("ext-mcp-scope").gap(4.0).center_y();
    for (project, label) in [(false, "Global"), (true, "Project")] {
        let active = editor.project == project;
        let allowed = !project || has_cwd;
        scope = scope.child(
            row()
                .key(format!("ext-mcp-scope-{}", label.to_lowercase()))
                .role("button")
                .label(t(label))
                .h(26.0)
                .px(9.0)
                .center_y()
                .radius(6.0)
                .fill(if active { p.row_active.alpha(0.45) } else { rune::Color::TRANSPARENT })
                .hover(if allowed { p.hover.alpha(0.45) } else { rune::Color::TRANSPARENT })
                .hit()
                .on_press(move |s: &mut State, _tx: &mut Tx| {
                    if allowed
                        && let Some(ed) = s.ext.editor.as_mut()
                    {
                        ed.project = project;
                        s.touch_chrome();
                    }
                })
                .child(
                    text(t(label))
                        .font(if active { UI } else { opencode_ui::style::UI_SMALL })
                        .color(if active { p.text } else { p.muted }),
                ),
        );
    }

    let mut templates = row().key("ext-mcp-templates").gap(6.0).center_y();
    for (id, name, command, args) in TEMPLATES {
        templates = templates.child(ghost(p, &format!("ext-mcp-template-{id}"), name, move |s, _tx| {
            if let Some(ed) = s.ext.editor.as_mut() {
                ed.transport = crate::mcp::Transport::Command;
                ed.name = TextEdit::new(name);
                ed.endpoint = TextEdit::new(command);
                ed.args = TextEdit::new(args);
                ed.error = None;
            }
            s.touch_chrome();
        }));
    }

    let name_field = editor_field(
        p,
        "ext-mcp-name",
        &t("Name"),
        &editor.name,
        "server-name",
        false,
        |s| s.ext.editor.as_mut().map(|ed| &mut ed.name),
    );
    let mut transports = row().key("ext-mcp-transports").gap(4.0).center_y();
    for option in crate::mcp::Transport::ALL {
        let active = editor.transport == option;
        transports = transports.child(
            row()
                .key(format!("ext-mcp-transport-{}", option.id()))
                .role("button")
                .label(t(option.label()))
                .h(26.0)
                .px(9.0)
                .center_y()
                .radius(6.0)
                .fill(if active { p.row_active.alpha(0.45) } else { rune::Color::TRANSPARENT })
                .hover(p.hover.alpha(0.45))
                .hit()
                .on_press(move |s: &mut State, _tx: &mut Tx| {
                    if let Some(ed) = s.ext.editor.as_mut() {
                        ed.transport = option;
                        ed.error = None;
                        s.touch_chrome();
                    }
                })
                .child(
                    text(t(option.label()))
                        .font(if active { UI } else { opencode_ui::style::UI_SMALL })
                        .color(if active { p.text } else { p.muted }),
                ),
        );
    }
    let is_command = editor.transport == crate::mcp::Transport::Command;
    let endpoint_field = editor_field(
        p,
        "ext-mcp-endpoint",
        &t(if is_command { "Command" } else { "URL" }),
        &editor.endpoint,
        match editor.transport {
            crate::mcp::Transport::Command => "npx / uvx / node",
            crate::mcp::Transport::Http => "https://example.com/mcp",
            crate::mcp::Transport::Sse => "https://example.com/sse",
        },
        false,
        |s| s.ext.editor.as_mut().map(|ed| &mut ed.endpoint),
    );
    let args_field = editor_field(
        p,
        "ext-mcp-args",
        &t("Arguments"),
        &editor.args,
        &t("One argument per line"),
        true,
        |s| s.ext.editor.as_mut().map(|ed| &mut ed.args),
    );
    let env_field = editor_field(
        p,
        "ext-mcp-env",
        &t("Environment variables"),
        &editor.env,
        &t("KEY=VALUE per line"),
        true,
        |s| s.ext.editor.as_mut().map(|ed| &mut ed.env),
    );
    let headers_field = editor_field(
        p,
        "ext-mcp-headers",
        &t("HTTP headers"),
        &editor.headers,
        &t("Name: value per line"),
        true,
        |s| s.ext.editor.as_mut().map(|ed| &mut ed.headers),
    );

    let mut body = col()
        .key("ext-mcp-body")
        .w_full()
        .padding(18.0)
        .gap(10.0)
        .child(row().w_full().gap(8.0).center_y().child(text(title).font(opencode_ui::dialog::TITLE).color(p.text)).child(el().grow(1.0)))
        .child(row().w_full().gap(8.0).center_y().child(text(t("Scope")).font(LABEL).color(p.muted)).child(scope))
        .child(row().w_full().gap(8.0).center_y().child(text(t("Transport")).font(LABEL).color(p.muted)).child(transports))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(text(t("Templates")).font(LABEL).color(p.muted))
                .child(templates),
        )
        .child(name_field)
        .child(endpoint_field);
    if is_command {
        body = body.child(args_field).child(env_field);
    } else {
        body = body.child(headers_field);
        if editor.transport == crate::mcp::Transport::Sse {
            body = body.child(
                text(t("SSE is bridged through pi-rune's local stdio process because pi does not support legacy SSE directly."))
                    .font(LABEL)
                    .color(p.muted)
                    .wrap()
                    .w_full(),
            );
        }
    }
    if let Some(error) = editor.error.as_ref() {
        body = body.child(text(error.clone()).font(UI).color(p.danger).wrap().w_full());
    }
    body = body.child(
        row()
            .key("ext-mcp-foot")
            .w_full()
            .gap(8.0)
            .justify_end()
            .child(
                button(t("Cancel"), rune_kit::ButtonVariant::Ghost)
                    .on_press(|s: &mut State| {
                        s.ext.editor = None;
                        s.touch_chrome();
                    })
                    .build(&opencode_ui::palette::kit(p))
                    .key("ext-mcp-cancel"),
            )
            .child(
                button(t("Save"), rune_kit::ButtonVariant::Contrast)
                    .on_press(|s: &mut State| save_editor(s))
                    .build(&opencode_ui::palette::kit(p))
                    .key("ext-mcp-save"),
            ),
    );
    let card = dialog_card(p, DialogKind::Form)
        .key("ext-mcp-card")
        .w(520.0)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| {
            s.ext.editor = None;
            s.touch_chrome();
        })
        .child(body);
    let children = sized_modal("ext-mcp-modal", p, DialogSize::Large, Fit::Content, win, card);
    Some(
        col()
            .key("ext-mcp-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(children),
    )
}

fn build_snapshot(state: &State) -> serde_json::Value {
    let cwd = state.cwd.clone();
    let settings = crate::toggle::read_json(&crate::toggle::settings_path()).unwrap_or_default();
    let project = crate::mcp::project_path(cwd.as_deref());
    serde_json::json!({
        "version": 1,
        "mcp": {
            "global": crate::mcp::raw_servers(&crate::mcp::global_path()),
            "project": project.as_ref().map(|p| crate::mcp::raw_servers(p)).unwrap_or_else(|| serde_json::json!({})),
        },
        "settings": {
            "extensions": settings.get("extensions").cloned().unwrap_or_else(|| serde_json::json!([])),
            "skills": settings.get("skills").cloned().unwrap_or_else(|| serde_json::json!([])),
        }
    })
}

fn export_snapshot(state: &State, tx: &mut Tx) {
    let snapshot = build_snapshot(state);
    let text = serde_json::to_string_pretty(&snapshot).unwrap_or_else(|_| "{}".to_owned());
    let options = rune::FileDialogOptions {
        title: t("Export extensions config"),
        file_name: Some("pi-rune-extensions.json".into()),
        filters: vec![("JSON".into(), vec!["json".into()])],
        ..Default::default()
    };
    tx.save_file(options, move |s: &mut State, answer: rune::FileDialogResult, _tx: &mut Tx| match answer {
        Ok(Some(path)) => match std::fs::write(&path, text.as_bytes()) {
            Ok(()) => s.note_written(t("Exported extensions config"), &path),
            Err(err) => s.note_fault(format!("export: {err}"), None),
        },
        Ok(None) => {}
        Err(err) => s.note_fault(format!("export: {err}"), None),
    });
}

fn import_snapshot(tx: &mut Tx) {
    let options = rune::FileDialogOptions {
        title: t("Import extensions config"),
        filters: vec![("JSON".into(), vec!["json".into()])],
        ..Default::default()
    };
    tx.open_files(options, |s: &mut State, answer: rune::FileDialogFilesResult, _tx: &mut Tx| {
        let Ok(Some(paths)) = answer else { return };
        let Some(path) = paths.first() else { return };
        let result = (|| -> Result<(), String> {
            let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            let value: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let mcp = value.get("mcp");
            if let Some(servers) = mcp.and_then(|m| m.get("global")) {
                crate::mcp::merge_raw_servers(&crate::mcp::global_path(), servers)?;
            }
            if let Some(servers) = mcp.and_then(|m| m.get("project"))
                && let Some(project) = crate::mcp::project_path(s.cwd.as_deref())
            {
                crate::mcp::merge_raw_servers(&project, servers)?;
            }
            let settings_keys = ["extensions", "skills"];
            let mut settings = crate::toggle::read_json(&crate::toggle::settings_path())?;
            if let Some(object) = settings.as_object_mut() {
                for kind in settings_keys {
                    let Some(incoming) = value
                        .get("settings")
                        .and_then(|v| v.get(kind))
                        .and_then(serde_json::Value::as_array)
                    else {
                        continue;
                    };
                    let arr = object
                        .entry(kind)
                        .or_insert_with(|| serde_json::json!([]))
                        .as_array_mut()
                        .ok_or_else(|| format!("{kind} is not an array"))?;
                    for item in incoming {
                        if let Some(path_str) = item.as_str()
                            && !arr.iter().any(|existing| existing.as_str() == Some(path_str))
                        {
                            arr.push(serde_json::json!(path_str));
                        }
                    }
                }
            }
            crate::toggle::write_json(&crate::toggle::settings_path(), &settings)?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                s.disabled_extensions.clear();
                s.disabled_skills.clear();
                crate::toggle::load_disabled(s);
                crate::toggle::reload_pi(s);
                s.note_said(t("Imported extensions config"), path.display().to_string());
            }
            Err(err) => s.note_fault(format!("import: {err}"), None),
        }
    });
}

fn all_resource_targets(state: &State) -> Vec<(&'static str, String)> {
    let mut targets = Vec::new();
    for command in &state.commands {
        let kind = match command.source.as_deref() {
            Some("skill") => "skills",
            Some("extension") => "extensions",
            _ => continue,
        };
        let target = command
            .source_info
            .as_ref()
            .and_then(|info| info.get("path"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&command.name)
            .to_owned();
        if !targets.iter().any(|(k, t)| *k == kind && *t == target) {
            targets.push((kind, target));
        }
    }
    targets
}

pub fn disable_all(state: &mut State) {
    let cwd = state.cwd.clone();
    for server in crate::mcp::load(cwd.as_deref(), &[]) {
        if server.origin != crate::mcp::Origin::Session {
            let _ = crate::toggle::set_mcp_enabled(cwd.as_deref(), &server.name, false);
        }
    }
    for (kind, target) in all_resource_targets(state) {
        let _ = crate::toggle::set_resource_enabled(kind, &target, false);
        if kind == "skills" {
            state.disabled_skills.insert(target);
        } else {
            state.disabled_extensions.insert(target);
        }
    }
    crate::toggle::reload_pi(state);
    state.note_said(t("Disabled all"), t("MCP, extensions and skills"));
}

pub fn enable_all(state: &mut State) {
    let cwd = state.cwd.clone();
    for server in crate::mcp::load(cwd.as_deref(), &[]) {
        if server.origin != crate::mcp::Origin::Session {
            let _ = crate::toggle::set_mcp_enabled(cwd.as_deref(), &server.name, true);
        }
    }
    for (kind, target) in all_resource_targets(state) {
        let _ = crate::toggle::set_resource_enabled(kind, &target, true);
        if kind == "skills" {
            state.disabled_skills.remove(&target);
        } else {
            state.disabled_extensions.remove(&target);
        }
    }
    crate::toggle::reload_pi(state);
    state.note_said(t("Enabled all"), t("MCP, extensions and skills"));
}

pub fn confirm_remove_mcp(state: &mut State, project: bool, name: &str) {
    if let Err(err) = crate::mcp::remove_server(state.cwd.as_deref(), project, name) {
        state.note_fault(format!("mcp: {err}"), None);
    }
    crate::toggle::reload_pi(state);
    state.note_said(t("Removed MCP server"), name.to_owned());
}

pub fn confirm_remove_resource(state: &mut State, kind: &str, target: &str) {
    match crate::toggle::remove_resource(kind, target) {
        Ok(_) => {
            if kind == "skills" {
                state.disabled_skills.remove(target);
            } else {
                state.disabled_extensions.remove(target);
            }
            crate::toggle::reload_pi(state);
            state.note_said(t("Removed from config"), target.to_owned());
        }
        Err(err) => state.note_fault(format!("settings: {err}"), None),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn origins_and_filters() {
        assert_eq!(super::origin_of_path("builtin:mcp", None), "builtin");
        assert_eq!(super::origin_of_path("/p/proj/.pi/skills/a", Some("/p/proj")), "project");
        assert_eq!(super::origin_of_path("/home/u/.pi/agent/skills/a", Some("/p/proj")), "global");
        assert!(super::matches_filter(super::SourceFilter::All, "session"));
        assert!(super::matches_filter(super::SourceFilter::Project, "project"));
        assert!(!super::matches_filter(super::SourceFilter::Builtin, "global"));
    }
}
