//! Native PsychoScript plugins (`plugin.toml` + CommonJS `init.js`) running in-process.
//!
//! Folders under `~/.config/pi-rune/plugins/<dir>/plugin.toml` are decoded into upstream
//! `opencode_plugin_spec::Manifest` via `rune-toml` and checked with `ContractVersion::HOST.runs`
//! (1.x additive compatibility). Unsupported major versions stay visible in Settings › Extensions
//! with an explicit error instead of vanishing.
//!
//! The entry module exports `render(view)` and optional `saveHotState`/`loadHotState` for hot
//! reload, using `@rune/ui` native nodes whose `onPress` handlers run inside the VM and bump
//! `script.version()`. The `watch` feature hot-reloads edits saved on disk.
//!
//! Host bridge `@pi-rune/host` exposes `notify(text)` (UI toast on the UI thread, capped per poll)
//! and `sendPrompt(text)` (queues a prompt only when `plugin.toml` declares `"server-write"`,
//! otherwise returns 0 without emitting — default-deny). VM calls push events into an
//! `Rc<RefCell<Vec<HostEvent>>>` queue drained by `poll` on the UI thread, with a 200 ms entry
//! watchdog and a 64 MiB heap cap.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use opencode_plugin_spec::{Capability, Compat, ContractVersion, Manifest};
use opencode_ui::palette::Pal;
use rune::{El, Tx, col, row, text};
use rune_psychoscript::{Host, Script, ScriptOptions, Sources, Val};

use crate::state::State;

pub const PANEL_KEY_PREFIX: &str = "script/";
const DEMO_ID: &str = "pi-rune-script-demo";
const MAX_EVENTS_PER_POLL: usize = 8;
const MAX_LOG_LINES: usize = 80;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostEvent {
    Notify(String),
    SendPrompt(String),
}

pub fn handles_panel_key(key: &str) -> bool {
    key.starts_with(PANEL_KEY_PREFIX)
}

pub fn panel_key_for(id: &str) -> String {
    format!("{PANEL_KEY_PREFIX}{id}")
}

pub struct ScriptInstance {
    pub id: String,
    pub title: String,
    pub dir: PathBuf,
    pub entry: String,
    pub contract: String,
    pub compat: Compat,
    pub script: Option<Script>,
    pub load_error: Option<String>,
    pub watch_note: Option<String>,
    pub allows_prompt: bool,
    pub events: Rc<RefCell<Vec<HostEvent>>>,
    pub logs: Rc<RefCell<Vec<String>>>,
    pub waker_attached: bool,
    cache: RefCell<Option<(u64, bool, El)>>,
}

impl ScriptInstance {
    pub fn memory_kb(&self) -> u64 {
        self.script.as_ref().map_or(0, |s| s.memory() as u64 / 1024)
    }

    pub fn error_message(&self) -> Option<String> {
        if let Some(err) = &self.load_error {
            return Some(err.clone());
        }
        self.script.as_ref().and_then(|s| s.error().map(|e| e.to_string()))
    }
}

#[derive(Default)]
pub struct ScriptPlugins {
    pub instances: Vec<ScriptInstance>,
    /// Set once startup discovery has run so tests that called `scan_root` directly keep their set.
    pub scanned: bool,
}

pub fn panel_tabs(state: &State) -> Vec<(String, String)> {
    state
        .script_plugins
        .instances
        .iter()
        .map(|inst| (panel_key_for(&inst.id), inst.title.clone()))
        .collect()
}

pub fn panel(state: &State, p: &Pal, key: &str) -> El {
    let t = crate::i18n::t;
    let mut body = col()
        .key(format!("script-panel-{}", key.replace(['/', '.'], "-")))
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .padding(12.0)
        .gap(10.0);

    let Some(inst) = state.script_plugins.instances.iter().find(|i| panel_key_for(&i.id) == key) else {
        return body.child(text(t("Script plugin not loaded")).color(p.muted));
    };

    // Header with explicit Reload action (alongside automatic file-watch hot reload).
    let script_id = inst.id.clone();
    body = body.child(
        row()
            .key("script-panel-header")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                text(inst.title.clone())
                    .font(opencode_ui::style::UI_MED)
                    .color(p.text)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child({
                let kit = opencode_ui::palette::kit(p);
                opencode_ui::widgets::button(t("Reload"), rune_kit::ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| {
                        reload_instance(s, &script_id);
                    })
                    .build(&kit)
                    .key(format!("script-reload-{}", inst.id))
            }),
    );

    if let Some(err) = inst.error_message() {
        body = body.child(text(err).font(opencode_ui::style::UI_SMALL).color(p.danger).wrap());
    } else if let Some(note) = &inst.watch_note {
        body = body.child(text(note.clone()).font(opencode_ui::style::UI_SMALL).color(p.muted).wrap());
    }

    if let Some(script) = &inst.script {
        let version = script.version();
        let dark = p.dark;
        // Render outside upstream's `Cx` surface memo; cache the `El` on `(version, dark)` so
        // unrelated pi-rune chrome redraws never re-enter the VM.
        let rendered = {
            let cache = inst.cache.borrow();
            cache.as_ref().and_then(|(v, d, el)| (*v == version && *d == dark).then(|| el.clone()))
        }
        .unwrap_or_else(|| {
            let el = script.render_uncached::<State>("render", dark);
            *inst.cache.borrow_mut() = Some((version, dark, el.clone()));
            el
        });
        body = body.child(rendered);
    }
    body
}

fn toml_to_json(mut value: rune_toml::Value) -> serde_json::Value {
    match &mut value {
        rune_toml::Value::String(s) => serde_json::Value::String(std::mem::take(s)),
        rune_toml::Value::Integer(n) => serde_json::Value::Number((*n).into()),
        rune_toml::Value::Float(f) => serde_json::Number::from_f64(*f)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        rune_toml::Value::Bool(b) => serde_json::Value::Bool(*b),
        rune_toml::Value::Datetime(d) => serde_json::Value::String(d.to_string()),
        rune_toml::Value::Array(items) => serde_json::Value::Array(items.drain(..).map(toml_to_json).collect()),
        rune_toml::Value::Table(entries) => {
            let mut map = serde_json::Map::with_capacity(entries.len());
            for (k, v) in entries.drain(..) {
                map.insert(k, toml_to_json(v));
            }
            serde_json::Value::Object(map)
        }
    }
}

pub fn parse_manifest(src: &str) -> Result<Manifest, String> {
    let clean = src.strip_prefix('\u{feff}').unwrap_or(src);
    let value = rune_toml::parse(clean).map_err(|e| format!("plugin.toml: {e}"))?;
    let manifest: Manifest = serde_json::from_value(toml_to_json(value))
        .map_err(|e| format!("plugin.toml schema: {e}"))?;
    if manifest.id.is_empty()
        || !manifest
            .id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(format!("plugin.toml: invalid id `{}` (want lowercase letters, digits, hyphens)", manifest.id));
    }
    if ContractVersion::parse(&manifest.contract).is_none() {
        return Err(format!("plugin.toml: invalid contract `{}` (want MAJOR.MINOR)", manifest.contract));
    }
    Ok(manifest)
}

fn register_host_bridge(host: &mut Host<'_>, allow_prompt: bool, events: &Rc<RefCell<Vec<HostEvent>>>) {
    let events_notify = Rc::clone(events);
    let events_prompt = Rc::clone(events);
    let ctx = host.ctx();
    let notify_fn = ctx.new_local_fn("notify", move |ctx, args| {
        let text = ctx.as_str(args.get(0)).unwrap_or_default();
        if !text.is_empty() {
            events_notify.borrow_mut().push(HostEvent::Notify(text));
        }
        Ok(Val::num(1.0))
    });
    let prompt_fn = ctx.new_local_fn("sendPrompt", move |ctx, args| {
        // Default-deny: capability must be declared in plugin.toml `capabilities`.
        if !allow_prompt {
            return Ok(Val::num(0.0));
        }
        let text = ctx.as_str(args.get(0)).unwrap_or_default();
        if text.trim().is_empty() {
            return Ok(Val::num(0.0));
        }
        events_prompt.borrow_mut().push(HostEvent::SendPrompt(text));
        Ok(Val::num(1.0))
    });
    let obj = ctx.new_object(2);
    ctx.obj_set_str(obj, "notify", notify_fn);
    ctx.obj_set_str(obj, "sendPrompt", prompt_fn);
    host.register_module("@pi-rune/host", obj);
}

fn make_options(
    allow_prompt: bool,
    logs: Rc<RefCell<Vec<String>>>,
    events: Rc<RefCell<Vec<HostEvent>>>,
) -> ScriptOptions {
    ScriptOptions::new()
        .time_limit(Duration::from_millis(200))
        .memory_limit(64 << 20)
        .strict_props(false)
        // UI handlers run after `poll` in Rune's frame order; wake right after an entry so host
        // bridge events produced by `onPress` are drained on the very next frame.
        .around(move |_state, tx_arg, next| {
            if let Some(tx) = tx_arg {
                next(Some(&mut *tx));
                tx.wake_after(Duration::from_millis(0));
            } else {
                next(None);
            }
        })
        .on_log(move |_level, line| {
            let mut lines = logs.borrow_mut();
            lines.push(line.to_owned());
            if lines.len() > MAX_LOG_LINES {
                lines.remove(0);
            }
        })
        .setup(move |host| {
            register_host_bridge(host, allow_prompt, &events);
            Ok(())
        })
}

fn empty_instance(dir: &Path, title: String, id: String, error: String) -> ScriptInstance {
    ScriptInstance {
        id,
        title,
        dir: dir.to_path_buf(),
        entry: "init.js".into(),
        contract: String::new(),
        compat: Compat::Unsupported,
        script: None,
        load_error: Some(error),
        watch_note: None,
        allows_prompt: false,
        events: Rc::new(RefCell::new(Vec::new())),
        logs: Rc::new(RefCell::new(Vec::new())),
        waker_attached: false,
        cache: RefCell::new(None),
    }
}

fn load_instance(dir: &Path, waker: Option<rune::Waker>) -> Option<ScriptInstance> {
    let manifest_src = std::fs::read_to_string(dir.join("plugin.toml")).ok()?;
    let folder_name = dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let manifest = match parse_manifest(&manifest_src) {
        Ok(m) => m,
        Err(e) => return Some(empty_instance(dir, folder_name.clone(), folder_name, e)),
    };
    let target = ContractVersion::parse(&manifest.contract).unwrap_or(ContractVersion::HOST);
    let compat = ContractVersion::HOST.runs(target);
    let allows_prompt = manifest.capabilities.contains(&Capability::ServerWrite);
    let events = Rc::new(RefCell::new(Vec::new()));
    let logs = Rc::new(RefCell::new(Vec::new()));

    if compat == Compat::Unsupported {
        return Some(ScriptInstance {
            id: manifest.id,
            title: manifest.name,
            dir: dir.to_path_buf(),
            entry: manifest.entry.clone(),
            contract: manifest.contract.clone(),
            compat,
            script: None,
            load_error: Some(format!(
                "contract {} is not supported by host {}",
                manifest.contract,
                ContractVersion::HOST
            )),
            watch_note: None,
            allows_prompt,
            events,
            logs,
            waker_attached: false,
            cache: RefCell::new(None),
        });
    }

    let sources = match Sources::from_dir(dir).map(|s| s.entry(&manifest.entry)) {
        Ok(s) => s,
        Err(e) => {
            return Some(ScriptInstance {
                load_error: Some(format!("sources: {e}")),
                ..base_loaded_instance(&manifest, dir, compat, allows_prompt, events, logs, waker.is_some())
            });
        }
    };
    let options = make_options(allows_prompt, Rc::clone(&logs), Rc::clone(&events));
    let script = Script::with_options(&manifest.id, sources, options);
    if let Some(w) = waker.clone() {
        script.set_waker(w);
    }
    // Warm the script once so startup/syntax errors surface immediately.
    let _ = script.render_uncached::<State>("render", true);
    let watch_note = match script.watch(dir) {
        Ok(()) => None,
        Err(e) => Some(format!("file watch unavailable: {e}")),
    };
    let load_error = script.error().map(|e| e.to_string());
    Some(ScriptInstance {
        script: Some(script),
        load_error,
        watch_note,
        ..base_loaded_instance(&manifest, dir, compat, allows_prompt, events, logs, waker.is_some())
    })
}

fn base_loaded_instance(
    manifest: &Manifest,
    dir: &Path,
    compat: Compat,
    allows_prompt: bool,
    events: Rc<RefCell<Vec<HostEvent>>>,
    logs: Rc<RefCell<Vec<String>>>,
    waker_attached: bool,
) -> ScriptInstance {
    ScriptInstance {
        id: manifest.id.clone(),
        title: manifest.name.clone(),
        dir: dir.to_path_buf(),
        entry: manifest.entry.clone(),
        contract: manifest.contract.clone(),
        compat,
        script: None,
        load_error: None,
        watch_note: None,
        allows_prompt,
        events,
        logs,
        waker_attached,
        cache: RefCell::new(None),
    }
}

/// Scans `<root>/*/plugin.toml` (explicit root so tests never touch the real HOME).
pub fn scan_root(state: &mut State, root: &Path) {
    let waker = state.pi_waker.clone();
    let mut found: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()
        .into_iter()
        .flat_map(|it| it.filter_map(Result::ok).map(|e| e.path()))
        .filter(|p| p.join("plugin.toml").is_file())
        .collect();
    found.sort_unstable();
    let mut instances = Vec::new();
    let mut seen_ids = BTreeMap::new();
    for dir in found {
        if let Some(mut inst) = load_instance(&dir, waker.clone()) {
            if seen_ids.contains_key(&inst.id) {
                inst.load_error = Some(format!("duplicate script plugin id `{}`", inst.id));
                inst.script = None;
            }
            seen_ids.insert(inst.id.clone(), ());
            instances.push(inst);
        }
    }
    state.script_plugins.instances = instances;
    state.script_plugins.scanned = true;
    state.touch_chrome();
}

pub fn refresh_discovery(state: &mut State) {
    let root = crate::projects::config_dir().join("plugins");
    scan_root(state, &root);
}

pub fn reload_instance(state: &mut State, id: &str) {
    let found = state.script_plugins.instances.iter().find(|i| i.id == id).map(|i| (i.dir.clone(), i.entry.clone(), i.script.is_some()));
    let Some((dir, entry, has_script)) = found else { return };
    if has_script {
        let mut result = Err("missing script".to_owned());
        if let Some(inst) = state.script_plugins.instances.iter().find(|i| i.id == id)
            && let Some(script) = &inst.script
        {
            match Sources::from_dir(&dir).map(|s| s.entry(&entry)) {
                Ok(sources) => match script.reload(sources) {
                    Ok(_) => {
                        *inst.cache.borrow_mut() = None;
                        result = Ok(());
                    }
                    Err(err) => result = Err(err.to_string()),
                },
                Err(e) => result = Err(e.to_string()),
            }
        }
        if let Err(e) = result {
            state.note_fault(format!("script reload failed: {e}"), None);
        }
    } else {
        let waker = state.pi_waker.clone();
        if let Some(reloaded) = load_instance(&dir, waker)
            && let Some(slot) = state.script_plugins.instances.iter_mut().find(|i| i.id == id)
        {
            *slot = reloaded;
        }
    }
    state.touch_chrome();
}

/// Per-frame poll: lazy startup discovery + script VM polls + UI-thread host event drain.
pub fn poll(state: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
    if !state.script_plugins.scanned {
        // Only auto-discover in a real running window (`pi_waker` is set); unit tests use explicit roots.
        if state.pi_waker.is_none() {
            return false;
        }
        let root = crate::projects::config_dir().join("plugins");
        let _ = ensure_demo(&root);
        scan_root(state, &root);
        return true;
    }

    let mut pending_events: Vec<(String, bool, HostEvent)> = Vec::new();
    for inst in &mut state.script_plugins.instances {
        if let Some(script) = &inst.script {
            if !inst.waker_attached && let Some(w) = state.pi_waker.clone() {
                script.set_waker(w);
                inst.waker_attached = true;
            }
            if script.poll(state.clock, tx) {
                changed = true;
            }
        }
        let drained: Vec<HostEvent> = {
            let mut q = inst.events.borrow_mut();
            let take = q.len().min(MAX_EVENTS_PER_POLL);
            q.drain(..take).collect()
        };
        for event in drained {
            pending_events.push((inst.title.clone(), inst.allows_prompt, event));
        }
    }
    for (title, allows_prompt, event) in pending_events {
        match event {
            HostEvent::Notify(text) => {
                state.note_said(title.clone(), text);
                changed = true;
            }
            HostEvent::SendPrompt(text) => {
                if allows_prompt {
                    crate::pi::send_prompt_text(state, text);
                } else {
                    state.note_fault("blocked script sendPrompt: missing server-write capability", None);
                }
                changed = true;
            }
        }
    }
    changed
}

/// Writes the bundled demo plugin if missing (never overwrites user edits, so file-watch hot
/// reload lets users edit `init.js` directly and watch it update live).
pub fn ensure_demo(root: &Path) -> std::io::Result<PathBuf> {
    let dir = root.join(DEMO_ID);
    std::fs::create_dir_all(&dir)?;
    let toml_path = dir.join("plugin.toml");
    if !toml_path.exists() {
        std::fs::write(&toml_path, DEMO_PLUGIN_TOML)?;
    }
    let js_path = dir.join("init.js");
    if !js_path.exists() {
        std::fs::write(&js_path, DEMO_PLUGIN_JS)?;
    }
    Ok(dir)
}

const DEMO_PLUGIN_TOML: &str = r#"id = "pi-rune-script-demo"
name = "Script Demo (PsychoScript)"
version = "0.1.0"
contract = "1.0"
description = "Native PsychoScript panel with VM buttons and hot reload."
capabilities = []
"#;

const DEMO_PLUGIN_JS: &str = r##"const ui = require("@rune/ui");
const host = require("@pi-rune/host");

let count = 0;
let lastAction = "Ready — click +1 below.";

function render(view) {
  return ui.col({ key: "demo-root", pad: 12, gap: 10, w: "full" }, [
    ui.text("Native PsychoScript panel", { key: "demo-heading", size: 14, weight: 600, wrap: true }),
    ui.text("Counter: " + count, { key: "demo-counter", size: 16, mono: true, wrap: true }),
    ui.row({ key: "demo-buttons", gap: 8 }, [
      ui.box(
        {
          key: "demo-inc",
          role: "button",
          label: "Increment counter",
          px: 12,
          py: 6,
          radius: 6,
          fill: "#2563eb",
          onPress() {
            count += 1;
            lastAction = "Incremented to " + count;
          },
        },
        [ui.text("+1", { color: "#ffffff", size: 13 })]
      ),
      ui.box(
        {
          key: "demo-toast",
          role: "button",
          label: "Send host toast",
          px: 12,
          py: 6,
          radius: 6,
          fill: "#374151",
          onPress() {
            lastAction = "Toast requested at " + count;
            host.notify("Script demo counter = " + count);
          },
        },
        [ui.text("Toast", { color: "#ffffff", size: 13 })]
      ),
    ]),
    ui.text(lastAction, { key: "demo-action", size: 11, wrap: true }),
    ui.text("Edit init.js on disk to hot-reload (counter survives via saveHotState).", {
      key: "demo-hint",
      size: 10,
      color: "#9ca3af",
      wrap: true,
    }),
  ]);
}

module.exports = {
  render,
  getCount() { return count; },
  saveHotState() { return { count }; },
  loadHotState(saved) {
    if (saved && typeof saved.count === "number") count = saved.count;
  },
};"##;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pi-rune-scriptplugins-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_plugin(root: &Path, folder: &str, toml_src: &str, js: &str) -> PathBuf {
        let dir = root.join(folder);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("plugin.toml"), toml_src).unwrap();
        fs::write(dir.join("init.js"), js).unwrap();
        dir
    }

    #[test]
    fn manifest_parses_via_spec_and_enforces_id_and_contract() {
        let m = parse_manifest(DEMO_PLUGIN_TOML).unwrap();
        assert_eq!(m.id, DEMO_ID);
        assert_eq!(m.entry, "init.js");
        let target = ContractVersion::parse(&m.contract).unwrap();
        assert_eq!(ContractVersion::HOST.runs(target), Compat::Supported);
        assert!(parse_manifest("id = \"Bad_ID\"\nname=\"x\"\nversion=\"1\"\ncontract=\"1.0\"").is_err());
        assert!(parse_manifest("id = \"ok\"\nname=\"x\"\nversion=\"1\"\ncontract=\"banana\"").is_err());
        let future = ContractVersion::parse("2.0").unwrap();
        assert_eq!(ContractVersion::HOST.runs(future), Compat::Unsupported);
    }

    #[test]
    fn bridge_enforces_server_write_capability_default_deny() {
        let script_src = r#"
const host = require("@pi-rune/host");
module.exports = {
  render(view) { return 1; },
  probe() {
    host.notify("toast from vm");
    return host.sendPrompt("prompt from vm");
  },
};
"#;
        let denied_events = Rc::new(RefCell::new(Vec::new()));
        let denied = Script::with_options(
            "denied",
            Sources::single(script_src),
            make_options(false, Rc::new(RefCell::new(Vec::new())), Rc::clone(&denied_events)),
        );
        let res = denied.query("probe", []).unwrap();
        assert!(matches!(res, rune_psychoscript::Data::Integer(0)));
        assert_eq!(denied_events.borrow().as_slice(), &[HostEvent::Notify("toast from vm".to_owned())]);
        drop(denied);

        let allowed_events = Rc::new(RefCell::new(Vec::new()));
        let allowed = Script::with_options(
            "allowed",
            Sources::single(script_src),
            make_options(true, Rc::new(RefCell::new(Vec::new())), Rc::clone(&allowed_events)),
        );
        let res = allowed.query("probe", []).unwrap();
        assert!(matches!(res, rune_psychoscript::Data::Integer(1)));
        assert_eq!(
            allowed_events.borrow().as_slice(),
            &[
                HostEvent::Notify("toast from vm".to_owned()),
                HostEvent::SendPrompt("prompt from vm".to_owned()),
            ]
        );
    }

    #[test]
    fn script_handles_click_hot_reload_and_unsupported_contract_without_hanging() {
        let root = temp_root("lifecycle");
        ensure_demo(&root).unwrap();
        let mut state = State::default();
        scan_root(&mut state, &root);
        assert_eq!(state.script_plugins.instances.len(), 1);
        {
            let inst = &state.script_plugins.instances[0];
            assert!(inst.load_error.is_none(), "demo loads cleanly: {:?}", inst.load_error);
            let before = inst.script.as_ref().unwrap().query("getCount", []).unwrap();
            assert!(matches!(before, rune_psychoscript::Data::Integer(0)));
        }
        let updated_dir = write_plugin(
            &root,
            "lifecycle-edit",
            "id=\"lifecycle-edit\"\nname=\"Edit\"\nversion=\"0.1.0\"\ncontract=\"1.0\"\n",
            "let n=0; module.exports={ render(v){ return 1; }, inc(){ n+=1; return n; }, get(){ return n; } };",
        );
        let sources = Sources::from_dir(&updated_dir).unwrap();
        let edited = Script::with_options(
            "edit",
            sources,
            make_options(false, Rc::new(RefCell::new(Vec::new())), Rc::new(RefCell::new(Vec::new()))),
        );
        assert!(matches!(edited.query("inc", []).unwrap(), rune_psychoscript::Data::Integer(1)));
        assert!(matches!(edited.query("get", []).unwrap(), rune_psychoscript::Data::Integer(1)));
        let new_dir = write_plugin(
            &root,
            "lifecycle-edit",
            "id=\"lifecycle-edit\"\nname=\"Edit\"\nversion=\"0.1.0\"\ncontract=\"1.0\"\n",
            "let n=10; module.exports={ render(v){ return 1; }, inc(){ n+=1; return n; }, get(){ return n; } };",
        );
        let new_sources = Sources::from_dir(&new_dir).unwrap();
        edited.reload(new_sources).expect("reload succeeds");
        assert!(matches!(edited.query("get", []).unwrap(), rune_psychoscript::Data::Integer(10)));

        // Unsupported contract 2.0 is recorded visibly with script None (not loaded).
        write_plugin(
            &root,
            "future-major",
            "id=\"future-major\"\nname=\"Future\"\nversion=\"1.0.0\"\ncontract=\"2.0\"\n",
            "module.exports = { render(v) { return 1; } };",
        );
        scan_root(&mut state, &root);
        let fut = state.script_plugins.instances.iter().find(|i| i.id == "future-major").unwrap();
        assert!(fut.script.is_none());
        assert!(fut.load_error.as_deref().unwrap_or("").contains("not supported"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn runaway_render_trips_watchdog_into_error_not_hang() {
        let sources = Sources::single(
            "module.exports = { render(v) { while (true) {} } };",
        );
        let script = Script::with_options(
            "loop",
            sources,
            make_options(false, Rc::new(RefCell::new(Vec::new())), Rc::new(RefCell::new(Vec::new()))),
        );
        let start = std::time::Instant::now();
        let _card: El = script.render_uncached::<State>("render", true);
        assert!(start.elapsed() < Duration::from_secs(5), "watchdog stopped infinite loop promptly");
    }
}
