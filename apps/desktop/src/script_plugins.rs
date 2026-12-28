//! Native PsychoScript plugins (`plugin.toml` + CommonJS) running in-process.
//!
//! Supports both CommonJS `module.exports = { render(view) {...} }` (PoC surface) and OpenCode
//! `plugin.defineWindow(ctx => { ctx.AddPanel(...); ctx.AddCommand(...); ctx.GetService(...) })`
//! window plugins:
//! * `plugin.toml` is decoded into `opencode_plugin_spec::Manifest` via `rune-toml` and checked by
//!   `ContractVersion::HOST.runs` (1.x additive compatibility). Unsupported majors stay visible in
//!   Settings › Extensions with an error instead of disappearing.
//! * `@opencode/plugin` and `@opencode/ui` are registered the way upstream registers them
//!   (`@opencode/ui` aliases `@rune/ui`), with a `Palette` resolving OpenCode semantic tokens
//!   (`bg-base`, `text-weak`, `status-danger`, …) to pi-rune's OpenCode `Pal`.
//! * In `ScriptOptions.start` we run the plugin's `__setup(ctx)` with bridge `AddPanel`,
//!   `AddCommand` and `GetService` (`Toast`, `Theme`, `Commands`; unknown services/`ctx.Add*` calls
//!   fall through a lenient JS `Proxy` and are recorded for display in Settings instead of
//!   crashing plugin boot). `AddPanel` items become right-sidebar tabs rendered via
//!   `script.render_fn` on the pinned `JsFn`; `AddCommand` items appear in pi-rune's command palette.
//! * `.psbc` precompiled bytecode cache lives in `<plugin>/.psbc/`, keyed by a source fingerprint
//!   in `meta.json`. Stale or partial caches are ignored and sources compile normally; `precompile`
//!   runs in a background worker and reloads the VM from bytecode on completion. CLI:
//!   `pi-client --precompile-script-plugins [plugin-dir]`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opencode_plugin_spec::{Capability, Compat, ContractVersion, Manifest};
use opencode_ui::palette::Pal;
use rune::{Color, El, Tx, col, text};
use rune_psychoscript::{Data, Host, JsError, JsFn, Script, ScriptOptions, Sources, Val};
use serde_json::{Value, json};
use crate::plugins::signature::{self, SignatureStatus, TrustStore, VerificationResult};

use crate::state::State;

pub const PANEL_KEY_PREFIX: &str = "script/";
const DEMO_ID: &str = "pi-rune-script-demo";
const MAX_EVENTS_PER_POLL: usize = 8;
const MAX_LOG_LINES: usize = 80;

/// Lenient Proxy wrapper factory: existing properties win; unknown methods become no-op functions
/// (unknown service names/methods never crash a plugin's setup before we bridge them all).
const LENIENT_PROXY_JS: &str = r#"
return function(implObj) {
  return new Proxy(implObj || {}, {
    get(target, key) {
      if (key in target) return target[key];
      if (typeof key !== "string") return undefined;
      if (key === "then") return undefined;
      return function() { return undefined; };
    },
  });
};
"#;

const CTX_LENIENT_PROXY_JS: &str = r#"
return function(implObj, recordFn) {
  return new Proxy(implObj || {}, {
    get(target, key) {
      if (key in target) return target[key];
      if (typeof key !== "string") return undefined;
      recordFn(key);
      return function() { return undefined; };
    },
  });
};
"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostEvent {
    Notify(String),
    SendPrompt(String),
}

pub struct JsPanel {
    pub id: String,
    pub title: String,
    pub order: i64,
    pub render: JsFn,
}

pub struct JsCommand {
    pub key: String,
    pub title: String,
    pub slash: Option<String>,
    pub run: JsFn,
}

/// A code-block renderer registered through `ctx.AddCodeBlock` (OpenCode `CodeBlockSpec`).
pub struct JsCodeBlock {
    pub id: String,
    pub languages: Vec<String>,
    pub render: JsFn,
}

/// Plugin renderer replacing/augmenting tool rows for named tool names (`ctx.AddToolRender`).
pub struct JsToolRender {
    pub id: String,
    pub tools: Vec<String>,
    pub render: JsFn,
}

/// Plugin renderer for custom extension entries (`ctx.AddCustomEntry`).
pub struct JsCustomEntryRender {
    pub id: String,
    pub custom_types: Vec<String>,
    pub render: JsFn,
}

/// Fire-and-forget event hook (`ctx.OnEvent` / `ctx.AddEventHook`), permission-gated and audited.
pub struct JsEventHook {
    pub events: Vec<String>,
    pub handler: JsFn,
}

pub const TOOL_HOOK_LANG: &str = "pi-rune-tool";
pub const CUSTOM_ENTRY_HOOK_LANG: &str = "pi-rune-custom-entry";
const MAX_AUDIT_LINES: usize = 100;

pub struct ScriptInstance {
    pub m4: crate::script_plugin_m4::M4Shared,
    pub id: String,
    pub title: String,
    pub dir: PathBuf,
    pub entry: String,
    pub contract: String,
    pub compat: Compat,
    pub script: Option<Rc<Script>>,
    pub load_error: Option<String>,
    pub watch_note: Option<String>,
    pub allows_prompt: bool,
    pub is_define_window: bool,
    pub used_psbc: bool,
    pub events: Rc<RefCell<Vec<HostEvent>>>,
    pub logs: Rc<RefCell<Vec<String>>>,
    pub panels: Rc<RefCell<Vec<JsPanel>>>,
    pub commands: Rc<RefCell<Vec<JsCommand>>>,
    pub code_blocks: Rc<RefCell<Vec<JsCodeBlock>>>,
    pub tool_renders: Rc<RefCell<Vec<JsToolRender>>>,
    pub custom_entry_renders: Rc<RefCell<Vec<JsCustomEntryRender>>>,
    pub event_hooks: Rc<RefCell<Vec<JsEventHook>>>,
    pub audit: Rc<RefCell<Vec<String>>>,
    pub signature: RefCell<VerificationResult>,
    pub unsupported: Rc<RefCell<Vec<String>>>,
    pub dark_flag: Rc<std::cell::Cell<bool>>,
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

type PrecompileDoneQueue = Arc<Mutex<Vec<(String, Result<usize, String>)>>>;

pub struct ScriptPlugins {
    pub instances: Vec<ScriptInstance>,
    pub scanned: bool,
    pub precompile_done: PrecompileDoneQueue,
}

impl Default for ScriptPlugins {
    fn default() -> Self {
        Self {
            instances: Vec::new(),
            scanned: false,
            precompile_done: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

/// First right-sidebar tab key belonging to `id` (respects `AddPanel` panel ids).
pub fn tab_key_for_instance(state: &State, id: &str) -> Option<String> {
    let want_plain = panel_key_for(id);
    let prefix = format!("{PANEL_KEY_PREFIX}{id}/");
    panel_tabs(state).into_iter().map(|(k, _)| k).find(|k| k == &want_plain || k.starts_with(&prefix))
}

pub fn handles_panel_key(key: &str) -> bool {
    key.starts_with(PANEL_KEY_PREFIX)
}

pub fn panel_key_for(id: &str) -> String {
    format!("{PANEL_KEY_PREFIX}{id}")
}

fn panel_key_for_part(plugin_id: &str, panel_id: &str) -> String {
    format!("{PANEL_KEY_PREFIX}{plugin_id}/{panel_id}")
}

pub fn panel_tabs(state: &State) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for inst in &state.script_plugins.instances {
        let panels = inst.panels.borrow();
        if panels.is_empty() {
            out.push((panel_key_for(&inst.id), inst.title.clone()));
        } else {
            let mut order: Vec<&JsPanel> = panels.iter().collect();
            order.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
            for p in order {
                out.push((panel_key_for_part(&inst.id, &p.id), p.title.clone()));
            }
        }
    }
    out
}

fn props_data(state: &State, plugin_id: &str) -> Data {
    let mut map = BTreeMap::new();
    map.insert("pluginId".to_owned(), Data::String(plugin_id.to_owned()));
    map.insert(
        "sessionId".to_owned(),
        Data::String(state.identity.session_id.clone().unwrap_or_else(|| state.session_id.clone())),
    );
    Data::Map(map)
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

    let Some(inst) = find_instance_for_panel_key(&state.script_plugins, key) else {
        return body.child(text(t("Script plugin not loaded")).color(p.muted));
    };
    if inst.script.is_some() {
        inst.dark_flag.set(p.dark);
    }

    if let Some(err) = inst.error_message() {
        body = body.child(text(err).font(opencode_ui::style::UI_SMALL).color(p.danger).wrap());
    }

    let Some(script) = &inst.script else { return body };

    // defineWindow `AddPanel` path: render the selected panel's pinned render fn with (view, props).
    let wanted_panel = key.strip_prefix(PANEL_KEY_PREFIX).and_then(|rest| rest.split_once('/')).map(|(_, part)| part);
    let picked_render = {
        let panels = inst.panels.borrow();
        if panels.is_empty() {
            None
        } else {
            let chosen = match wanted_panel {
                Some(pid) => panels.iter().find(|x| x.id == pid),
                None => panels.iter().min_by_key(|x| x.order),
            };
            chosen.or_else(|| panels.first()).map(|x| (x.id.clone(), x.render.clone()))
        }
    };
    if let Some((panel_id, render_fn)) = picked_render {
        let surface_id = format!("{}:panel:{}", inst.id, panel_id);
        let args = [props_data(state, &inst.id)];
        return match script.render_fn::<State>(&surface_id, script.version(), p.dark, &render_fn, &args) {
            Ok(Some(el)) => body.child(el),
            Ok(None) => body.child(text(t("Empty plugin panel")).color(p.muted)),
            Err(e) => body.child(text(format!("{e}")).font(opencode_ui::style::UI_SMALL).color(p.danger).wrap()),
        };
    }

    // Plain `render(view)` module surface, cached on `(version, dark)` outside PsychoScript's memo.
    let version = script.version();
    let dark = p.dark;
    let rendered = {
        let cache = inst.cache.borrow();
        cache.as_ref().and_then(|(v, d, el)| (*v == version && *d == dark).then(|| el.clone()))
    }
    .unwrap_or_else(|| {
        let el = script.render_uncached::<State>("render", dark);
        *inst.cache.borrow_mut() = Some((version, dark, el.clone()));
        el
    });
    body.child(rendered)
}

fn find_instance_for_panel_key<'a>(sp: &'a ScriptPlugins, key: &str) -> Option<&'a ScriptInstance> {
    let rest = key.strip_prefix(PANEL_KEY_PREFIX)?;
    let plugin_id = rest.split('/').next()?;
    sp.instances.iter().find(|i| i.id == plugin_id)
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
    parse_manifest_with_host(src).map(|(m, _)| m)
}

fn parse_manifest_with_host(src: &str) -> Result<(Manifest, crate::script_plugin_perms::HostCaps), String> {
    let clean = src.strip_prefix('\u{feff}').unwrap_or(src);
    let value = rune_toml::parse(clean).map_err(|e| format!("plugin.toml: {e}"))?;
    let mut json = toml_to_json(value);
    let host_caps = if let Some(obj) = json.as_object_mut() {
        crate::script_plugin_perms::extract_from_toml_json(obj)?
    } else {
        return Err("plugin.toml root must be a table".into());
    };
    let manifest: Manifest = serde_json::from_value(json)
        .map_err(|e| format!("plugin.toml schema: {e}"))?;
    if manifest.id.is_empty()
        || !manifest
            .id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(format!("plugin.toml: invalid id `{}`", manifest.id));
    }
    if ContractVersion::parse(&manifest.contract).is_none() {
        return Err(format!("plugin.toml: invalid contract `{}`", manifest.contract));
    }
    Ok((manifest, host_caps))
}

/// OpenCode semantic tokens -> pi-rune's OpenCode palette, falling back to native PsychoScript
/// palette names (`control-off`, `bg`, `text`, …). Hex strings are handled natively by PsychoScript.
fn open_palette() -> rune_psychoscript::Palette {
    let fallback = rune_psychoscript::default_palette();
    Rc::new(move |name: &str, dark: bool| -> Option<Color> {
        let p = opencode_ui::palette::pal(dark);
        let mapped = match name {
            "bg-base" => p.bg_base,
            "bg-weak" => p.bg_deep,
            "bg-strong" => p.layer2,
            "surface-1" => p.layer1,
            "surface-2" | "surface-3" => p.layer2,
            "surface-hover" => p.hover,
            "surface-press" => p.pressed,
            "surface-selected" | "selected" => p.row_active,
            "text" | "text-strong" | "text-chrome" => p.text,
            "text-base" => p.muted,
            "text-weak" | "text-muted" => p.faint,
            "text-faint" | "text-weaker" => p.faint,
            "text-on-accent" | "icon-on-accent" => p.on_fill,
            "text-interactive" => p.accent,
            "icon-strong" => p.text,
            "icon-base" => p.icon,
            "icon-weak" | "icon-muted" => p.icon_muted,
            "icon-weaker" => p.faint,
            "border-base" | "border-weak" => p.border_muted,
            "border-strong" => p.border,
            "accent" => p.bg_accent,
            "accent-subtle" => p.selection,
            "status-success" => p.success,
            "status-warning" => p.warning,
            "status-danger" => p.danger,
            "status-info" => p.info,
            _ => return fallback(name, dark),
        };
        Some(mapped)
    })
}

fn push_service_value(obj: Val, key: &str, val: Val, ctx: &mut rune_psychoscript::HostCtx<'_>) {
    ctx.obj_set_str(obj, key, val);
}

fn make_lenient_service(ctx: &mut rune_psychoscript::HostCtx<'_>, obj: Val) -> Val {
    let wrapper = ctx
        .eval_module(LENIENT_PROXY_JS, "=pi-rune.lenient-service")
        .ok()
        .and_then(|m| ctx.obj_get_str(m, "default").or(Some(m)));
    match wrapper {
        Some(f) if ctx.is_fn(f) => ctx.call_fn_val(f, Val::UNDEFINED, &[obj]).unwrap_or(obj),
        _ => obj,
    }
}

fn build_service_object(
    name: &str,
    ctx: &mut rune_psychoscript::HostCtx<'_>,
    events: &Rc<RefCell<Vec<HostEvent>>>,
    dark_flag: &Rc<std::cell::Cell<bool>>,
    commands: &Rc<RefCell<Vec<JsCommand>>>,
) -> Val {
    match name {
        "Toast" => {
            let obj = ctx.new_object(4);
            let mut set = |method: &str| {
                let ev = Rc::clone(events);
                let f = ctx.new_local_fn(method, move |c, args| {
                    let (title, desc) = if args.get(0).is_obj_ref() {
                        let spec = args.get(0);
                        let t = c.obj_get_str(spec, "title").and_then(|v| c.as_str(v)).unwrap_or_default();
                        let d = c.obj_get_str(spec, "description").and_then(|v| c.as_str(v)).unwrap_or_default();
                        (t, d)
                    } else {
                        (c.as_str(args.get(0)).unwrap_or_default(), c.as_str(args.get(1)).unwrap_or_default())
                    };
                    let msg = if desc.is_empty() { title } else { format!("{title} — {desc}") };
                    if !msg.is_empty() {
                        ev.borrow_mut().push(HostEvent::Notify(msg));
                    }
                    Ok(Val::UNDEFINED)
                });
                push_service_value(obj, method, f, ctx);
            };
            set("Info");
            set("Success");
            set("Error");
            set("Show");
            obj
        }
        "Theme" => {
            let obj = ctx.new_object(2);
            let d = Rc::clone(dark_flag);
            let is_dark = ctx.new_local_fn("IsDark", move |_c, _args| Ok(Val::num(if d.get() { 1.0 } else { 0.0 })));
            obj_set(ctx, obj, "IsDark", is_dark);
            let resolve = ctx.new_local_fn("Resolve", move |c, args| Ok(c.new_str(&c.as_str(args.get(0)).unwrap_or_default())));
            obj_set(ctx, obj, "Resolve", resolve);
            obj
        }
        "Commands" => {
            let obj = ctx.new_object(1);
            let cmds = Rc::clone(commands);
            let run = ctx.new_local_fn("Run", move |c, args| {
                let wanted = c.as_str(args.get(0)).unwrap_or_default();
                let found = cmds.borrow().iter().find(|x| x.key == wanted || x.key.ends_with(&format!(".{wanted}"))).map(|x| x.run.clone());
                if let Some(f) = found {
                    let val = f.val(c);
                    if c.call_fn_val(val, Val::UNDEFINED, &[]).is_ok() {
                        return Ok(Val::num(1.0));
                    }
                }
                Ok(Val::num(0.0))
            });
            obj_set(ctx, obj, "Run", run);
            obj
        }
        _ => ctx.new_object(0),
    }
}

/// Reads a string or string-array JS property into bounded `String`s (for hook manifests).
fn strings_from_prop(c: &mut rune_psychoscript::HostCtx<'_>, spec: Val, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(v) = c.obj_get_str(spec, key) {
        if let Some(len) = c.array_len(v) {
            for i in 0..len.min(64) {
                if let Some(s) = c.array_get(v, i).and_then(|x| c.as_str(x)).filter(|s| !s.is_empty()) {
                    out.push(s);
                }
            }
        } else if let Some(s) = c.as_str(v).filter(|s| !s.is_empty()) {
            out.push(s);
        }
    }
    out
}

fn obj_set(ctx: &mut rune_psychoscript::HostCtx<'_>, obj: Val, key: &str, val: Val) {
    ctx.obj_set_str(obj, key, val);
}

#[allow(clippy::too_many_arguments)]
fn build_bridge_ctx(
    ctx: &mut rune_psychoscript::HostCtx<'_>,
    plugin_id: &str,
    events: &Rc<RefCell<Vec<HostEvent>>>,
    dark_flag: &Rc<std::cell::Cell<bool>>,
    panels: &Rc<RefCell<Vec<JsPanel>>>,
    commands: &Rc<RefCell<Vec<JsCommand>>>,
    code_blocks: &Rc<RefCell<Vec<JsCodeBlock>>>,
    unsupported: &Rc<RefCell<Vec<String>>>,
    hooks: &HookBridgeRegs,
    m4: &crate::script_plugin_m4::M4Shared,
) -> Val {
    let bridge = ctx.new_object(8);

    // ctx.AddPanel({ id, title, render: (view, props) => uiNode, order? })
    let p_list = Rc::clone(panels);
    let add_panel = ctx.new_local_fn("AddPanel", move |c, args| {
        let spec = args.get(0);
        if !spec.is_obj_ref() {
            return Ok(Val::num(0.0));
        }
        let id = c.obj_get_str(spec, "id").and_then(|v| c.as_str(v)).unwrap_or_default();
        if id.is_empty() {
            return Ok(Val::num(0.0));
        }
        let title = c.obj_get_str(spec, "title").and_then(|v| c.as_str(v)).unwrap_or_else(|| id.clone());
        let order = c.obj_get_str(spec, "order").and_then(|v| v.as_i64()).unwrap_or(100);
        let render = c.obj_get_str(spec, "render").and_then(|v| JsFn::pin(c, v));
        if let Some(render) = render {
            let mut list = p_list.borrow_mut();
            list.retain(|x| x.id != id);
            list.push(JsPanel { id, title, order, render });
            return Ok(Val::num(1.0));
        }
        Ok(Val::num(0.0))
    });
    bridge_set(ctx, bridge, "AddPanel", add_panel);

    // ctx.AddCommand({ id, title, run, slash? }) -> stored under `<plugin>.<id>`.
    let c_list = Rc::clone(commands);
    let prefix = plugin_id.to_owned();
    let add_cmd = ctx.new_local_fn("AddCommand", move |c, args| {
        let spec = args.get(0);
        if !spec.is_obj_ref() {
            return Ok(Val::num(0.0));
        }
        let local_id = c.obj_get_str(spec, "id").and_then(|v| c.as_str(v)).unwrap_or_default();
        if local_id.is_empty() {
            return Ok(Val::num(0.0));
        }
        let title = c.obj_get_str(spec, "title").and_then(|v| c.as_str(v)).unwrap_or_else(|| local_id.clone());
        let slash = c
            .obj_get_str(spec, "slash")
            .and_then(|s| c.obj_get_str(s, "name").and_then(|v| c.as_str(v)).or_else(|| c.as_str(s)));
        let run = c.obj_get_str(spec, "run").and_then(|v| JsFn::pin(c, v));
        if let Some(run) = run {
            let key = if local_id.starts_with(&format!("{prefix}.")) { local_id } else { format!("{prefix}.{local_id}") };
            let mut list = c_list.borrow_mut();
            list.retain(|x| x.key != key);
            list.push(JsCommand { key, title, slash, run });
            return Ok(Val::num(1.0));
        }
        Ok(Val::num(0.0))
    });
    bridge_set(ctx, bridge, "AddCommand", add_cmd);

    // ctx.AddCodeBlock({ id, languages: ["..."], render(view, props) }) -> replaces matching
    // Markdown fenced code cards via session-view's TimelineHost hooks. `props` carries
    // `{ code, language, streaming, sessionId? }`; returning null keeps native highlighted code.
    let cb_list = Rc::clone(code_blocks);
    let add_code_block = ctx.new_local_fn("AddCodeBlock", move |c, args| {
        let spec = args.get(0);
        if !spec.is_obj_ref() {
            return Ok(Val::num(0.0));
        }
        let id = c.obj_get_str(spec, "id").and_then(|v| c.as_str(v)).unwrap_or_default();
        let mut languages = Vec::new();
        if let Some(lv) = c.obj_get_str(spec, "languages") {
            if let Some(len) = c.array_len(lv) {
                for i in 0..len.min(64) {
                    if let Some(lang) = c.array_get(lv, i).and_then(|v| c.as_str(v)).filter(|l| !l.is_empty()) {
                        languages.push(lang);
                    }
                }
            } else if let Some(one) = c.as_str(lv).filter(|l| !l.is_empty()) {
                languages.push(one);
            }
        }
        let render = c.obj_get_str(spec, "render").and_then(|v| JsFn::pin(c, v));
        if let (Some(render), false) = (render, languages.is_empty()) {
            let id = if id.is_empty() { format!("cb:{}", languages.join(",")) } else { id };
            let mut list = cb_list.borrow_mut();
            list.retain(|x| x.id != id);
            list.push(JsCodeBlock { id, languages, render });
            return Ok(Val::num(1.0));
        }
        Ok(Val::num(0.0))
    });
    bridge_set(ctx, bridge, "AddCodeBlock", add_code_block);

    // ctx.AddToolRender({ id?, tools: ["name"]|"tool", render(view, props) })
    let tr_list = Rc::clone(&hooks.tool_renders);
    let add_tool_render = ctx.new_local_fn("AddToolRender", move |c, args| {
        let spec = args.get(0);
        if !spec.is_obj_ref() {
            return Ok(Val::num(0.0));
        }
        let id = c.obj_get_str(spec, "id").and_then(|v| c.as_str(v)).unwrap_or_default();
        let mut names = strings_from_prop(c, spec, "tools");
        if names.is_empty() {
            names = strings_from_prop(c, spec, "tool");
        }
        names.truncate(32);
        let render = c.obj_get_str(spec, "render").and_then(|v| JsFn::pin(c, v));
        if let (Some(render), false) = (render, names.is_empty()) {
            let id = if id.is_empty() { format!("tr:{}", names.join(",")) } else { id };
            let mut list = tr_list.borrow_mut();
            list.retain(|x| x.id != id);
            list.push(JsToolRender { id, tools: names, render });
            return Ok(Val::num(1.0));
        }
        Ok(Val::num(0.0))
    });
    bridge_set(ctx, bridge, "AddToolRender", add_tool_render);

    // ctx.AddCustomEntry({ id?, customTypes: [...]|"type" | customType: "...", render(view, props) })
    let ce_list = Rc::clone(&hooks.custom_entry_renders);
    let add_custom_entry = ctx.new_local_fn("AddCustomEntry", move |c, args| {
        let spec = args.get(0);
        if !spec.is_obj_ref() {
            return Ok(Val::num(0.0));
        }
        let id = c.obj_get_str(spec, "id").and_then(|v| c.as_str(v)).unwrap_or_default();
        let mut types = strings_from_prop(c, spec, "customTypes");
        if types.is_empty() {
            types = strings_from_prop(c, spec, "customType");
        }
        types.truncate(32);
        let render = c.obj_get_str(spec, "render").and_then(|v| JsFn::pin(c, v));
        if let (Some(render), false) = (render, types.is_empty()) {
            let id = if id.is_empty() { format!("ce:{}", types.join(",")) } else { id };
            let mut list = ce_list.borrow_mut();
            list.retain(|x| x.id != id);
            list.push(JsCustomEntryRender { id, custom_types: types, render });
            return Ok(Val::num(1.0));
        }
        Ok(Val::num(0.0))
    });
    bridge_set(ctx, bridge, "AddCustomEntry", add_custom_entry);

    // ctx.OnEvent({ events: ["tool_call","tool_result","message"], handler(e) }) / alias AddEventHook.
    // Dispatch additionally requires runtime permission granted in Settings › Extensions.
    let eh_list = Rc::clone(&hooks.event_hooks);
    let on_event = ctx.new_local_fn("OnEvent", move |c, args| {
        let spec = args.get(0);
        if !spec.is_obj_ref() {
            return Ok(Val::num(0.0));
        }
        let mut events = strings_from_prop(c, spec, "events");
        if events.is_empty() {
            events = strings_from_prop(c, spec, "event");
        }
        let mut canonical: Vec<String> = Vec::new();
        for e in events {
            let mapped = match e.as_str() {
                "tool_call" | "tool_execution_start" => "tool_call",
                "tool_result" | "tool_execution_end" => "tool_result",
                "message" | "message_end" => "message",
                _ => continue,
            };
            if !canonical.iter().any(|c| c == mapped) {
                canonical.push(mapped.to_owned());
            }
        }
        let handler = c.obj_get_str(spec, "handler")
            .or_else(|| c.obj_get_str(spec, "run"))
            .and_then(|v| JsFn::pin(c, v));
        if let Some(handler) = handler.filter(|_| !canonical.is_empty()) {
            let mut list = eh_list.borrow_mut();
            if list.len() < 64 {
                list.push(JsEventHook { events: canonical, handler });
                return Ok(Val::num(1.0));
            }
        }
        Ok(Val::num(0.0))
    });
    bridge_set(ctx, bridge, "OnEvent", on_event);
    bridge_set(ctx, bridge, "AddEventHook", on_event);


    // ctx.GetService("Toast" | "Theme" | "Commands" | others -> lenient proxy)
    let ev = Rc::clone(events);
    let dark = Rc::clone(dark_flag);
    let cmd_for_svc = Rc::clone(commands);
    let unsvc = Rc::clone(unsupported);
    let get_service = ctx.new_local_fn("GetService", move |c, args| {
        let name = c.as_str(args.get(0)).unwrap_or_default();
        let obj = build_service_object(&name, c, &ev, &dark, &cmd_for_svc);
        if !matches!(name.as_str(), "Toast" | "Theme" | "Commands") && !name.is_empty() {
            unsvc.borrow_mut().push(format!("service:{name}"));
        }
        Ok(make_lenient_service(c, obj))
    });
    bridge_set(ctx, bridge, "GetService", get_service);

    // ctx.CreateSignal(): minimal JS-backed signal with Connect/Fire so simple watchers work.
    let sig_val = ctx
        .eval_module(
            "module.exports = function() { const subs = new Set(); return { Connect(f){ if (typeof f === 'function') subs.add(f); return { Unsubscribe(){ subs.delete(f); } }; }, Once(f){ if (typeof f === 'function') { const h = (...a) => { subs.delete(h); f(...a); }; subs.add(h); } }, Fire(...a){ for (const f of Array.from(subs)) f(...a); } }; };",
            "=pi-rune.create-signal",
        )
        .ok();
    if let Some(s) = sig_val {
        let f = ctx.obj_get_str(s, "default").unwrap_or(s);
        if ctx.is_fn(f) {
            bridge_set(ctx, bridge, "CreateSignal", f);
        }
    }
    let empty_opts = ctx.new_object(0);
    bridge_set(ctx, bridge, "options", empty_opts);

    // Record any other ctx.Add* methods the plugin calls (e.g. AddDialog) instead of failing.
    let unlist = Rc::clone(unsupported);
    let rec_un = ctx.new_local_fn("__recordUnsupported", move |_c, args| {
        let k = args.get(0);
        let key = ctx_key_str_helper(_c, k);
        if !key.is_empty() {
            let mut list = unlist.borrow_mut();
            let entry = format!("ctx.{key}");
            if !list.contains(&entry) && list.len() < 64 {
                list.push(entry);
            }
        }
        Ok(Val::UNDEFINED)
    });
    bridge_set(ctx, bridge, "__recordUnsupported", rec_un);

    let cfg_dir = crate::projects::config_dir();
    crate::script_plugin_m4::attach_to_ctx(ctx, bridge, m4, plugin_id, &cfg_dir, true);
    match ctx.eval_module(CTX_LENIENT_PROXY_JS, "=pi-rune.ctx-proxy") {
        Ok(m) => {
            let f = ctx.obj_get_str(m, "default").unwrap_or(m);
            if ctx.is_fn(f)
                && let Ok(proxy) = ctx.call_fn_val(f, Val::UNDEFINED, &[bridge, rec_un])
            {
                return proxy;
            }
            bridge
        }
        Err(_) => bridge,
    }
}

fn ctx_key_str_helper(c: &rune_psychoscript::HostCtx<'_>, v: Val) -> String {
    c.as_str(v).unwrap_or_default()
}

fn bridge_set(ctx: &mut rune_psychoscript::HostCtx<'_>, obj: Val, key: &str, val: Val) {
    ctx.obj_set_str(obj, key, val);
}

fn register_modules_and_host(
    host: &mut Host<'_>,
    allow_prompt: bool,
    events: &Rc<RefCell<Vec<HostEvent>>>,
) {
    // 1. Existing PoC host module @pi-rune/host.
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

    // 2. Upstream @opencode/plugin shape built directly in Rust: defineWindow(fn) -> { __half, __setup }.
    let pmod = host.ctx().new_object(2);
    for (fn_name, half_name) in [("defineWindow", "window"), ("defineApp", "app")] {
        let half = half_name.to_owned();
        let f = host.ctx().new_local_fn(fn_name, move |c, args| {
            let setup_fn = args.get(0);
            if !c.is_fn(setup_fn) {
                return Err(c.type_error("plugin.define needs a setup function"));
            }
            let obj = c.new_object(2);
            let h = c.new_str(&half);
            c.obj_set_str(obj, "__half", h);
            c.obj_set_str(obj, "__setup", setup_fn);
            Ok(obj)
        });
        host.ctx().obj_set_str(pmod, fn_name, f);
    }
    host.register_module("@opencode/plugin", pmod);
    // 3. @opencode/ui alias — same as upstream `contribs::register_modules`.
    if let Some(ui) = host.get_module("@rune/ui") {
        host.register_module("@opencode/ui", ui);
    }
}

#[derive(Clone, Default)]
struct HookBridgeRegs {
    tool_renders: Rc<RefCell<Vec<JsToolRender>>>,
    custom_entry_renders: Rc<RefCell<Vec<JsCustomEntryRender>>>,
    event_hooks: Rc<RefCell<Vec<JsEventHook>>>,
}

#[derive(Clone)]
struct SharedRegs {
    m4: crate::script_plugin_m4::M4Shared,
    plugin_id: String,
    events: Rc<RefCell<Vec<HostEvent>>>,
    logs: Rc<RefCell<Vec<String>>>,
    panels: Rc<RefCell<Vec<JsPanel>>>,
    commands: Rc<RefCell<Vec<JsCommand>>>,
    code_blocks: Rc<RefCell<Vec<JsCodeBlock>>>,
    hook_regs: HookBridgeRegs,
    unsupported: Rc<RefCell<Vec<String>>>,
    dark_flag: Rc<std::cell::Cell<bool>>,
    is_define_window: Rc<std::cell::Cell<bool>>,
}

fn make_options(allow_prompt: bool, regs: SharedRegs) -> ScriptOptions {
    let events_for_setup = Rc::clone(&regs.events);
    let logs_for_cb = Rc::clone(&regs.logs);
    let panels_for_start = Rc::clone(&regs.panels);
    let commands_for_start = Rc::clone(&regs.commands);
    let code_blocks_for_start = Rc::clone(&regs.code_blocks);
    let uns_for_start = Rc::clone(&regs.unsupported);
    let dark_for_start = Rc::clone(&regs.dark_flag);
    let is_dw_for_start = Rc::clone(&regs.is_define_window);
    let plugin_id_for_start = regs.plugin_id.clone();
    let m4_for_setup = regs.m4.clone();
    let m4_for_start = regs.m4.clone();
    let pid_for_setup = regs.plugin_id.clone();
    let cfg_dir_for_setup = crate::projects::config_dir();

    let mut opts = ScriptOptions::new()
        .time_limit(Duration::from_millis(200))
        .memory_limit(64 << 20)
        .strict_props(false)
        .palette(open_palette())
        .text(rune::TextStyle::new(13.0, 440.0), [440.0, 530.0, 600.0, 700.0])
        .around(move |_state, tx_arg, next| {
            if let Some(tx) = tx_arg {
                next(Some(&mut *tx));
                tx.wake_after(Duration::from_millis(0));
            } else {
                next(None);
            }
        })
        .on_log(move |_level, line| {
            let mut lines = logs_for_cb.borrow_mut();
            lines.push(line.to_owned());
            if lines.len() > MAX_LOG_LINES {
                lines.remove(0);
            }
        })
        .setup(move |host| {
            register_modules_and_host(host, allow_prompt, &events_for_setup);
            // Module-top-level M4 API exposed via `require("@pi-rune/m4")` (also works for plain render plugins).
            m4_for_setup.tools.borrow_mut().clear();
            m4_for_setup.guards.borrow_mut().clear();
            let ctx = host.ctx();
            let m4_mod = ctx.new_object(8);
            crate::script_plugin_m4::attach_to_ctx(ctx, m4_mod, &m4_for_setup, &pid_for_setup, &cfg_dir_for_setup, false);
            host.register_module("@pi-rune/m4", m4_mod);
            Ok(())
        })
        .start(move |ctx, module, _vm| {
            let Some(setup_fn_val) = ctx.obj_get_str(module, "__setup") else {
                return Ok(());
            };
            let half = ctx.obj_get_str(module, "__half").and_then(|v| ctx.as_str(v)).unwrap_or_default();
            if half != "window" {
                return Ok(());
            }
            is_dw_for_start.set(true);
            // New VM generation replaces all pinned handles and contributions.
            panels_for_start.borrow_mut().clear();
            commands_for_start.borrow_mut().clear();
            code_blocks_for_start.borrow_mut().clear();
            regs.hook_regs.tool_renders.borrow_mut().clear();
            regs.hook_regs.custom_entry_renders.borrow_mut().clear();
            regs.hook_regs.event_hooks.borrow_mut().clear();
            m4_for_start.tools.borrow_mut().retain(|t| !t.from_ctx);
            m4_for_start.guards.borrow_mut().retain(|g| !g.from_ctx);
            let ctx_bridge = build_bridge_ctx(
                ctx,
                &plugin_id_for_start,
                &regs.events,
                &dark_for_start,
                &panels_for_start,
                &commands_for_start,
                &code_blocks_for_start,
                &uns_for_start,
                &regs.hook_regs,
                &m4_for_start,
            );
            ctx.call_fn_val(setup_fn_val, Val::UNDEFINED, &[ctx_bridge])
                .map_err(|err| JsError::runtime(ctx.format_val(err)))?;
            Ok(())
        });
    for node in crate::plugin_ui_nodes::all() {
        opts = opts.node(node);
    }
    opts
}

// --- `.psbc` precompiled bytecode cache (fingerprint-guarded) --------------------------------

pub fn psbc_cache_dir(plugin_dir: &Path) -> PathBuf {
    plugin_dir.join(".psbc")
}

fn js_module_paths(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, cur: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(cur) else { return };
        let mut children: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        children.sort_unstable();
        for path in children {
            let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if path.is_dir() {
                if !name.starts_with('.') && name != "node_modules" {
                    walk(root, &path, out);
                }
            } else if path.extension().and_then(|s| s.to_str()) == Some("js")
                && let Ok(rel) = path.strip_prefix(root)
            {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort_unstable();
    out
}

/// FNV-1a 64-bit over sorted module relative paths and raw bytes (cache-invalidation key).
fn source_fingerprint(dir: &Path, rel_paths: &[String]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut mix = |bytes: &[u8]| {
        for b in bytes {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    };
    for rel in rel_paths {
        mix(rel.as_bytes());
        mix(&[0]);
        if let Ok(bytes) = std::fs::read(dir.join(rel)) {
            mix(&bytes);
        } else {
            mix(b"<missing>");
        }
        mix(&[0xff]);
    }
    hash
}

/// Precompiles every `.js` module in a plugin folder into `<plugin>/.psbc/` with a source fingerprint.
/// Blocking on purpose: CLI and a background worker thread call this, never the UI thread directly.
pub fn precompile_to_cache(dir: &Path) -> Result<usize, String> {
    let manifest_src = std::fs::read_to_string(dir.join("plugin.toml")).map_err(|e| format!("plugin.toml: {e}"))?;
    let manifest = parse_manifest(&manifest_src)?;
    let rels = js_module_paths(dir);
    let entry_rel = manifest.entry.trim_start_matches("./").to_owned();
    let rels_to_do: Vec<String> = if rels.contains(&entry_rel) { rels.clone() } else { vec![entry_rel.clone()] };
    let fp = source_fingerprint(dir, &rels_to_do);
    let cache = psbc_cache_dir(dir);
    std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let mut count = 0usize;
    for rel in &rels_to_do {
        let src_path = dir.join(rel);
        let src = std::fs::read_to_string(&src_path).map_err(|e| format!("{rel}: {e}"))?;
        let psbc = rune_psychoscript::precompile_module(rel, &src).map_err(|e| format!("{rel}: {e}"))?;
        let out_path = cache.join(format!("{rel}.psbc"));
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&out_path, psbc).map_err(|e| format!("{}: {e}", out_path.display()))?;
        count += 1;
    }
    let meta = serde_json::json!({ "fingerprint": fp, "modules": count });
    let meta_text = serde_json::to_string(&meta).map_err(|e| e.to_string())?;
    let meta_path = cache.join("meta.json");
    let tmp = cache.join("meta.json.tmp");
    std::fs::write(&tmp, meta_text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &meta_path).map_err(|e| e.to_string())?;
    Ok(count)
}

/// Builds `Sources` and attaches `.psbc` bytecode ONLY when the cache's fingerprint matches current
/// sources and covers all `.js` modules; returns `true` when precompiled bytecode is active.
pub fn sources_with_psbc(dir: &Path, entry: &str) -> (Sources, bool) {
    let mut sources = Sources::from_dir(dir).unwrap_or_default().entry(entry);
    let rels = js_module_paths(dir);
    if rels.is_empty() {
        return (sources, false);
    }
    let cache = psbc_cache_dir(dir);
    let meta_ok = std::fs::read_to_string(cache.join("meta.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("fingerprint").and_then(serde_json::Value::as_u64))
        .is_some_and(|fp| fp == source_fingerprint(dir, &rels));
    if !meta_ok {
        return (sources, false);
    }
    let mut attached = 0usize;
    for rel in &rels {
        if let Ok(bytes) = std::fs::read(cache.join(format!("{rel}.psbc"))) {
            sources.insert_psbc(rel, bytes);
            attached += 1;
        }
    }
    (sources, attached == rels.len() && attached > 0)
}

pub fn cli_precompile(path_arg: Option<&str>) -> i32 {
    let targets: Vec<PathBuf> = if let Some(p) = path_arg {
        vec![PathBuf::from(p)]
    } else {
        let root = crate::projects::config_dir().join("plugins");
        std::fs::read_dir(&root)
            .ok()
            .into_iter()
            .flat_map(|it| it.filter_map(Result::ok).map(|e| e.path()))
            .filter(|p| p.join("plugin.toml").is_file())
            .collect()
    };
    if targets.is_empty() {
        println!("no script plugins found to precompile");
        return 0;
    }
    let mut failed = false;
    for dir in targets {
        match precompile_to_cache(&dir) {
            Ok(n) => println!("precompiled {} modules: {} -> {}", n, dir.display(), psbc_cache_dir(&dir).display()),
            Err(e) => {
                eprintln!("precompile failed for {}: {e}", dir.display());
                failed = true;
            }
        }
    }
    if failed { 1 } else { 0 }
}

// --- Instance lifecycle -----------------------------------------------------------------------

fn load_instance(dir: &Path, waker: Option<rune::Waker>) -> Option<ScriptInstance> {
    let manifest_src = std::fs::read_to_string(dir.join("plugin.toml")).ok()?;
    let folder_name = dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let (manifest, host_caps) = match parse_manifest_with_host(&manifest_src) {
        Ok(m) => m,
        Err(e) => {
            return Some(empty_instance(dir, folder_name.clone(), folder_name, e));
        }
    };
    let target = ContractVersion::parse(&manifest.contract).unwrap_or(ContractVersion::HOST);
    let compat = ContractVersion::HOST.runs(target);
    if compat == Compat::Unsupported {
        let mut inst = base_instance(&manifest, dir, compat, Rc::new(RefCell::new(Vec::new())));
        inst.load_error = Some(format!(
            "contract {} is not supported by host {}",
            manifest.contract,
            ContractVersion::HOST
        ));
        return Some(inst);
    }

    let (sources, used_psbc) = sources_with_psbc(dir, &manifest.entry);
    Some(build_live_instance(&manifest, host_caps, dir, compat, used_psbc, sources, waker))
}

fn base_instance(
    manifest: &Manifest,
    dir: &Path,
    compat: Compat,
    events: Rc<RefCell<Vec<HostEvent>>>,
) -> ScriptInstance {
    ScriptInstance {
        m4: crate::script_plugin_m4::M4Shared::new(crate::script_plugin_perms::HostCaps::default()),
        id: manifest.id.clone(),
        title: manifest.name.clone(),
        dir: dir.to_path_buf(),
        entry: manifest.entry.clone(),
        contract: manifest.contract.clone(),
        compat,
        script: None,
        code_blocks: Rc::new(RefCell::new(Vec::new())),
        tool_renders: Rc::new(RefCell::new(Vec::new())),
        custom_entry_renders: Rc::new(RefCell::new(Vec::new())),
        event_hooks: Rc::new(RefCell::new(Vec::new())),
        audit: Rc::new(RefCell::new(Vec::new())),
        signature: RefCell::new(VerificationResult::default()),
        load_error: None,
        watch_note: None,
        allows_prompt: manifest.capabilities.contains(&Capability::ServerWrite),
        is_define_window: false,
        used_psbc: false,
        events,
        logs: Rc::new(RefCell::new(Vec::new())),
        panels: Rc::new(RefCell::new(Vec::new())),
        commands: Rc::new(RefCell::new(Vec::new())),
        unsupported: Rc::new(RefCell::new(Vec::new())),
        dark_flag: Rc::new(std::cell::Cell::new(true)),
        waker_attached: false,
        cache: RefCell::new(None),
    }
}

fn empty_instance(dir: &Path, title: String, id: String, error: String) -> ScriptInstance {
    ScriptInstance {
        m4: crate::script_plugin_m4::M4Shared::new(crate::script_plugin_perms::HostCaps::default()),
        id,
        title,
        dir: dir.to_path_buf(),
        entry: "init.js".into(),
        contract: String::new(),
        compat: Compat::Unsupported,
        script: None,
        code_blocks: Rc::new(RefCell::new(Vec::new())),
        tool_renders: Rc::new(RefCell::new(Vec::new())),
        custom_entry_renders: Rc::new(RefCell::new(Vec::new())),
        event_hooks: Rc::new(RefCell::new(Vec::new())),
        audit: Rc::new(RefCell::new(Vec::new())),
        signature: RefCell::new(VerificationResult::default()),
        load_error: Some(error),
        watch_note: None,
        allows_prompt: false,
        is_define_window: false,
        used_psbc: false,
        events: Rc::new(RefCell::new(Vec::new())),
        logs: Rc::new(RefCell::new(Vec::new())),
        panels: Rc::new(RefCell::new(Vec::new())),
        commands: Rc::new(RefCell::new(Vec::new())),
        unsupported: Rc::new(RefCell::new(Vec::new())),
        dark_flag: Rc::new(std::cell::Cell::new(true)),
        waker_attached: false,
        cache: RefCell::new(None),
    }
}

fn build_live_instance(
    manifest: &Manifest,
    host_caps: crate::script_plugin_perms::HostCaps,
    dir: &Path,
    compat: Compat,
    used_psbc: bool,
    sources: Sources,
    waker: Option<rune::Waker>,
) -> ScriptInstance {
    let events = Rc::new(RefCell::new(Vec::new()));
    let logs = Rc::new(RefCell::new(Vec::new()));
    let panels = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let unsupported = Rc::new(RefCell::new(Vec::new()));
    let dark_flag = Rc::new(std::cell::Cell::new(true));
    let is_dw = Rc::new(std::cell::Cell::new(false));
    let code_blocks = Rc::new(RefCell::new(Vec::new()));
    let m4 = crate::script_plugin_m4::M4Shared::new(host_caps);
    let hook_regs = HookBridgeRegs {
        tool_renders: Rc::new(RefCell::new(Vec::new())),
        custom_entry_renders: Rc::new(RefCell::new(Vec::new())),
        event_hooks: Rc::new(RefCell::new(Vec::new())),
    };
    let regs = SharedRegs {
        m4: m4.clone(),
        hook_regs: hook_regs.clone(),
        plugin_id: manifest.id.clone(),
        events: Rc::clone(&events),
        logs: Rc::clone(&logs),
        panels: Rc::clone(&panels),
        commands: Rc::clone(&commands),
        code_blocks: Rc::clone(&code_blocks),
        unsupported: Rc::clone(&unsupported),
        dark_flag: Rc::clone(&dark_flag),
        is_define_window: Rc::clone(&is_dw),
    };
    let options = make_options(manifest.capabilities.contains(&Capability::ServerWrite), regs.clone());
    let script = Script::with_options(&manifest.id, sources, options);
    if let Some(w) = waker.clone() {
        script.set_waker(w);
    }
    let define_window = is_dw.get();
    let mut load_error = script.error().map(|e| e.to_string());
    // Plain render modules get one warm render to surface startup errors immediately; defineWindow
    // modules were set up in `start` and render pinned panel functions instead.
    if !define_window && load_error.is_none() {
        let _ = script.render_uncached::<State>("render", true);
        load_error = script.error().map(|e| e.to_string());
    }
    let watch_note = match script.watch(dir) {
        Ok(()) => None,
        Err(e) => Some(format!("file watch unavailable: {e}")),
    };
    ScriptInstance {
        script: Some(Rc::new(script)),
        code_blocks: Rc::clone(&code_blocks),
        load_error,
        watch_note,
        used_psbc,
        is_define_window: define_window,
        ..base_instance_with_shared(manifest, dir, compat, &regs, waker.is_some())
    }
}

fn base_instance_with_shared(
    manifest: &Manifest,
    dir: &Path,
    compat: Compat,
    shared: &SharedRegs,
    waker_attached: bool,
) -> ScriptInstance {
    let SharedRegs { events, logs, panels, commands, hook_regs, unsupported, dark_flag, .. } = shared;
    ScriptInstance {
        m4: shared.m4.clone(),
        id: manifest.id.clone(),
        title: manifest.name.clone(),
        dir: dir.to_path_buf(),
        entry: manifest.entry.clone(),
        contract: manifest.contract.clone(),
        compat,
        script: None,
        code_blocks: Rc::new(RefCell::new(Vec::new())),
        tool_renders: Rc::clone(&hook_regs.tool_renders),
        custom_entry_renders: Rc::clone(&hook_regs.custom_entry_renders),
        event_hooks: Rc::clone(&hook_regs.event_hooks),
        audit: Rc::new(RefCell::new(Vec::new())),
        signature: RefCell::new(VerificationResult::default()),
        load_error: None,
        watch_note: None,
        allows_prompt: manifest.capabilities.contains(&Capability::ServerWrite),
        is_define_window: false,
        used_psbc: false,
        events: Rc::clone(events),
        logs: Rc::clone(logs),
        panels: Rc::clone(panels),
        commands: Rc::clone(commands),
        unsupported: Rc::clone(unsupported),
        dark_flag: Rc::clone(dark_flag),
        waker_attached,
        cache: RefCell::new(None),
    }
}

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
    refresh_plugin_signatures(state);
    CB_LAST_SCOPE.with(|last| {
        *last.borrow_mut() = None;
    });
    state.touch_chrome();
}

pub fn refresh_discovery(state: &mut State) {
    let root = crate::projects::config_dir().join("plugins");
    scan_root(state, &root);
}

/// Removes a PsychoScript plugin folder (only directly inside the managed `plugins/` root),
/// drops its VM instance and closes any open right-sidebar tab belonging to it.
pub fn uninstall_instance(state: &mut State, id: &str, dir: &Path) -> Result<(), String> {
    let base = crate::projects::config_dir().join("plugins");
    let canon_dir = std::fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let canon_base = std::fs::canonicalize(&base).unwrap_or_else(|_| base.clone());
    if !canon_dir.starts_with(&canon_base) || canon_dir == canon_base {
        return Err(format!("refusing to remove a directory outside the plugins folder (dir={} base={canon_base})", canon_dir.display(), canon_base = canon_base.display()));
    }
    if !canon_dir.join("plugin.toml").is_file() {
        return Err("refusing to remove a folder without plugin.toml".to_owned());
    }
    // Drop instances first so Script VMs and pinned callbacks release before files vanish.
    state.script_plugins.instances.retain(|inst| !(inst.id == id && inst.dir == dir));
    std::fs::remove_dir_all(&canon_dir).map_err(|e| format!("{}: {e}", canon_dir.display()))?;
    state.plugins.entries.retain(|entry| entry.dir != dir && entry.dir != canon_dir);
    let tab_root = format!("{PANEL_KEY_PREFIX}{id}");
    if state
        .git_panel
        .plugin_tab
        .as_deref()
        .is_some_and(|k| k == tab_root || k.starts_with(&format!("{tab_root}/")))
    {
        state.git_panel.plugin_tab = None;
    }
    CB_LAST_SCOPE.with(|last| {
        *last.borrow_mut() = None;
    });
    state.touch_chrome();
    Ok(())
}

pub fn reload_instance(state: &mut State, id: &str) {
    let dir = state.script_plugins.instances.iter().find(|i| i.id == id).map(|i| i.dir.clone());
    let Some(dir) = dir else { return };
    let waker = state.pi_waker.clone();
    if let Some(reloaded) = load_instance(&dir, waker)
        && let Some(slot) = state.script_plugins.instances.iter_mut().find(|i| i.id == id)
    {
        *slot = reloaded;
    }
    refresh_plugin_signatures(state);
    state.touch_chrome();
}

/// Runs a registered `AddCommand` function from palette/UI. Returns false when not found.
pub fn run_command(state: &mut State, instance_id: &str, command_key: &str) -> bool {
    let outcome = {
        let Some(inst) = state.script_plugins.instances.iter().find(|i| i.id == instance_id) else {
            return false;
        };
        let Some(script) = &inst.script else { return false };
        let run_fn = inst.commands.borrow().iter().find(|c| c.key == command_key).map(|c| c.run.clone());
        run_fn.map(|f| {
            script.with_ctx(|ctx| {
                let val = f.val(ctx);
                ctx.call_fn_val(val, Val::UNDEFINED, &[]).map_err(|e| ctx.format_val(e))
            })
        })
    };
    match outcome.flatten() {
        Some(Ok(_)) => {
            state.touch_chrome();
            true
        }
        Some(Err(e)) => {
            state.note_fault(format!("plugin command {command_key} failed: {e}"), None);
            false
        }
        None => false,
    }
}

pub fn start_precompile(state: &mut State, id: &str) {
    let Some(inst) = state.script_plugins.instances.iter().find(|i| i.id == id) else { return };
    let dir = inst.dir.clone();
    let id_owned = id.to_owned();
    let slot = Arc::clone(&state.script_plugins.precompile_done);
    std::thread::spawn(move || {
        let res = precompile_to_cache(&dir);
        if let Ok(mut q) = slot.lock() {
            q.push((id_owned, res));
        }
    });
    state.note_said("Precompiling plugin bytecode…", id);
    state.touch_chrome();
}

pub fn poll(state: &mut State, tx: &mut Tx) -> bool {
    ensure_hook_permissions_loaded(state);
    if !state.plugin_trust_loaded { refresh_plugin_signatures(state); }
    let mut changed = false;
    // Completed background precompiles: reload the finished instances from bytecode on UI thread.
    let done_items: Vec<(String, Result<usize, String>)> = state
        .script_plugins
        .precompile_done
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default();
    for (id, res) in done_items {
        match res {
            Ok(n) => {
                reload_instance(state, &id);
                state.note_said("Precompiled .psbc ready", format!("{id}: {n} modules loaded from bytecode"));
                changed = true;
            }
            Err(e) => {
                state.note_fault(format!("precompile {id} failed: {e}"), None);
                changed = true;
            }
        }
    }

    if !state.script_plugins.scanned {
        if state.pi_waker.is_none() {
            return changed;
        }
        let root = crate::projects::config_dir().join("plugins");
        let _ = ensure_demo(&root);
        scan_root(state, &root);
        return true;
    }

    ensure_host_perms_loaded(state);
    sync_instance_host_caps(state);
    for inst in &mut state.script_plugins.instances {
        if let Some(cwd) = &state.cwd {
            inst.m4.project_root.borrow_mut().clone_from(&std::path::PathBuf::from(cwd));
        }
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
    crate::script_plugin_m4::pump_bridge_jobs(state, tx);
    crate::script_plugin_m4::publish_tool_manifest_if_changed(state);
    crate::script_plugin_m4::sync_host_state_snapshot(state);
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


// --- AddCodeBlock static bridge for `session_view::TimelineHost` --------------------------------
//
// `TimelineHost`'s Markdown code-block hooks are static methods without `&self`, whereas plugin VMs
// and their pinned `JsFn`s live on the UI thread (`Rc`, `!Send`). `with_code_blocks_scope` wraps the
// timeline's row build (`enter_code_blocks`) and pushes a thread-local scope holding `Rc<Script>` and
// `JsFn` clones. A last-seen fallback keeps language probes (`may_match_*`, `has_*`) accurate outside
// the scope too. Borrows are released before entering any VM so nested callbacks never RefCell-panic.

struct CbEntry {
    script: Rc<Script>,
    languages: Vec<String>,
    render: JsFn,
}

struct CbHookEntry {
    targets: Vec<String>,
    script: Rc<Script>,
    render: JsFn,
    logs: Rc<RefCell<Vec<String>>>,
}

struct CbScope {
    entries: Vec<CbEntry>,
    tool_hooks: Vec<CbHookEntry>,
    custom_hooks: Vec<CbHookEntry>,
    version: u64,
    session_id: Option<String>,
}

thread_local! {
    static CB_STACK: RefCell<Vec<Rc<CbScope>>> = const { RefCell::new(Vec::new()) };
    static CB_LAST_SCOPE: RefCell<Option<Rc<CbScope>>> = const { RefCell::new(None) };
}

struct CbScopeGuard;

impl Drop for CbScopeGuard {
    fn drop(&mut self) {
        CB_STACK.with(|s| {
            let _ = s.borrow_mut().pop();
        });
    }
}

pub fn code_blocks_version_of(state: &State) -> u64 {
    let mut version = 0u64;
    let mut count = 0u64;
    for inst in &state.script_plugins.instances {
        if inst.load_error.is_some() {
            continue;
        }
        let cbs = inst.code_blocks.borrow();
        let trs = inst.tool_renders.borrow();
        let ces = inst.custom_entry_renders.borrow();
        if cbs.is_empty() && trs.is_empty() && ces.is_empty() {
            continue;
        }
        count += (cbs.len() + trs.len() + ces.len()) as u64;
        if let Some(script) = &inst.script {
            version = version.wrapping_mul(1_000_003).wrapping_add(script.version());
        }
    }
    version ^ count.rotate_left(17)
}

pub fn with_code_blocks_scope<R>(state: &State, session: Option<&str>, f: impl FnOnce() -> R) -> R {
    let mut entries = Vec::new();
    let mut tool_hooks = Vec::new();
    let mut custom_hooks = Vec::new();
    for inst in &state.script_plugins.instances {
        if inst.load_error.is_some() {
            continue;
        }
        let Some(script) = inst.script.clone() else { continue };
        for cb in inst.code_blocks.borrow().iter() {
            entries.push(CbEntry {
                script: Rc::clone(&script),
                languages: cb.languages.clone(),
                render: cb.render.clone(),
            });
        }
        for tr in inst.tool_renders.borrow().iter() {
            tool_hooks.push(CbHookEntry {
                targets: tr.tools.clone(),
                script: Rc::clone(&script),
                render: tr.render.clone(),
                logs: Rc::clone(&inst.logs),
            });
        }
        for ce in inst.custom_entry_renders.borrow().iter() {
            custom_hooks.push(CbHookEntry {
                targets: ce.custom_types.clone(),
                script: Rc::clone(&script),
                render: ce.render.clone(),
                logs: Rc::clone(&inst.logs),
            });
        }
    }
    let mut version = 0u64;
    for e in &entries {
        version = version.wrapping_add(e.script.version());
    }
    for h in tool_hooks.iter().chain(custom_hooks.iter()) {
        version = version.wrapping_mul(1_000_003).wrapping_add(h.script.version());
    }
    version ^= ((tool_hooks.len() + custom_hooks.len()) as u64).rotate_left(23);
    let scope = Rc::new(CbScope {
        entries,
        tool_hooks,
        custom_hooks,
        version,
        session_id: session.map(str::to_owned),
    });
    CB_LAST_SCOPE.with(|last| {
        *last.borrow_mut() = Some(Rc::clone(&scope));
    });
    CB_STACK.with(|stack| stack.borrow_mut().push(scope));
    let guard = CbScopeGuard;
    let out = f();
    drop(guard);
    out
}

fn current_cb_scope() -> Option<Rc<CbScope>> {
    let active = CB_STACK.with(|stack| stack.borrow().last().cloned());
    active.or_else(|| CB_LAST_SCOPE.with(|last| last.borrow().clone()))
}

pub fn active_cb_version() -> u64 {
    CB_STACK.with(|stack| stack.borrow().last().map_or(0, |s| s.version))
}

pub fn has_cb_renderers() -> bool {
    current_cb_scope().is_some_and(|s| !s.entries.is_empty() || !s.tool_hooks.is_empty() || !s.custom_hooks.is_empty())
}

pub fn may_match_cb_language(language: &str) -> bool {
    current_cb_scope().is_some_and(|s| {
        s.entries.iter().any(|e| e.languages.iter().any(|l| l.eq_ignore_ascii_case(language)))
            || (language == TOOL_HOOK_LANG && !s.tool_hooks.is_empty())
            || (language == CUSTOM_ENTRY_HOOK_LANG && !s.custom_hooks.is_empty())
    })
}

pub fn may_match_cb_language_in(state: &State, language: &str) -> bool {
    if language == TOOL_HOOK_LANG {
        return state.script_plugins.instances.iter().any(|i| i.load_error.is_none() && !i.tool_renders.borrow().is_empty());
    }
    if language == CUSTOM_ENTRY_HOOK_LANG {
        return state.script_plugins.instances.iter().any(|i| i.load_error.is_none() && !i.custom_entry_renders.borrow().is_empty());
    }
    state.script_plugins.instances.iter().any(|inst| {
        inst.load_error.is_none()
            && inst.code_blocks.borrow().iter().any(|cb| {
                cb.languages.iter().any(|l| l.eq_ignore_ascii_case(language))
            })
    })
}

pub fn render_cb_markdown(
    dark: bool,
    language: &str,
    _key: &str,
    code: &str,
    streaming: bool,
) -> Option<El> {
    let scope = current_cb_scope()?;
    if language == TOOL_HOOK_LANG {
        let v: Value = serde_json::from_str(code.trim()).ok()?;
        let mut map = match json_to_data(&v, 0) {
            Data::Map(m) => m,
            _ => return None,
        };
        // Hand JS a structured `input` object/array when the encoded input string parses as JSON.
        if let Some(Data::String(raw_input)) = map.get("input")
            && let Ok(parsed) = serde_json::from_str::<Value>(raw_input)
        {
            map.insert("input".to_owned(), json_to_data(&parsed, 0));
        }
        let tool_name = map.get("toolName").and_then(|d| match d { Data::String(s) => Some(s.as_str()), _ => None })?;
        let hook = scope.tool_hooks.iter().find(|h| h.targets.iter().any(|t| t == tool_name))?;
        return match hook.script.try_render_fn::<State>(dark, &hook.render, &[Data::Map(map)]) {
            Ok(el) => el,
            Err(err) => {
                push_log_bounded(&hook.logs, format!("tool.render error: {err}"));
                None
            }
        };
    }
    if language == CUSTOM_ENTRY_HOOK_LANG {
        let v: Value = serde_json::from_str(code.trim()).ok()?;
        let map = match json_to_data(&v, 0) {
            Data::Map(m) => m,
            _ => return None,
        };
        let ctype = map.get("customType").and_then(|d| match d { Data::String(s) => Some(s.as_str()), _ => None })?;
        let hook = scope.custom_hooks.iter().find(|h| h.targets.iter().any(|t| t == ctype))?;
        return match hook.script.try_render_fn::<State>(dark, &hook.render, &[Data::Map(map)]) {
            Ok(el) => el,
            Err(err) => {
                push_log_bounded(&hook.logs, format!("customEntry.render error: {err}"));
                None
            }
        };
    }
    let entry = scope
        .entries
        .iter()
        .find(|e| e.languages.iter().any(|l| l.eq_ignore_ascii_case(language)))?;
    let mut map = BTreeMap::new();
    map.insert("code".to_owned(), Data::String(code.to_owned()));
    map.insert("language".to_owned(), Data::String(language.to_owned()));
    map.insert("streaming".to_owned(), Data::Bool(streaming));
    if let Some(sid) = &scope.session_id {
        map.insert("sessionId".to_owned(), Data::String(sid.clone()));
    }
    // Plugin returning null/undefined (`Ok(None)`) or erroring keeps the native highlighted card.
    entry.script.try_render_fn::<State>(dark, &entry.render, &[Data::Map(map)]).ok().flatten()
}

pub fn render_cb_markdown_for_state(
    state: &State,
    dark: bool,
    language: &str,
    key: &str,
    code: &str,
    streaming: bool,
) -> Option<El> {
    with_code_blocks_scope(state, None, || render_cb_markdown(dark, language, key, code, streaming))
}

fn push_log_bounded(logs: &Rc<RefCell<Vec<String>>>, line: String) {
    let mut l = logs.borrow_mut();
    l.push(line);
    while l.len() > MAX_LOG_LINES {
        l.remove(0);
    }
}

fn json_to_data(v: &Value, depth: usize) -> Data {
    if depth > 32 {
        return Data::Nil;
    }
    match v {
        Value::Null => Data::Nil,
        Value::Bool(b) => Data::Bool(*b),
        Value::Number(n) => n.as_i64().map_or_else(|| Data::Number(n.as_f64().unwrap_or(0.0)), Data::Integer),
        Value::String(s) => Data::String(s.clone()),
        Value::Array(a) => Data::List(a.iter().map(|x| json_to_data(x, depth + 1)).collect()),
        Value::Object(o) => Data::Map(o.iter().map(|(k, val)| (k.clone(), json_to_data(val, depth + 1))).collect()),
    }
}

fn cap_text(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

fn fence_markdown(language: &str, body: &str) -> String {
    format!("```{language}\n{body}\n```")
}

pub fn has_custom_entry_hook(state: &State, custom_type: &str) -> bool {
    state.script_plugins.instances.iter().any(|inst| {
        inst.load_error.is_none()
            && inst.custom_entry_renders.borrow().iter().any(|ce| ce.custom_types.iter().any(|t| t == custom_type))
    })
}

/// Fenced hook payload for a custom extension entry (single-line JSON body never breaks fences).
pub fn custom_entry_fence_markdown(custom_type: &str, content: &str, details: &Value) -> String {
    let body = json!({
        "customType": custom_type,
        "content": cap_text(content, 32_000),
        "details": details,
    });
    fence_markdown(CUSTOM_ENTRY_HOOK_LANG, &body.to_string())
}

/// Keeps tiny `pi-rune-tool` fence parts right after hooked `Tool` parts so `TimelineHost::code_block`
/// renders plugin `ui.*` cards without forking `session-view`. Idempotent; updates fence payload
/// only when the tool's input/output/status actually changed. Returns true if rows were touched.
pub fn ensure_tool_hook_parts(state: &mut State) -> bool {
    let mut hooked_tools: Vec<String> = Vec::new();
    for inst in &state.script_plugins.instances {
        if inst.load_error.is_some() {
            continue;
        }
        for tr in inst.tool_renders.borrow().iter() {
            for t in &tr.tools {
                if !hooked_tools.contains(t) {
                    hooked_tools.push(t.clone());
                }
            }
        }
    }
    if hooked_tools.is_empty() {
        return false;
    }
    let prefix = format!("```{TOOL_HOOK_LANG}\n");
    let mut changed = false;
    for msg in &mut state.transcript.messages {
        let opencode_kit::model::Message::Assistant(assistant) = msg else { continue };
        // Compute edits first from immutable borrows; rebuild `Parts` only when something changed.
        enum Edit {
            InsertAfter(usize, String),
            Replace(usize, String),
        }
        let mut edits: Vec<Edit> = Vec::new();
        for i in 0..assistant.parts.len() {
            if let Some(opencode_kit::model::Part::Tool(tool)) = assistant.parts.get(i)
                && hooked_tools.iter().any(|t| t.as_str() == tool.name.as_ref())
            {
                let output = tool.payload.output(&tool.status).map(|c| cap_text(&c, 8000)).unwrap_or_default();
                let input_val = tool.payload.input();
                let input_str = cap_text(&input_val.to_string(), 8000);
                let body = json!({
                    "toolId": tool.id.as_ref(),
                    "toolName": tool.name.as_ref(),
                    "status": format!("{:?}", tool.status),
                    "input": input_str,
                    "output": output,
                });
                let expected = fence_markdown(TOOL_HOOK_LANG, &body.to_string());
                match assistant.parts.get(i + 1) {
                    Some(opencode_kit::model::Part::Text { text }) if *text == expected.as_str() => {}
                    Some(opencode_kit::model::Part::Text { text }) if text.to_string().starts_with(&prefix) => {
                        edits.push(Edit::Replace(i + 1, expected));
                    }
                    _ => edits.push(Edit::InsertAfter(i, expected)),
                }
            }
        }
        if edits.is_empty() {
            continue;
        }
        let mut rebuilt: Vec<opencode_kit::model::Part> = Vec::with_capacity(assistant.parts.len() + edits.len());
        for idx in 0..assistant.parts.len() {
            if let Some(Edit::Replace(_, expected)) = edits.iter().find(|e| matches!(e, Edit::Replace(at, _) if *at == idx)) {
                rebuilt.push(opencode_kit::model::Part::Text { text: opencode_kit::model::ProseText::settled(expected) });
                continue;
            }
            if let Some(part) = assistant.parts.get(idx).cloned() {
                rebuilt.push(part);
            }
            for e in &edits {
                if let Edit::InsertAfter(at, expected) = e
                    && *at == idx
                {
                    rebuilt.push(opencode_kit::model::Part::Text { text: opencode_kit::model::ProseText::settled(expected) });
                }
            }
        }
        assistant.parts = opencode_kit::model::Parts::from_vec(rebuilt);
        changed = true;
    }
    if changed {
        state.touch_rows();
    }
    changed
}

// ---- Event hooks (permission-gated + audited) --------------------------------

fn host_perms_path() -> PathBuf {
    crate::projects::config_dir().join("script-plugin-capabilities.json")
}

pub fn ensure_host_perms_loaded(state: &mut State) {
    if !state.plugin_host_perms_loaded {
        state.plugin_host_perms = crate::script_plugin_perms::HostPermStore::load(&host_perms_path());
        state.plugin_host_perms_loaded = true;
        sync_instance_host_caps(state);
    }
}

fn save_host_perms(state: &State) {
    if let Err(e) = state.plugin_host_perms.save(&host_perms_path()) {
        eprintln!("[script-plugins] failed to save host permissions: {e}");
    }
}

fn sync_instance_host_caps(state: &State) {
    for inst in &state.script_plugins.instances {
        let effective = state.plugin_host_perms.effective_for_plugin(&inst.id, &inst.m4.host_caps);
        inst.m4.effective_caps.borrow_mut().clone_from(&effective);
    }
}

pub fn toggle_host_cap(state: &mut State, plugin_id: &str, cap: &str) {
    ensure_host_perms_loaded(state);
    let entry = state.plugin_host_perms.granted.entry(plugin_id.to_owned()).or_default();
    if entry.contains(cap) { entry.remove(cap); } else { entry.insert(cap.to_owned()); }
    save_host_perms(state);
    sync_instance_host_caps(state);
    state.touch_chrome();
}

pub fn toggle_host_guard(state: &mut State, plugin_id: &str) {
    ensure_host_perms_loaded(state);
    if !state.plugin_host_perms.guards.insert(plugin_id.to_owned()) {
        state.plugin_host_perms.guards.remove(plugin_id);
    }
    save_host_perms(state);
    state.touch_chrome();
}

fn hook_permissions_path() -> PathBuf {
    crate::projects::config_dir().join("script-plugin-hooks.json")
}

pub fn ensure_hook_permissions_loaded(state: &mut State) {
    if state.script_plugin_hooks_loaded {
        return;
    }
    let list: Vec<String> = std::fs::read_to_string(hook_permissions_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    state.script_plugin_hooks_allowed = list.into_iter().collect();
    state.script_plugin_hooks_loaded = true;
}

pub fn set_plugin_hooks_allowed(state: &mut State, id: &str, on: bool) -> Result<(), String> {
    ensure_hook_permissions_loaded(state);
    let mut next = state.script_plugin_hooks_allowed.clone();
    if on {
        next.insert(id.to_owned());
    } else {
        next.remove(id);
    }
    let text = serde_json::to_string_pretty(&next.iter().cloned().collect::<Vec<_>>()).map_err(|e| e.to_string())?;
    let path = hook_permissions_path();
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    state.script_plugin_hooks_allowed = next;
    state.touch_chrome();
    Ok(())
}

/// Dispatches mapped timeline events to permission-granted `OnEvent` hooks with audit logging.
/// Borrows of `state.script_plugins` and `RefCell`s are all released before entering any VM.
pub fn on_timeline_event(state: &mut State, event: &pi_protocol::event::Event) {
    let hook_name = match event.ty() {
        "tool_execution_start" => "tool_call",
        "tool_execution_end" => "tool_result",
        "message_end" => "message",
        _ => return,
    };
    ensure_hook_permissions_loaded(state);
    struct Job {
        script: Rc<Script>,
        handler: JsFn,
        audit: Rc<RefCell<Vec<String>>>,
        logs: Rc<RefCell<Vec<String>>>,
        label: String,
    }
    let mut jobs: Vec<Job> = Vec::new();
    for inst in &state.script_plugins.instances {
        if inst.load_error.is_some() || !state.script_plugin_hooks_allowed.contains(&inst.id) {
            continue;
        }
        let Some(script) = inst.script.clone() else { continue };
        let hooks = inst.event_hooks.borrow();
        for h in hooks.iter().filter(|h| h.events.iter().any(|e| e == hook_name)) {
            jobs.push(Job {
                script: Rc::clone(&script),
                handler: h.handler.clone(),
                audit: Rc::clone(&inst.audit),
                logs: Rc::clone(&inst.logs),
                label: format!("{}:{hook_name}", inst.id),
            });
        }
    }
    if jobs.is_empty() {
        return;
    }
    let mut map = match json_to_data(event.raw(), 0) {
        Data::Map(m) => m,
        _ => BTreeMap::new(),
    };
    map.insert("eventName".into(), Data::String(hook_name.to_owned()));
    let args = [Data::Map(map)];
    for job in jobs {
        let started = Instant::now();
        let result = job.script.spawn_fn(&job.handler, &args, None);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        let line = match &result {
            Ok(()) => format!("{hook_name} ok ({ms:.1}ms) · {}", job.label),
            Err(e) => format!("{hook_name} ERR ({ms:.1}ms) · {}: {}", job.label, cap_text(&e.to_string(), 120)),
        };
        {
            let mut a = job.audit.borrow_mut();
            a.push(line);
            while a.len() > MAX_AUDIT_LINES {
                a.remove(0);
            }
        }
        if let Err(e) = result {
            push_log_bounded(&job.logs, format!("OnEvent {hook_name}: {e}"));
        }
    }
}

// ---- Signature trust & update review install ---------------------------------

pub fn trust_store_path() -> PathBuf {
    crate::projects::config_dir().join("trusted-publishers.json")
}

pub fn ensure_trust_loaded(state: &mut State) {
    if state.plugin_trust_loaded {
        return;
    }
    state.plugin_trust = TrustStore::load(&trust_store_path());
    state.plugin_trust_loaded = true;
}

pub fn refresh_plugin_signatures(state: &mut State) {
    ensure_trust_loaded(state);
    for inst in &state.script_plugins.instances {
        let res = signature::verify_plugin_dir(&inst.dir, &state.plugin_trust);
        *inst.signature.borrow_mut() = res;
    }
}

pub fn verify_plugin_trust(state: &mut State) {
    ensure_trust_loaded(state);
    refresh_plugin_signatures(state);
    state.touch_chrome();
}

/// Adds a cryptographically valid plugin signer key to the trusted publisher store.
pub fn trust_signer_of(state: &mut State, plugin_id: &str) -> Result<String, String> {
    ensure_trust_loaded(state);
    let (pubkey, fp) = {
        let Some(inst) = state.script_plugins.instances.iter().find(|i| i.id == plugin_id) else {
            return Err("plugin not found".into());
        };
        let sig = inst.signature.borrow();
        if !matches!(sig.status, SignatureStatus::ValidUntrusted | SignatureStatus::ValidTrusted) {
            return Err("refusing to trust a key from an invalid or unsigned plugin".into());
        }
        (sig.public_key_base64.clone(), sig.key_fingerprint.clone())
    };
    let pubkey = pubkey.ok_or_else(|| "signature has no public key".to_owned())?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    state.plugin_trust.upsert(&format!("publisher-{fp}"), &pubkey, now)?;
    state.plugin_trust.save(&trust_store_path())?;
    refresh_plugin_signatures(state);
    state.touch_chrome();
    Ok(fp)
}

#[derive(Clone, Debug)]
pub struct PendingPluginInstall {
    pub source_dir: PathBuf,
    pub target_dir: PathBuf,
    pub review: signature::UpdateReview,
    pub source_fingerprint: String,
}

fn package_fnv_hash(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn safe_folder_component(raw: &str) -> Result<String, String> {
    let cleaned: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return Err(format!("plugin id `{raw}` cannot form a safe folder name"));
    }
    Ok(cleaned)
}

pub fn request_install_review(state: &mut State, source_dir: &Path) -> Result<(), String> {
    let plugins_root = crate::projects::config_dir().join("plugins");
    request_install_review_in(state, &plugins_root, source_dir)
}

fn request_install_review_in(state: &mut State, plugins_root: &Path, source_dir: &Path) -> Result<(), String> {
    let source = std::fs::canonicalize(source_dir).map_err(|e| format!("{}: {e}", source_dir.display()))?;
    if !source.join("plugin.toml").is_file() {
        return Err("Selected folder has no plugin.toml (not a PsychoScript plugin)".into());
    }
    let manifest_text = std::fs::read_to_string(source.join("plugin.toml")).map_err(|e| e.to_string())?;
    let manifest = parse_manifest(&manifest_text)?;
    let plugins_root = plugins_root.to_path_buf();
    let target = state
        .script_plugins
        .instances
        .iter()
        .find(|i| i.id == manifest.id)
        .map(|i| i.dir.clone())
        .unwrap_or_else(|| plugins_root.join(safe_folder_component(&manifest.id).unwrap_or_else(|_| "plugin".into())));
    if let Ok(canon_target) = std::fs::canonicalize(&target)
        && canon_target == source {
            return Err("This folder is already installed at that location; edit files to hot-reload".into());
        }
    // Verify target is directly inside the managed plugins root.
    let canon_root = std::fs::canonicalize(&plugins_root).unwrap_or_else(|_| plugins_root.clone());
    let canon_target_parent = std::fs::canonicalize(target.parent().unwrap_or(&target)).unwrap_or_default();
    if canon_target_parent != canon_root {
        return Err(format!("target plugin folder must be directly inside {}", canon_root.display()));
    }
    ensure_trust_loaded(state);
    let review = signature::review_update(&target, &source, &state.plugin_trust)?;
    let fp = package_fnv_hash(&signature::canonical_package_bytes(&source)?);
    state.pending_plugin_install = Some(PendingPluginInstall {
        source_dir: source,
        target_dir: target,
        review,
        source_fingerprint: fp,
    });
    state.touch_chrome();
    Ok(())
}

pub fn cancel_pending_plugin_install(state: &mut State) {
    state.pending_plugin_install = None;
    state.touch_chrome();
}

pub fn apply_pending_plugin_install(state: &mut State) -> Result<String, String> {
    let plugins_root = crate::projects::config_dir().join("plugins");
    apply_pending_plugin_install_in(state, &plugins_root)
}

fn apply_pending_plugin_install_in(state: &mut State, plugins_root: &Path) -> Result<String, String> {
    let Some(pending) = state.pending_plugin_install.clone() else {
        return Err("no pending plugin install to apply".into());
    };
    ensure_trust_loaded(state);
    let fresh_fp = package_fnv_hash(&signature::canonical_package_bytes(&pending.source_dir)?);
    if fresh_fp != pending.source_fingerprint {
        // Source changed during review: refresh review and require explicit second confirmation.
        let review = signature::review_update(&pending.target_dir, &pending.source_dir, &state.plugin_trust)?;
        state.pending_plugin_install = Some(PendingPluginInstall { review, source_fingerprint: fresh_fp, ..pending });
        state.touch_chrome();
        return Err("Source files changed during review; review refreshed — click Confirm again to apply".into());
    }
    let target = pending.target_dir.clone();
    let parent = target.parent().ok_or_else(|| "target has no parent".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let stage = parent.join(format!(".stage-{}-{}", std::process::id(), package_fnv_hash(pending.source_fingerprint.as_bytes())));
    let _ = std::fs::remove_dir_all(&stage);
    if let Err(e) = copy_filtered_tree(&pending.source_dir, &stage) {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(e);
    }
    let bak = parent.join(format!(".bak-{}-{}", std::process::id(), package_fnv_hash(pending.source_fingerprint.as_bytes())));
    let _ = std::fs::remove_dir_all(&bak);
    let had_target = target.exists();
    if had_target && let Err(e) = std::fs::rename(&target, &bak) {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(format!("cannot stage old plugin aside: {e}"));
    }
    if let Err(e) = std::fs::rename(&stage, &target) {
        if had_target {
            let _ = std::fs::rename(&bak, &target);
        }
        let _ = std::fs::remove_dir_all(&stage);
        return Err(format!("cannot move new plugin into place: {e}"));
    }
    if had_target {
        let _ = std::fs::remove_dir_all(&bak);
    }
    let id = pending.review.new_version.clone().unwrap_or_default();
    state.pending_plugin_install = None;
    scan_root(state, plugins_root);
    state.touch_chrome();
    Ok(id)
}

fn copy_filtered_tree(src: &Path, dst: &Path) -> Result<(), String> {
    fn walk(src: &Path, dst: &Path, count: &mut usize, bytes: &mut u64) -> Result<(), String> {
        std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        for entry in std::fs::read_dir(src).map_err(|e| format!("{}: {e}", src.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
            if meta.file_type().is_symlink() {
                return Err(format!("refusing symlink inside plugin folder: {name}"));
            }
            if meta.is_dir() {
                if name == ".git" || name == ".psbc" || name.starts_with(".stage-") || name.starts_with(".bak-") {
                    continue;
                }
                walk(&path, &dst.join(&name), count, bytes)?;
            } else if meta.is_file() {
                if name.ends_with(".psbc") {
                    continue;
                }
                *count += 1;
                *bytes += meta.len();
                if *count > 512 || *bytes > 64 * 1024 * 1024 {
                    return Err("plugin folder exceeds 512 files / 64 MiB install limit".into());
                }
                std::fs::copy(&path, dst.join(&name)).map_err(|e| format!("copy {name}: {e}"))?;
            }
        }
        Ok(())
    }
    let mut count = 0usize;
    let mut bytes = 0u64;
    walk(src, dst, &mut count, &mut bytes)
}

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
    } else if std::fs::read_to_string(&js_path).is_ok_and(|old| {
        old.contains("Native PsychoScript panel")
            || old.contains("title: \"Script Demo (PsychoScript)\"")
            || old.contains("title: \"Script Demo\",")
            || (old.contains("title: \"Script\",\n    order: 10,") && !old.contains("AddCodeBlock"))
            || (old.contains("Custom renderer from ctx.AddCodeBlock") && !old.contains("uiDemo.progress"))
    }) {
        // Unmodified earlier demo written by us (not user-edited): upgrade in place.
        std::fs::write(&js_path, DEMO_PLUGIN_JS)?;
        let unmodified_toml = std::fs::read_to_string(&toml_path)
            .is_ok_and(|t| t.contains("version = \"0.2.0\"") || t.contains("version = \"0.3.0\""));
        if !toml_path.exists() || unmodified_toml {
            std::fs::write(&toml_path, DEMO_PLUGIN_TOML)?;
        }
    }
    Ok(dir)
}

const DEMO_PLUGIN_TOML: &str = r#"id = "pi-rune-script-demo"
name = "Script Demo (PsychoScript)"
version = "0.3.0"
contract = "1.0"
description = "OpenCode defineWindow AddPanel/AddCommand/AddCodeBlock demo running in-process."
capabilities = []
"#;

const DEMO_PLUGIN_JS: &str = r##"const plugin = require("@opencode/plugin");

module.exports = plugin.defineWindow((ctx) => {
  const Toast = ctx.GetService("Toast");
  let count = 0;

  const uiDemo = require("@opencode/ui");
  const pillState = new Map();
  ctx.AddCodeBlock({
    id: "pill-card",
    languages: ["pill"],
    render(view, props) {
      const code = (props.code || "").trim();
      if (!code || code.indexOf("native") >= 0) return null;
      let st = pillState.get(code);
      if (!st) { st = { n: 0, on: true }; pillState.set(code, st); }
      return uiDemo.col({ pad: 10, gap: 8, radius: 8, fill: "surface-2", w: "full" }, [
        uiDemo.row({ gap: 8, align: "center" }, [
          uiDemo.badge({ text: "PLUGIN CARD", tone: "accent" }),
          uiDemo.text("Pill fence: " + code, { size: 13, weight: 600, color: "text-strong", wrap: true }),
        ]),
        uiDemo.text("Custom renderer from ctx.AddCodeBlock — try the controls below:", {
          size: 11,
          color: "text-weak",
        }),
        uiDemo.progress({ value: 25 + st.n * 10, max: 100, label: "Rollout progress", tone: "success" }),
        uiDemo.table({
          columns: [{ key: "stage", label: "Stage" }, { key: "region", label: "Region" }, { key: "health", label: "Health" }],
          rows: [
            { stage: "Canary 10%", region: "us-west-2", health: "healthy", reply: "把 canary 扩到 50%" },
            { stage: "Expand 50%", region: "us-west-2", health: st.n >= 3 ? "ready" : "pending", reply: "检查 50% 扩容条件并继续发布" },
          ],
          compact: true,
        }),
        uiDemo.tabs({
          tabs: [{ value: "summary", label: "摘要" }, { value: "metrics", label: "指标" }],
          active: st.tab || "summary",
          onChange(e) { st.tab = e.value; },
        }),
        uiDemo.checkbox({ label: "通知发布群", checked: st.notify !== false, onChange(e) { st.notify = e.checked; } }),
        uiDemo.textInput({ id: "pill-note", label: "备注", placeholder: "输入后回车可发给会话", value: st.note || "", sendOnSubmit: true }),
        uiDemo.row({ gap: 10, align: "center" }, [
          uiDemo.button({ text: "发送到会话：继续发布", reply: "请继续执行发布计划，先检查指标再推进。", variant: "primary", size: "small" }),
          uiDemo.switch({
            checked: st.on,
            onChange(e) { st.on = e.checked; },
          }),
          uiDemo.text("Toggle: " + (st.on ? "on" : "off"), { size: 12, color: "text-strong" }),
          uiDemo.button({
            text: "+1 (" + st.n + ")",
            variant: "contrast",
            size: "small",
            onPress() { st.n += 1; },
          }),
          uiDemo.iconButton({
            icon: "copy",
            size: "small",
            title: "Toast code",
            onPress() { Toast.Info("Pill code block", code); },
          }),
        ]),
      ]);
    },
  });


  ctx.AddCommand({
    id: "increment",
    title: "Increment script counter",
    slash: { name: "demo-inc" },
    run() {
      count += 1;
      Toast.Info("Script counter", "Incremented to " + count);
    },
  });

  ctx.AddPanel({
    id: "main",
    title: "Script",
    order: 10,
    render(view, props) {
      const ui = require("@opencode/ui");
      return ui.col({ key: "demo-root", pad: 12, gap: 10, w: "full" }, [
        ui.text("OpenCode defineWindow panel", { key: "demo-heading", size: 14, weight: 600, color: "text-strong", wrap: true }),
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
              },
            },
            [ui.text("+1", { color: "text-on-accent", size: 13 })]
          ),
          ui.box(
            {
              key: "demo-toast",
              role: "button",
              label: "Show OpenCode Toast",
              px: 12,
              py: 6,
              radius: 6,
              fill: "surface-2",
              onPress() {
                Toast.Success("Script demo", "Counter is now " + count);
              },
            },
            [ui.text("Toast", { color: "text-strong", size: 13 })]
          ),
        ]),
        ui.text("render(view, props) from AddPanel · props.sessionId=" + String(props.sessionId || "").slice(0, 12), {
          size: 10,
          color: "text-weak",
          wrap: true,
        }),
        ui.text("OpenCode token fill=surface-2 / text-weak. Hot-reloadable; Ctrl+K 'increment script' runs AddCommand.", {
          size: 10,
          color: "text-weak",
          wrap: true,
        }),
      ]);
    },
  });

  return {
    saveHotState() { return { count }; },
    loadHotState(saved) { if (saved && typeof saved.count === "number") count = saved.count; },
  };
});
"##;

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
    fn manifest_parses_and_contract_compat_works() {
        let m = parse_manifest(DEMO_PLUGIN_TOML).unwrap();
        assert_eq!(m.id, DEMO_ID);
        assert_eq!(ContractVersion::HOST.runs(ContractVersion::parse(&m.contract).unwrap()), Compat::Supported);
        assert!(parse_manifest("id = \"Bad_ID\"\nname=\"x\"\nversion=\"1\"\ncontract=\"1.0\"").is_err());
        assert_eq!(
            ContractVersion::HOST.runs(ContractVersion::parse("2.0").unwrap()),
            Compat::Unsupported
        );
    }

    #[test]
    fn bridge_enforces_server_write_default_deny() {
        let script_src = r#"
const host = require("@pi-rune/host");
module.exports = { render(v){ return 1; }, probe() { host.notify("hi"); return host.sendPrompt("p"); } };
"#;
        for (allow, expected_int, expected_len) in [(false, 0i64, 1usize), (true, 1, 2)] {
            let events = Rc::new(RefCell::new(Vec::new()));
            let ev_c = Rc::clone(&events);
            let options = ScriptOptions::new().setup(move |host| {
                register_modules_and_host(host, allow, &ev_c);
                Ok(())
            });
            let vm = Script::with_options("cap", Sources::single(script_src), options);
            let out = vm.query("probe", []).unwrap();
            assert!(matches!(out, Data::Integer(n) if n == expected_int));
            assert_eq!(events.borrow().len(), expected_len);
        }
    }

    #[test]
    fn define_window_collects_add_panel_and_add_command_and_runs_with_opencode_tokens() {
        let root = temp_root("defwin");
        ensure_demo(&root).unwrap();
        let mut state = State::default();
        scan_root(&mut state, &root);
        assert_eq!(state.script_plugins.instances.len(), 1);
        {
            let inst = &state.script_plugins.instances[0];
            assert!(inst.load_error.is_none(), "defineWindow demo loads cleanly: {:?}", inst.load_error);
            assert!(inst.is_define_window, "registered via plugin.defineWindow");
            assert_eq!(inst.panels.borrow().len(), 1, "AddPanel collected one panel");
            assert_eq!(inst.commands.borrow().len(), 1, "AddCommand collected one command");
        }
        let tabs = panel_tabs(&state);
        assert!(tabs.iter().any(|(k, title)| k == "script/pi-rune-script-demo/main" && title == "Script"), "{tabs:?}");
        assert!(crate::palette::items(&state).iter().any(|it| matches!(it.action, crate::palette::Action::ScriptCommand { .. })));

        let _el = panel(&state, &opencode_ui::palette::pal(true), "script/pi-rune-script-demo/main");
        assert!(run_command(&mut state, "pi-rune-script-demo", "pi-rune-script-demo.increment"));
        let inst = &state.script_plugins.instances[0];
        let events: Vec<HostEvent> = inst.events.borrow().clone();
        assert!(events.iter().any(|e| matches!(e, HostEvent::Notify(m) if m.contains("1"))), "Toast.Info bridged: {events:?}");

        // Unsupported contract stays visible as error with no VM.
        write_plugin(
            &root,
            "future-major",
            "id=\"future-major\"\nname=\"Future\"\nversion=\"1.0.0\"\ncontract=\"2.0\"\n",
            "module.exports = { render(v) { return 1; } };",
        );
        scan_root(&mut state, &root);
        let fut = state.script_plugins.instances.iter().find(|i| i.id == "future-major").unwrap();
        assert!(fut.script.is_none() && fut.load_error.is_some());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn psbc_cache_precompiles_loads_from_pure_bytecode_and_invalidates_on_edit() {
        let root = temp_root("psbc");
        let dir = write_plugin(
            &root,
            "demo",
            "id=\"demo\"\nname=\"Demo\"\nversion=\"0.1.0\"\ncontract=\"1.0\"\n",
            "module.exports = { render(v) { return 1; }, val() { return 77; } };",
        );
        assert_eq!(precompile_to_cache(&dir).unwrap(), 1);
        let (sources, hit) = sources_with_psbc(&dir, "init.js");
        assert!(hit && sources.psbc("init.js").is_some());

        // Pure `.psbc` only Sources with NO source text runs in VM and returns 77 from bytecode.
        let raw_psbc = fs::read(psbc_cache_dir(&dir).join("init.js.psbc")).unwrap();
        let psbc_only = Sources::new().entry("init.js").with_psbc("init.js", raw_psbc);
        let regs = SharedRegs {
            m4: crate::script_plugin_m4::M4Shared::new(Default::default()),
            plugin_id: "psbc-only".into(),
            events: Rc::new(RefCell::new(Vec::new())),
            logs: Rc::new(RefCell::new(Vec::new())),
            panels: Rc::new(RefCell::new(Vec::new())),
            commands: Rc::new(RefCell::new(Vec::new())),
            code_blocks: Rc::new(RefCell::new(Vec::new())),
            hook_regs: HookBridgeRegs::default(),
            unsupported: Rc::new(RefCell::new(Vec::new())),
            dark_flag: Rc::new(std::cell::Cell::new(true)),
            is_define_window: Rc::new(std::cell::Cell::new(false)),
        };
        let vm = Script::with_options("psbc-only", psbc_only, make_options(false, regs));
        assert!(matches!(vm.query("val", []).unwrap(), Data::Integer(77)));

        // Full load_instance path with matching cache sets used_psbc and runs without error.
        let mut st = State::default();
        scan_root(&mut st, &root);
        let loaded = st.script_plugins.instances.iter().find(|i| i.id == "demo").unwrap();
        assert!(loaded.used_psbc, "load_instance uses fingerprint-matched .psbc cache");
        assert!(loaded.load_error.is_none(), "{:?}", loaded.load_error);

        // Editing source invalidates fingerprint so stale `.psbc` is NOT attached.
        fs::write(dir.join("init.js"), "module.exports = { val() { return 88; } };").unwrap();
        let (_sources2, hit2) = sources_with_psbc(&dir, "init.js");
        assert!(!hit2, "stale psbc rejected after source edit");
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn runaway_render_trips_watchdog_into_error_not_hang() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let ev_c = Rc::clone(&events);
        let options = ScriptOptions::new()
            .time_limit(Duration::from_millis(80))
            .setup(move |host| {
                register_modules_and_host(host, false, &ev_c);
                Ok(())
            });
        let script = Script::with_options(
            "loop",
            Sources::single("module.exports = { render(v) { while (true) {} } };"),
            options,
        );
        let start = std::time::Instant::now();
        let _card: El = script.render_uncached::<State>("render", true);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    #[test]
    fn add_code_block_bridges_hooks_native_ui_nodes_and_hot_reload() {
        let root = temp_root("codeblock");
        let toml_src = "id=\"cb-plugin\"\nname=\"CB Plugin\"\nversion=\"1.0.0\"\ncontract=\"1.0\"\n";
        let js = r##"
const plugin = require("@opencode/plugin");
const ui = require("@opencode/ui");
module.exports = plugin.defineWindow((ctx) => {
  ctx.AddCodeBlock({
    id: "pill-renderer",
    languages: ["pill"],
    render(view, props) {
      const c = (props.code || "").trim();
      if (c.indexOf("native") >= 0) return null;
      return ui.col({ pad: 6 }, [ui.text("CUSTOM:" + c + ":" + props.language)]);
    },
  });
  ctx.AddCodeBlock({
    id: "null-renderer",
    languages: ["spark"],
    render() { return null; },
  });
  ctx.AddPanel({
    id: "controls",
    title: "CB",
    render() {
      return ui.col({ gap: 6 }, [
        ui.button({ key: "cb-btn", text: "Click me", variant: "contrast", icon: "plus", onPress() {} }),
        ui.iconButton({ key: "cb-ib", icon: "copy", size: "small", onPress() {} }),
        ui.switch({ key: "cb-sw", checked: true, onChange() {} }),
        ui.badge({ key: "cb-badge", text: "BETA", tone: "success" }),
      ]);
    },
  });
});
"##;
        write_plugin(&root, "cb-plugin", toml_src, js);
        let mut state = State::default();
        scan_root(&mut state, &root);
        assert_eq!(state.script_plugins.instances.len(), 1);
        {
            let inst = &state.script_plugins.instances[0];
            assert!(inst.load_error.is_none(), "load error: {:?}", inst.load_error);
            assert_eq!(inst.code_blocks.borrow().len(), 2, "both AddCodeBlock registrations collected");
            let uns = inst.unsupported.borrow();
            assert!(!uns.iter().any(|u| u.contains("AddCodeBlock")), "AddCodeBlock must be bridged, not unsupported: {uns:?}");
            assert_ne!(code_blocks_version_of(&state), 0, "non-zero code_blocks_version when registered");
        }

        assert!(may_match_cb_language_in(&state, "PILL"));
        assert!(may_match_cb_language_in(&state, "spark"));
        assert!(!may_match_cb_language_in(&state, "rust"));

        let rendered = render_cb_markdown_for_state(&state, true, "pill", "k0", "hello-world", true);
        assert!(rendered.is_some(), "plugin-rendered card returned for matching language");
        assert!(
            render_cb_markdown_for_state(&state, true, "pill", "k1", "native code here", false).is_none(),
            "returning null falls back to native highlighted card"
        );
        assert!(
            render_cb_markdown_for_state(&state, true, "spark", "k2", "let a = 1;", false).is_none(),
            "plugin returning null for spark keeps native card"
        );
        assert!(
            render_cb_markdown_for_state(&state, true, "rust", "k3", "fn main() {}", false).is_none(),
            "undeclared language never matches plugin"
        );
        assert!(active_cb_version() == 0, "active_cb_version is 0 outside enter_code_blocks scope");

        // Native ui.button / iconButton / switch / badge all render inside VM without errors.
        let el = panel(&state, &opencode_ui::palette::pal(true), "script/cb-plugin/controls");
        drop(el);
        assert!(state.script_plugins.instances[0].error_message().is_none(), "ui nodes render cleanly: {:?}", state.script_plugins.instances[0].error_message());

        // Hot reload replaces renderer handles and languages.
        let dir = root.join("cb-plugin");
        fs::write(dir.join("init.js"), js.replace("languages: [\"pill\"]", "languages: [\"quartz\"]")).unwrap();
        reload_instance(&mut state, "cb-plugin");
        let inst = &state.script_plugins.instances[0];
        assert!(inst.load_error.is_none(), "reload clean: {:?}", inst.load_error);
        assert!(may_match_cb_language_in(&state, "quartz"), "reloaded language active");
        assert!(!may_match_cb_language_in(&state, "pill"), "old renderer removed on reload");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn extended_ui_nodes_render_table_progress_checkbox_input_tabs_and_reply() {
        let root = temp_root("extended-ui");
        let toml_src = "id=\"xu-plugin\"\nname=\"XU\"\nversion=\"1.0.0\"\ncontract=\"1.0\"\n";
        let js = r##"
const plugin = require("@opencode/plugin");
const ui = require("@opencode/ui");
module.exports = plugin.defineWindow((ctx) => {
  let inputVal = "hello";
  let checked = true;
  ctx.AddCodeBlock({
    id: "xu-card",
    languages: ["xcard"],
    render() {
      return ui.col({ pad: 10, gap: 8, w: "full" }, [
        ui.table({
          columns: [{ key: "name", label: "名称", width: 120 }, { key: "count", label: "数量" }],
          rows: [{ name: "alpha", count: 3, reply: "处理 alpha" }, { name: "beta", count: 5 }],
          onRowPress(e) { ctx.GetService("Toast").Info("row", String(e.index)); },
        }),
        ui.progress({ value: 60, max: 100, label: "完成度", tone: "success" }),
        ui.checkbox({ label: "开启选项", checked: checked, onChange(e) { checked = e.checked; } }),
        ui.textInput({ id: "xu-in", label: "输入", placeholder: "提示", value: inputVal, onChange(e) { inputVal = e.value; } }),
        ui.tabs({ tabs: ["全部", "进行中"], active: "全部", onChange() {} }),
        ui.button({ text: "批准方案 A", reply: "批准方案 A，开始执行", variant: "primary" }),
      ]);
    },
  });
});
"##;
        write_plugin(&root, "xu-plugin", toml_src, js);
        let mut state = State::default();
        scan_root(&mut state, &root);
        assert_eq!(state.script_plugins.instances.len(), 1);
        assert!(state.script_plugins.instances[0].load_error.is_none(), "{:?}", state.script_plugins.instances[0].load_error);
        let card = with_code_blocks_scope(&state, Some("s-test"), || {
            render_cb_markdown(true, "xcard", "key-1", "data", false)
        });
        assert!(card.is_some(), "extended ui card rendered");
        crate::plugin_ui_nodes::sync_input_edits(&mut state);
        assert_eq!(state.plugin_inputs.get("xu-in").map(|t| t.text.as_str()), Some("hello"), "textInput initial value synced into State");
        assert!(state.script_plugins.instances[0].error_message().is_none(), "{:?}", state.script_plugins.instances[0].error_message());
        std::fs::remove_dir_all(root).ok();
    }


    #[test]
    fn tool_custom_entry_and_event_hooks_are_bridged_gated_and_rendered() {
        let root = temp_root("m3-hooks");
        let _ = std::fs::remove_dir_all(&root);
        let js = r#"
const plugin = require("@opencode/plugin");
const ui = require("@opencode/ui");
module.exports = plugin.defineWindow(ctx => {
  ctx.AddToolRender({ id: "tr", tools: ["bash"], render(view, props) {
    return ui.text("TOOLCARD:" + props.toolName + ":" + props.output, {});
  } });
  ctx.AddCustomEntry({ id: "ce", customTypes: ["my-card"], render(view, props) {
    return ui.text("CUSTOMCARD:" + props.content, {});
  } });
  ctx.OnEvent({ events: ["tool_call"], handler(e) { if (e.throwOnHook) throw new Error("hook boom"); } });
});
"#;
        write_plugin(&root, "hooktest", "id=\"hooktest\"\nname=\"HookTest\"\nversion=\"1.0.0\"\ncontract=\"1.0\"\nentry=\"init.js\"\n", js);
        let mut state = State::default();
        scan_root(&mut state, &root);
        assert_eq!(state.script_plugins.instances.len(), 1);
        let inst = &state.script_plugins.instances[0];
        assert_eq!(inst.tool_renders.borrow().len(), 1);
        assert_eq!(inst.custom_entry_renders.borrow().len(), 1);
        assert_eq!(inst.event_hooks.borrow().len(), 1);

        let ev_tool = match pi_protocol::record::decode(r#"{"type":"tool_execution_start","toolCallId":"t1","toolName":"bash","args":{"command":"ls"}}"#).unwrap() {
            pi_protocol::record::Record::Event(e) => e,
            _ => panic!("expected event"),
        };
        let ev_msg = match pi_protocol::record::decode(r#"{"type":"message_end","message":{"role":"assistant","content":[]}}"#).unwrap() {
            pi_protocol::record::Record::Event(e) => e,
            _ => panic!("expected event"),
        };
        on_timeline_event(&mut state, &ev_tool);
        assert!(state.script_plugins.instances[0].audit.borrow().is_empty(), "event hook blocked by default permission");
        state.script_plugin_hooks_allowed.insert("hooktest".into());
        state.script_plugin_hooks_loaded = true;
        on_timeline_event(&mut state, &ev_tool);
        on_timeline_event(&mut state, &ev_msg);
        assert_eq!(state.script_plugins.instances[0].audit.borrow().len(), 1, "only subscribed tool_call hook fires");

        let ev_err = match pi_protocol::record::decode(r#"{"type":"tool_execution_start","toolCallId":"t2","toolName":"bash","throwOnHook":true}"#).unwrap() {
            pi_protocol::record::Record::Event(e) => e,
            _ => panic!("expected event"),
        };
        on_timeline_event(&mut state, &ev_err);

        let mut assistant = opencode_kit::model::Assistant { id: "m1".into(), ..opencode_kit::model::Assistant::default() };
        assistant.parts = opencode_kit::model::Parts::from_vec(vec![opencode_kit::model::Part::tool(
            "t1",
            "bash",
            opencode_kit::model::ToolStatus::Completed,
            Vec::new(),
            opencode_kit::model::ToolPayload::new("bash", json!({"command":"ls"}), json!({"output":"file.txt"})),
        )]);
        state.transcript.messages.push(opencode_kit::model::Message::Assistant(assistant));
        assert!(ensure_tool_hook_parts(&mut state));
        assert!(!ensure_tool_hook_parts(&mut state), "second pass is a no-op");
        let fence_code = {
            let opencode_kit::model::Message::Assistant(a) = &state.transcript.messages[0] else { panic!() };
            assert_eq!(a.parts.len(), 2);
            let opencode_kit::model::Part::Text { text } = a.parts.get(1).unwrap() else { panic!() };
            let s = text.to_string();
            s.trim_start_matches("```pi-rune-tool\n").trim_end_matches("\n```").to_owned()
        };
        let rendered = with_code_blocks_scope(&state, None, || {
            render_cb_markdown(false, TOOL_HOOK_LANG, "k", &fence_code, false)
        });
        assert!(rendered.is_some(), "tool.render hook produced native El card");
        // Verify through the real `TimelineHost` seam used by session-view rows.
        let pal = opencode_ui::palette::pal(false);
        assert!(<State as session_view::TimelineHost>::code_block_lang(&state, TOOL_HOOK_LANG));
        let via_host = <State as session_view::TimelineHost>::code_block(
            &state, &pal, TOOL_HOOK_LANG, "host-k", &fence_code, false, 0, text("native"),
        );
        assert!(via_host.is_some(), "TimelineHost::code_block routes tool hook fence to plugin card");

        assert!(has_custom_entry_hook(&state, "my-card"));
        assert!(!has_custom_entry_hook(&state, "other"));
        let ce_md = custom_entry_fence_markdown("my-card", "Hello entry", &Value::Null);
        let ce_code = ce_md.trim_start_matches("```pi-rune-custom-entry\n").trim_end_matches("\n```");
        let ce_el = with_code_blocks_scope(&state, None, || {
            render_cb_markdown(false, CUSTOM_ENTRY_HOOK_LANG, "ck", ce_code, false)
        });
        assert!(ce_el.is_some());
        let other_ce = custom_entry_fence_markdown("other", "x", &Value::Null);
        let other_code = other_ce.trim_start_matches("```pi-rune-custom-entry\n").trim_end_matches("\n```");
        let other_el = with_code_blocks_scope(&state, None, || {
            render_cb_markdown(false, CUSTOM_ENTRY_HOOK_LANG, "ck2", other_code, false)
        });
        assert!(other_el.is_none(), "unregistered customType falls back to native");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn update_review_reconfirms_if_source_changes_then_applies_atomically() {
        let tmp = temp_root("m3-install-review");
        let _ = std::fs::remove_dir_all(&tmp);
        let plugins_root = tmp.join("plugins");
        std::fs::create_dir_all(&plugins_root).unwrap();
        let old_dir = plugins_root.join("my-p");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::write(old_dir.join("plugin.toml"), "id=\"my-p\"\nname=\"MyP\"\nversion=\"1.0.0\"\ncontract=\"1.0\"\nentry=\"init.js\"\n").unwrap();
        std::fs::write(old_dir.join("init.js"), "// v1\nmodule.exports = { render() { return null; } };\n").unwrap();

        let src = tmp.join("candidate");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("plugin.toml"), "id=\"my-p\"\nname=\"MyP\"\nversion=\"2.0.0\"\ncontract=\"1.0\"\nentry=\"init.js\"\ncapabilities=[\"server-write\"]\n").unwrap();
        std::fs::write(src.join("init.js"), "// v2\nmodule.exports = { render() { return null; } };\n").unwrap();

        let mut state = State::default();
        scan_root(&mut state, &plugins_root);
        state.plugin_trust_loaded = true;
        request_install_review_in(&mut state, &plugins_root, &src).unwrap();
        let pending = state.pending_plugin_install.clone().unwrap();
        assert_eq!(pending.review.new_version.as_deref(), Some("2.0.0"));
        assert!(pending.review.requires_reapproval, "added server-write capability triggers reapproval");
        assert_eq!(pending.review.added_capabilities, vec!["server-write".to_owned()]);

        std::fs::write(src.join("extra.js"), "// new module added mid-review\n").unwrap();
        let err1 = apply_pending_plugin_install_in(&mut state, &plugins_root).unwrap_err();
        assert!(err1.contains("changed during review"), "{err1}");
        assert!(state.pending_plugin_install.is_some(), "refreshed review stays pending for second confirm");

        apply_pending_plugin_install_in(&mut state, &plugins_root).unwrap();
        assert!(state.pending_plugin_install.is_none());
        let updated = std::fs::read_to_string(old_dir.join("init.js")).unwrap();
        assert!(updated.contains("v2"));
        assert!(old_dir.join("extra.js").is_file());
        let entries: Vec<_> = std::fs::read_dir(&plugins_root).unwrap().filter_map(Result::ok).collect();
        assert_eq!(entries.len(), 1, "no leftover .bak or .stage folders in plugins root");
        let _ = std::fs::remove_dir_all(&tmp);
    }
    #[test]
    fn m4_manifest_extracts_host_caps_without_breaking_spec_manifest() {
        let src = "id = \"m4p\"\nname = \"M4\"\nversion = \"1\"\ncontract = \"1.0\"\nentry = \"init.js\"\nhost_capabilities = [\"kv\", \"agent-tools\"]\nfs_scope = [\"<project>\"]\n";
        let (m, hc) = parse_manifest_with_host(src).unwrap();
        assert_eq!(m.id, "m4p");
        assert!(hc.declares("kv") && hc.declares("agent-tools"));
        assert_eq!(hc.fs_scope, vec!["<project>"]);
        let (m2, hc2) = parse_manifest_with_host(DEMO_PLUGIN_TOML).unwrap();
        assert!(!m2.id.is_empty() && hc2.capabilities.is_empty());
    }

    #[test]
    fn m4_kv_promise_api_enforces_grant_and_settles_via_completer() {
        let root = temp_root("m4kv");
        let cfg = root.join("cfg");
        fs::create_dir_all(&cfg).unwrap();
        crate::projects::set_config_dir_override(Some(cfg.clone()));

        let caps = crate::script_plugin_perms::HostCaps {
            capabilities: ["kv".to_owned()].into_iter().collect(),
            ..Default::default()
        };
        let shared = crate::script_plugin_m4::M4Shared::new(caps);
        let shared_c = shared.clone();
        let cfg_c = cfg.clone();

        let options = ScriptOptions::new().setup(move |host| {
            let ctx = host.ctx();
            let obj = ctx.new_object(4);
            crate::script_plugin_m4::attach_to_ctx(ctx, obj, &shared_c, "kv-test-p", &cfg_c, false);
            host.register_module("@pi-rune/m4-test", obj);
            Ok(())
        });
        let vm = Script::with_options("m4-kv", Sources::single(r#"
const api = require("@pi-rune/m4-test");
let result = "pending";
module.exports = {
  runDenied() { api.storage.set("k", { n: 42 }).then(() => { result = "unexpected-ok"; }, (e) => { result = "denied"; }); },
  runStore() { api.storage.set("k", { n: 42 }).then(() => api.storage.get("k")).then((v) => { result = "got:" + v.n; }, (e) => { result = "err:" + e; }); },
  read() { return result; }
};
"#), options);
        let mut tx = Tx::default();
        assert!(vm.query("runDenied", []).is_ok());
        for i in 0..50 { vm.poll(1.0 + i as f64 * 0.05, &mut tx); std::thread::sleep(Duration::from_millis(2)); }
        let denied_val = vm.query("read", []).ok().and_then(|d| d.to_json().as_str().map(str::to_owned));
        assert_eq!(denied_val.as_deref(), Some("denied"), "KV denied before user grant: {:?}", denied_val);

        shared.effective_caps.borrow_mut().insert("kv".to_owned());
        vm.query("runStore", []).unwrap();
        let mut got = None;
        for i in 0..200 {
            vm.poll(10.0 + i as f64 * 0.05, &mut tx);
            if let Some(s) = vm.query("read", []).ok().and_then(|d| d.to_json().as_str().map(str::to_owned))
                && s != "denied" && s != "pending"
            {
                got = Some(s);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(got.as_deref(), Some("got:42"), "granted KV Promise roundtrip completed");
        crate::projects::set_config_dir_override(None);
        let _ = fs::remove_dir_all(root);
    }

    fn m4_http_post(addr_url: &str, token: &str, path: &str, body: &str) -> Value {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpStream;
        let host = addr_url.trim_start_matches("http://");
        let mut s = TcpStream::connect(host).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        let req = format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        s.write_all(req.as_bytes()).unwrap();
        let mut r = BufReader::new(s);
        let mut first = String::new();
        r.read_line(&mut first).unwrap();
        let mut clen = 0usize;
        loop {
            let mut l = String::new();
            r.read_line(&mut l).unwrap();
            if l == "\r\n" || l.is_empty() { break; }
            if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") { clen = v.trim().parse().unwrap_or(0); }
        }
        let mut b = vec![0u8; clen];
        r.read_exact(&mut b).unwrap();
        serde_json::from_slice(&b).unwrap_or(Value::Null)
    }

    #[test]
    fn m4_add_tool_and_guard_end_to_end_over_loopback_bridge() {
        let root = temp_root("m4tools");
        let cfg = root.join("cfg");
        fs::create_dir_all(&cfg).unwrap();
        crate::projects::set_config_dir_override(Some(cfg.clone()));

        let toml_src = "id = \"m4tools\"\nname = \"M4Tools\"\nversion = \"1\"\ncontract = \"1.0\"\nentry = \"init.js\"\nhost_capabilities = [\"agent-tools\", \"tool-guard\"]\n";
        let js_src = r#"
module.exports = require("@opencode/plugin").defineWindow((ctx) => {
  ctx.AddTool({
    name: "echo_word",
    label: "Echo Word",
    description: "Echoes a word",
    parameters: { type: "object", properties: { word: { type: "string" } } },
    execute(args) { return { content: [{ type: "text", text: "echo:" + args.word }], details: { via: "m4" } }; }
  });
  ctx.AddTool({
    name: "async_sum",
    label: "Async Sum",
    description: "Async sum",
    parameters: { type: "object", properties: {} },
    async execute(args) { return "sum:" + (args.a + args.b); }
  });
  ctx.OnToolCall({
    tools: ["bash"],
    handler(call) {
      if (String((call.input && call.input.command) || "").indexOf("rm -rf") >= 0) {
        return { block: true, reason: "no-rm-rf", terminate: true };
      }
      return undefined;
    }
  });
  return { render(v) { return null; } };
});
"#;
        let dir = write_plugin(&root, "m4tools", toml_src, js_src);
        let inst = load_instance(&dir, None).expect("m4 plugin loads");
        assert!(inst.load_error.is_none(), "plugin load error: {:?}", inst.load_error);
        assert_eq!(inst.m4.tools.borrow().len(), 2, "two model tools collected");
        assert_eq!(inst.m4.guards.borrow().len(), 1, "one guard collected");

        let mut state = State::default();
        state.pi_waker = None;
        state.plugin_host_perms.granted.insert("m4tools".into(), ["agent-tools".to_owned(), "tool-guard".to_owned()].into_iter().collect());
        state.plugin_host_perms.guards.insert("m4tools".into());
        inst.m4.effective_caps.borrow_mut().insert(crate::script_plugin_perms::CAP_AGENT_TOOLS.to_owned());
        inst.m4.effective_caps.borrow_mut().insert(crate::script_plugin_perms::CAP_TOOL_GUARD.to_owned());
        let ns = crate::script_plugin_m4::plugin_namespace("m4tools");
        state.script_plugins.instances = vec![inst];

        crate::script_plugin_m4::publish_tool_manifest_if_changed(&mut state);
        let manifest = crate::plugin_bridge::current_manifest();
        assert_eq!(manifest.get("guardActive").and_then(Value::as_bool), Some(true));
        assert_eq!(manifest.get("tools").and_then(Value::as_array).map(Vec::len), Some(2), "tools manifest published");

        let (addr, token) = crate::plugin_bridge::launch_info();
        let full_name = format!("{ns}__echo_word");
        let (addr_c, tok_c, fn_c) = (addr.clone(), token.clone(), full_name.clone());
        let client1 = std::thread::spawn(move || {
            m4_http_post(&addr_c, &tok_c, "/bridge/tool-exec", &json!({
                "pluginId": "m4tools", "fullName": fn_c, "args": { "word": "abc" }, "timeoutMs": 5000
            }).to_string())
        });
        let mut tx = Tx::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !client1.is_finished() && Instant::now() < deadline {
            crate::script_plugin_m4::pump_bridge_jobs(&mut state, &mut tx);
            std::thread::sleep(Duration::from_millis(5));
        }
        let r1 = client1.join().unwrap();
        assert_eq!(r1.get("ok").and_then(Value::as_bool), Some(true), "sync tool ok: {r1}");
        assert!(r1["result"]["content"][0]["text"].as_str().unwrap_or("").contains("echo:abc"), "sync tool result: {r1}");

        let full_sum = format!("{ns}__async_sum");
        let (addr_c2, tok_c2, fn_c2) = (addr.clone(), token.clone(), full_sum.clone());
        let client2 = std::thread::spawn(move || {
            m4_http_post(&addr_c2, &tok_c2, "/bridge/tool-exec", &json!({
                "pluginId": "m4tools", "fullName": fn_c2, "args": { "a": 20, "b": 22 }, "timeoutMs": 5000
            }).to_string())
        });
        let deadline2 = Instant::now() + Duration::from_secs(5);
        while !client2.is_finished() && Instant::now() < deadline2 {
            for inst in &state.script_plugins.instances {
                if let Some(sc) = &inst.script { sc.poll(10.0, &mut tx); }
            }
            crate::script_plugin_m4::pump_bridge_jobs(&mut state, &mut tx);
            std::thread::sleep(Duration::from_millis(5));
        }
        let r2 = client2.join().unwrap();
        assert!(r2.to_string().contains("sum:42"), "async Promise tool result: {r2}");

        let (addr_c3, tok_c3) = (addr.clone(), token.clone());
        let client3 = std::thread::spawn(move || {
            m4_http_post(&addr_c3, &tok_c3, "/bridge/tool-guard", &json!({
                "call": { "toolName": "bash", "input": { "command": "rm -rf /tmp/xyz" } }
            }).to_string())
        });
        let deadline3 = Instant::now() + Duration::from_secs(3);
        while !client3.is_finished() && Instant::now() < deadline3 {
            crate::script_plugin_m4::pump_bridge_jobs(&mut state, &mut tx);
            std::thread::sleep(Duration::from_millis(3));
        }
        let g1 = client3.join().unwrap();
        assert_eq!(g1.get("block").and_then(Value::as_bool), Some(true), "guard must block rm -rf: {g1}");
        assert_eq!(g1.get("terminate").and_then(Value::as_bool), Some(true));

        let (addr_c4, tok_c4) = (addr.clone(), token.clone());
        let client4 = std::thread::spawn(move || {
            m4_http_post(&addr_c4, &tok_c4, "/bridge/tool-guard", &json!({
                "call": { "toolName": "bash", "input": { "command": "ls -la" } }
            }).to_string())
        });
        while !client4.is_finished() {
            crate::script_plugin_m4::pump_bridge_jobs(&mut state, &mut tx);
            std::thread::sleep(Duration::from_millis(3));
        }
        assert_ne!(client4.join().unwrap().get("block").and_then(Value::as_bool), Some(true), "safe command allowed");

        state.plugin_host_perms.guards.remove("m4tools");
        let (addr_c5, tok_c5) = (addr, token);
        let client5 = std::thread::spawn(move || {
            m4_http_post(&addr_c5, &tok_c5, "/bridge/tool-guard", &json!({
                "call": { "toolName": "bash", "input": { "command": "rm -rf /tmp/xyz" } }
            }).to_string())
        });
        while !client5.is_finished() {
            crate::script_plugin_m4::pump_bridge_jobs(&mut state, &mut tx);
            std::thread::sleep(Duration::from_millis(3));
        }
        assert_ne!(client5.join().unwrap().get("block").and_then(Value::as_bool), Some(true), "guard OFF must not intercept");

        crate::projects::set_config_dir_override(None);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn m4_plain_commonjs_module_top_level_require_registers_tools() {
        let root = temp_root("m4cjs");
        let cfg = root.join("cfg");
        fs::create_dir_all(&cfg).unwrap();
        crate::projects::set_config_dir_override(Some(cfg.clone()));
        let toml_src = "id = \"plain-m4\"\nname = \"PlainM4\"\nversion = \"1\"\ncontract = \"1.0\"\nentry = \"init.js\"\nhost_capabilities = [\"agent-tools\"]\n";
        let js_src = r#"
const m4 = require("@pi-rune/m4");
m4.AddTool({ name: "plain_tool", description: "top-level tool", parameters: { type: "object", properties: {} }, execute() { return "ok"; } });
module.exports = { render(v) { return null; } };
"#;
        let dir = write_plugin(&root, "plain-m4", toml_src, js_src);
        let inst = load_instance(&dir, None).expect("plain m4 plugin loads");
        assert!(inst.load_error.is_none(), "plain module load error: {:?}", inst.load_error);
        assert_eq!(inst.m4.tools.borrow().len(), 1, "top-level require('@pi-rune/m4').AddTool collected via module bridge");
        assert!(!inst.m4.tools.borrow()[0].from_ctx, "tagged as module-top-level registration");
        crate::projects::set_config_dir_override(None);
        let _ = fs::remove_dir_all(root);
    }
}
