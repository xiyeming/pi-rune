//! M4-A bridge for PsychoScript plugins: host data Promise APIs (`ctx.storage/fs/net/host/ui`),
//! model tool registration (`ctx.AddTool`) and tool-call guards (`ctx.OnToolCall`).
//!
//! Thread & engine contract:
//! - VMs and `JsFn` are `Rc` (`!Send`) and run ONLY on the UI thread.
//! - Async data APIs use `HostCtx::async_fn`: permission & scope checks run synchronously on the UI
//!   thread before returning the Promise; actual disk/network/KV work runs on background worker
//!   threads and settles via `Completer` (`Send`) on the next `script.poll`.
//! - Tool executions cross the local loopback bridge (`plugin_bridge`) as jobs drained by the UI
//!   thread; we call JS `__m4RunTool(callId, execFn, payloadJson)` which wraps sync/async returns in
//!   `Promise.resolve(...).then(...)` and reports back through native global `__m4ToolComplete`.
//! - `OnToolCall` handlers run synchronously on the UI thread (`call_fn_val`) with VM time limits.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use rune::{El, Tx, col, el, row, text};
use rune_psychoscript::{Completer, Data, HostCtx, JsFn, Script, Val};
use serde_json::{Value, json};

use crate::plugin_bridge;
use crate::state::State;
use crate::script_plugin_perms::{
    CAP_AGENT_TOOLS, CAP_DIALOG, CAP_FS_READ, CAP_FS_WRITE, CAP_KV, CAP_NET, CAP_STATE_READ, CAP_TOOL_GUARD,
    HostCaps, check_fetch_url, resolve_scoped_path,
};

const MAX_TEXT_BYTES: usize = 512 * 1024;
const MAX_KV_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_KV_VALUE_BYTES: usize = 256 * 1024;
const MAX_FETCH_BODY: usize = 2 * 1024 * 1024;
const MAX_AUDIT: usize = 100;

#[derive(Clone)]
pub struct M4Shared {
    pub host_caps: HostCaps,
    pub effective_caps: Rc<RefCell<BTreeSet<String>>>,
    pub project_root: Rc<RefCell<PathBuf>>,
    pub tools: Rc<RefCell<Vec<M4ToolReg>>>,
    pub guards: Rc<RefCell<Vec<M4GuardReg>>>,
}

impl M4Shared {
    pub fn new(host_caps: HostCaps) -> Self {
        Self {
            host_caps,
            effective_caps: Rc::new(RefCell::new(BTreeSet::new())),
            project_root: Rc::new(RefCell::new(PathBuf::new())),
            tools: Rc::new(RefCell::new(Vec::new())),
            guards: Rc::new(RefCell::new(Vec::new())),
        }
    }
}

pub struct M4ToolReg {
    pub local_name: String,
    pub full_name: String,
    pub label: String,
    pub description: String,
    pub parameters: Value,
    pub timeout_ms: u64,
    pub handler: JsFn,
    pub from_ctx: bool,
}

pub struct M4GuardReg {
    pub tools: Vec<String>,
    pub fail_closed: bool,
    pub handler: JsFn,
    pub from_ctx: bool,
}


fn json_str_val(ctx: &mut HostCtx<'_>, v: &Value) -> Val {
    Data::from_json(v).to_val(ctx)
}

fn val_to_json(ctx: &HostCtx<'_>, v: Val) -> Value {
    Data::from_val(ctx, v).to_json()
}

fn complete_json(comp: Completer, value: &Value) {
    comp.complete(Data::from_json(value));
}

fn has_cap(caps: &Rc<RefCell<BTreeSet<String>>>, cap: &str) -> bool {
    caps.borrow().contains(cap)
}

// ---------------------------------------------------------------------------
// Background IO worker pools (4 IO threads + 1 serial KV thread)
// ---------------------------------------------------------------------------

type IoBoxJob = Box<dyn FnOnce() + Send + 'static>;

fn io_pool() -> &'static mpsc::Sender<IoBoxJob> {
    static POOL: OnceLock<mpsc::Sender<IoBoxJob>> = OnceLock::new();
    POOL.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<IoBoxJob>();
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..4 {
            let r = rx.clone();
            std::thread::Builder::new().name(format!("plugin-io-{i}")).stack_size(512 * 1024).spawn(move || {
                loop {
                    let job = { r.lock().ok().and_then(|rx| rx.recv().ok()) };
                    match job {
                        Some(j) => j(),
                        None => break,
                    }
                }
            }).ok();
        }
        tx
    })
}

fn kv_worker() -> &'static mpsc::Sender<IoBoxJob> {
    static KV: OnceLock<mpsc::Sender<IoBoxJob>> = OnceLock::new();
    KV.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<IoBoxJob>();
        std::thread::Builder::new().name("plugin-kv".into()).stack_size(512 * 1024).spawn(move || {
            while let Ok(job) = rx.recv() {
                job();
            }
        }).ok();
        tx
    })
}

fn post_io(tx: &mpsc::Sender<IoBoxJob>, job: impl FnOnce() + Send + 'static) {
    tx.send(Box::new(job)).ok();
}

fn atomic_write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Plugin dialog queue (confirm / select / input) driven by `ui.*` Promise calls
// ---------------------------------------------------------------------------

struct DialogItem {
    kind: &'static str, // "confirm" | "select" | "input"
    title: String,
    message: String,
    options: Vec<String>,
    placeholder: String,
    completer: Option<Completer>,
}

fn dialog_queue() -> &'static Mutex<std::collections::VecDeque<DialogItem>> {
    static Q: OnceLock<Mutex<std::collections::VecDeque<DialogItem>>> = OnceLock::new();
    Q.get_or_init(|| Mutex::new(std::collections::VecDeque::new()))
}

fn settle_front_dialog(input_text: &str, decision: Option<usize>, accepted: bool) -> bool {
    let Ok(mut q) = dialog_queue().lock() else { return false };
    let Some(mut item) = q.pop_front() else { return false };
    if let Some(comp) = item.completer.take() {
        match item.kind {
            "confirm" => comp.complete(Data::Bool(accepted)),
            "select" => {
                if accepted
                    && let Some(idx) = decision
                    && let Some(opt) = item.options.get(idx)
                {
                    comp.complete(Data::String(opt.clone()));
                    return true;
                }
                comp.complete(Data::Nil);
            }
            _ => {
                if accepted { comp.complete(Data::String(input_text.to_owned())) } else { comp.complete(Data::Nil) }
            }
        }
    }
    true
}

pub fn plugin_dialog_active() -> bool {
    dialog_queue().lock().map(|q| !q.is_empty()).unwrap_or(false)
}

pub fn on_plugin_dialog_key(state: &mut crate::state::State, key: rune::Key, tx: &mut Tx) -> bool {
    let kind = dialog_queue().lock().ok().and_then(|q| q.front().map(|i| i.kind)).unwrap_or("none");
    match key {
        rune::Key::Escape => {
            settle_front_dialog("", None, false);
            state.plugin_dialog_input = rune::TextEdit::default();
            state.touch_chrome();
            true
        }
        rune::Key::Enter if kind == "input" || kind == "confirm" => {
            let txt = state.plugin_dialog_input.text.clone();
            settle_front_dialog(&txt, None, true);
            state.plugin_dialog_input = rune::TextEdit::default();
            state.touch_chrome();
            tx.instant();
            true
        }
        _ => false,
    }
}

pub fn plugin_dialog_layer(state: &State, p: &opencode_ui::palette::Pal) -> Option<El> {
    let (kind, title, message, options, placeholder) = {
        let q = dialog_queue().lock().ok()?;
        let d = q.front()?;
        (d.kind, d.title.clone(), d.message.clone(), d.options.clone(), d.placeholder.clone())
    };
    let body_text = if message.is_empty() { title.clone() } else { message };
    let mut card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::List)
        .key("m4-dialog-card")
        .w(440.0)
        .hit()
        .border(1.0, p.border)
        .border_layout()
        .clip_rounded(12.0)
        .child(
            row()
                .w_full()
                .px(16.0)
                .pt(14.0)
                .pb(10.0)
                .child(text(title).font(opencode_ui::style::UI_MED).color(p.text).wrap()),
        )
        .child(el().w_full().h(1.0).fill(p.border))
        .child(
            col()
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(10.0)
                .child(text(body_text).font(opencode_ui::style::UI).color(p.muted).wrap()),
        );

    if kind == "select" {
        let mut list = col().w_full().px(16.0).pb(14.0).gap(5.0).max_h(260.0).scroll(rune::ScrollSpec { stick_bottom: false });
        for (i, opt) in options.iter().enumerate() {
            list = list.child(
                row()
                    .w_full()
                    .h(32.0)
                    .px(10.0)
                    .radius(6.0)
                    .fill(p.layer2)
                    .hover(p.hover)
                    .hit()
                    .center_y()
                    .on_press(move |s: &mut crate::state::State, _tx: &mut Tx| {
                        settle_front_dialog("", Some(i), true);
                        s.touch_chrome();
                    })
                    .child(text(opt.clone()).font(opencode_ui::style::UI).color(p.text)),
            );
        }
        card = card.child(list);
    } else {
        let mut row_buttons = row().w_full().px(16.0).pb(14.0).gap(8.0).justify_end();
        if kind == "input" {
            card = card.child(
                row().w_full().px(16.0).pb(10.0).child(
                    opencode_ui::style::field(&state.plugin_dialog_input, opencode_ui::widgets::BODY)
                        .w_full()
                        .color(p.text)
                        .caret(p.text, p.selection)
                        .placeholder(placeholder, p.faint)
                        .on_edit(|s: &mut crate::state::State| &mut s.plugin_dialog_input),
                ),
            );
        }
        row_buttons = row_buttons.child(
            opencode_ui::widgets::button(crate::i18n::t("Cancel"), rune_kit::ButtonVariant::Ghost)
                .on_press(|s: &mut crate::state::State, _tx: &mut Tx| {
                    settle_front_dialog("", None, false);
                    s.plugin_dialog_input = rune::TextEdit::default();
                    s.touch_chrome();
                })
                .build(&opencode_ui::palette::kit(p)),
        );
        row_buttons = row_buttons.child(
            opencode_ui::widgets::button(crate::i18n::t("OK"), rune_kit::ButtonVariant::Contrast)
                .on_press(|s: &mut crate::state::State, _tx: &mut Tx| {
                    let txt = s.plugin_dialog_input.text.clone();
                    settle_front_dialog(&txt, None, true);
                    s.plugin_dialog_input = rune::TextEdit::default();
                    s.touch_chrome();
                })
                .build(&opencode_ui::palette::kit(p)),
        );
        card = card.child(row_buttons);
    }

    Some(
        col()
            .key("m4-dialog-backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(rune::Color::BLACK.alpha(0.30))
            .justify_center()
            .items_center()
            .child(card),
    )
}

// ---------------------------------------------------------------------------
// `ctx` / `@pi-rune/m4` attachment
// ---------------------------------------------------------------------------

fn pending_tool_senders() -> &'static Mutex<BTreeMap<u64, mpsc::Sender<Value>>> {
    static M: OnceLock<Mutex<BTreeMap<u64, mpsc::Sender<Value>>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn complete_tool_from_vm(id: u64, ok: bool, payload: &str) {
    let sender = pending_tool_senders().lock().ok().and_then(|mut m| m.remove(&id));
    if let Some(tx) = sender {
        if ok {
            let parsed: Value = serde_json::from_str(payload).unwrap_or_else(|_| Value::String(payload.to_owned()));
            tx.send(json!({ "ok": true, "result": parsed })).ok();
        } else {
            tx.send(json!({ "ok": false, "error": payload.chars().take(1000).collect::<String>() })).ok();
        }
    }
}

pub fn plugin_namespace(plugin_id: &str) -> String {
    let mut out: String = plugin_id
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    while out.starts_with('_') {
        out.remove(0);
    }
    if out.is_empty() || out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out = format!("p_{out}");
    }
    out.chars().take(24).collect()
}

pub fn attach_to_ctx(
    ctx: &mut HostCtx<'_>,
    bridge: Val,
    shared: &M4Shared,
    plugin_id: &str,
    config_dir: &Path,
    from_ctx: bool,
) {

    // --- ctx.storage (kv) ---
    let storage = ctx.new_object(4);
    {
        let caps = shared.effective_caps.clone();
        let kv_dir = config_dir.join("plugins-data").join(plugin_id);
        let get_fn = ctx.async_fn("storage.get", move |c, args, comp| {
            if !has_cap(&caps, CAP_KV) {
                comp.reject("permission denied: enable `kv` capability for this plugin in Settings");
                return Ok(());
            }
            let key = c.as_str(args.get(0)).unwrap_or_default();
            if key.is_empty() || key.len() > 200 {
                comp.reject("invalid storage key");
                return Ok(());
            }
            let path = kv_dir.join("kv.json");
            post_io(kv_worker(), move || {
                let map = read_kv_map(&path);
                complete_json(comp, map.get(&key).unwrap_or(&Value::Null));
            });
            Ok(())
        });
        bridge_set_local(ctx, storage, "get", get_fn);

        let caps_w = shared.effective_caps.clone();
        let kv_dir_w = config_dir.join("plugins-data").join(plugin_id);
        let set_fn = ctx.async_fn("storage.set", move |c, args, comp| {
            if !has_cap(&caps_w, CAP_KV) {
                comp.reject("permission denied: kv capability not enabled");
                return Ok(());
            }
            let key = c.as_str(args.get(0)).unwrap_or_default();
            if key.is_empty() || key.len() > 200 {
                comp.reject("invalid storage key");
                return Ok(());
            }
            let val = val_to_json(c, args.get(1));
            if serde_json::to_string(&val).map(|s| s.len()).unwrap_or(usize::MAX) > MAX_KV_VALUE_BYTES {
                comp.reject("storage value exceeds 256 KiB limit");
                return Ok(());
            }
            let path = kv_dir_w.join("kv.json");
            post_io(kv_worker(), move || {
                let mut map = read_kv_map(&path);
                map.insert(key, val);
                if let Ok(txt) = serde_json::to_string(&map) {
                    if txt.len() > MAX_KV_FILE_BYTES {
                        comp.reject("plugin KV store exceeds 4 MiB limit");
                        return;
                    }
                    match atomic_write_private(&path, txt.as_bytes()) {
                        Ok(()) => comp.complete(Data::Bool(true)),
                        Err(e) => comp.reject(e),
                    }
                }
            });
            Ok(())
        });
        bridge_set_local(ctx, storage, "set", set_fn);

        let caps_d = shared.effective_caps.clone();
        let kv_dir_d = config_dir.join("plugins-data").join(plugin_id);
        let del_fn = ctx.async_fn("storage.delete", move |c, args, comp| {
            if !has_cap(&caps_d, CAP_KV) {
                comp.reject("permission denied: kv capability not enabled");
                return Ok(());
            }
            let key = c.as_str(args.get(0)).unwrap_or_default();
            let path = kv_dir_d.join("kv.json");
            post_io(kv_worker(), move || {
                let mut map = read_kv_map(&path);
                map.remove(&key);
                if let Ok(txt) = serde_json::to_string(&map) {
                    let _ = atomic_write_private(&path, txt.as_bytes());
                }
                comp.complete(Data::Bool(true));
            });
            Ok(())
        });
        bridge_set_local(ctx, storage, "delete", del_fn);
    }
    bridge_set_local(ctx, bridge, "storage", storage);

    // --- ctx.fs ---
    let fs_obj = ctx.new_object(6);
    {
        let caps_r = shared.effective_caps.clone();
        let scopes_r = shared.host_caps.fs_scope.clone();
        let root_r = shared.project_root.clone();
        let read_fn = ctx.async_fn("fs.read", move |c, args, comp| {
            if !has_cap(&caps_r, CAP_FS_READ) {
                comp.reject("permission denied: enable `fs-read` capability");
                return Ok(());
            }
            let raw = c.as_str(args.get(0)).unwrap_or_default();
            let root = root_r.borrow().clone();
            let path = match resolve_scoped_path(&raw, &root, &scopes_r) {
                Ok(p) => p,
                Err(e) => { comp.reject(e); return Ok(()); }
            };
            post_io(io_pool(), move || {
                match std::fs::metadata(&path) {
                    Ok(m) if m.len() > MAX_TEXT_BYTES as u64 => comp.reject("file exceeds 512 KiB read limit"),
                    Err(e) => comp.reject(format!("read failed: {e}")),
                    _ => match std::fs::read(&path) {
                        Ok(bytes) => match String::from_utf8(bytes) {
                            Ok(content) => complete_json(comp, &json!({ "content": content, "truncated": false })),
                            Err(_) => comp.reject("file is not valid UTF-8 text"),
                        },
                        Err(e) => comp.reject(format!("read failed: {e}")),
                    },
                }
            });
            Ok(())
        });
        bridge_set_local(ctx, fs_obj, "read", read_fn);

        let caps_l = shared.effective_caps.clone();
        let scopes_l = shared.host_caps.fs_scope.clone();
        let root_l = shared.project_root.clone();
        let list_fn = ctx.async_fn("fs.list", move |c, args, comp| {
            if !has_cap(&caps_l, CAP_FS_READ) {
                comp.reject("permission denied: `fs-read` not enabled");
                return Ok(());
            }
            let raw = c.as_str(args.get(0)).unwrap_or_default();
            let root = root_l.borrow().clone();
            let path = match resolve_scoped_path(&raw, &root, &scopes_l) {
                Ok(p) => p,
                Err(e) => { comp.reject(e); return Ok(()); }
            };
            post_io(io_pool(), move || {
                let entries: Vec<Value> = match std::fs::read_dir(&path) {
                    Ok(rd) => rd.filter_map(Result::ok).take(2000).map(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        let kind = e.file_type().map(|ft| if ft.is_dir() { "dir" } else { "file" }).unwrap_or("file");
                        let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                        json!({ "name": name, "kind": kind, "size": size })
                    }).collect(),
                    Err(_) => Vec::new(),
                };
                complete_json(comp, &Value::Array(entries));
            });
            Ok(())
        });
        bridge_set_local(ctx, fs_obj, "list", list_fn);

        let caps_e = shared.effective_caps.clone();
        let scopes_e = shared.host_caps.fs_scope.clone();
        let root_e = shared.project_root.clone();
        let exists_fn = ctx.async_fn("fs.exists", move |c, args, comp| {
            if !has_cap(&caps_e, CAP_FS_READ) {
                comp.reject("permission denied: `fs-read` not enabled");
                return Ok(());
            }
            let raw = c.as_str(args.get(0)).unwrap_or_default();
            let root = root_e.borrow().clone();
            // For exists(), non-existent files are fine; verify scope by lexical resolve after canonicalizing parent.
            let p = resolve_scoped_path_allow_missing(&raw, &root, &scopes_e);
            match p {
                Ok(p) => {
                    post_io(io_pool(), move || comp.complete(Data::Bool(p.exists())));
                    Ok(())
                }
                Err(e) => { comp.reject(e); Ok(()) }
            }
        });
        bridge_set_local(ctx, fs_obj, "exists", exists_fn);

        let caps_w = shared.effective_caps.clone();
        let scopes_w = shared.host_caps.fs_write_scope.clone();
        let root_w = shared.project_root.clone();
        let write_fn = ctx.async_fn("fs.write", move |c, args, comp| {
            if !has_cap(&caps_w, CAP_FS_WRITE) {
                comp.reject("permission denied: enable `fs-write` capability");
                return Ok(());
            }
            let raw = c.as_str(args.get(0)).unwrap_or_default();
            let content = c.as_str(args.get(1)).unwrap_or_default();
            if content.len() > MAX_TEXT_BYTES {
                comp.reject("write content exceeds 512 KiB limit");
                return Ok(());
            }
            let root = root_w.borrow().clone();
            let path = match resolve_scoped_path(&raw, &root, &scopes_w) {
                Ok(p) => p,
                Err(e) => { comp.reject(e); return Ok(()); }
            };
            post_io(io_pool(), move || match atomic_write_private(&path, content.as_bytes()) {
                Ok(()) => comp.complete(Data::Bool(true)),
                Err(e) => comp.reject(e),
            });
            Ok(())
        });
        bridge_set_local(ctx, fs_obj, "write", write_fn);
    }
    bridge_set_local(ctx, bridge, "fs", fs_obj);

    // --- ctx.net.fetch ---
    {
        let net_obj = ctx.new_object(2);
        let caps = shared.effective_caps.clone();
        let hosts = shared.host_caps.net_hosts.clone();
        let fetch_fn = ctx.async_fn("net.fetch", move |c, args, comp| {
            if !has_cap(&caps, CAP_NET) {
                comp.reject("permission denied: enable `net` capability");
                return Ok(());
            }
            let spec = val_to_json(c, args.get(0));
            let url_raw = spec.get("url").and_then(Value::as_str).unwrap_or("");
            if let Err(e) = check_fetch_url(url_raw, &hosts) {
                comp.reject(e);
                return Ok(());
            }
            let (scheme, _, _, origin_base) = check_fetch_url(url_raw, &hosts).unwrap_or_default();
            let rest_start = url_raw.find("://").map(|i| i + 3).unwrap_or(0);
            let after_scheme = &url_raw[rest_start..];
            let path_start = after_scheme.find(['/', '?']).unwrap_or(after_scheme.len());
            let path_part = &after_scheme[path_start..];
            let full_url = format!("{origin_base}{path_part}");
            let _ = scheme;
            let method = spec.get("method").and_then(Value::as_str).unwrap_or("GET").to_ascii_uppercase();
            if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
                comp.reject("HTTP method not allowed (use GET/POST/PUT/PATCH/DELETE)");
                return Ok(());
            }
            let timeout_ms = spec.get("timeoutMs").and_then(Value::as_u64).unwrap_or(15_000).clamp(1_000, 15_000);
            let body = spec.get("body").and_then(Value::as_str).unwrap_or("").to_owned();
            if body.len() > 256 * 1024 {
                comp.reject("request body exceeds 256 KiB");
                return Ok(());
            }
            let mut headers: Vec<(String, String)> = Vec::new();
            if let Some(hm) = spec.get("headers").and_then(Value::as_object) {
                for (k, v) in hm.iter().take(32) {
                    let kl = k.to_ascii_lowercase();
                    if kl == "host" || kl == "content-length" || kl == "connection" || kl == "authorization" {
                        continue; // do not allow forged Host/auth smuggling
                    }
                    if let Some(vs) = v.as_str() && k.len() < 128 && vs.len() < 2048 {
                        headers.push((k.clone(), vs.to_owned()));
                    }
                }
            }
            post_io(io_pool(), move || {
                let cfg = ureq::Agent::config_builder()
                    .timeout_global(Some(Duration::from_millis(timeout_ms)))
                    .max_redirects(0)
                    .http_status_as_error(false)
                    .build();
                let agent = cfg.new_agent();
                let res = match method.as_str() {
                    "GET" => { let mut rb = agent.get(&full_url); for (k, v) in &headers { rb = rb.header(k.as_str(), v.as_str()); } rb.call() },
                    "POST" => { let mut rb = agent.post(&full_url); for (k, v) in &headers { rb = rb.header(k.as_str(), v.as_str()); } rb.send(body.as_str()) },
                    "PUT" => { let mut rb = agent.put(&full_url); for (k, v) in &headers { rb = rb.header(k.as_str(), v.as_str()); } rb.send(body.as_str()) },
                    "PATCH" => { let mut rb = agent.patch(&full_url); for (k, v) in &headers { rb = rb.header(k.as_str(), v.as_str()); } rb.send(body.as_str()) },
                    _ => { let mut rb = agent.delete(&full_url); for (k, v) in &headers { rb = rb.header(k.as_str(), v.as_str()); } rb.call() },
                };
                match res {
                    Ok(mut resp) => {
                        let status = resp.status().as_u16();
                        let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
                        match resp.body_mut().read_to_vec() {
                            Ok(bytes) => {
                                let truncated = bytes.len() > MAX_FETCH_BODY;
                                let slice = if truncated { &bytes[..MAX_FETCH_BODY] } else { &bytes[..] };
                                let text = String::from_utf8_lossy(slice).into_owned();
                                complete_json(comp, &json!({
                                    "status": status,
                                    "contentType": ct,
                                    "body": text,
                                    "truncated": truncated,
                                }));
                            }
                            Err(e) => comp.reject(format!("fetch body read failed: {e}")),
                        }
                    }
                    Err(e) => comp.reject(format!("fetch failed: {e}")),
                }
            });
            Ok(())
        });
        bridge_set_local(ctx, net_obj, "fetch", fetch_fn);
        bridge_set_local(ctx, bridge, "net", net_obj);
    }

    // --- ctx.host.getState ---
    {
        let host_obj = ctx.new_object(2);
        let caps = shared.effective_caps.clone();
        let snapshot = host_snapshot_ref();
        let gs = ctx.new_local_fn("host.getState", move |c, _args| {
            if !has_cap(&caps, CAP_STATE_READ) {
                let err = c.error("permission denied: enable `state-read` capability");
                return Err(err);
            }
            let snap = snapshot.lock().map(|s| s.clone()).unwrap_or_else(|_| json!({}));
            Ok(json_str_val(c, &snap))
        });
        bridge_set_local(ctx, host_obj, "getState", gs);
        bridge_set_local(ctx, bridge, "host", host_obj);
    }

    // --- ctx.ui.confirm / select / input ---
    {
        let ui_obj = ctx.new_object(4);
        let caps_c = shared.effective_caps.clone();
        let conf_fn = ctx.async_fn("ui.confirm", move |c, args, comp| {
            if !has_cap(&caps_c, CAP_DIALOG) {
                comp.reject("permission denied: enable `dialog` capability");
                return Ok(());
            }
            let spec = val_to_json(c, args.get(0));
            let title = spec.get("title").and_then(Value::as_str).unwrap_or("Confirm").chars().take(200).collect();
            let message = spec.get("message").and_then(Value::as_str).unwrap_or("").chars().take(2000).collect();
            if let Ok(mut q) = dialog_queue().lock() {
                if q.len() < 16 {
                    q.push_back(DialogItem { kind: "confirm", title, message, options: Vec::new(), placeholder: String::new(), completer: Some(comp) });
                } else {
                    comp.reject("dialog queue full");
                }
            }
            Ok(())
        });
        bridge_set_local(ctx, ui_obj, "confirm", conf_fn);

        let caps_s = shared.effective_caps.clone();
        let sel_fn = ctx.async_fn("ui.select", move |c, args, comp| {
            if !has_cap(&caps_s, CAP_DIALOG) {
                comp.reject("permission denied: enable `dialog` capability");
                return Ok(());
            }
            let spec = val_to_json(c, args.get(0));
            let title = spec.get("title").and_then(Value::as_str).unwrap_or("Select").chars().take(200).collect();
            let options: Vec<String> = spec.get("options").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).take(100).collect()).unwrap_or_default();
            if options.is_empty() {
                comp.complete(Data::Nil);
                return Ok(());
            }
            if let Ok(mut q) = dialog_queue().lock() {
                if q.len() < 16 {
                    q.push_back(DialogItem { kind: "select", title, message: String::new(), options, placeholder: String::new(), completer: Some(comp) });
                } else {
                    comp.reject("dialog queue full");
                }
            }
            Ok(())
        });
        bridge_set_local(ctx, ui_obj, "select", sel_fn);

        let caps_i = shared.effective_caps.clone();
        let in_fn = ctx.async_fn("ui.input", move |c, args, comp| {
            if !has_cap(&caps_i, CAP_DIALOG) {
                comp.reject("permission denied: enable `dialog` capability");
                return Ok(());
            }
            let spec = val_to_json(c, args.get(0));
            let title = spec.get("title").and_then(Value::as_str).unwrap_or("Input").chars().take(200).collect();
            let placeholder = spec.get("placeholder").and_then(Value::as_str).unwrap_or("").chars().take(200).collect();
            if let Ok(mut q) = dialog_queue().lock() {
                if q.len() < 16 {
                    q.push_back(DialogItem { kind: "input", title, message: String::new(), options: Vec::new(), placeholder, completer: Some(comp) });
                } else {
                    comp.reject("dialog queue full");
                }
            }
            Ok(())
        });
        bridge_set_local(ctx, ui_obj, "input", in_fn);
        bridge_set_local(ctx, bridge, "ui", ui_obj);
    }

    // --- ctx.AddTool (collected at load; published only when authorised) ---
    {
        let tools = shared.tools.clone();
        let pid = plugin_id.to_owned();
        let ns = plugin_namespace(plugin_id);
        let add_tool = ctx.new_local_fn("AddTool", move |c, args| {
            let spec = val_to_json(c, args.get(0));
            let local_name = spec.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
            if !is_valid_tool_name(&local_name) {
                return Err(c.type_error("AddTool: `name` must match [a-z][a-z0-9_]{1,48}"));
            }
            let handler_val = c.obj_get_str(args.get(0), "execute").filter(|v| c.is_fn(*v));
            let Some(hval) = handler_val else {
                return Err(c.type_error("AddTool: `execute` must be a function"));
            };
            let Some(handler) = JsFn::pin(c, hval) else {
                return Err(c.type_error("AddTool: cannot pin execute handler"));
            };
            let full_name = format!("{ns}__{local_name}");
            let label = spec.get("label").and_then(Value::as_str).unwrap_or(&local_name).chars().take(80).collect::<String>();
            let desc = format!("[plugin {pid}] {}", spec.get("description").and_then(Value::as_str).unwrap_or("").chars().take(2000).collect::<String>());
            let mut parameters = spec.get("parameters").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            if !parameters.is_object() {
                parameters = json!({ "type": "object", "properties": {} });
            }
            let timeout_ms = spec.get("timeoutMs").and_then(Value::as_u64).unwrap_or(30_000).clamp(5_000, 120_000);
            let mut list = tools.borrow_mut();
            list.retain(|t| t.full_name != full_name);
            if list.len() < 64 {
                list.push(M4ToolReg { local_name, full_name, label, description: desc, parameters, timeout_ms, handler, from_ctx });
            }
            Ok(Val::num(1.0))
        });
        bridge_set_local(ctx, bridge, "AddTool", add_tool);
    }

    // --- ctx.OnToolCall (guard; requires tool-guard cap + Guard switch ON at dispatch time) ---
    {
        let guards = shared.guards.clone();
        let on_guard = ctx.new_local_fn("OnToolCall", move |c, args| {
            let spec = val_to_json(c, args.get(0));
            let tools = match spec.get("tools") {
                Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_owned).take(64).collect(),
                Some(Value::String(s)) if !s.is_empty() => vec![s.clone()],
                _ => Vec::new(),
            };
            let fail_closed = spec.get("failClosed").and_then(Value::as_bool).unwrap_or(false);
            let handler_val = c.obj_get_str(args.get(0), "handler");
            let Some(hval) = handler_val.filter(|v| c.is_fn(*v)) else {
                return Err(c.type_error("OnToolCall: `handler` must be a function"));
            };
            let Some(handler) = JsFn::pin(c, hval) else {
                return Err(c.type_error("OnToolCall: cannot pin handler"));
            };
            let mut list = guards.borrow_mut();
            if list.len() < 32 {
                list.push(M4GuardReg { tools, fail_closed, handler, from_ctx });
            }
            Ok(Val::num(1.0))
        });
        bridge_set_local(ctx, bridge, "OnToolCall", on_guard);
    }
}


fn bridge_set_local(ctx: &mut HostCtx<'_>, obj: Val, key: &str, val: Val) {
    ctx.obj_set_str(obj, key, val);
}

fn read_kv_map(path: &Path) -> BTreeMap<String, Value> {
    std::fs::read(path).ok()
        .and_then(|b| serde_json::from_slice::<BTreeMap<String, Value>>(&b).ok())
        .unwrap_or_default()
}

fn resolve_scoped_path_allow_missing(raw: &str, root: &Path, scopes: &[String]) -> Result<PathBuf, String> {
    resolve_scoped_path(raw, root, scopes)
}

fn is_valid_tool_name(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else { return false };
    first.is_ascii_lowercase() && s.len() >= 2 && s.len() <= 48 && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn host_snapshot_ref() -> &'static Mutex<Value> {
    static S: OnceLock<Mutex<Value>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(json!({})))
}

// ---------------------------------------------------------------------------
// Main-thread bridge job pump, guard merging & manifest publishing
// ---------------------------------------------------------------------------

pub fn sync_host_state_snapshot(state: &State) {
    let model = state.current_model.as_ref().map(|m| json!({ "id": m.id, "provider": m.provider })).unwrap_or(Value::Null);
    let snap = json!({
        "projectPath": state.cwd,
        "sessionId": state.session_id,
        "sessionTitle": state.identity.session_name,
        "model": model,
        "thinkingLevel": state.identity.thinking,
        "streaming": state.streaming,
        "originLabel": state.session_origin.badge_label(),
    });
    if let Ok(mut s) = host_snapshot_ref().lock() {
        *s = snap;
    }
}

fn last_published_ref() -> &'static Mutex<String> {
    static L: OnceLock<Mutex<String>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(String::new()))
}

pub fn publish_tool_manifest_if_changed(state: &mut State) {
    let mut tools_json = Vec::new();
    let mut guard_active = false;
    let mut fail_closed_any = false;
    for inst in &state.script_plugins.instances {
        if inst.load_error.is_some() {
            continue;
        }
        let caps = inst.m4.effective_caps.borrow();
        let plugin_guard_on = state.plugin_host_perms.guards.contains(&inst.id);
        if caps.contains(CAP_AGENT_TOOLS) {
            for t in inst.m4.tools.borrow().iter() {
                tools_json.push(json!({
                    "fullName": t.full_name,
                    "pluginId": inst.id,
                    "localName": t.local_name,
                    "name": t.full_name,
                    "label": t.label,
                    "description": t.description,
                    "parameters": t.parameters,
                    "timeoutMs": t.timeout_ms,
                }));
            }
        }
        if caps.contains(CAP_TOOL_GUARD) && plugin_guard_on {
            let regs = inst.m4.guards.borrow();
            if !regs.is_empty() {
                guard_active = true;
                if regs.iter().any(|r| r.fail_closed) {
                    fail_closed_any = true;
                }
            }
        }
    }
    let prev = plugin_bridge::current_manifest();
    let prev_epoch = prev.get("epoch").and_then(Value::as_u64).unwrap_or(1);
    let prev_body = prev.get("tools").map(|t| t.to_string()).unwrap_or_default();
    let cur_body: String = Value::Array(tools_json.clone()).to_string();
    let prev_flags = (prev.get("guardActive").and_then(Value::as_bool), prev.get("failClosedOnError").and_then(Value::as_bool));
    let mut epoch = prev_epoch;
    if prev_body != cur_body || prev_flags != (Some(guard_active), Some(fail_closed_any)) {
        epoch = epoch.wrapping_add(1);
    }
    let manifest = json!({
        "epoch": epoch,
        "tools": tools_json,
        "guardActive": guard_active,
        "failClosedOnError": fail_closed_any,
    });
    let s = manifest.to_string();
    let mut prev_s = last_published_ref().lock().unwrap_or_else(|e| e.into_inner());
    if *prev_s != s {
        plugin_bridge::publish_tool_manifest(manifest);
        *prev_s = s;
    }
}

fn find_tool_in(state: &State, plugin_id: &str, full_name: &str) -> Option<(Rc<Script>, JsFn)> {
    for inst in &state.script_plugins.instances {
        if inst.id == plugin_id && inst.load_error.is_none()
            && let Some(script) = &inst.script
            && let Some(t) = inst.m4.tools.borrow().iter().find(|t| t.full_name == full_name)
        {
            return Some((script.clone(), t.handler.clone()));
        }
    }
    None
}

pub fn pump_bridge_jobs(state: &mut State, _tx: &mut Tx) {
    let jobs = crate::plugin_bridge::drain_jobs(8);
    for job in jobs {
        match job {
            crate::plugin_bridge::BridgeJob::ToolExec { id, plugin_id, full_name, args, meta, reply, .. } => {
                if let Ok(mut m) = pending_tool_senders().lock() {
                    m.insert(id, reply);
                }
                let found = find_tool_in(state, &plugin_id, &full_name);
                match found {
                    Some((script, handler)) => {
                        let mut done_sync: Option<(bool, String)> = None;
                        script.with_ctx(|c| {
                            let args_v = Data::from_json(&args).to_val(c);
                            let meta_v = Data::from_json(&meta).to_val(c);
                            match c.call_fn_val(handler.val(c), Val::UNDEFINED, &[args_v, meta_v]) {
                                Err(e) => done_sync = Some((false, c.format_val(e))),
                                Ok(v) => {
                                    let then_fn = c.obj_get_str(v, "then").filter(|f| c.is_fn(*f));
                                    if let Some(then_fn) = then_fn {
                                        let ok_cb = c.new_once_local_fn("m4ToolOk", move |cc, a| {
                                            let val = Data::from_val(cc, a.get(0)).to_json();
                                            complete_tool_from_vm(id, true, &val.to_string());
                                            Ok(Val::UNDEFINED)
                                        });
                                        let err_cb = c.new_once_local_fn("m4ToolErr", move |cc, a| {
                                            let msg = cc.as_str(a.get(0)).unwrap_or_else(|| cc.format_val(a.get(0)));
                                            complete_tool_from_vm(id, false, &msg);
                                            Ok(Val::UNDEFINED)
                                        });
                                        if let Err(e) = c.call_fn_val(then_fn, v, &[ok_cb, err_cb]) {
                                            done_sync = Some((false, c.format_val(e)));
                                        }
                                    } else {
                                        let val = Data::from_val(c, v).to_json();
                                        done_sync = Some((true, val.to_string()));
                                    }
                                }
                            }
                        });
                        if let Some((ok, text)) = done_sync {
                            complete_tool_from_vm(id, ok, &text);
                        }
                    }
                    None => {
                        complete_tool_from_vm(id, false, &format!("tool `{full_name}` is disabled or no longer registered"));
                    }
                }
            }
            crate::plugin_bridge::BridgeJob::Guard { call, reply, .. } => {
                let decision = run_guards(state, &call);
                reply.send(decision).ok();
            }
        }
    }
}

fn run_guards(state: &mut State, call: &Value) -> Value {
    let started = Instant::now();
    let tool_name = call.get("toolName").and_then(Value::as_str).unwrap_or("").to_owned();
    let mut matched: Vec<(Rc<Script>, JsFn, bool, String)> = Vec::new();
    for inst in &state.script_plugins.instances {
        if inst.load_error.is_some() || !state.plugin_host_perms.guards.contains(&inst.id) {
            continue;
        }
        if !inst.m4.effective_caps.borrow().contains(CAP_TOOL_GUARD) {
            continue;
        }
        let Some(script) = &inst.script else { continue };
        for g in inst.m4.guards.borrow().iter() {
            if g.tools.is_empty() || g.tools.iter().any(|t| t == &tool_name) {
                matched.push((script.clone(), g.handler.clone(), g.fail_closed, inst.id.clone()));
            }
        }
    }
    if matched.is_empty() {
        return json!({});
    }
    let mut block = false;
    let mut terminate = false;
    let mut reasons: Vec<String> = Vec::new();
    for (script, handler, fail_closed, pid) in matched {
        if started.elapsed() > Duration::from_millis(520) {
            if fail_closed {
                block = true;
                reasons.push("guard budget exhausted (fail-closed)".into());
            }
            break;
        }
        let call_clone = call.clone();
        let t0 = Instant::now();
        let mut eval: Result<Value, String> = Ok(Value::Null);
        script.with_ctx(|c| {
            let argv = json_str_val(c, &call_clone);
            match c.call_fn_val(handler.val(c), Val::UNDEFINED, &[argv]) {
                Ok(v) => eval = Ok(val_to_json(c, v)),
                Err(e) => eval = Err(c.format_val(e)),
            }
        });
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        match eval {
            Ok(v) if !v.is_null() => {
                if v.get("block").and_then(Value::as_bool) == Some(true) {
                    block = true;
                    if v.get("terminate").and_then(Value::as_bool) == Some(true) {
                        terminate = true;
                    }
                    let r = v.get("reason").and_then(Value::as_str).unwrap_or("Blocked by plugin guard").to_owned();
                    let short: String = r.chars().take(80).collect();
                    reasons.push(r.chars().take(300).collect());
                    push_one_audit(state, &pid, format!("{tool_name} BLOCKED ({ms:.1}ms) — {short}"));
                } else {
                    push_one_audit(state, &pid, format!("{tool_name} allow ({ms:.1}ms)"));
                }
            }
            Ok(_) => {
                push_one_audit(state, &pid, format!("{tool_name} allow ({ms:.1}ms)"));
            }
            Err(e) => {
                push_one_audit(state, &pid, format!("{tool_name} ERR ({ms:.1}ms): {}", e.chars().take(80).collect::<String>()));
                if fail_closed {
                    block = true;
                    reasons.push("guard handler error (fail-closed)".into());
                }
            }
        }
    }
    if block {
        let mut out = json!({ "block": true, "reason": reasons.join("; ") });
        if terminate {
            out["terminate"] = Value::Bool(true);
        }
        out
    } else {
        json!({})
    }
}

fn push_one_audit(state: &State, plugin_id: &str, line: String) {
    if line.is_empty() { return; }
    for inst in &state.script_plugins.instances {
        if inst.id == plugin_id {
            let mut a = inst.audit.borrow_mut();
            a.push(line);
            while a.len() > MAX_AUDIT { a.remove(0); }
            break;
        }
    }
}
