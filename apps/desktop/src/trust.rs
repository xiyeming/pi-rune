//! Project trust: why pi skips `.pi/` settings, MCP and extensions in RPC mode, and how pi-rune
//! resolves that safely.
//!
//! Verified empirically against Pi 1.11:
//! * In RPC mode Pi cannot show its built-in trust prompt (`defaultProjectTrust: "ask"` skips
//!   protected project resources). Even an extension's `project_trust` hook sees `ctx.hasUI == false`
//!   and runs before `select` is usable, so a JS-side `ctx.ui` prompt cannot bridge trust.
//! * Writing `trust.json` mid-process + `ctx.reload()` does **not** re-resolve trust in a running
//!   process; trust is resolved at process startup (or when session replacement enters a new cwd).
//! * `--approve` and `--no-approve` on the pi command line take precedence over `trust.json` and
//!   apply to that process only; `trust.json` maps canonical paths to `true` or `false`, with the
//!   closest ancestor directory winning.
//!
//! Therefore pi-rune keeps a per-project in-memory launch override (`--approve` / `--no-approve`)
//! and/or writes `trust.json`, then restarts the child resuming the current session file so the
//! conversation is preserved while protected project resources load.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use opencode_ui::dialog::DialogSize;
use opencode_ui::palette::Pal;
use opencode_ui::widgets::{BODY, dialog_card, sized_modal, DialogKind, Fit};
use serde_json::{Map, Value, json};

use crate::state::State;
use rune::{Cx, El, Key, KeyEvent, Tx, col, row, text};

/// Exact protected resource list from Pi's `docs/security.md` (a bare `.pi` dir is not gated).
pub const PROTECTED_PATHS: &[&str] = &[
    ".pi/settings.json",
    ".pi/mcp.json",
    ".pi/extensions",
    ".pi/skills",
    ".pi/prompts",
    ".pi/themes",
    ".pi/SYSTEM.md",
    ".pi/APPEND_SYSTEM.md",
    ".agents/skills",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustPrompt {
    /// Canonical project path string (also the key into `trust_overrides`).
    pub project_key: String,
    pub resources: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub resources: Vec<String>,
    pub remembered: Option<bool>,
    pub default_trust: String,
    pub launch_trusted: Option<bool>,
}

impl Status {
    pub fn effective_trusted(&self) -> bool {
        self.launch_trusted
            .or(self.remembered)
            .unwrap_or(self.default_trust == "always")
    }

    /// Unresolved trust decision: protected resources exist and nothing (CLI flag, saved
    /// `trust.json`, or `defaultProjectTrust: "always"`) has settled them.
    pub fn needs_prompt(&self) -> bool {
        !self.resources.is_empty()
            && self.launch_trusted.is_none()
            && self.remembered.is_none()
            && self.default_trust == "ask"
    }
}

pub fn evaluate(
    resources: Vec<String>,
    remembered: Option<bool>,
    default_trust: &str,
    launch_trusted: Option<bool>,
) -> Status {
    Status {
        resources,
        remembered,
        default_trust: match default_trust {
            "always" | "never" => default_trust.to_owned(),
            _ => "ask".to_owned(),
        },
        launch_trusted,
    }
}

/// Canonical path key suitable for `trust.json` (Windows `\\?\` verbatim prefixes stripped).
pub fn path_key(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = canonical.to_string_lossy();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_owned()
}

/// Parses `--approve` / `--no-approve` in launch args (last one wins, matching CLI override).
pub fn launch_flag_in_args(args: &[String]) -> Option<bool> {
    let mut out = None;
    for arg in args {
        if arg == "--approve" {
            out = Some(true);
        } else if arg == "--no-approve" {
            out = Some(false);
        }
    }
    out
}

/// Applies pi-rune's in-memory per-project override to child args without leaving conflicting flags.
pub fn apply_launch_override(args: &mut Vec<String>, override_trust: Option<bool>) {
    let Some(trusted) = override_trust else { return };
    args.retain(|arg| arg != "--approve" && arg != "--no-approve");
    args.push(if trusted { "--approve" } else { "--no-approve" }.to_owned());
}

pub fn protected_resources_at(cwd: &Path) -> Vec<String> {
    PROTECTED_PATHS
        .iter()
        .filter(|rel| std::fs::symlink_metadata(cwd.join(rel)).is_ok())
        .map(|rel| (*rel).to_owned())
        .collect()
}

fn read_object_strict(path: &Path) -> Result<Map<String, Value>, String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => {
            let value: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("{}: invalid JSON: {e}", path.display()))?;
            value
                .as_object()
                .cloned()
                .ok_or_else(|| format!("{}: root is not an object", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Closest canonical ancestor (or self) wins, matching Pi's documented `trust.json` resolution.
pub fn saved_trust_from_map(map: &BTreeMap<String, bool>, cwd: &Path) -> Option<bool> {
    let canonical = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let normalized: BTreeMap<String, bool> = map
        .iter()
        .map(|(k, v)| (k.replace('\\', "/"), *v))
        .collect();
    for ancestor in canonical.ancestors() {
        let key = ancestor.to_string_lossy().replace('\\', "/");
        if let Some(value) = normalized.get(&key) {
            return Some(*value);
        }
    }
    None
}

fn default_trust_at(settings_path: &Path) -> String {
    std::fs::read_to_string(settings_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.get("defaultProjectTrust").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| "ask".to_owned())
}

pub fn status_at(
    cwd: &Path,
    agent_dir: &Path,
    override_trust: Option<bool>,
    extra_launch_args: &[String],
) -> Status {
    let remembered = std::fs::read_to_string(agent_dir.join("trust.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Map<String, Value>>(&raw).ok())
        .and_then(|map| {
            let bools: BTreeMap<String, bool> = map
                .iter()
                .filter_map(|(k, v)| v.as_bool().map(|b| (k.clone(), b)))
                .collect();
            saved_trust_from_map(&bools, cwd)
        });
    let default_trust = default_trust_at(&agent_dir.join("settings.json"));
    let launch = override_trust.or_else(|| launch_flag_in_args(extra_launch_args));
    evaluate(protected_resources_at(cwd), remembered, &default_trust, launch)
}

pub fn status_for_project(cwd: &Path, overrides: &BTreeMap<String, bool>) -> Status {
    let key = path_key(cwd);
    let extra = std::env::var("PI_CLIENT_PI_ARGS")
        .ok()
        .map(|raw| crate::pi::split_launch_args(&raw))
        .unwrap_or_default();
    status_at(cwd, &crate::toggle::agent_dir(), overrides.get(&key).copied(), &extra)
}

pub fn save_remembered_at(trust_path: &Path, project: &Path, trusted: bool) -> Result<(), String> {
    let mut map = read_object_strict(trust_path)?;
    map.insert(path_key(project), json!(trusted));
    crate::toggle::write_json(trust_path, &Value::Object(map))
}

/// Startup/poll hook: checks once per project per app run and opens the native modal only when
/// trust is genuinely unresolved. Dismissing records it in `trust_prompt_seen`, not on disk.
pub fn maybe_prompt_on_startup(state: &mut State) -> bool {
    // Checked at most once per project key per app run (`trust_prompt_seen`), so no wall-clock
    // throttle is needed (deterministic under headless virtual clocks too).
    if state.trust_prompt.is_some() {
        return false;
    }
    let Some(cwd) = state.cwd.clone() else { return false };
    let cwd_path = PathBuf::from(&cwd);
    let key = path_key(&cwd_path);
    if state.trust_prompt_seen.contains(&key) || state.trust_overrides.contains_key(&key) {
        return false;
    }
    state.trust_prompt_seen.insert(key.clone());
    let status = status_for_project(&cwd_path, &state.trust_overrides);
    if !status.needs_prompt() {
        return false;
    }
    state.trust_prompt = Some(TrustPrompt { project_key: key, resources: status.resources });
    state.touch_chrome();
    true
}

/// Opens the trust dialog on demand (e.g. from the Extensions page's untrusted warning row).
pub fn open_prompt_for_current_project(state: &mut State) {
    let Some(cwd) = state.cwd.clone() else { return };
    let cwd_path = PathBuf::from(&cwd);
    let resources = protected_resources_at(&cwd_path);
    if resources.is_empty() {
        return;
    }
    state.trust_prompt = Some(TrustPrompt { project_key: path_key(&cwd_path), resources });
    state.touch_chrome();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Once,
    Remember,
    DenyRemember,
    Dismiss,
}

pub fn apply_choice(state: &mut State, choice: Choice, tx: &mut Tx) {
    let Some(prompt) = state.trust_prompt.take() else { return };
    let project = PathBuf::from(&prompt.project_key);
    let key = prompt.project_key.clone();
    state.touch_chrome();

    match choice {
        Choice::Dismiss => {}
        Choice::DenyRemember => {
            let trust_path = crate::toggle::agent_dir().join("trust.json");
            match save_remembered_at(&trust_path, &project, false) {
                Ok(()) => {
                    let had_trust_override = state.trust_overrides.get(&key) == Some(&true);
                    state.trust_overrides.insert(key, false);
                    if had_trust_override {
                        restart_child(state, &project, tx);
                    }
                }
                Err(error) => state.note_fault(format!("could not write trust.json: {error}"), None),
            }
        }
        Choice::Once => {
            state.trust_overrides.insert(key, true);
            restart_child(state, &project, tx);
        }
        Choice::Remember => {
            let trust_path = crate::toggle::agent_dir().join("trust.json");
            match save_remembered_at(&trust_path, &project, true) {
                Ok(()) => {
                    state.trust_overrides.insert(key, true);
                    restart_child(state, &project, tx);
                }
                Err(error) => state.note_fault(format!("could not write trust.json: {error}"), None),
            }
        }
    }
}

/// Restarts the active pi child with updated trust flags, resuming the current session file so
/// the transcript is reloaded rather than lost (conversation history lives in pi's JSONL).
fn restart_child(state: &mut State, project: &Path, tx: &mut Tx) {
    if state.streaming {
        state.note_fault("project trust restart deferred: a turn is streaming", None);
        return;
    }
    let resume = state.identity.session_file.as_deref().map(PathBuf::from);
    // Answer any open extension UI dialog before closing stdin so pi does not wait on it.
    let mut guard = 0;
    while state.dialog.is_some() && guard < 64 {
        crate::dialog::answer(state, crate::dialog::Answer::Cancelled, tx);
        guard += 1;
    }
    state.pending_dialogs.clear();
    state.pending_cancels.clear();
    if let Some(mut supervisor) = state.supervisor.take() {
        supervisor.shutdown();
    }
    state.history_pending = false;
    if let Some(waker) = state.pi_waker.clone() {
        crate::pi::spawn_child(state, project, waker, resume.as_deref());
    }
    state.touch_chrome();
}

fn action_button(p: &Pal, key: &str, label: &str, primary: bool, choice: Choice) -> El {
    let kit = opencode_ui::palette::kit(p);
    let variant = if primary {
        rune_kit::ButtonVariant::Contrast
    } else {
        rune_kit::ButtonVariant::Ghost
    };
    opencode_ui::widgets::button(crate::i18n::t(label), variant)
        .on_press(move |s: &mut State, tx: &mut Tx| apply_choice(s, choice, tx))
        .build(&kit)
        .key(key)
        .grow(1.0)
}

/// Modal trust prompt, rendered near the top of the overlay stack.
pub fn layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    let prompt = state.trust_prompt.as_ref()?;
    let colors = *crate::view::palette();
    let p: &Pal = &colors;
    let win = cx.layout_size("window").unwrap_or([900.0, 720.0]);
    let t = crate::i18n::t;

    let resources_text = prompt.resources.iter().take(8).cloned().collect::<Vec<_>>().join("\n");
    let card = dialog_card(p, DialogKind::Form)
        .border(1.5, p.text.alpha(0.28))
        .key("trust-dialog")
        .role("dialog")
        .label(t("Trust this project's local configuration?"))
        .clip_soft(0.0)
        .modal_tx(true, |s: &mut State, tx: &mut Tx| {
            apply_choice(s, Choice::Dismiss, tx);
        })
        .child(
            col()
                .w_full()
                .padding(16.0)
                .gap(8.0)
                .child(
                    text(t("Trust this project's local configuration?"))
                        .font(opencode_ui::dialog::TITLE)
                        .color(p.text),
                )
                .child(
                    text(prompt.project_key.clone())
                        .font(BODY)
                        .color(p.text)
                        .truncate_middle()
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    text(t("Protected resources found:"))
                        .font(opencode_ui::style::UI_SMALL)
                        .color(p.muted),
                )
                .child(text(resources_text).font(opencode_ui::style::CODE).color(p.muted).wrap())
                .child(
                    text(t("Pi skips these in RPC mode until trusted. Trusting lets extensions and MCP servers in this folder run with your user permissions."))
                        .font(opencode_ui::style::UI_SMALL)
                        .color(p.muted)
                        .wrap(),
                ),
        )
        .child(
            col()
                .w_full()
                .px(16.0)
                .pb(16.0)
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(action_button(p, "trust-remember", "Trust and remember", true, Choice::Remember))
                        .child(action_button(p, "trust-once", "Trust for this session", false, Choice::Once)),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(action_button(p, "trust-deny-remember", "Remember: do not trust", false, Choice::DenyRemember))
                        .child(action_button(p, "trust-dismiss", "Not now (untrusted)", false, Choice::Dismiss)),
                ),
        );

    let children = sized_modal("trust-modal", p, DialogSize::Large, Fit::Content, win, card);
    Some(
        col()
            .key("trust-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(children),
    )
}

/// Escape dismisses for this session; Enter grants session-only trust (never silently persistent).
pub fn keys(state: &mut State, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    state.trust_prompt.as_ref()?;
    match &ev.key {
        Key::Escape => {
            apply_choice(state, Choice::Dismiss, tx);
            Some(true)
        }
        Key::Enter => {
            apply_choice(state, Choice::Once, tx);
            Some(true)
        }
        _ => Some(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pi-rune-trust-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn bare_pi_dir_is_not_protected_but_settings_mcp_skills_are() {
        let dir = temp_dir("resources");
        std::fs::create_dir_all(dir.join(".pi")).unwrap();
        assert!(protected_resources_at(&dir).is_empty());
        std::fs::write(dir.join(".pi/mcp.json"), "{}").unwrap();
        std::fs::create_dir_all(dir.join(".agents/skills")).unwrap();
        let res = protected_resources_at(&dir);
        assert_eq!(res, vec![".pi/mcp.json", ".agents/skills"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn status_precedence_and_prompt_conditions_match_pi_docs() {
        let res = vec![".pi/mcp.json".to_owned()];
        // Unresolved ask -> prompt, not trusted.
        let s = evaluate(res.clone(), None, "ask", None);
        assert!(s.needs_prompt() && !s.effective_trusted());
        // Remembered deny -> untrusted but never nags again.
        let s = evaluate(res.clone(), Some(false), "ask", None);
        assert!(!s.needs_prompt() && !s.effective_trusted());
        // Remembered trust -> trusted, no prompt.
        let s = evaluate(res.clone(), Some(true), "ask", None);
        assert!(!s.needs_prompt() && s.effective_trusted());
        // CLI --approve beats remembered false.
        let s = evaluate(res.clone(), Some(false), "never", Some(true));
        assert!(s.effective_trusted() && !s.needs_prompt());
        // CLI --no-approve beats remembered true.
        let s = evaluate(res.clone(), Some(true), "always", Some(false));
        assert!(!s.effective_trusted() && !s.needs_prompt());
        // defaultProjectTrust always trusts without prompt.
        let s = evaluate(res.clone(), None, "always", None);
        assert!(s.effective_trusted() && !s.needs_prompt());
        // defaultProjectTrust never stays untrusted without nagging.
        let s = evaluate(res, None, "never", None);
        assert!(!s.effective_trusted() && !s.needs_prompt());
        // No protected resources -> never prompt.
        let s = evaluate(Vec::new(), None, "ask", None);
        assert!(!s.needs_prompt());
    }

    #[test]
    fn trust_map_uses_closest_ancestor_and_merge_preserves_other_keys() {
        let dir = temp_dir("map");
        let proj = dir.join("a/b/c");
        std::fs::create_dir_all(&proj).unwrap();
        let trust_file = dir.join("trust.json");
        std::fs::write(&trust_file, r#"{}"#).unwrap();

        save_remembered_at(&trust_file, &dir.join("a"), true).unwrap();
        save_remembered_at(&trust_file, &proj, false).unwrap();
        save_remembered_at(&trust_file, &dir.join("unrelated"), true).unwrap();

        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&trust_file).unwrap()).unwrap();
        assert_eq!(raw.as_object().map(|m| m.len()), Some(3), "all entries retained: {raw}");
        let map: BTreeMap<String, bool> = raw
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_bool().unwrap()))
            .collect();
        assert_eq!(saved_trust_from_map(&map, &proj), Some(false), "closest ancestor wins");
        assert_eq!(saved_trust_from_map(&map, &dir.join("a/other")), Some(true));

        // Invalid trust.json is refused rather than overwritten.
        std::fs::write(&trust_file, "{broken").unwrap();
        assert!(save_remembered_at(&trust_file, &proj, true).is_err());
        assert_eq!(std::fs::read_to_string(&trust_file).unwrap(), "{broken");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn launch_override_replaces_conflicting_trust_flags() {
        let mut args = vec!["--mode".to_owned(), "rpc".to_owned(), "--no-approve".to_owned()];
        apply_launch_override(&mut args, Some(true));
        assert_eq!(args, vec!["--mode", "rpc", "--approve"]);
        apply_launch_override(&mut args, Some(false));
        assert_eq!(args, vec!["--mode", "rpc", "--no-approve"]);
        apply_launch_override(&mut args, None);
        assert_eq!(args, vec!["--mode", "rpc", "--no-approve"]);
        assert_eq!(
            launch_flag_in_args(&["--approve".into(), "--no-approve".into()]),
            Some(false)
        );
    }

    #[test]
    fn session_choice_sets_override_and_dismiss_clears_prompt_without_disk_writes() {
        let mut state = State::default();
        let key = path_key(Path::new("/tmp/trust-session-choice-test"));
        state.trust_prompt = Some(TrustPrompt {
            project_key: key.clone(),
            resources: vec![".pi/mcp.json".to_owned()],
        });
        // No pi_waker and no supervisor in unit State: Once updates override without spawning.
        apply_choice(&mut state, Choice::Once, &mut Tx::default());
        assert!(state.trust_prompt.is_none());
        assert_eq!(state.trust_overrides.get(&key), Some(&true));
        let mut args = vec!["--mode".to_owned(), "rpc".to_owned()];
        apply_launch_override(&mut args, state.trust_overrides.get(&key).copied());
        assert!(args.contains(&"--approve".to_owned()));

        state.trust_prompt = Some(TrustPrompt { project_key: key.clone(), resources: vec![] });
        apply_choice(&mut state, Choice::Dismiss, &mut Tx::default());
        assert!(state.trust_prompt.is_none());
        assert_eq!(state.trust_overrides.get(&key), Some(&true), "dismiss leaves prior choice");
    }
}
