//! Host-capability declarations (`host_capabilities` in `plugin.toml`) and user grants for M4-A
//! script plugins. Everything is default-deny: a capability works only when BOTH declared in the
//! manifest AND explicitly enabled by the user in Settings. Pure helpers for scoped path resolution
//! (with symlink & `..` confinement), host allowlists and fetch SSRF guards are unit-tested offline.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CAP_KV: &str = "kv";
pub const CAP_FS_READ: &str = "fs-read";
pub const CAP_FS_WRITE: &str = "fs-write";
pub const CAP_NET: &str = "net";
pub const CAP_STATE_READ: &str = "state-read";
pub const CAP_DIALOG: &str = "dialog";
pub const CAP_AGENT_TOOLS: &str = "agent-tools";
pub const CAP_TOOL_GUARD: &str = "tool-guard";

pub const KNOWN_CAPS: &[&str] = &[
    CAP_KV, CAP_FS_READ, CAP_FS_WRITE, CAP_NET, CAP_STATE_READ, CAP_DIALOG, CAP_AGENT_TOOLS, CAP_TOOL_GUARD,
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostCaps {
    pub capabilities: BTreeSet<String>,
    pub fs_scope: Vec<String>,
    pub fs_write_scope: Vec<String>,
    pub net_hosts: Vec<String>,
}

impl HostCaps {
    pub fn declares(&self, cap: &str) -> bool {
        self.capabilities.contains(cap)
    }
}

/// Removes our custom TOML keys from the manifest JSON object (so `opencode_plugin_spec::Manifest`
/// never sees unknown fields or custom capability strings) and returns the parsed host capabilities.
pub fn extract_from_toml_json(obj: &mut serde_json::Map<String, Value>) -> Result<HostCaps, String> {
    let mut caps = HostCaps::default();
    if let Some(v) = obj.remove("host_capabilities") {
        let arr = v.as_array().ok_or("plugin.toml: `host_capabilities` must be a string array")?;
        for item in arr {
            let s = item.as_str().ok_or("plugin.toml: `host_capabilities` entries must be strings")?;
            if !KNOWN_CAPS.contains(&s) {
                return Err(format!("plugin.toml: unknown host capability `{s}` (allowed: {})", KNOWN_CAPS.join(", ")));
            }
            caps.capabilities.insert(s.to_owned());
        }
    }
    caps.fs_scope = read_str_vec(obj.remove("fs_scope"), "fs_scope")?;
    caps.fs_write_scope = read_str_vec(obj.remove("fs_write_scope"), "fs_write_scope")?;
    let hosts = read_str_vec(obj.remove("net_hosts"), "net_hosts")?;
    for h in hosts {
        let h = h.trim().to_ascii_lowercase().trim_end_matches('.').to_owned();
        validate_host_rule(&h)?;
        caps.net_hosts.push(h);
    }
    caps.net_hosts.sort();
    caps.net_hosts.dedup();
    Ok(caps)
}

fn read_str_vec(v: Option<Value>, key: &str) -> Result<Vec<String>, String> {
    let Some(v) = v else { return Ok(Vec::new()) };
    let arr = v.as_array().ok_or_else(|| format!("plugin.toml: `{key}` must be a string array"))?;
    let mut out = Vec::new();
    for item in arr {
        let s = item.as_str().ok_or_else(|| format!("plugin.toml: `{key}` entries must be strings"))?;
        let t = s.trim();
        if t.is_empty() {
            return Err(format!("plugin.toml: `{key}` contains an empty entry"));
        }
        out.push(t.to_owned());
    }
    Ok(out)
}

fn validate_host_rule(rule: &str) -> Result<(), String> {
    if rule == "*" || rule.is_empty() {
        return Err("plugin.toml: wildcard `*` in `net_hosts` is not allowed; list specific domains".into());
    }
    let suffix = rule.strip_prefix("*.").unwrap_or(rule);
    if suffix.is_empty() || !suffix.contains('.') || suffix.contains('*') || suffix.contains('/') || suffix.contains(':') {
        return Err(format!("plugin.toml: invalid net_hosts entry `{rule}` (use example.com or *.example.com)"));
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HostPermStore {
    /// plugin_id -> set of granted capability strings (only caps declared in manifest are effective).
    #[serde(default)]
    pub granted: BTreeMap<String, BTreeSet<String>>,
    /// plugin_id set with the independent tool-guard switch turned ON.
    #[serde(default)]
    pub guards: BTreeSet<String>,
}

impl HostPermStore {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    /// Effective granted capabilities for `plugin_id` (intersection of declared & user-granted).
    pub fn effective_for_plugin(&self, plugin_id: &str, declared: &HostCaps) -> BTreeSet<String> {
        self.granted.get(plugin_id).map(|s| s.intersection(&declared.capabilities).cloned().collect()).unwrap_or_default()
    }
}


/// Expands `<project>` placeholders and relative segments against `project_root` for a scope entry.
fn expand_scope_entry(entry: &str, project_root: &Path) -> PathBuf {
    let expanded = entry.replace("<project>", &project_root.to_string_lossy());
    let p = PathBuf::from(&expanded);
    if p.is_absolute() { p } else { project_root.join(p) }
}

/// Resolves a user/plugin path to a canonical absolute path strictly inside one of `scopes`.
/// For new files (`for_write`), canonicalizes the nearest existing ancestor so symlinks cannot
/// redirect writes outside the scope; rejects `..` components outright as defence in depth.
pub fn resolve_scoped_path(raw: &str, project_root: &Path, scopes: &[String]) -> Result<PathBuf, String> {
    if scopes.is_empty() {
        return Err("permission scope is empty (configure fs_scope / fs_write_scope in plugin.toml)".into());
    }
    let cleaned_raw = raw.replace("<project>", &project_root.to_string_lossy());
    let mut target = PathBuf::from(&cleaned_raw);
    if !target.is_absolute() {
        target = project_root.join(target);
    }
    for comp in target.components() {
        if comp == Component::ParentDir {
            return Err("path traversal (`..`) is not allowed".into());
        }
    }
    let canonical_scopes: Vec<PathBuf> = scopes.iter()
        .filter_map(|s| canonicalize_existing_or_deepest(&expand_scope_entry(s, project_root)).ok())
        .collect();

    let canonical_target = canonicalize_existing_or_deepest(&target).map_err(|e| format!("cannot resolve path {}: {e}", target.display()))?;
    let inside = canonical_scopes.iter().any(|sc| canonical_target.starts_with(sc) && canonical_target != *sc);
    if !inside {
        return Err(format!("path {} is outside declared plugin scope", canonical_target.display()));
    }
    Ok(canonical_target)
}

fn canonicalize_existing_or_deepest(path: &Path) -> std::io::Result<PathBuf> {
    if path.exists() {
        return path.canonicalize();
    }
    let mut missing = Vec::new();
    let mut cur = path;
    loop {
        if cur.exists() {
            let mut base = cur.canonicalize()?;
            for part in missing.iter().rev() {
                base.push(part);
            }
            return Ok(base);
        }
        let Some(name) = cur.file_name() else {
            return cur.canonicalize();
        };
        missing.push(name.to_os_string());
        match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => cur = p,
            _ => return path.canonicalize(),
        }
    }
}

pub fn host_matches(host: &str, allowed: &[String]) -> bool {
    let h = host.to_ascii_lowercase();
    allowed.iter().any(|rule| {
        if let Some(suffix) = rule.strip_prefix("*.") {
            h == suffix || h.ends_with(&format!(".{suffix}"))
        } else {
            h.as_str() == rule.as_str()
        }
    })
}

/// Parses a minimal http(s) URL and validates scheme, host allowlist, metadata IP block and ports.
/// Returns `(scheme, host, port, origin_base_url)`.
pub fn check_fetch_url(raw: &str, allowed_hosts: &[String]) -> Result<(String, String, u16, String), String> {
    if allowed_hosts.is_empty() {
        return Err("net_hosts is empty in plugin.toml".into());
    }
    let (scheme, rest) = raw.trim()
        .split_once("://")
        .ok_or("url must start with http:// or https://")?;
    if scheme != "http" && scheme != "https" {
        return Err(format!("scheme `{scheme}` not allowed (only http/https)"));
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.contains('@') {
        return Err("userinfo (`user:pass@`) in URLs is not allowed".into());
    }
    if authority.is_empty() {
        return Err("url host is empty".into());
    }
    // IPv6 literal in brackets
    let (host_raw, port_opt) = if let Some(after_b) = authority.strip_prefix('[') {
        let close = after_b.find(']').ok_or("invalid IPv6 host bracket")?;
        let h = &after_b[..close];
        let tail = &after_b[close + 1..];
        let p = tail.strip_prefix(':').map(|s| s.parse::<u16>().map_err(|_| "invalid port")).transpose()?;
        (h.to_owned(), p)
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) if !p.contains(':') => {
                (h.to_owned(), Some(p.parse::<u16>().map_err(|_| "invalid port")?))
            }
            _ => (authority.to_owned(), None),
        }
    };
    let host = host_raw.to_ascii_lowercase();
    // Block link-local metadata service 169.254.169.254 / IPv6 link-local fe80:: addresses.
    if host.starts_with("169.254.") || host == "0.0.0.0" || host.starts_with("fe80:") || host == "::1" {
        return Err(format!("host `{host}` is blocked (metadata / link-local)"));
    }
    if !host_matches(&host, allowed_hosts) {
        return Err(format!("host `{host}` is not in plugin net_hosts"));
    }
    let port = port_opt.unwrap_or(if scheme == "https" { 443 } else { 80 });
    let base = format!("{scheme}://{authority}");
    Ok((scheme.to_owned(), host, port, base))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_host_caps_and_strips_them_from_manifest_json() {
        let mut m: serde_json::Map<String, Value> = serde_json::from_value(serde_json::json!({
            "id": "my-p", "name": "P", "version": "1.0.0", "contract": "1.0",
            "host_capabilities": ["kv", "fs-read", "agent-tools"],
            "fs_scope": ["<project>", "<project>/src"],
            "net_hosts": ["API.GitHub.com.", "*.example.com"]
        })).unwrap();
        let caps = extract_from_toml_json(&mut m).unwrap();
        assert!(m.get("host_capabilities").is_none() && m.get("fs_scope").is_none() && m.get("net_hosts").is_none(), "custom keys removed before spec Manifest parse");
        assert!(caps.declares("kv") && caps.declares("fs-read"));
        assert_eq!(caps.net_hosts, vec!["*.example.com", "api.github.com"]);
        assert!(extract_from_toml_json(&mut serde_json::from_value(serde_json::json!({"host_capabilities": ["unknown-cap"]})).unwrap()).is_err());
        assert!(extract_from_toml_json(&mut serde_json::from_value(serde_json::json!({"net_hosts": ["*"]})).unwrap()).is_err());
    }

    #[test]
    fn scoped_paths_confine_dotdot_and_symlink_escapes() {
        let base = std::env::temp_dir().join(format!("perm-scope-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("project");
        let inside = root.join("src");
        let outside = base.join("secret");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("key.txt"), "secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("link_out")).unwrap();

        let scopes = vec!["<project>/src".to_owned()];
        let ok = resolve_scoped_path("<project>/src/new_file.rs", &root, &scopes).unwrap();
        assert!(ok.ends_with("src/new_file.rs"));
        assert!(resolve_scoped_path("src/ok.rs", &root, &scopes).is_ok() || resolve_scoped_path("<project>/src/ok.rs", &root, &scopes).is_ok());
        assert!(resolve_scoped_path("<project>/src/../../secret/key.txt", &root, &scopes).is_err(), ".. traversal rejected");
        assert!(resolve_scoped_path("<project>/secret/key.txt", &root, &scopes).is_err(), "outside scope rejected");
        #[cfg(unix)]
        assert!(resolve_scoped_path("<project>/link_out/key.txt", &root, &scopes).is_err(), "symlink escaping scope rejected");
        assert!(resolve_scoped_path("<project>/src/new.rs", &root, &[]).is_err(), "empty scope rejected");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn host_allowlist_and_fetch_url_guard() {
        let rules = vec!["api.github.com".to_owned(), "*.example.com".to_owned()];
        assert!(host_matches("api.github.com", &rules));
        assert!(!host_matches("evilgithub.com", &rules));
        assert!(host_matches("sub.example.com", &rules));
        assert!(host_matches("example.com", &rules));
        assert!(!host_matches("badexample.com", &rules));
        assert!(check_fetch_url("https://api.github.com/repos/x", &rules).is_ok());
        assert!(check_fetch_url("file:///etc/passwd", &rules).is_err());
        assert!(check_fetch_url("http://169.254.169.254/latest/meta-data", &["169.254.169.254".to_owned()]).is_err());
        assert!(check_fetch_url("http://user:pass@api.github.com/x", &rules).is_err());
    }
}
