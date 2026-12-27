//! Multi-server profiles (`pi-rune-server`) and per-session execution target / origin model.
//!
//! Sessions can mix local `pi` children, SSH remote children and HTTP/SSE `pi-rune-server` sessions
//! concurrently. Every session carries an explicit `SessionOrigin` (which backend actually runs it)
//! and `SessionTarget` (desired target while drafting). Profiles hold secrets, so the profiles JSON
//! is written atomically with directory `0700` and file `0600` on Unix and tokens never enter logs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::remote_backend::RemoteOverview;
use crate::settings::Prefs;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerProfile {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub token: String,
    #[serde(default)]
    pub default_workspace: String,
}

impl ServerProfile {
    pub fn display_name(&self) -> &str {
        if self.name.trim().is_empty() { &self.base_url } else { self.name.trim() }
    }
}

/// Which backend actually runs the current (or parked) session's `pi`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SessionOrigin {
    #[default]
    Local,
    Ssh { host: String },
    Server { server_id: String, server_name: String, server_url: String },
}

impl SessionOrigin {
    /// Local and SSH sessions own a real child process on this machine (`pi` or local `ssh`).
    pub fn uses_local_process(&self) -> bool {
        !matches!(self, Self::Server { .. })
    }

    /// Filter bucket used by the sidebar All/Local/Remote filter.
    pub fn filter_bucket(&self) -> &'static str {
        if matches!(self, Self::Local) { "local" } else { "remote" }
    }

    pub fn badge_label(&self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Ssh { .. } => "SSH",
            Self::Server { .. } => "Remote",
        }
    }

    pub fn detail_tooltip(&self) -> String {
        match self {
            Self::Local => crate::i18n::t("Local pi process on this machine").into_owned(),
            Self::Ssh { host } => format!("SSH pi @ {host}"),
            Self::Server { server_name, server_url, .. } => format!("pi-rune-server · {server_name} · {server_url}"),
        }
    }
}

/// Desired backend for a draft session before lazy start (or current session's target).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SessionTarget {
    #[default]
    Local,
    Ssh,
    Server { server_id: String, workspace: String },
}

impl SessionTarget {
    pub fn spec_string(&self) -> String {
        match self {
            Self::Local => "local".into(),
            Self::Ssh => "ssh".into(),
            Self::Server { server_id, workspace } => {
                if workspace.trim().is_empty() {
                    format!("server:{server_id}")
                } else {
                    format!("server:{server_id}@{workspace}")
                }
            }
        }
    }

    pub fn from_spec(spec: &str, profiles: &[ServerProfile]) -> Option<Self> {
        if spec == "local" {
            return Some(Self::Local);
        }
        if spec == "ssh" {
            return Some(Self::Ssh);
        }
        let rest = spec.strip_prefix("server:")?;
        let (id, ws) = match rest.split_once('@') {
            Some((i, w)) => (i, w.to_owned()),
            None => (rest, String::new()),
        };
        if profiles.iter().any(|p| p.id == id) {
            Some(Self::Server { server_id: id.to_owned(), workspace: ws })
        } else {
            None
        }
    }

    pub fn label(&self, profiles: &[ServerProfile]) -> String {
        match self {
            Self::Local => crate::i18n::t("Local").to_string(),
            Self::Ssh => "SSH".to_string(),
            Self::Server { server_id, .. } => profiles
                .iter()
                .find(|p| p.id.as_str() == server_id.as_str())
                .map(|p| p.display_name().to_owned())
                .unwrap_or_else(|| crate::i18n::t("Remote").to_string()),
        }
    }

    pub fn preview_origin(&self, profiles: &[ServerProfile]) -> SessionOrigin {
        match self {
            Self::Local => SessionOrigin::Local,
            Self::Ssh => SessionOrigin::Ssh { host: String::new() },
            Self::Server { server_id, .. } => {
                if let Some(p) = profiles.iter().find(|p| p.id.as_str() == server_id.as_str()) {
                    SessionOrigin::Server {
                        server_id: p.id.clone(),
                        server_name: p.display_name().to_owned(),
                        server_url: p.base_url.clone(),
                    }
                } else {
                    SessionOrigin::Local
                }
            }
        }
    }
}

pub fn profiles_path(config_dir: &Path) -> PathBuf {
    config_dir.join("remote-servers.json")
}

pub fn project_targets_path(config_dir: &Path) -> PathBuf {
    config_dir.join("project-targets.json")
}

pub fn project_roots_path(config_dir: &Path) -> PathBuf {
    config_dir.join("project-remote-roots.json")
}

pub fn remote_hidden_path(config_dir: &Path) -> PathBuf {
    config_dir.join("remote-hidden.json")
}

pub fn remote_hidden_key(server_id: &str, remote_path: &str) -> String {
    format!("{server_id}::{remote_path}")
}

/// Atomic JSON write with `0700` parent dir and `0600` file on Unix (profiles contain tokens).
pub fn write_private_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let dir = path.parent().ok_or_else(|| "config path has no parent".to_owned())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn load_profiles(config_dir: &Path) -> Result<Vec<ServerProfile>, String> {
    let path = profiles_path(config_dir);
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut list: Vec<ServerProfile> = serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", path.display()))?;
    list.retain(|p| p.base_url.trim().starts_with("http") && !p.id.trim().is_empty());
    for p in &mut list {
        p.base_url = p.base_url.trim().trim_end_matches('/').to_owned();
    }
    Ok(list)
}

pub fn save_profiles(config_dir: &Path, profiles: &[ServerProfile]) -> Result<(), String> {
    write_private_json(&profiles_path(config_dir), &profiles)
}

pub fn new_profile_id(existing: &[ServerProfile]) -> String {
    for _ in 0..16 {
        let mut b = [0u8; 6];
        if getrandom::getrandom(&mut b).is_ok() {
            let id: String = b.iter().map(|x| format!("{x:02x}")).collect();
            if !existing.iter().any(|p| p.id == id) {
                return id;
            }
        }
    }
    format!("srv{}", now_unix_secs())
}

/// Loads profiles, migrating the previous single-server settings fields once if the file is absent.
pub fn load_or_migrate_profiles(config_dir: &Path, prefs: &Prefs) -> Vec<ServerProfile> {
    if profiles_path(config_dir).is_file() {
        return load_profiles(config_dir).unwrap_or_default();
    }
    let url = prefs.remote_server_url.trim();
    if url.is_empty() {
        return Vec::new();
    }
    let profile = ServerProfile {
        id: new_profile_id(&[]),
        name: default_name_from_url(url),
        base_url: url.trim_end_matches('/').to_owned(),
        token: prefs.remote_server_token.clone(),
        default_workspace: prefs.remote_server_cwd.clone(),
    };
    let list = vec![profile];
    let _ = save_profiles(config_dir, &list);
    list
}

pub fn default_name_from_url(url: &str) -> String {
    let rest = url.trim().trim_start_matches("https://").trim_start_matches("http://");
    let host_port = rest.split('/').next().unwrap_or(rest);
    host_port.split(':').next().unwrap_or(host_port).to_owned()
}

pub fn load_string_map(path: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn load_remote_hidden(config_dir: &Path) -> BTreeSet<String> {
    let raw: Vec<String> = std::fs::read_to_string(remote_hidden_path(config_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    raw.into_iter().collect()
}

pub fn save_remote_hidden(config_dir: &Path, hidden: &BTreeSet<String>) -> Result<(), String> {
    let vec: Vec<String> = hidden.iter().cloned().collect();
    write_private_json(&remote_hidden_path(config_dir), &vec)
}

/// Resolves default target for a new draft in `project`:
/// project default > global `new_session_target` (`"last"` uses `last_session_target`) > Local.
pub fn resolve_default_target(
    prefs: &Prefs,
    project: &Path,
    project_targets: &BTreeMap<String, String>,
    profiles: &[ServerProfile],
) -> SessionTarget {
    let key = project.to_string_lossy().into_owned();
    let spec = project_targets.get(&key).map(String::as_str).unwrap_or_else(|| prefs.new_session_target.as_str());
    let effective = if spec == "last" {
        prefs.last_session_target.as_str()
    } else {
        spec
    };
    match SessionTarget::from_spec(effective, profiles) {
        Some(SessionTarget::Ssh) if crate::ssh::lookup(project).is_none() => SessionTarget::Local,
        Some(t) => t,
        None => SessionTarget::Local,
    }
}

pub fn scope_key_for_origin(origin: &SessionOrigin) -> String {
    match origin {
        SessionOrigin::Local => "local".into(),
        SessionOrigin::Ssh { host } if host.is_empty() => "ssh".into(),
        SessionOrigin::Ssh { host } => format!("ssh:{host}"),
        SessionOrigin::Server { server_id, .. } => format!("server:{server_id}"),
    }
}

pub fn scope_key_for_target(target: &SessionTarget, project: &Path) -> String {
    match target {
        SessionTarget::Local => "local".into(),
        SessionTarget::Ssh => crate::ssh::lookup(project).map(|r| format!("ssh:{}", r.host)).unwrap_or_else(|| "ssh".into()),
        SessionTarget::Server { server_id, .. } => format!("server:{server_id}"),
    }
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---- Background overview / health fetching per server profile -------------------------------

pub struct ServerFetchOutcome {
    pub server_id: String,
    pub result: Result<(String, RemoteOverview, u64), String>, // (policy, overview, latency_ms)
}

/// Spawns one background thread fetching `/api/health` (policy) and `/api/overview` for one profile.
pub fn spawn_overview_fetch(state: &mut crate::state::State, profile: &ServerProfile) -> bool {
    if state.server_overview_loading.contains(&profile.id) {
        return false;
    }
    let profile = profile.clone();
    let (tx, rx) = mpsc::channel();
    state.server_overview_rx.insert(profile.id.clone(), rx);
    state.server_overview_loading.insert(profile.id.clone());
    state.server_last_fetch.insert(profile.id.clone(), Instant::now());
    let waker = state.pi_waker.clone();
    let spawned = std::thread::Builder::new()
        .name("pi-server-overview".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            let started = Instant::now();
            let result = (|| {
                let base = profile.base_url.trim().trim_end_matches('/');
                if !(base.starts_with("http://") || base.starts_with("https://")) {
                    return Err("URL must start with http:// or https://".to_owned());
                }
                let agent = {
                    let mut config = net_trust::with_external_buffers(net_trust::agent_config_for(base));
                    config = config.timeout_global(Some(Duration::from_secs(12)));
                    net_trust::build_agent(config.build())
                };
                let url = format!("{base}/api/health");
                let mut resp = agent.get(&url).call().map_err(|e| format!("{e}"))?;
                let status = resp.status().as_u16();
                if !(200..300).contains(&status) {
                    return Err(format!("health HTTP {status}"));
                }
                let health_text = resp.body_mut().read_to_string().unwrap_or_default();
                let policy = serde_json::from_str::<serde_json::Value>(&health_text)
                    .ok()
                    .and_then(|v| v.get("policy").and_then(|p| p.as_str()).map(str::to_owned))
                    .unwrap_or_default();
                let rp = crate::remote_backend::RemoteServerProfile {
                    base_url: base.to_owned(),
                    token: profile.token.clone(),
                    workspace: profile.default_workspace.clone(),
                };
                let overview = crate::remote_backend::fetch_overview(&rp, Duration::from_secs(12))?;
                Ok((policy, overview, started.elapsed().as_millis() as u64))
            })();
            let _ = tx.send(result);
            if let Some(w) = waker {
                w();
            }
        });
    if spawned.is_err() {
        state.server_overview_loading.remove(&profile.id);
        state.server_overview_rx.remove(&profile.id);
        return false;
    }
    true
}

pub fn poll_servers(state: &mut crate::state::State) -> bool {
    if !state.server_profiles_loaded {
        let dir = crate::projects::config_dir();
        let had_profiles_file = profiles_path(&dir).is_file();
        state.server_profiles = load_or_migrate_profiles(&dir, &state.prefs);
        state.server_profiles_loaded = true;
        if !had_profiles_file && state.prefs.remote_server_enabled && state.prefs.new_session_target == "local"
            && let Some(first) = state.server_profiles.first() {
                state.prefs.new_session_target = format!("server:{}", first.id);
                crate::settings::save_prefs(state);
            }
        if !state.project_targets_loaded {
            state.project_target_defaults = load_string_map(&project_targets_path(&dir));
            state.project_targets_loaded = true;
        }
        if !state.remote_roots_loaded {
            state.project_remote_roots = load_remote_roots(&dir);
            state.remote_roots_loaded = true;
        }
        if !state.remote_hidden_loaded {
            state.remote_hidden = load_remote_hidden(&dir);
            state.remote_hidden_loaded = true;
        }
    }

    let mut changed = false;
    // Drain completed overview fetches.
    let ids: Vec<String> = state.server_overview_rx.keys().cloned().collect();
    for id in ids {
        let outcome = match state.server_overview_rx.get(&id) {
            Some(rx) => match rx.try_recv() {
                Ok(r) => Some(r),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("overview worker disconnected".into())),
                Err(mpsc::TryRecvError::Empty) => None,
            },
            None => None,
        };
        if let Some(result) = outcome {
            state.server_overview_rx.remove(&id);
            state.server_overview_loading.remove(&id);
            match result {
                Ok((policy, overview, ms)) => {
                    state.server_policies.insert(id.clone(), policy);
                    state.server_health.insert(id.clone(), Ok(ms));
                    state.server_overviews.insert(id, overview);
                }
                Err(err) => {
                    state.server_health.insert(id, Err(err));
                }
            }
            changed = true;
        }
    }

    // Auto-fetch stale/missing overviews for configured servers in the background (throttled).
    let profiles = state.server_profiles.clone();
    for p in &profiles {
        if state.server_overview_loading.contains(&p.id) {
            continue;
        }
        let stale = !state.server_overviews.contains_key(&p.id) || state.server_last_fetch.get(&p.id)
            .map(|t| t.elapsed() >= Duration::from_secs(30))
            .unwrap_or(true);
        let failed_recently = state.server_last_fetch.get(&p.id)
            .map(|t| t.elapsed() < Duration::from_secs(20) && !state.server_overviews.contains_key(&p.id))
            .unwrap_or(false);
        if stale && !failed_recently {
            spawn_overview_fetch(state, p);
            changed = true;
        }
    }
    changed
}

pub fn load_remote_roots(config_dir: &Path) -> BTreeMap<String, BTreeMap<String, String>> {
    std::fs::read_to_string(project_roots_path(config_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_remote_roots(config_dir: &Path, map: &BTreeMap<String, BTreeMap<String, String>>) -> Result<(), String> {
    write_private_json(&project_roots_path(config_dir), map)
}

/// Resolves which local project a server session `cwd` belongs to.
/// Explicit mapping `local_project -> server_id -> remote_root` wins; otherwise exact path match or
/// matching final directory name of a configured workspace root.
pub fn project_for_server_cwd(
    state: &crate::state::State,
    server_id: &str,
    server_cwd: &str,
) -> Option<PathBuf> {
    if server_cwd.trim().is_empty() {
        return None;
    }
    for (proj, map) in &state.project_remote_roots {
        if let Some(root) = map.get(server_id)
            && root == server_cwd {
                return Some(PathBuf::from(proj));
            }
    }
    for p in &state.projects.list {
        if p.path.to_string_lossy() == server_cwd {
            return Some(p.path.clone());
        }
    }
    // Folder name affinity with profile default workspace or the project path itself.
    let cwd_leaf = Path::new(server_cwd).file_name().map(|s| s.to_string_lossy().into_owned());
    for p in &state.projects.list {
        let proj_leaf = p.path.file_name().map(|s| s.to_string_lossy());
        if let Some(cwl) = cwd_leaf.as_deref() && proj_leaf.as_deref() == Some(cwl) {
            // Only auto-match by folder name if this server has a workspace root at that path or
            // profile default root shares the leaf name (avoids mapping random unrelated repos).
            if let Some(ov) = state.server_overviews.get(server_id)
                && (ov.workspaces.iter().any(|w| w == server_cwd) || p.path.to_string_lossy() == server_cwd) {
                    return Some(p.path.clone());
                }
        }
    }
    None
}

/// Finds a server session's `cwd` from cached overview by remote `.jsonl` path.
pub fn remote_cwd_for_path(state: &crate::state::State, server_id: &str, remote_path: &str) -> Option<String> {
    let ov = state.server_overviews.get(server_id)?;
    for l in &ov.live {
        if l.session_file.as_deref() == Some(remote_path) && !l.cwd.is_empty() {
            return Some(l.cwd.clone());
        }
    }
    for r in &ov.recent {
        if r.path == remote_path && !r.cwd.is_empty() {
            return Some(r.cwd.clone());
        }
    }
    None
}

pub fn save_project_target_default(config_dir: &Path, state: &mut crate::state::State, project: &Path, spec: &str) -> Result<(), String> {
    let key = project.to_string_lossy().into_owned();
    if spec.is_empty() || spec == "inherit" {
        state.project_target_defaults.remove(&key);
    } else {
        state.project_target_defaults.insert(key, spec.to_owned());
    }
    let map: BTreeMap<String, String> = state.project_target_defaults.clone();
    write_private_json(&project_targets_path(config_dir), &map)
}

pub fn save_project_remote_root(config_dir: &Path, state: &mut crate::state::State, project: &Path, server_id: &str, remote_root: Option<&str>) -> Result<(), String> {
    let pkey = project.to_string_lossy().into_owned();
    let entry = state.project_remote_roots.entry(pkey).or_default();
    match remote_root {
        Some(r) if !r.trim().is_empty() => { entry.insert(server_id.to_owned(), r.trim().to_owned()); }
        _ => { entry.remove(server_id); }
    }
    let map = state.project_remote_roots.clone();
    save_remote_roots(config_dir, &map)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("pi-servers-{tag}-{}-{}", std::process::id(), now_unix_secs() % 1_000_000 + rand_suffix()))
    }

    fn rand_suffix() -> u64 {
        let mut b = [0u8; 4];
        let _ = getrandom::getrandom(&mut b);
        u32::from_le_bytes(b) as u64
    }

    #[test]
    fn profiles_save_0600_atomic_and_roundtrip_without_plaintext_leak_in_names() {
        let dir = tmp_dir("profiles");
        let list = vec![
            ServerProfile { id: "a1".into(), name: "VPS".into(), base_url: "https://vps.example.com".into(), token: "secret-token-xyz".into(), default_workspace: "/srv/app".into() },
            ServerProfile { id: "b2".into(), name: "NAS".into(), base_url: "http://100.1.2.3:4179".into(), token: "nas-token".into(), default_workspace: String::new() },
        ];
        save_profiles(&dir, &list).unwrap();
        let loaded = load_profiles(&dir).unwrap();
        assert_eq!(loaded, list);
        let raw = std::fs::read_to_string(profiles_path(&dir)).unwrap();
        assert!(raw.contains("secret-token-xyz"), "token is stored in protected config file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(profiles_path(&dir)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_single_server_prefs_migrate_once_and_target_resolution_priority() {
        let dir = tmp_dir("migrate");
        let prefs = Prefs {
            remote_server_url: "https://old.example.com/".into(),
            remote_server_token: "tok".into(),
            remote_server_cwd: "/srv/ws".into(),
            remote_server_enabled: true,
            ..Prefs::default()
        };
        let mut prefs = prefs;
        let migrated = load_or_migrate_profiles(&dir, &prefs);
        assert_eq!(migrated.len(), 1);
        assert_eq!(migrated[0].base_url, "https://old.example.com");
        assert!(profiles_path(&dir).is_file());

        let proj = PathBuf::from("/local/proj");
        prefs.new_session_target = "local".into();
        prefs.last_session_target = format!("server:{}", migrated[0].id);
        // Default global local -> Local
        assert_eq!(resolve_default_target(&prefs, &proj, &BTreeMap::new(), &migrated), SessionTarget::Local);
        // `"last"` uses last chosen target
        prefs.new_session_target = "last".into();
        assert_eq!(resolve_default_target(&prefs, &proj, &BTreeMap::new(), &migrated), SessionTarget::Server { server_id: migrated[0].id.clone(), workspace: String::new() });
        // Project default overrides global `"last"`
        let mut ptargets = BTreeMap::new();
        ptargets.insert(proj.to_string_lossy().into_owned(), "local".into());
        assert_eq!(resolve_default_target(&prefs, &proj, &ptargets, &migrated), SessionTarget::Local);

        // Missing server id in target spec falls back to Local instead of dangling profile id.
        assert_eq!(SessionTarget::from_spec("server:missing", &migrated), None);
        assert_eq!(prefs.remote_server_token, "tok");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_hidden_keys_are_scoped_per_server() {
        let dir = tmp_dir("hidden");
        let mut h = BTreeSet::new();
        h.insert(remote_hidden_key("s1", "/srv/a.jsonl"));
        save_remote_hidden(&dir, &h).unwrap();
        let loaded = load_remote_hidden(&dir);
        assert!(loaded.contains("s1::/srv/a.jsonl"));
        assert!(!loaded.contains("s2::/srv/a.jsonl"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
