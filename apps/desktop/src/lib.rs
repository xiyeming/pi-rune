//! pi client: a native Rune window over `pi --mode rpc`.
//!
//! * [`state`] — the transcript model and its invariants.
//! * [`apply`] — wire record → state, pure and unit-tested.
//! * [`pi`] — the child process wiring (`setup` starts it, `poll` drains it).
//! * [`view`] — the window.

#![recursion_limit = "256"]

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod apply;
pub mod attach;
pub mod background;
pub mod code_ref_links;
pub mod plugin_bridge;
pub mod script_plugin_m4;
pub mod script_plugin_perms;
pub mod diagnostics;
pub mod ext_ui;
pub mod plugins;
pub mod dialog;
pub mod file_ops;
pub mod file_viewer;
pub mod file_find;
pub mod file_links;
pub mod files;
pub mod font_picker;
pub mod git_blame;
pub mod git_conflict;
pub mod git_history;
pub mod git_ops;
pub mod git_panel;
pub mod host;
pub mod i18n;
pub mod keys;
pub mod log_highlight;
pub mod mcp;
pub mod mcp_live;
pub mod mcp_bridge;
#[cfg(test)]
mod model_empty_tests;
#[cfg(test)]
mod compact_guard_tests;
#[cfg(test)]
mod task_terminal_tests;
#[cfg(test)]
mod term_close_tests;
#[cfg(test)]
mod sidebar_perf_tests;
#[cfg(test)]
mod toast_reap_tests;
#[cfg(test)]
mod project_delete_tests;
pub mod menu;
pub mod notify;
pub mod palette;
pub mod session_menu;
pub mod session_tree;
pub mod text_search;
pub mod subagents;
pub mod shortcuts;
pub mod settings;
pub mod plugin_ui_nodes;
pub mod script_plugins;
pub mod timeline_images;
pub mod shader_bg;
pub mod pi;
pub mod pty;
pub mod tasks;
pub mod usage;
pub mod tasks_ui;
pub mod updates;
pub mod diff_notes;
pub mod docs;
pub mod ssh;
pub mod remote_backend;
pub mod servers;
pub mod server_ui;
pub mod remote_web;
pub mod cf_tunnel;
pub mod ts_link;
pub mod term;
pub mod tmux;
pub mod toggle;
pub mod todos;
pub mod trust;
pub mod tray;
pub mod project_ui;
pub mod projects;
pub mod project_search;
pub mod runtime;
pub mod prompts;
pub mod guard;
pub mod sandbox;
pub mod sessions;
pub mod state;
pub mod view;

use std::cell::RefCell;
use std::path::PathBuf;

use rune::{App, AppSpec, Waker};

/// Whether this run is a tooling run (`--snap`, `--tree`, `--scene`, …).
///
/// A still is a still: spawning a real `pi` for one makes the picture depend on the machine's
/// session files, and makes every snapshot wait for a child process. The binary sets this from
/// its own argv, which is the only place that knows.
pub static TOOLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn tooling() -> bool {
    TOOLING.load(std::sync::atomic::Ordering::Relaxed)
}

/// A `--scene home` still: no project, so the welcome page is what gets drawn. The tooling branch
/// normally borrows the process's cwd as the project so every shell scene has one.
pub static FORCE_HOME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

use crate::state::State;

// Rune's `AppSpec` hooks are plain `fn` pointers, so the launch directory travels through a
// thread-local set before `init` runs.
thread_local! {
    static START_DIR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

fn setup(state: &mut State, waker: Waker) {
    // Wire the reused session view's background wakers (attachment and Markdown image decode,
    // display math) before any image is requested; without this `MediaStore::image_cache` is
    // created with a no-op waker and decoded images never trigger a redraw.
    state.setup_view(waker.clone());
    // A headless `--scene` may have authored the project list before setup runs; keep it so the
    // still can show the multi-project tree instead of the machine's real config.
    let scene_projects = if tooling() && !state.projects.list.is_empty() {
        Some(state.projects.clone())
    } else {
        None
    };
    let scene_authored_projects = scene_projects.is_some();
    // The project list is the client's, so it is read before pi starts: the start directory is the
    // `--dir` argument when given, else the project that was open last, else the process's cwd.
    state.projects = projects::load(&projects::config_dir());
    if let Some(projects) = scene_projects {
        state.projects = projects;
    }
    state.session_sort = sessions::load_sort(&projects::config_dir());
    state.prefs = settings::load(&projects::config_dir());
    crate::plugins::ensure_discovered(state);
    settings::apply_knobs(state);
    state.prompts = crate::prompts::Drafts::from_prefs(&state.prefs);
    toggle::load_disabled(state);
    // The ground is a file path: load it now that a waker exists, and ignore one that has gone.
    if let Some(path) = state.prefs.background_media.clone() {
        let path = PathBuf::from(path);
        if path.is_file() {
            state.pi_waker = Some(waker.clone());
            background::load(state, &path);
        } else {
            state.prefs.background_media = None;
        }
    }
    eprintln!("pi-client: prefs {:?} from {:?}", state.prefs, projects::config_dir());
    if !state.prefs.open_last_project {
        // "Start on the home page every time": the remembered project is not reopened.
        state.projects.active = None;
    }
    let asked = START_DIR.with_borrow(|dir| dir.clone());
    let remembered = state
        .projects
        .active
        .clone()
        .filter(|path| path.is_dir());
    if tooling() {
        // The shell, without the child: a scene draws what it authored.
        let dir = if FORCE_HOME.load(std::sync::atomic::Ordering::Relaxed) {
            None
        } else {
            asked.or(remembered).or_else(|| std::env::current_dir().ok())
        };
        // No scan either: the scene authored the list, and a still that reads this machine's
        // session directory is a still of this machine, not of the UI. Keep the scene's projects
        // and cwd when it authored them (e.g. the multi-project tree scene); otherwise borrow the
        // launch/current directory like a real window.
        if !scene_authored_projects
            && let Some(dir) = dir
        {
            state.cwd = Some(dir.to_string_lossy().into_owned());
            state.projects.active = Some(dir);
        }
        state.pi_waker = Some(waker);
        state.identity_loaded = true;
        state.touch_chrome();
        return;
    }
    match asked.or(remembered) {
        Some(dir) => pi::start(state, waker, Some(dir)),
        // No project yet: no child process either. The window opens on the welcome page, which is
        // where a folder is chosen — silently adopting the process's cwd hid that decision.
        None => {
            state.pi_waker = Some(waker);
            state.cwd = None;
            state.identity_loaded = true;
            state.touch_chrome();
        }
    }
}

/// Opens the window. `dir` is the workspace pi runs in (defaults to the current directory).
pub fn run(dir: Option<PathBuf>) {
    START_DIR.with_borrow_mut(|slot| *slot = dir);

    let mut spec = AppSpec::new("pi", (900.0, 720.0), State::default, view::view);
    spec.min_size = Some((560.0, 420.0));
    spec.scenes = &[
        ("demo", demo_scene),
        ("dialog-confirm", dialog_confirm),
        ("dialog-select", dialog_select),
        ("dialog-input", dialog_input),
        ("queue", queue_scene),
        ("script-plugin", script_plugin_scene),
        ("script-fence", script_fence_scene),
        ("script-plugin-todo", script_plugin_todo_scene),
        ("attachments", attachments_scene),
        ("add-menu", add_menu_scene),
        ("slash-menu", slash_menu_scene),
        ("shell-mode", shell_mode_scene),
        ("pills", pills_scene),
        ("levels", levels_scene),
        ("turn-error", turn_error_scene),
        ("turn-stopped", turn_stopped_scene),
        ("turn-retry", turn_retry_scene),
        ("dock-confirm", dock_confirm_scene),
        ("dock-select", dock_select_scene),
        ("permission", permission_scene),
        ("permission-file", permission_file_scene),
        ("permission-todo", permission_todo_scene),
        ("permission-subagent", permission_subagent_scene),
        ("permission-json", permission_json_scene),
        ("dock-options", dock_options_scene),
        ("dock-typing", dock_typing_scene),
        ("ask-single", |s| rich_scene(s, "single", false)),
        ("ask-multi", |s| rich_scene(s, "multi", false)),
        ("ask-single-input", |s| rich_scene(s, "single", true)),
        ("ask-multi-input", |s| rich_scene(s, "multi", true)),
        ("ask-text", |s| rich_scene(s, "text", true)),
        ("ask-long", ask_long_scene),
        ("image-message", |s| image_message_scene(s, IMAGE_PNG)),
        ("compaction", compaction_scene),
        ("palette", palette_scene),
        ("notice", notice_scene),
        ("home", |_s| {}),
        ("projects", projects_scene),
        ("close-confirm", |s| {
            projects_scene(s);
            crate::project_ui::ask_close(s);
        }),
        // The extension half of the UI: status chip, widget above the composer, notice, title.
        ("extension-ui", |s| {
            demo_scene(s);
            s.statuses.insert("demo".into(), "demo: working".into());
            s.widgets.insert(
                "demo".into(),
                crate::state::Widget {
                    lines: vec!["── demo widget ──".into(), "line one".into(), "line two".into()],
                    placement: pi_protocol::ui::WidgetPlacement::AboveEditor,
                },
            );
            s.window_title = Some("pi - named by an extension".into());
            s.touch_chrome();
        }),
        ("usage", |s| {
            projects_scene(s);
            s.session_stats = Some(pi_protocol::response::SessionStats {
                user_messages: 12,
                assistant_messages: 14,
                tool_calls: 38,
                total_messages: 64,
                cost: 0.4821,
                tokens: pi_protocol::response::Tokens { input: 184_200, output: 9_420, cache_read: 82_000, cache_write: 12_400, total: 288_020 },
                context_usage: Some(pi_protocol::response::ContextUsage { tokens: Some(148_000), context_window: Some(200_000), percent: Some(74.0) }),
                ..Default::default()
            });
            s.identity.context_percent = Some(74.0);
            s.identity.cost = Some(0.4821);
            s.identity.model = Some("kimi/kimi-for-coding".into());
            s.usage.open = true;
        }),
        ("usage-low", |s| {
            projects_scene(s);
            s.session_stats = Some(pi_protocol::response::SessionStats {
                context_usage: Some(pi_protocol::response::ContextUsage {
                    tokens: Some(6_900),
                    context_window: Some(1_000_000),
                    percent: Some(0.69),
                }),
                ..Default::default()
            });
            s.identity.context_percent = Some(0.69);
            s.identity.cost = Some(0.012);
            s.identity.model = Some("kimi/kimi-for-coding".into());
            s.usage.open = true;
        }),
        ("git-changes", |s| {
            projects_scene(s);
            s.git_panel.open = true;
            s.git_panel.tab = crate::git_panel::Tab::Changes;
            s.git_panel.is_repo = true;
            s.git_panel.branch = "main".into();
            s.git_panel.ahead = 1;
            s.git_panel.behind = 2;
            s.git_panel.changes = vec![
                crate::git_panel::Change { path: "apps/desktop/src/git_panel.rs".into(), status: 'M', staged: true, conflict: false, added: 42, deleted: 8 },
                crate::git_panel::Change { path: "apps/desktop/src/tasks_ui.rs".into(), status: 'M', staged: false, conflict: false, added: 18, deleted: 4 },
                crate::git_panel::Change { path: "docs/pitfalls.md".into(), status: 'A', staged: false, conflict: false, added: 6, deleted: 0 },
                crate::git_panel::Change { path: "old.rs".into(), status: 'D', staged: false, conflict: false, added: 0, deleted: 120 },
            ];
        }),
        ("git-history", |s| {
            projects_scene(s);
            s.cwd = Some(std::env::current_dir().unwrap_or_default().to_string_lossy().into_owned());
            s.git_panel.loaded_cwd = s.cwd.clone();
            crate::git_history::open(s, None);
        }),
        ("git-files", |s| {
            projects_scene(s);
            s.git_panel.open = true;
            s.git_panel.tab = crate::git_panel::Tab::Files;
            s.git_panel.is_repo = true;
            s.git_panel.branch = "main".into();
            s.cwd = Some("/home/u/src/pi-rune".into());
            s.files = vec![
                "apps/desktop/src/lib.rs".into(),
                "apps/desktop/src/view.rs".into(),
                "docs/pitfalls.md".into(),
                "Cargo.toml".into(),
                "README.md".into(),
                "LICENSE".into(),
            ];
            crate::git_panel::rebuild_tree(s);
        }),
        ("plugins", |s| {
            projects_scene(s);
            crate::plugins::scene_demo(s);
        }),
        ("task-editor", |s| {
            projects_scene(s);
            s.git_panel.open = true;
            s.git_panel.tab = crate::git_panel::Tab::Run;
            crate::tasks_ui::debug_open_long_task(s);
        }),
        ("tasks-running", tasks_running_scene),
        ("file-code", |s| {
            projects_scene(s);
            let _ = crate::file_viewer::open(s, "Cargo.lock");
        }),
        ("subagent", |s| subagent_scene(s, false)),
        ("subagent-panel", |s| subagent_scene(s, true)),
        ("file-find", |s| file_find_scene(s, false)),
        ("file-replace", |s| file_find_scene(s, true)),
        ("project-search", |s| project_search_scene(s, false)),
        ("project-replace", |s| project_search_scene(s, true)),
        ("project-replace-confirm", |s| {
            project_search_scene(s, true);
            crate::project_search::request_replace_all(s, None);
        }),
        ("file-view", |s| {
            projects_scene(s);
            s.cwd = Some(std::env::current_dir().unwrap_or_default().to_string_lossy().into_owned());
            s.git_panel.loaded_cwd = s.cwd.clone();
            s.prefs.file_open_mode = crate::settings::FileOpenMode::Modal;
            let _ = crate::file_viewer::open(s, "README.zh-CN.md");
        }),
        ("file-tabs", |s| {
            projects_scene(s);
            // Scenes run before `setup`, so the cwd (which `file_viewer::open` resolves against)
            // has to be set here.
            s.cwd = Some(std::env::current_dir().unwrap_or_default().to_string_lossy().into_owned());
            s.prefs.file_open_mode = crate::settings::FileOpenMode::Tab;
            // `pi::poll` clears open tabs when the project cwd changes; mark it as loaded.
            s.git_panel.loaded_cwd = s.cwd.clone();
            for path in [
                "Cargo.toml",
                "README.md",
                "LICENSE",
                "apps/desktop/src/state.rs",
                "apps/desktop/src/git_panel.rs",
                "apps/desktop/src/view.rs",
            ] {
                let _ = crate::file_viewer::open(s, path);
            }
        }),
        ("terminal", |s| {
            projects_scene(s);
            crate::term::toggle(s);
            let waker = std::sync::Arc::new(|| {}) as rune::Waker;
            for _ in 0..4 {
                let _ = s.terminals.new_tab(None, waker.clone());
            }
        }),
        ("tmux-persist", |s| {
            projects_scene(s);
            if crate::tmux::available() {
                let _ = crate::tmux::ensure_session("pirune-scenedemo", None);
                let _ = std::process::Command::new("tmux")
                    .args(["send-keys", "-t", "pirune-scenedemo", "-l", "echo HUMAN_AND_AI_SHARED_OK"])
                    .status();
                let _ = std::process::Command::new("tmux")
                    .args(["send-keys", "-t", "pirune-scenedemo", "Enter"])
                    .status();
                std::thread::sleep(std::time::Duration::from_millis(350));
                let waker = std::sync::Arc::new(|| {}) as rune::Waker;
                let cwd = std::env::temp_dir();
                let _ = s.terminals.attach_tmux_session("pirune-scenedemo", Some(&cwd), waker, true);
                s.terminal_open = true;
                s.terminal_focused = true;
            }
            s.touch_chrome();
        }),
        ("diff-notes", |s| {
            projects_scene(s);
            let before = "fn deploy(region: &str) {\n    let timeout = 5;\n    connect(region, timeout);\n    push_canary(10);\n    check_health();\n}\n";
            let after = "fn deploy(region: &str) {\n    let timeout = 30;\n    connect(region, timeout);\n    push_canary(50);\n    check_health();\n    notify_slack();\n}\n";
            let diff = rune_kit::diff::FileDiff::between(
                Some("src/deploy.rs".into()),
                Some("src/deploy.rs".into()),
                before,
                after,
            );
            s.cwd = Some("/home/u/src/pi-rune".into());
            s.git_panel.loaded_cwd = s.cwd.clone();
            s.git_panel.diff = Some(opencode_code_view::DiffDocState::new(vec![diff]));
            s.git_panel.diff_title = "src/deploy.rs — 行批注".into();
            s.diff_notes.push(crate::diff_notes::DiffNote {
                id: 1,
                path: "src/deploy.rs".into(),
                start: 2,
                end: 2,
                side: rune_kit::diff::Side::New,
                text: "超时从 5 直接改到 30 秒跨度太大，建议提取为命名常量并默认 15 秒".into(),
            });
            s.diff_notes.push(crate::diff_notes::DiffNote {
                id: 2,
                path: "src/deploy.rs".into(),
                start: 7,
                end: 7,
                side: rune_kit::diff::Side::New,
                text: "新加的 notify_slack 失败时应只记录警告，不能阻塞发布返回".into(),
            });
            s.diff_notes_version = 5;
            s.touch_chrome();
        }),
        ("docs-panel", |s| {
            projects_scene(s);
            let dir = std::env::temp_dir().join(format!("pi-docs-scene-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&dir);
            let Ok(rel1) = crate::docs::create_doc(&dir, "发布计划") else { return };
            let Ok(rel2) = crate::docs::create_doc(&dir, "架构说明") else { return };
            std::fs::write(dir.join(&rel1), "# 发布计划\n\n第一阶段灰度 10%…\n").ok();
            std::fs::write(dir.join(&rel2), "# 架构说明\n\n客户端与 tmux 共享终端…\n").ok();
            s.cwd = Some(dir.to_string_lossy().into_owned());
            s.git_panel.loaded_cwd = s.cwd.clone();
            s.projects.active = Some(dir.clone());
            s.git_panel.open = true;
            s.git_panel.tab = crate::git_panel::Tab::Docs;
            s.prefs.side_panel_width = 420.0;
            s.docs.notes.push(crate::docs::DocAnnotation {
                rel: rel1,
                quote: "第一阶段灰度 10%".into(),
                comment: "改成先灰度 5% 观察 30 分钟再扩量".into(),
            });
            let _ = rel2;
            s.touch_chrome();
        }),
        ("ssh-remote-sessions", |s| {
            projects_scene(s);
            s.ssh_sessions.open = true;
            s.ssh_sessions.project = Some(std::path::PathBuf::from("/home/u/src/pi-rune"));
            s.ssh_sessions.items = vec![
                crate::ssh::RemoteSessionInfo {
                    path: "/home/dev/.pi/agent/sessions/2026-12-24_01.jsonl".into(),
                    id: "01".into(),
                    timestamp: "2026-12-24T10:30:00Z".into(),
                    cwd: "/home/dev/app".into(),
                    preview: "把服务端超时重试改成指数退避并补测试".into(),
                },
                crate::ssh::RemoteSessionInfo {
                    path: "/home/dev/.pi/agent/sessions/2026-12-23_02.jsonl".into(),
                    id: "02".into(),
                    timestamp: "2026-12-23T18:15:00Z".into(),
                    cwd: "/home/dev/app".into(),
                    preview: "排查 SSH 远端部署卡住的问题".into(),
                },
            ];
            s.touch_chrome();
        }),
        ("ssh-remote", |s| {
            projects_scene(s);
            s.ssh_editor = Some(crate::ssh::SshEditor {
                project: std::path::PathBuf::from("/home/dev/pi-service"),
                host: rune::TextEdit::new("deploy@192.168.1.20"),
                remote_cwd: rune::TextEdit::new("~/apps/pi-service"),
                remote_pi: rune::TextEdit::new("pi"),
            });
            s.touch_chrome();
        }),
        ("context-bar", |s| {
            projects_scene(s);
            s.identity.context_percent = Some(69.0);
            s.identity.cost = Some(0.0);
            s.session_stats = Some(pi_protocol::response::SessionStats {
                context_usage: Some(pi_protocol::response::ContextUsage {
                    tokens: Some(694_000),
                    context_window: Some(1_000_000),
                    percent: Some(69.4),
                }),
                tokens: pi_protocol::response::Tokens {
                    input: 251_201,
                    cache_read: 2_419_803,
                    cache_write: 0,
                    output: 50_000,
                    total: 2_721_004,
                },
                cost: 0.0,
                ..Default::default()
            });
            s.usage.open = true;
            s.touch_chrome();
        }),
        ("settings", |s| {
            projects_scene(s);
            s.settings_page = Some(crate::settings::Page::General);
        }),
        ("settings-remote", |s| {
            projects_scene(s);
            s.settings_page = Some(crate::settings::Page::Security);
            s.prefs.remote_enabled = true;
            s.prefs.remote_token = "demo-token-123456".into();
            s.prefs.remote_bind = "127.0.0.1".into();
            let _ = crate::remote_web::start_server(crate::remote_web::ServeOptions {
                bind: "127.0.0.1".into(),
                port: 0,
                token: s.prefs.remote_token.clone(),
                default_cwd: std::env::temp_dir(),
            });
        }),
        ("settings-remote-docs", |s| {
            projects_scene(s);
            s.settings_page = Some(crate::settings::Page::Security);
            s.prefs.remote_enabled = true;
            s.prefs.remote_token = "demo-token-123456".into();
            s.prefs.remote_cf_domain = "https://pi.example.com".into();
            s.remote_docs_open = true;
            s.remote_cf_synced = false;
        }),
        ("settings-appearance", |s| {
            projects_scene(s);
            s.settings_page = Some(crate::settings::Page::Appearance);
        }),
        ("settings-fluid", |s| {
            projects_scene(s);
            s.prefs.background = crate::settings::Background::Fluid;
            s.prefs.background_hex = "#2563eb".into();
            s.prefs.background_to_hex = "#db2777".into();
            s.prefs.background_ground_follow_theme = false;
            s.prefs.background_ground_hex = "#0b1026".into();
            s.settings_page = Some(crate::settings::Page::Appearance);
        }),
        ("settings-security", |s| {
            projects_scene(s);
            s.settings_page = Some(crate::settings::Page::Security);
        }),
        ("plugin-approval", |s| {
            projects_scene(s);
            s.plugins.approvals.push_back(crate::plugins::PluginApproval {
                plugin_id: "demo.notes".into(),
                plugin_name: "Notes sync".into(),
                capability: "net.fetch".into(),
                resource: "api.github.com".into(),
                summary: "POST https://api.github.com/gists".into(),
                key: "net.fetch:api.github.com".into(),
                command: serde_json::json!({"type": "command", "method": "net.fetch", "url": "https://api.github.com/gists", "id": "r1"}),
            });
        }),
        ("settings-shortcuts", |s| {
            projects_scene(s);
            s.settings_page = Some(crate::settings::Page::Shortcuts);
        }),
        ("settings-notifications", |s| {
            projects_scene(s);
            s.settings_page = Some(crate::settings::Page::Notifications);
        }),
        ("settings-extensions", |s| {
            projects_scene(s);
            crate::plugins::scene_demo(s);
            let cwd = std::env::current_dir().unwrap_or_default();
            let ext_path = cwd.join("apps/desktop/src/lib.rs").display().to_string();
            let skill_path = cwd.join("README.md").display().to_string();
            s.commands = vec![
                command("skill:pi-subagents", "Delegate work to Pi subagents when the operator asks for it — parallel, async or scripted workflows."),
                command("review", "Review the working tree as a code reviewer"),
                command("skill:orchestration", "Run work in separate Orca worker agents and collect results back."),
            ];
            s.commands[0].source = Some("skill".into());
            s.commands[0].source_info = Some(serde_json::json!({"path": skill_path}));
            s.commands[1].source = Some("extension".into());
            s.commands[1].source_info = Some(serde_json::json!({"path": ext_path}));
            s.commands[2].source = Some("skill".into());
            s.commands[2].source_info = Some(serde_json::json!({"path": "builtin:orchestration"}));
            s.settings_page = Some(crate::settings::Page::Extensions);
        }),
        ("settings-about", |s| {
            projects_scene(s);
            s.settings_page = Some(crate::settings::Page::About);
        }),
        ("project-menu", |s| {
            projects_scene(s);
            let mut tx = rune::Tx::default();
            crate::project_ui::open_project_menu_for_scene(s, &mut tx);
        }),
        ("project-remove", |s| {
            projects_scene(s);
            if let Some(project) = s.projects.active_project() {
                s.confirm = Some(crate::state::Confirm {
                    title: "Remove from list?".to_owned(),
                    subject: project.name.clone(),
                    detail: project.path.display().to_string(),
                    note: "The directory and its sessions stay on disk.".to_owned(),
                    ok: "Remove".to_owned(),
                    danger: true,
                    action: crate::state::ConfirmAction::ForgetProject(project.path.clone()),
                });
            }
        }),
        // The dragged row faded, its landing line drawn.
        // The aside collapsed: the header's toggle is the way back.
        ("sidebar-collapsed", |s| {
            demo_scene(s);
            s.sidebar_collapsed = true;
        }),
        ("session-drag", |s| {
            demo_scene(s);
            s.sessions = (0..6)
                .map(|at| crate::sessions::Session {
                    path: std::path::PathBuf::from(format!("/home/u/.pi/agent/sessions/--a--/{at}.jsonl")),
                    id: format!("d{at}"),
                    name: None,
                    title: format!("session {at}"),
                    created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::SystemTime::UNIX_EPOCH,
                })
                .collect();
            s.session_drag = Some(crate::state::SessionDrag { from: 0, to: 3 });
            s.touch_chrome();
        }),
        ("session-delete", |s| {
            demo_scene(s);
            s.confirm = Some(crate::state::Confirm {
                title: "Delete this session for good?".to_owned(),
                subject: "用 ask_user 让我单选".to_owned(),
                detail: "/home/u/.pi/agent/sessions/--home-u-app--/1_a.jsonl".to_owned(),
                note: "The .jsonl file is deleted. This cannot be undone.".to_owned(),
                ok: "Delete".to_owned(),
                danger: true,
                action: crate::state::ConfirmAction::DeleteSession(std::path::PathBuf::from(
                    "/home/u/.pi/agent/sessions/--home-u-app--/1_a.jsonl",
                )),
            });
        }),
        // Snap it narrow: `--scene drawer --size 560x760`.
        ("drawer", |s| {
            demo_scene(s);
            s.sidebar_open = true;
        }),
        ("project-tree", project_tree_scene),
        ("todo", todo_scene),
        ("session-batch", session_batch_scene),
        ("session-batch-delete", session_batch_delete_scene),
        ("session-menu", session_menu_scene),
        ("rename", rename_scene),
        ("close-prompt", |s| {
            demo_scene(s);
            s.close_prompt = Some(crate::tray::ClosePrompt::default());
        }),
    ];
    spec.setup = Some(setup);
    spec.poll = Some(pi::poll);
    spec.on_key = Some(keys::on_key);
    let app = App::new(spec)
        .init(State::default)
        // ⌘K has to beat the composer to the key: the input box holds focus almost all the time.
        .on_key_capture(keys::on_capture)
        .on_close_request(crate::tray::on_close_request)
        .on_close(pi::shutdown)
        .on_quit(pi::shutdown)
        .on_focus(|state, focused, tx| {
            state.window_focused = focused;
            if focused {
                // Reconcile toast page visibility on focus in case an earlier visibility event was missed.
                opencode_ui::toast::visibility(state, true, tx);
            }
            state.touch_chrome();
        })
        .on_visibility(|state, shown, tx| {
            state.window_visible = shown;
            opencode_ui::toast::visibility(state, shown, tx);
            state.touch_chrome();
        });
    // `keep_running` lets the window hide to the tray without ending the event loop; headless
    // snapshots have no tray and should still exit on their own. The tray itself is created once
    // the first frame is up, on the UI thread (required by AppKit).
    let app = if tooling() { app } else { app.keep_running() };
    let handle = app.handle();
    let ready = handle.clone();
    let app = app.on_ready(move |window: &rune::WindowHandle| {
        let window = window.clone();
        let handle = ready.clone();
        handle.update_if(move |s: &mut State, _tx: &mut rune::Tx| {
            s.window_handle = Some(window.clone());
            crate::tray::init(s);
            true
        });
    });
    app.run();
}

/// Checks the whole non-visual path against the installed `pi`: spawn, `get_state`, `get_messages`,
/// `get_commands`, through the same reducer the window uses. Returns a one-line summary.
///
/// This exists so a broken install, a changed protocol, or a regression in `apply` is one command
/// away from a clear answer — `pi-client --selftest` — instead of a blank window.
pub fn selftest(dir: Option<PathBuf>) -> Result<String, String> {
    use pi_supervisor::{Config, Supervisor};

    let cwd = dir.or_else(|| std::env::current_dir().ok());
    let guard = crate::guard::launch(&crate::settings::load(&crate::projects::config_dir()));
    let mut args = vec!["--mode".to_owned(), "rpc".to_owned()];
    args.extend(guard.args);
    let mut supervisor = Supervisor::spawn(
        Config {
            program: "pi".into(),
            args,
            cwd,
            env: guard.env,
        },
        || {},
    );

    let outcome = selftest_probe(&mut supervisor);
    // Every path, including the timeout and the early error returns, must stop the child: a
    // diagnostic command that leaks a `pi` process would be worse than no diagnostic.
    supervisor.shutdown();
    outcome
}

fn selftest_probe(supervisor: &mut pi_supervisor::Supervisor) -> Result<String, String> {
    use std::time::{Duration, Instant};

    use pi_protocol::Command;
    use pi_supervisor::Status;

    supervisor.send("state", &Command::GetState);
    supervisor.send("messages", &Command::GetMessages);
    supervisor.send("commands", &Command::GetCommands);

    let mut state = State::default();
    state.history_pending = true;
    let mut answered = 0u8;
    let mut commands = 0usize;
    let deadline = Instant::now() + Duration::from_secs(20);

    while Instant::now() < deadline {
        supervisor.poll(Instant::now());
        for note in supervisor.drain_notes() {
            if let pi_supervisor::Note::Exited { code } = note {
                let tail = supervisor.stderr_tail().join(" / ");
                return Err(format!("pi exited ({code:?}) during selftest: {tail}"));
            }
        }
        for record in supervisor.drain() {
            if let pi_protocol::record::Record::Response(response) = &record {
                if response.command == "get_commands" {
                    commands = response
                        .parsed::<pi_protocol::response::Commands>()
                        .map(|c| c.commands.len())
                        .unwrap_or(0);
                }
                if response.success {
                    answered += 1;
                }
            }
            apply::apply(&mut state, record);
        }
        if answered >= 3 {
            let model = state.identity.model.clone().unwrap_or_else(|| "no model".into());
            let id = state.identity.session_id.clone().unwrap_or_else(|| "no session".into());
            return Ok(format!(
                "ok: {model} · session {id} · {} messages · {commands} commands",
                state.transcript.messages.len()
            ));
        }
        if matches!(supervisor.status(), Status::Retrying { .. }) {
            return Err("pi could not be started; is it on PATH?".into());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err("timed out waiting for pi to answer get_state/get_messages/get_commands".into())
}

/// A recorded-looking session for `--snap --scene demo`: the layout with content, no child process.
fn demo_scene(state: &mut State) {
    use crate::state::Identity;
    use opencode_kit::model::{
        Assistant, Message, OptTimestamp, Part, Parts, ProseText, ToolPayload, ToolStatus,
    };

    state.identity = Identity {
        session_id: Some("demo".into()),
        session_file: None,
        session_name: None,
        model: Some("Kimi K2.8 Preview · Kimi Code".into()),
        thinking: Some("high".into()),
        context_percent: Some(31.0),
        cost: Some(0.42),
        ..Identity::default()
    };
    state.identity_loaded = true;
    state.settled = true;
    state.transcript.session = state.session_id.clone();
    seed_models(state);
    // The sidebar lists real sessions of a real workspace; a scene uses the one it runs in.
    if let Ok(cwd) = std::env::current_dir() {
        state.sessions = crate::sessions::scan(&cwd);
        state.cwd = Some(cwd.to_string_lossy().into_owned());
        state.identity.session_file = state
            .sessions
            .first()
            .map(|s| s.path.to_string_lossy().into_owned());
    }

    state.transcript.messages.push(Message::User {
        id: "demo-u1".into(),
        text: ProseText::settled("Why does the reconnect fire twice?"),
    });
    state.transcript.messages.push(Message::Assistant(Assistant {
        id: "demo-a1".into(),
        created: 1_700_000_000_000,
        completed: OptTimestamp::some(1_700_000_004_000),
        parts: Parts::from_vec(vec![
            Part::Reasoning {
                text: opencode_kit::model::ReasoningText::settled(
                    "Two retries race: the socket's onclose and the health check.",
                ),
                started: 1_700_000_000_000,
                completed: OptTimestamp::some(1_700_000_000_500),
            },
            Part::Text {
                text: ProseText::settled(
                    "Both handlers call `reconnect()`: the socket's `onclose` and the health \
                     check. A short blip schedules two attempts a few milliseconds apart.",
                ),
            },
            Part::tool(
                "demo-call-1",
                "bash",
                ToolStatus::Completed,
                Vec::new(),
                ToolPayload::new(
                    "bash",
                    serde_json::json!({"command": "rg -n reconnect net/backoff.ts"}),
                    serde_json::json!({
                        "output": "12:export function reconnect() {\n28:  scheduleReconnect()",
                        "metadata": {"isError": false},
                    }),
                ),
            ),
            Part::Text {
                text: ProseText::settled(
                    "Keep one pending attempt and let later callers join it.",
                ),
            },
        ]),
        cost: 0.0093,
        ..Assistant::default()
    }));
    if let Some(Message::Assistant(assistant)) = state.transcript.messages.last_mut() {
        assistant.set_tokens(Some(opencode_kit::model::Tokens {
            input: 1_240,
            output: 340,
            cache_read: 12_800,
            cache_write: 96,
            reasoning: 120,
        }));
    }
    state.touch_rows();
}

/// A running turn with prompts queued behind it: the composer's strip.
fn script_plugin_todo_scene(state: &mut State) {
    script_plugin_scene(state);
    // Built-in Todo tab selected while the script plugin tab strip stays visible (unselected).
    state.git_panel.plugin_tab = None;
    state.git_panel.tab = crate::git_panel::Tab::Todo;
    state.touch_chrome();
}

fn script_plugin_scene(state: &mut State) {
    demo_scene(state);
    let dir = std::env::temp_dir().join(format!("pi-rune-scene-plugins-{}", std::process::id()));
    let _ = crate::script_plugins::ensure_demo(&dir);
    crate::script_plugins::scan_root(state, &dir);
    state.git_panel.open = true;
    state.git_panel.plugin_tab = crate::script_plugins::tab_key_for_instance(state, "pi-rune-script-demo");
    state.prefs.side_panel_width = 343.0;
    state.prefs.sidebar_width = 220.0;
    state.prefs.panel_alpha = 1.0;
    state.prefs.background_media = None;
    state.touch_chrome();
}

/// A ```` ```pill ```` fenced block rendered by the demo plugin's `ctx.AddCodeBlock`, beside a native Rust block.
fn script_fence_scene(state: &mut State) {
    use opencode_kit::model::{Assistant, Message, OptTimestamp, Part, Parts, ProseText};

    demo_scene(state);
    state.transcript.messages.clear();
    state.transcript.messages.push(Message::User {
        id: "cb-u1".into(),
        text: ProseText::settled("Summarize the rollout plan as a pill card, then keep the Rust snippet native."),
    });
    let body = "Here is the rollout summary rendered by `ctx.AddCodeBlock`:\n\n```pill\nRollout: canary 10% -> 50% -> 100% (region us-west-2)\n```\n\nAnd a regular Rust block that keeps native highlighting:\n\n```rust\nfn main() {\n    println!(\"native card untouched\");\n}\n```";
    state.transcript.messages.push(Message::Assistant(Assistant {
        id: "cb-a1".into(),
        created: 1_700_000_000_000,
        completed: OptTimestamp::some(1_700_000_004_000),
        parts: Parts::from_vec(vec![Part::Text { text: ProseText::settled(body) }]),
        ..Assistant::default()
    }));
    let dir = std::env::temp_dir().join(format!("pi-rune-scene-plugins-{}", std::process::id()));
    let _ = crate::script_plugins::ensure_demo(&dir);
    crate::script_plugins::scan_root(state, &dir);
    state.script_plugins.scanned = true;
    state.git_panel.open = false;
    state.touch_chrome();
}

fn queue_scene(state: &mut State) {
    demo_scene(state);
    state.streaming = true;
    state.set_queue(pi_protocol::event::QueueUpdate {
        steering: vec!["stop and check the logs first".into()],
        follow_up: vec!["then summarise what changed".into(), "and open a PR".into()],
    });
    state.touch_chrome();
}

/// The picker's catalog, as `get_available_models` fills it: OpenCode's `Model` per pi model.
fn seed_models(state: &mut State) {
    use opencode_kit::model::{Model, ModelGroupName};
    let catalog = &mut *state.pickers.catalog;
    catalog.set_models(vec![
        Model::new(
            "magpie",
            "kimi/kimi-for-coding",
            ModelGroupName::new("magpie"),
            "Kimi K2.8 Preview · Kimi Code",
        ),
        Model::new("anthropic", "claude-opus-5-5", ModelGroupName::new("anthropic"), "Claude Opus 5.5"),
        Model::new("anthropic", "claude-sonnet-5", ModelGroupName::new("anthropic"), "Claude Sonnet 5"),
    ]);
    catalog.set_provider_order(vec!["magpie".into(), "anthropic".into()]);
    state.current_model = Some(opencode_kit::model::ModelRef {
        id: "kimi/kimi-for-coding".into(),
        provider: "magpie".into(),
        variant: String::new(),
    });
}

/// The `+` menu open above the composer.
fn add_menu_scene(state: &mut State) {
    demo_scene(state);
    state.add_menu_open = true;
    state.touch_chrome();
}

/// A composer holding an `@` path pill and a `/` command pill.
fn pills_scene(state: &mut State) {
    demo_scene(state);
    state.files = vec!["apps/desktop/src/apply.rs".into(), "apps/desktop/src/menu.rs".into()];
    state.composer = rune::TextEdit::new("check @app");
    crate::menu::accept_text(state, 0);
    state.composer.insert("then ");
    let end = state.composer.text.len();
    state.composer.replace_with_pill(end..end, "command:subagents", "/subagents");
    state.pill_values.insert("command:subagents".into(), "/subagents".into());
}

/// A turn pi refused: the 429 quota error, drawn as the timeline's error card.
fn turn_error_scene(state: &mut State) {
    demo_scene(state);
    state.transcript.messages.push(opencode_kit::model::Message::User {
        id: "u-refused".into(),
        text: opencode_kit::model::ProseText::settled("你好"),
    });
    let mut assistant = opencode_kit::model::Assistant {
        id: "a-refused".into(),
        created: 1_700_000_100_000,
        completed: opencode_kit::model::OptTimestamp::some(1_700_000_101_000),
        ..opencode_kit::model::Assistant::default()
    };
    assistant.set_error(Some(
        "429: {\"code\":\"insufficient_quota\",\"message\":\"Kimi Code: You've reached your weekly (7-day) usage limit.\"}".into(),
    ));
    state.transcript.messages.push(opencode_kit::model::Message::Assistant(assistant));
    state.touch_rows();
}

/// pi's `confirm` inside the composer's place (the dock face, not a modal).
fn dock_confirm_scene(state: &mut State) {
    demo_scene(state);
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":"dock-1","method":"confirm",
        "title":"Allow running `cargo test`?",
        "message":"This runs the whole workspace suite."
    }));
}

/// pi's `select` inside the composer's place.
fn dock_select_scene(state: &mut State) {
    demo_scene(state);
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":"dock-2","method":"select",
        "title":"Which branch?",
        "options":["main","feat/dock","fix/jitter"]
    }));
}

/// The bundled guard's permission request, on the structured permission modal.
fn permission_scene(state: &mut State) {
    demo_scene(state);
    let title = format!(
        "允许执行 Shell 命令？\npi-rune:permission:v1\n{}",
        serde_json::json!({
            "kind": "shell",
            "tool": "bash",
            "workspace": "/home/xiyeming/Projects/ToolsProjects/pi-rune",
            "command": "cargo test --workspace\nrg -n \"fn main\" apps crates\ncat pi-client/apps/desktop/src/dialog.rs:42"
        })
    );
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":"permission-demo","method":"select","title":title,
        "options":["允许一次","本次会话允许","总是允许","拒绝"]
    }));
}

/// A file permission with outside/sensitive warnings.
fn permission_file_scene(state: &mut State) {
    demo_scene(state);
    let title = format!(
        "允许写入文件？\npi-rune:permission:v1\n{}",
        serde_json::json!({
            "kind": "file",
            "tool": "write",
            "workspace": "/home/xiyeming/Projects/ToolsProjects/pi-rune",
            "path": "/etc/passwd",
            "outside": true,
            "sensitive": true
        })
    );
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":"permission-file-demo","method":"select","title":title,
        "options":["允许一次","本次会话允许","总是允许","拒绝"]
    }));
}

/// todowrite permission with a structured todo summary and raw JSON folded away.
fn permission_todo_scene(state: &mut State) {
    demo_scene(state);
    let input = serde_json::to_string_pretty(&serde_json::json!({
        "todos": [
            {"id":"1","content":"分析首屏 init/db-init 接口与 WS 推送的数据合并逻辑（前端）","status":"in_progress","priority":"high"},
            {"id":"2","content":"分析后端 CaffeineCache 缓存重建、股道状态机与列车显示/作业中判定","status":"pending","priority":"high"},
            {"id":"3","content":"分析脱轨器设备列表来源（配置/临时脱轨器）与试风状态联动","status":"pending","priority":"high"},
            {"id":"4","content":"汇总冲突点、刷新丢车/丢脱轨器根因与修复方案","status":"pending","priority":"high"}
        ]
    })).unwrap_or_default();
    let title = format!(
        "允许调用工具 todowrite？\npi-rune:permission:v1\n{}",
        serde_json::json!({"kind":"tool","tool":"todowrite","workspace":"/home/xiyeming/Projects/JavaProjects/railway","input":input})
    );
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":"permission-todo-demo","method":"select","title":title,
        "options":["允许一次","本次会话允许","总是允许","拒绝"]
    }));
}

/// subagent permission with long task prompts folded into compact summary rows.
fn permission_subagent_scene(state: &mut State) {
    demo_scene(state);
    let input = serde_json::to_string_pretty(&serde_json::json!({
        "workflow": "parallel",
        "args": {"tasks": [
            {"agent":"delegate","label":"前端首屏与WS合并排查","task":"在仓库中只读分析前端首屏加载链路、WS 增量合并逻辑以及刷新后字段丢失原因，并给出精确文件路径与行号，不要修改任何文件。"},
            {"agent":"delegate","label":"后端状态机与缓存重建排查","task":"在仓库中只读分析后端 CaffeineCache 缓存重建、股道状态机、脱轨器与试风逻辑，并给出精确文件路径与行号，不要修改任何文件。"}
        ]}
    })).unwrap_or_default();
    let title = format!(
        "允许调用工具 subagent_launch？\npi-rune:permission:v1\n{}",
        serde_json::json!({"kind":"tool","tool":"subagent_launch","workspace":"/home/xiyeming/Projects/JavaProjects/railway","input":input})
    );
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":"permission-subagent-demo","method":"select","title":title,
        "options":["允许一次","本次会话允许","总是允许","拒绝"]
    }));
}

/// Generic MCP/custom tool permission with key-value parameter summary.
fn permission_json_scene(state: &mut State) {
    demo_scene(state);
    let input = serde_json::to_string_pretty(&serde_json::json!({
        "url": "https://api.github.com/repos/xiyeming/pi-rune/pulls",
        "method": "GET",
        "headers": {"Accept":"application/vnd.github+json","X-GitHub-Api-Version":"2022-11-28"},
        "timeout_ms": 30000
    })).unwrap_or_default();
    let title = format!(
        "允许调用工具 mcp__github__list_pull_requests？\npi-rune:permission:v1\n{}",
        serde_json::json!({"kind":"tool","tool":"mcp__github__list_pull_requests","workspace":"/home/xiyeming/Projects/ToolsProjects/pi-rune","input":input})
    );
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":"permission-json-demo","method":"select","title":title,
        "options":["允许一次","本次会话允许","总是允许","拒绝"]
    }));
}

/// Several running tasks in the Run tab, for the active-runs strip layout.
fn tasks_running_scene(state: &mut State) {
    projects_scene(state);
    state.git_panel.open = true;
    state.git_panel.tab = crate::git_panel::Tab::Run;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};
    let labels = [
        ("workshop-admin: dev", "23:28:03 | listening on 0.0.0.0:3000", false),
        ("workshop-server: bootRun (dev)", "Spring Boot started on port 8080", false),
        ("mock 控制台: web.py (8899)", "$ cd /home/xiyeming/Projects/JavaProjects/railway", false),
        ("mock 控制台: web.py (8899)", "$ cd /home/xiyeming/Projects/JavaProjects/railway", true),
        ("depot-bigscreen: dev", "23:28:03 | vite ready in 420 ms", false),
        ("depot-server: bootRun (kingbase+麒麟时序)", "Waiting for database connection on 127.0.0.1:54321", false),
    ];
    for (at, (label, line, failed)) in labels.into_iter().enumerate() {
        state.tasks.runs.push(crate::tasks_ui::RunningTask {
            run_id: at as u64 + 1,
            id: format!("zed:{label}"),
            label: label.to_owned(),
            command_line: label.to_owned(),
            output: Arc::new(Mutex::new(vec![line.to_owned()])),
            child: Arc::new(Mutex::new(None)),
            pty: None,
            pty_pid: None,
            pty_taken: Arc::new(AtomicBool::new(false)),
            done: Arc::new(AtomicBool::new(failed)),
            ok: Arc::new(AtomicBool::new(false)),
            stopped: Arc::new(AtomicBool::new(false)),
        });
    }
}

/// A 32×32 PNG, base64, standing in for a pasted screenshot.
const IMAGE_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAACAAAAAgCAIAAAD8GO2jAAAIE0lEQVR42g3TscpxAQCA4f/CvsVkMplMZzKZTN4SJUqUpEiROqXOIEqUKDGQIkVvkcFkMplcwO8Knun594cxjGMCk5jCANOYgSzkoABlqEETOtDHECMc4wyXuME9nuAKd3jCC97wgS/8+8sbyxvPm8ibzJvKG+RN583kyebJ5SnkKeep5Wnm6eTp5w3zRnnHeWd5l3k3efd5T3muee55nnleed55Pnm++R9QNFY0XjRRNFk0VTQomi6aKZItkitSKFIuUivSLNIp0i8aFo2KjovOii6Lborui56KXIvcizyLvIq8i3yKfIs/oGSsZLxkomSyZKpkUDJdMlMiWyJXolCiXKJWolmiU6JfMiwZlRyXnJVcltyU3Jc8lbiWuJd4lniVeJf4lPiWfkDFWMV4xUTFZMVUxaBiumKmQrZCrkKhQrlCrUKzQqdCv2JYMao4rjiruKy4qbiveKpwrXCv8KzwqvCu8KnwrfyAqrGq8aqJqsmqqapB1XTVTJVslVyVQpVylVqVZpVOlX7VsGpUdVx1VnVZdVN1X/VU5VrlXuVZ5VXlXeVT5Vv9AXVjdeN1E3WTdVN1g7rpupk62Tq5OoU65Tq1Os06nTr9umHdqO647qzusu6m7r7uqc61zr3Os86rzrvOp863/gMaxhrGGyYaJhumGgYN0w0zDbINcg0KDcoNag2aDToN+g3DhlHDccNZw2XDTcN9w1ODa4N7g2eDV4N3g0+Db+MHtIi1iLdItEi2SLUIWqRbZFpmW+ZaFlqWW9ZaNlt2WvZbhC2iFuMWsxbLFpsW+xanlteW95bPlq+W75aflt+W//7axNrE2yTaJNuk2gRt0m0ybbNtc20Lbctta22bbTtt+23CNlGbcZtZm2WbTZt9m1Pba9t722fbV9t320/bb/sHdIl1iXdJdEl2SXUJuqS7ZLpmu+a6FrqWu9a6Nrt2uva7hF2iLuMusy7LLpsu+y6nrteu967Prq+u766frt/uD+gR6xHvkeiR7JHqEfRI98j0zPbM9Sz0LPes9Wz27PTs9wh7RD3GPWY9lj02PfY9Tj2vPe89nz1fPd89Pz2/vR8wIDYgPiAxIDkgNSAYkB6QGZgdmBtYGFgeWBvYHNgZ2B8QDogGjAfMBiwHbAbsB5wGXgfeBz4Hvga+B34Gfgc/ICQWEg9JhCRDUiFBSDokE5oNzYUWQsuhtdBmaCe0HxKGRCHjkFnIMmQTsg85hV5D76HP0FfoO/QT+g1/wJDYkPiQxJDkkNSQYEh6SGZodmhuaGFoeWhtaHNoZ2h/SDgkGjIeMhuyHLIZsh9yGnodeh/6HPoa+h76Gfod/oCIWEQ8IhGRjEhFBBHpiExkNjIXWYgsR9Yim5GdyH5EGBFFjCNmEcuITcQ+4hR5jbxHPiNfke/IT+Q3+gEjYyPjIxMjkyNTI4OR6ZGZEdkRuRGFEeURtRHNEZ0R/ZHhyGjkeORs5HLkZuR+5GnEdcR9xHPEa8R7xGfEd/SLNjE2MT4xMTE5MTUxmJiemJmQnZCbUJhQnlCb0JzQmdCfGE6MJo4nziYuJ24m7ieeJlwn3Cc8J7wmvCd8JnwnP2BqbGp8amJqcmpqajA1PTUzJTslN6UwpTylNqU5pTOlPzWcGk0dT51NXU7dTN1PPU25TrlPeU55TXlP+Uz5Tn/A3Njc+NzE3OTc1NxgbnpuZk52Tm5OYU55Tm1Oc05nTn9uODeaO547m7ucu5m7n3uac51zn/Oc85rznvOZ853/gIWxhfGFiYXJhamFwcL0wsyC7ILcgsKC8oLaguaCzoL+wnBhtHC8cLZwuXCzcL/wtOC64L7gueC14L3gs+C7+AErYyvjKxMrkytTK4OV6ZWZFdkVuRWFFeUVtRXNFZ0V/ZXhymjleOVs5XLlZuV+5WnFdcV9xXPFa8V7xWfFd/UD1sbWxtcm1ibXptYGa9NrM2uya3JrCmvKa2prmms6a/prw7XR2vHa2drl2s3a/drTmuua+5rnmtea95rPmu/6B2yNbY1vTWxNbk1tDbamt2a2ZLfkthS2lLfUtjS3dLb0t4Zbo63jrbOty62brfutpy3XLfctzy2vLe8tny3f7Q/YEdsR35HYkdyR2hHsSO/I7MzuzO0s7CzvrO1s7uzs7O8Id0Q7xjtmO5Y7Njv2O047rzvvO587XzvfOz87v7tftAOxA/EDiQPJA6kDwYH0gczB7MHcwcLB8sHawebBzsH+gfBAdGB8YHZgeWBzYH/gdPB68H7wefB18H3wc/B7+AFHYkfiRxJHkkdSR4Ij6SOZo9mjuaOFo+WjtaPNo52j/SPhkejI+MjsyPLI5sj+yOno9ej96PPo6+j76Ofo9/gDzsTOxM8kziTPpM4EZ9JnMmezZ3NnC2fLZ2tnm2c7Z/tnwjPRmfGZ2Znlmc2Z/ZnT2evZ+9nn2dfZ99nP2e/5B1yIXYhfSFxIXkhdCC6kL2QuZi/mLhYuli/WLjYvdi72L4QXogvjC7MLywubC/sLp4vXi/eLz4uvi++Ln4vfyw+QmMQlIUlJSSBpyWhWc1rQsta0qR3tSyiRjGUmS9nIXk561bs+9aVv/ejXH3AjdiN+I3EjeSN1I7iRvpG5mb2Zu1m4Wb5Zu9m82bnZvxHeiG6Mb8xuLG9sbuxvnG5eb95vPm++br5vfm5+bz/gQexB/EHiQfJB6kHwIP0g8zD7MPew8LD8sPaw+bDzsP8gfBA9GD+YPVg+2DzYPzg9vD68P3w+fD18P/w8/D78D4aikqpP3yTiAAAAAElFTkSuQmCC";

/// A user prompt that carried a picture: the timeline draws it from the message's attachment
/// store, decoded by `session_view`'s media store.
fn image_message_scene(state: &mut State, png: &str) {
    demo_scene(state);
    let id = state.next_id();
    let bytes = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.decode(png).unwrap_or_default()
    };
    opencode_kit::model::set_user_files(
        &id,
        vec![opencode_kit::model::Attachment {
            mime: "image/png".into(),
            name: "pasted.png".into(),
            bytes: std::sync::Arc::from(bytes),
            media: None,
        }],
    );
    state.transcript.messages.push(opencode_kit::model::Message::User {
        id,
        text: opencode_kit::model::ProseText::settled("这张截图里的间距怎么调整？"),
    });
    state.touch_rows();
}

/// Options that are whole sentences (what a model actually writes): each row wraps, and the list
/// scrolls instead of truncating a choice the user cannot read.
fn ask_long_scene(state: &mut State) {
    demo_scene(state);
    let payload = serde_json::json!({
        "kind": "single",
        "question": "这次你希望我先处理哪类工作？请选择一个方向，我会按你的选择继续。",
        "note": "",
        "options": [
            "先审查现状 — 只阅读和梳理当前项目，重点检查目录结构、核心实现、配置与潜在风险，最后列出发现的问题和建议，不改代码。",
            "实现一个小功能 — 先确认需求和现有实现方式，再补齐必要的代码、类型或说明，并运行相关检查；我会尽量控制改动范围。",
            "排查并修复问题 — 从报错现象或异常行为入手，结合源码、配置和日志定位原因，再做最小范围的修复与回归验证；适合已有明确故障时。",
            "优化代码质量 — 在不改变外部行为的前提下，改善可读性、结构、性能或重复逻辑，并补充必要的测试和验证；适合功能已经稳定时。",
            "补齐测试和文档 — 优先检查现有测试覆盖和使用说明，针对关键流程补充测试、示例或操作文档，让功能更容易验证和使用。"
        ],
        "allow_input": false
    });
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":"rich-long","method":"editor",
        "title":"pi:ui:v1",
        "prefill": payload.to_string()
    }));
}

/// The rich question convention: `single` / `multi` / `text`, each optionally with a field.
fn rich_scene(state: &mut State, kind: &str, allow_input: bool) {
    demo_scene(state);
    let payload = serde_json::json!({
        "kind": kind,
        "question": "采用哪种实施方式？",
        "note": "选择之后我会按这个方案推进。",
        "options": [
            "A — 快速开始，优先验证核心流程。",
            "B — 平衡推进，兼顾速度与质量。",
            "C — 稳妥实施，充分检查细节和风险。",
        ],
        "allow_input": allow_input,
        "input_label": "补充说明",
    });
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":format!("rich-{kind}"),"method":"editor",
        "title":"pi:ui:v1",
        "prefill": payload.to_string()
    }));
}

/// A question whose options carry descriptions and an "Other…" row: the model's `A/B/C + 描述 +
/// 补充描述` shape, answered by picking a row or by typing.
fn dock_options_scene(state: &mut State) {
    demo_scene(state);
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":"dock-3","method":"select",
        "title":"请选择一个选项（每个选项后附有说明）",
        "options":[
            "A — 方案 A：快速开始，优先验证核心流程。",
            "B — 方案 B：稳步推进，兼顾完整性与风险。",
            "C — 方案 C：稳妥实施，充分检查细节和风险。",
            "Other… — 以上都不合适，我来说明"
        ]
    }));
}

/// The same question after "Other…": one field, in place of the rows.
fn dock_typing_scene(state: &mut State) {
    dock_options_scene(state);
    if let Some(dialog) = state.dialog.as_mut() {
        dialog.typing = true;
    }
}

/// A compaction row, settled with its summary.
fn compaction_scene(state: &mut State) {
    demo_scene(state);
    let mut compaction = opencode_kit::model::Compaction {
        id: "c1".into(),
        status: opencode_kit::model::CompactionStatus::Completed,
        manual: false,
        summary: "Earlier turns discussed the reconnect jitter; the fix is one backoff guard.".into(),
        tokens: Some(opencode_kit::model::Tokens { input: 32_000, output: 1_200, cache_read: 0, cache_write: 0, reasoning: 0 }),
        native: false,
        error: None,
        created: 1_700_000_000_000,
    };
    compaction.status = opencode_kit::model::CompactionStatus::Completed;
    state.transcript.messages.push(opencode_kit::model::Message::Compaction(compaction));
    state.touch_rows();
}

fn file_find_scene(state: &mut State, replace: bool) {
    projects_scene(state);
    state.cwd = Some(std::env::current_dir().unwrap_or_default().to_string_lossy().into_owned());
    state.git_panel.loaded_cwd = state.cwd.clone();
    state.prefs.file_open_mode = crate::settings::FileOpenMode::Modal;
    let _ = crate::file_viewer::open(state, "apps/desktop/src/view.rs");
    let query = if replace { "subagent" } else { "file" };
    if let Some(view) = state.file_view.as_mut() {
        view.find.open = true;
        view.find.replace_open = replace;
        view.find.query = rune::TextEdit::new(query);
        view.find.replacement = rune::TextEdit::new(if replace { "agent" } else { "" });
        crate::file_find::refresh(view);
        if !view.find.matches.is_empty() {
            view.find.active = 1.min(view.find.matches.len() - 1);
            let m = view.find.matches[view.find.active];
            view.edit.set_selection(m.start, m.end);
        }
    }
    state.touch_chrome();
}

fn project_search_scene(state: &mut State, replace: bool) {
    projects_scene(state);
    state.cwd = Some(std::env::current_dir().unwrap_or_default().to_string_lossy().into_owned());
    state.git_panel.loaded_cwd = state.cwd.clone();
    state.git_panel.open = true;
    state.git_panel.tab = crate::git_panel::Tab::Search;
    state.project_search.query = rune::TextEdit::new("subagent");
    state.project_search.replacement = rune::TextEdit::new("agent");
    state.project_search.types = rune::TextEdit::new("rs");
    state.project_search.replace_open = replace;
    crate::project_search::scan_sync(state);
    if !state.project_search.results.is_empty() {
        let fi = 0;
        state.project_search.results[fi].matches.truncate(4);
        state.project_search.match_count = state.project_search.results.iter().map(|f| f.matches.len()).sum();
        state.project_search.active = Some((fi, 0));
    }
    state.touch_chrome();
}

/// A running pi-subagents async workflow: a subagent tool call on the timeline, its live status
/// snapshot (normally delivered through the `subagent-async` widget), and the activity capsule.
fn subagent_scene(state: &mut State, panel_open: bool) {
    projects_scene(state);
    state.transcript = opencode_kit::model::Transcript::default();
    state.identity_loaded = true;
    state.identity.session_id = Some("demo".into());
    state.transcript.session = state.session_id.clone();
    let messages = vec![
        serde_json::json!({"role":"user","content":"并行展开前端首屏与后端状态机排查"}),
        serde_json::json!({
            "role":"assistant",
            "content":[
                {"type":"text","text":"并行展开前端首屏与后端状态机排查："},
                {"type":"toolCall","id":"call-sub-demo","name":"subagent","arguments":{
                    "workflow":"parallel",
                    "args":{"tasks":[
                        {"agent":"delegate","label":"前端首屏与WS合并排查","task":"只读分析前端首屏合并逻辑"},
                        {"agent":"delegate","label":"后端状态机与缓存重建排查","task":"只读分析后端缓存与状态机"}
                    ]}
                }}
            ],
            "timestamp": 1_700_000_000_000i64
        }),
        serde_json::json!({
            "role":"toolResult","toolCallId":"call-sub-demo","toolName":"subagent","isError":false,
            "content":[{"type":"text","text":"Run fan-out: 0/64 used, 64 remaining\nAsync workflow [run-demo]\n\nDetached."}],
            "details":{"mode":"workflow","runId":"run-demo","asyncId":"run-demo","results":[]}
        }),
    ];
    crate::apply::history(state, &messages);
    let now = state.now_ms();
    let snapshot = serde_json::json!({
        "kind":"pi-subagents.async-status-snapshot","version":1,"generatedAt":now,
        "runs":[{
            "id":"run-demo","kind":"workflow","label":"delegate","state":"running",
            "startedAt": now - 42_000,
            "children":[
                {"id":"task-1","kind":"step","label":"前端首屏与WS合并排查","state":"running","agent":"delegate",
                 "model":"magpie/deepseek-v4.1-flash","thinking":"high","startedAt": now - 40_000,
                 "activity":{"currentTool":"read","turnCount":3,"toolCount":7}},
                {"id":"task-2","kind":"step","label":"后端状态机与缓存重建排查","state":"queued","agent":"delegate",
                 "model":"magpie/deepseek-v4.1-flash","thinking":"high","startedAt": now - 2_000}
            ]
        }]
    });
    state.subagents.snapshot = crate::subagents::Snapshot::parse(&snapshot);
    state.subagents.panel_open = panel_open;
    state.touch_rows();
    state.touch_chrome();
}

/// The project switcher: the chip in the sidebar head and its menu.
fn projects_scene(state: &mut State) {
    demo_scene(state);
    let mut list = crate::projects::Projects::default();
    list.touch(std::path::Path::new("/home/u/src/acme-api"), "acme-api".into());
    list.touch(std::path::Path::new("/home/u/src/acme-web"), "acme-web".into());
    list.touch(std::path::Path::new("/home/u/src/pi-rune"), "pi-rune".into());
    list.active = Some(std::path::PathBuf::from("/home/u/src/pi-rune"));
    state.projects = list;
    state.touch_chrome();
}

/// A notice: the reference's toast card, with the file one press away.
fn notice_scene(state: &mut State) {
    demo_scene(state);
    state.note_written(
        "Exported session",
        std::path::Path::new("/home/u/Downloads/给个mock-权限提问.html"),
    );
    // The stack animates in; a still wants it settled.
    state.clock = 1.0;
    opencode_ui::toast::poll(state, 1.0, &mut rune::Tx::default());
}

/// ⌘K's box, typed into far enough to show the ranking.
fn palette_scene(state: &mut State) {
    demo_scene(state);
    state.commands = vec![
        command("compact", "Compact the conversation into a summary"),
        command("review", "Review the working tree as a code reviewer"),
        command("model", "Switch the model (alias or provider/id)"),
        command("skill:pi-subagents", "Delegate work to Pi subagents after the operator asks"),
        command("dock-confirm", "Ask a confirm question (permission-style dock)"),
    ];
    state.palette = Some(crate::palette::Palette {
        query: rune::TextEdit::new("m"),
        index: 0,
    });
    state.touch_chrome();
}

fn todo_scene(state: &mut State) {
    project_tree_scene(state);
    state.git_panel.open = true;
    state.git_panel.tab = crate::git_panel::Tab::Todo;
    state.todos = crate::todos::TodoState {
        revision: 5,
        items: vec![
            crate::todos::TodoItem { id: "1".into(), content: "分析会话运行时与压缩流程".into(), status: crate::todos::TodoStatus::Completed, priority: "high".into() },
            crate::todos::TodoItem { id: "2".into(), content: "实现 pi-rune-todos 扩展与持久化".into(), status: crate::todos::TodoStatus::InProgress, priority: "high".into() },
            crate::todos::TodoItem { id: "3".into(), content: "右侧 Todo 面板管理".into(), status: crate::todos::TodoStatus::Pending, priority: "medium".into() },
            crate::todos::TodoItem { id: "4".into(), content: "压缩后验证进度不丢失".into(), status: crate::todos::TodoStatus::Pending, priority: "".into() },
        ],
    };
}

fn project_tree_scene(state: &mut State) {
    projects_scene(state);
    let session = |path: &str, id: &str, title: &str, updated: u64| crate::sessions::Session {
        path: std::path::PathBuf::from(path),
        id: id.into(),
        name: None,
        title: title.into(),
        created: std::time::SystemTime::UNIX_EPOCH,
        updated: std::time::UNIX_EPOCH + std::time::Duration::from_secs(updated),
    };
    let pi = std::path::PathBuf::from("/home/u/src/pi-rune");
    let api = std::path::PathBuf::from("/home/u/src/acme-api");
    let web = std::path::PathBuf::from("/home/u/src/acme-web");
    state.cwd = Some(pi.to_string_lossy().into_owned());
    state.projects.active = Some(pi.clone());
    state.project_sessions.insert(
        api.clone(),
        vec![
            session("/home/u/.pi/agent/sessions/--home-u-src-acme-api--/1_race.jsonl", "race", "Fix reconnect race", 1_700_000_200),
            session("/home/u/.pi/agent/sessions/--home-u-src-acme-api--/2_auth.jsonl", "auth", "Refactor auth middleware", 1_700_000_100),
        ],
    );
    state.project_sessions.insert(
        pi.clone(),
        vec![session("/home/u/.pi/agent/sessions/--home-u-src-pi-rune--/1_tree.jsonl", "tree", "Project tree and background sessions", 1_700_000_300)],
    );
    state.project_sessions.insert(
        web.clone(),
        vec![session("/home/u/.pi/agent/sessions/--home-u-src-acme-web--/1_checkout.jsonl", "checkout", "Checkout flow polish", 1_700_000_050)],
    );
    state.sessions = state.project_sessions.get(&pi).cloned().unwrap_or_default();
    state.active_session = Some(crate::runtime::SessionKey::File(
        std::path::PathBuf::from("/home/u/.pi/agent/sessions/--home-u-src-pi-rune--/1_tree.jsonl"),
    ));
    if let Some(key) = state.active_session.clone() {
        state.last_sessions.insert(pi.clone(), key);
    }
    // Background work in other projects: working (spinner) and waiting-for-input states.
    let working = crate::runtime::SessionState {
        streaming: true,
        session_id: "race".into(),
        ..crate::runtime::SessionState::default()
    };
    let mut race = crate::runtime::SessionRuntime::new(
        crate::runtime::SessionKey::File(std::path::PathBuf::from("/home/u/.pi/agent/sessions/--home-u-src-acme-api--/1_race.jsonl")),
        api,
        working,
    );
    race.last_active = std::time::Instant::now();
    state.runtimes.insert(race.key.clone(), race);
    let waiting_dialog = pi_protocol::ui::UiRequest::from_value(&serde_json::json!({
        "type":"extension_ui_request","id":"q1","method":"confirm","title":"Deploy?", "message":""
    }))
    .map(|request| crate::state::Dialog {
        request,
        answer: rune::TextEdit::default(),
        typing: false,
        rich: None,
    });
    let waiting_state = crate::runtime::SessionState {
        session_id: "checkout".into(),
        dialog: waiting_dialog,
        ..crate::runtime::SessionState::default()
    };
    let waiting = crate::runtime::SessionRuntime::new(
        crate::runtime::SessionKey::File(std::path::PathBuf::from("/home/u/.pi/agent/sessions/--home-u-src-acme-web--/1_checkout.jsonl")),
        std::path::PathBuf::from("/home/u/src/acme-web"),
        waiting_state,
    );
    state.runtimes.insert(waiting.key.clone(), waiting);
    state.clock = 0.6;
}

fn batch_sessions_fixture(state: &mut State) {
    projects_scene(state);
    state.sessions = vec![
        crate::sessions::Session {
            path: std::path::PathBuf::from("/home/u/.pi/agent/sessions/--home-u-app--/1_a.jsonl"),
            id: "a".into(),
            name: None,
            title: "仔细分析 @opencode-rune 的会话渲染".into(),
            created: std::time::SystemTime::UNIX_EPOCH,
            updated: std::time::SystemTime::now(),
        },
        crate::sessions::Session {
            path: std::path::PathBuf::from("/home/u/.pi/agent/sessions/--home-u-app--/2_b.jsonl"),
            id: "b".into(),
            name: None,
            title: "exit".into(),
            created: std::time::SystemTime::UNIX_EPOCH,
            updated: std::time::SystemTime::now(),
        },
        crate::sessions::Session {
            path: std::path::PathBuf::from("/home/u/.pi/agent/sessions/--home-u-app--/3_c.jsonl"),
            id: "c".into(),
            name: None,
            title: "重构终端标签栏".into(),
            created: std::time::SystemTime::UNIX_EPOCH,
            updated: std::time::SystemTime::now(),
        },
    ];
    state.identity.session_file = Some(state.sessions[1].path.to_string_lossy().into_owned());
    state.session_selecting = true;
    state.session_selection.insert(state.sessions[0].path.clone());
    state.session_selection.insert(state.sessions[2].path.clone());
    state.touch_chrome();
}

fn session_batch_scene(state: &mut State) {
    batch_sessions_fixture(state);
}

fn session_batch_delete_scene(state: &mut State) {
    batch_sessions_fixture(state);
    let selected: Vec<std::path::PathBuf> = state.session_selection.iter().cloned().collect();
    state.confirm = Some(crate::state::Confirm {
        title: "Delete selected sessions permanently?".to_owned(),
        subject: "2 sessions".to_owned(),
        detail: "仔细分析 @opencode-rune 的会话渲染 · 重构终端标签栏".to_owned(),
        note: "The .jsonl files are deleted. This cannot be undone. The open session is skipped.".to_owned(),
        ok: "Delete".to_owned(),
        danger: true,
        action: crate::state::ConfirmAction::DeleteSessions(selected),
    });
}

/// A session row's menu, on a row that is not the open session.
fn session_menu_scene(state: &mut State) {
    demo_scene(state);
    state.sessions = vec![
        crate::sessions::Session {
            path: std::path::PathBuf::from("/home/u/.pi/agent/sessions/--home-u-app--/1_a.jsonl"),
            id: "a".into(),
            name: None,
            title: "仔细分析 @opencode-rune 的会话渲染".into(),
            created: std::time::SystemTime::UNIX_EPOCH,
            updated: std::time::SystemTime::now(),
        },
        crate::sessions::Session {
            path: std::path::PathBuf::from("/home/u/.pi/agent/sessions/--home-u-app--/2_b.jsonl"),
            id: "b".into(),
            name: None,
            title: "exit".into(),
            created: std::time::SystemTime::UNIX_EPOCH,
            updated: std::time::SystemTime::now(),
        },
    ];
    crate::session_menu::open(
        state,
        state.sessions[1].path.clone(),
        "b".into(),
        state.sessions[1].title.clone(),
        [360.0, 300.0],
        &mut rune::Tx::default(),
    );
    state.touch_chrome();
}

/// The rename card, on the session that is open (the only one pi will rename).
fn rename_scene(state: &mut State) {
    session_menu_scene(state);
    let open = state.sessions[0].path.to_string_lossy().into_owned();
    state.identity.session_file = Some(open);
    crate::session_menu::run(
        state,
        crate::session_menu::Action::Rename,
        &state.sessions[0].path.clone(),
        "a",
        "仔细分析 @opencode-rune 的会话渲染",
        &mut rune::Tx::default(),
    );
    state.touch_chrome();
}

fn command(name: &str, description: &str) -> pi_protocol::response::CommandInfo {
    pi_protocol::response::CommandInfo {
        name: name.to_owned(),
        description: Some(description.to_owned()),
        source: Some("extension".into()),
        source_info: None,
    }
}

/// A turn the user stopped: the timeline's Interrupted row.
fn turn_stopped_scene(state: &mut State) {
    demo_scene(state);
    state.transcript.messages.push(opencode_kit::model::Message::User {
        id: "u-stop".into(),
        text: opencode_kit::model::ProseText::settled("改写这段代码"),
    });
    let mut assistant = opencode_kit::model::Assistant {
        id: "a-stop".into(),
        created: 1_700_000_200_000,
        completed: opencode_kit::model::OptTimestamp::some(1_700_000_201_000),
        ..opencode_kit::model::Assistant::default()
    };
    assistant.set_failure(Some(opencode_kit::model::StepError {
        kind: "aborted".into(),
        message: "stopped by the user".into(),
        status: None,
        retry_after_ms: None,
        body: None,
    }));
    state.transcript.messages.push(opencode_kit::model::Message::Assistant(assistant));
    state.touch_rows();
}

/// A turn waiting to retry a 529.
fn turn_retry_scene(state: &mut State) {
    demo_scene(state);
    state.transcript.messages.push(opencode_kit::model::Message::User {
        id: "u-retry".into(),
        text: opencode_kit::model::ProseText::settled("继续"),
    });
    let mut assistant = opencode_kit::model::Assistant {
        id: "a-retry".into(),
        created: 1_700_000_300_000,
        ..opencode_kit::model::Assistant::default()
    };
    assistant.set_retry(Some(opencode_kit::model::Retry {
        attempt: 2,
        at: 1_700_000_300_000 + 4_000,
        message: "529 overloaded".into(),
    }));
    state.transcript.messages.push(opencode_kit::model::Message::Assistant(assistant));
    state.streaming = true;
    state.touch_rows();
}

/// The thinking-level chip, with its menu open.
fn levels_scene(state: &mut State) {
    demo_scene(state);
    state.thinking_levels = ["off", "minimal", "low", "medium", "high", "xhigh", "max"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    state.identity.thinking = Some("high".into());
    state.level_menu_open = true;
}

/// Shell mode: `!` turns the composer into a command line (mono face, down-arrow send).
fn shell_mode_scene(state: &mut State) {
    demo_scene(state);
    state.composer = rune::TextEdit::new("!cargo test -q");
}

/// The `/` menu with pi's three command sources.
fn slash_menu_scene(state: &mut State) {
    demo_scene(state);
    state.commands = vec![
        cmd("subagents", "Administer subagents: inspect metadata and update models", "extension"),
        cmd("subagents-guide", "Show a packaged subagents guide topic", "extension"),
        cmd("skill:omarchy-make-game", "Build a browser game or interactive 3D toy as a single HTML file", "skill"),
        cmd("skill:omarchy-make-plugin", "Make a new plugin for the Omarchy shell, following the theme", "skill"),
        cmd("skill:orchestration", "Run work in separate Orca worker agents and get their results back", "skill"),
        cmd(
            "skill:pi-subagents",
            "Delegate work to Pi subagents after the operator asks for it: one child,\nparallel or scripted workflows, async runs, resume/steer/stop\n",
            "skill",
        ),
        cmd("fix-tests", "Fix failing tests", "prompt"),
        cmd("review", "Review the current diff", "prompt"),
    ];
    state.composer = rune::TextEdit::new("/");
    state.menu_index = 0;
}

fn cmd(name: &str, description: &str, source: &str) -> pi_protocol::response::CommandInfo {
    pi_protocol::response::CommandInfo {
        name: name.into(),
        description: Some(description.into()),
        source: Some(source.into()),
        source_info: None,
    }
}

/// Two pasted screenshots waiting on a prompt.
fn attachments_scene(state: &mut State) {
    demo_scene(state);
    for (name, kb) in [("pasted-shot.png", 240usize), ("design-ref.png", 96)] {
        crate::attach::push(
            state,
            opencode_kit::model::Attachment {
                name: name.into(),
                mime: "image/png".into(),
                bytes: std::sync::Arc::from(vec![0u8; kb * 1024]),
                media: None,
            },
        );
    }
    state.composer = rune::TextEdit::new("what is wrong with this layout?");
}

/// A confirmation exactly as pi's `confirm` request draws it.
fn dialog_confirm(state: &mut State) {
    demo_scene(state);
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":"scene-confirm","method":"confirm",
        "title":"Allow running `cargo test`?",
        "message":"This runs 87 tests in the workspace and may take a minute."
    }));
}

/// A `select` request: the large list card.
fn dialog_select(state: &mut State) {
    demo_scene(state);
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":"scene-select","method":"select",
        "title":"Which branch should the worktree start from?",
        "options":["main","feat/dialog","fix/reconnect-jitter","release/2.1"]
    }));
}

/// An `input` request: a text field in the normal card.
fn dialog_input(state: &mut State) {
    demo_scene(state);
    ask(state, serde_json::json!({
        "type":"extension_ui_request","id":"scene-input","method":"input",
        "title":"Name this worktree",
        "placeholder":"feat/dialog"
    }));
    if let Some(dialog) = state.dialog.as_mut() {
        dialog.answer = rune::TextEdit::new("feat/dialog");
        dialog.answer.focused = true;
    }
}

fn ask(state: &mut State, value: serde_json::Value) {
    if let Some(request) = pi_protocol::ui::UiRequest::from_value(&value) {
        let rich = crate::dialog::RichAsk::parse(&request);
        state.dialog = Some(crate::state::Dialog {
            request,
            answer: rune::TextEdit::default(),
            typing: false,
            rich,
        });
        state.touch_chrome();
    }
}
