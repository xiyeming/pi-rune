//! Scoped secondary access tokens stored only as SHA-256 hashes in `<state>/tokens.json`.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::auth::constant_time_eq;
use crate::config::{ensure_private_dir, random_hex, write_private_file};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Admin,
    Full,
    ReadOnly,
}

impl Scope {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "admin" => Some(Self::Admin),
            "full" => Some(Self::Full),
            "readonly" | "read_only" => Some(Self::ReadOnly),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Full => "full",
            Self::ReadOnly => "readonly",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TokenRecord {
    pub id: String,
    pub name: String,
    pub token_hash: String,
    pub scope: Scope,
    /// Canonical allowed roots; empty means all effective server workspaces.
    pub workspaces: Vec<PathBuf>,
    pub created_at: u64,
}

impl TokenRecord {
    pub fn metadata_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "scope": self.scope.as_str(),
            "workspaces": self.workspaces.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
            "created_at": self.created_at,
        })
    }

    fn disk_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "token_hash": self.token_hash,
            "scope": self.scope.as_str(),
            "workspaces": self.workspaces.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
            "created_at": self.created_at,
        })
    }
}

/// Authenticated caller identity. Master token is `is_master = true` with `Admin` scope and no
/// workspace restriction. Secondary tokens with non-empty `workspaces` are confined to those roots.
#[derive(Debug, Clone)]
pub struct Principal {
    pub is_master: bool,
    pub scope: Scope,
    pub workspaces: Vec<PathBuf>,
}

impl Principal {
    pub fn master() -> Self {
        Self { is_master: true, scope: Scope::Admin, workspaces: Vec::new() }
    }

    pub fn from_record(rec: &TokenRecord) -> Self {
        Self { is_master: false, scope: rec.scope, workspaces: rec.workspaces.clone() }
    }

    pub fn is_admin(&self) -> bool {
        self.scope == Scope::Admin
    }

    pub fn allows_cwd(&self, cwd: &Path) -> bool {
        if self.is_master || self.workspaces.is_empty() {
            return true;
        }
        self.workspaces.iter().any(|root| cwd.starts_with(root))
    }

    /// Scope-level route permission (workspace confinement is checked separately).
    pub fn allows_route(&self, method: &str, path: &str) -> bool {
        if self.is_master || self.scope == Scope::Admin {
            return true;
        }
        if path.starts_with("/api/admin/") || path == "/api/admin" {
            return false;
        }
        if path == "/api/logout" && method == "POST" {
            return true;
        }
        if self.scope == Scope::Full {
            return true;
        }
        // ReadOnly: strictly overview + session messages/models/events GET.
        if method != "GET" {
            return false;
        }
        if path == "/api/overview" {
            return true;
        }
        if let Some(rest) = path.strip_prefix("/api/sessions/") {
            let mut segs = rest.split('/');
            let id = segs.next().unwrap_or("");
            let action = segs.next().unwrap_or("");
            let extra = segs.next();
            return !id.is_empty() && extra.is_none() && matches!(action, "messages" | "models" | "events");
        }
        false
    }
}

pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 0x0f)] as char);
    }
    out
}

pub struct TokenStore {
    path: PathBuf,
    records: RwLock<Vec<TokenRecord>>,
}

impl TokenStore {
    pub fn load(state_dir: &Path, effective_roots: &[PathBuf]) -> Self {
        let _ = ensure_private_dir(state_dir);
        let store = Self { path: state_dir.join("tokens.json"), records: RwLock::new(Vec::new()) };
        if let Err(e) = store.reload(effective_roots) {
            eprintln!("[pi-rune-server] 忽略无效的 tokens.json（仅主令牌生效）: {e}");
        }
        store
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn count(&self) -> usize {
        self.records.read().map(|r| r.len()).unwrap_or(0)
    }

    pub fn list_metadata(&self) -> Vec<Value> {
        self.records.read().map(|r| r.iter().map(TokenRecord::metadata_json).collect()).unwrap_or_default()
    }

    /// Re-read `tokens.json`. Missing file clears secondary tokens; malformed content or invalid
    /// entries return `Err` and leave the previously loaded valid tokens untouched.
    pub fn reload(&self, effective_roots: &[PathBuf]) -> Result<usize, String> {
        let mut guard = self.records.write().map_err(|_| "token lock poisoned".to_owned())?;
        let text = match fs::read_to_string(&self.path) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(format!("读取 tokens.json 失败: {e}")),
        };
        let next = match text {
            Some(t) => parse_tokens_json(&t, effective_roots)?,
            None => Vec::new(),
        };
        let count = next.len();
        *guard = next;
        Ok(count)
    }

    /// Constant-time SHA-256 hash comparison across all configured secondary tokens.
    pub fn authenticate_token(&self, presented: &str) -> Option<TokenRecord> {
        if presented.is_empty() {
            return None;
        }
        let digest = hash_token(presented);
        let guard = self.records.read().ok()?;
        let mut found: Option<TokenRecord> = None;
        for rec in guard.iter() {
            if constant_time_eq(digest.as_bytes(), rec.token_hash.as_bytes()) {
                found = Some(rec.clone());
            }
        }
        found
    }

    pub fn create(
        &self,
        name: &str,
        scope: Scope,
        workspaces_raw: &[PathBuf],
        effective_roots: &[PathBuf],
    ) -> Result<(String, TokenRecord), String> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 80 || name.contains('\n') || name.contains('\0') {
            return Err("token name 需为 1..=80 个非换行字符".into());
        }
        let workspaces = validate_token_workspaces(workspaces_raw, effective_roots)?;
        let plaintext = random_hex(32);
        let token_hash = hash_token(&plaintext);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);

        let mut guard = self.records.write().map_err(|_| "token lock poisoned".to_owned())?;
        let mut id = random_hex(4);
        while guard.iter().any(|r| r.id == id) {
            id = random_hex(4);
        }
        let rec = TokenRecord { id, name: name.to_owned(), token_hash, scope, workspaces, created_at: now };
        let mut next = guard.clone();
        next.push(rec.clone());
        persist_tokens(&self.path, &next)?;
        *guard = next;
        Ok((plaintext, rec))
    }

    pub fn revoke(&self, id: &str) -> Result<bool, String> {
        let mut guard = self.records.write().map_err(|_| "token lock poisoned".to_owned())?;
        let Some(pos) = guard.iter().position(|r| r.id == id) else {
            return Ok(false);
        };
        let mut next = guard.clone();
        next.remove(pos);
        persist_tokens(&self.path, &next)?;
        *guard = next;
        Ok(true)
    }
}

fn validate_token_workspaces(raw: &[PathBuf], effective_roots: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for p in raw {
        if p.as_os_str().is_empty() {
            return Err("workspace 路径不能为空".into());
        }
        let c = fs::canonicalize(p).map_err(|_| format!("workspace 目录不存在: {}", p.display()))?;
        if !c.is_dir() {
            return Err(format!("workspace 不是目录: {}", c.display()));
        }
        if !effective_roots.iter().any(|root| c.starts_with(root)) {
            return Err(format!("token workspace 超出服务端允许的 workspace 根目录: {}", c.display()));
        }
        if !out.contains(&c) {
            out.push(c);
        }
    }
    Ok(out)
}

fn parse_tokens_json(text: &str, effective_roots: &[PathBuf]) -> Result<Vec<TokenRecord>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("tokens.json JSON 解析失败: {e}"))?;
    let items = match &v {
        Value::Array(arr) => arr.clone(),
        Value::Object(_) => v.get("tokens").and_then(Value::as_array).cloned()
            .ok_or_else(|| "tokens.json 需为数组或含 tokens 数组的对象".to_owned())?,
        _ => return Err("tokens.json 顶层必须是数组".into()),
    };
    let mut out = Vec::with_capacity(items.len());
    let mut ids = HashSet::new();
    for item in items {
        let obj = item.as_object().ok_or_else(|| "tokens.json 条目必须是对象".to_owned())?;
        let hash_raw = obj.get("token_hash").and_then(Value::as_str).ok_or_else(|| "token 条目缺少 token_hash".to_owned())?;
        if hash_raw.len() != 64 || !hash_raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("token_hash 必须是 64 位十六进制 SHA-256".into());
        }
        let token_hash = hash_raw.to_ascii_lowercase();
        let scope_str = obj.get("scope").and_then(Value::as_str).ok_or_else(|| "token 条目缺少 scope".to_owned())?;
        let scope = Scope::parse(scope_str).ok_or_else(|| format!("未知 token scope: {scope_str}"))?;
        let id = match obj.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) if s.chars().count() <= 64 && !s.chars().any(char::is_control) => s.to_owned(),
            Some(_) => return Err("token id 格式无效".into()),
            None => token_hash[..12].to_owned(),
        };
        if !ids.insert(id.clone()) {
            return Err(format!("token id 重复: {id}"));
        }
        let name = obj.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&id).to_owned();
        let ws_raw: Vec<PathBuf> = match obj.get("workspaces") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(arr)) => arr.iter().map(|x| {
                x.as_str().map(PathBuf::from).ok_or_else(|| "workspaces 元素必须是路径字符串".to_owned())
            }).collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err("workspaces 必须是字符串数组".into()),
        };
        let workspaces = validate_token_workspaces(&ws_raw, effective_roots)?;
        let created_at = obj.get("created_at").and_then(Value::as_u64).unwrap_or(0);
        out.push(TokenRecord { id, name, token_hash, scope, workspaces, created_at });
    }
    Ok(out)
}

fn persist_tokens(path: &Path, records: &[TokenRecord]) -> Result<(), String> {
    let arr: Vec<Value> = records.iter().map(TokenRecord::disk_json).collect();
    let mut text = serde_json::to_string_pretty(&Value::Array(arr)).map_err(|e| e.to_string())?;
    text.push('\n');
    write_private_file(path, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::random_hex;

    #[test]
    fn scope_alias_and_sha256_vector() {
        assert_eq!(Scope::parse("read_only"), Some(Scope::ReadOnly));
        assert_eq!(Scope::parse("readonly"), Some(Scope::ReadOnly));
        assert_eq!(Scope::parse("admin"), Some(Scope::Admin));
        assert_eq!(Scope::parse("bogus"), None);
        assert_eq!(hash_token("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn principal_route_scope_matrix_and_workspace_confinement() {
        let master = Principal::master();
        assert!(master.allows_route("POST", "/api/admin/tokens"));
        assert!(master.allows_cwd(Path::new("/anywhere")));

        let full = Principal { is_master: false, scope: Scope::Full, workspaces: vec![PathBuf::from("/srv/a")] };
        assert!(full.allows_route("POST", "/api/sessions"));
        assert!(full.allows_route("POST", "/api/sessions/ws-1/command"));
        assert!(!full.allows_route("GET", "/api/admin/tokens"));
        assert!(!full.allows_route("POST", "/api/admin/reload"));
        assert!(full.allows_cwd(Path::new("/srv/a/sub")));
        assert!(!full.allows_cwd(Path::new("/srv/ab")));

        let ro = Principal { is_master: false, scope: Scope::ReadOnly, workspaces: Vec::new() };
        for (m, p) in [
            ("GET", "/api/overview"),
            ("GET", "/api/sessions/ws-1/messages"),
            ("GET", "/api/sessions/ws-1/models"),
            ("GET", "/api/sessions/ws-1/events"),
        ] {
            assert!(ro.allows_route(m, p));
        }
        for (m, p) in [
            ("POST", "/api/sessions"),
            ("POST", "/api/sessions/ws-1/command"),
            ("POST", "/api/sessions/ws-1/reply"),
            ("POST", "/api/sessions/ws-1/set-model"),
            ("POST", "/api/sessions/ws-1/close"),
            ("GET", "/api/files"),
            ("GET", "/api/admin/tokens"),
            ("POST", "/api/admin/reload"),
        ] {
            assert!(!ro.allows_route(m, p), "readonly denied {m} {p}");
        }
    }

    #[test]
    fn store_persists_only_hashes_0600_and_survives_bad_reload() {
        let root = std::env::temp_dir().join(format!("pi-tok-store-{}", random_hex(6)));
        let ws = root.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let roots = vec![fs::canonicalize(&ws).unwrap()];
        let store = TokenStore::load(&root.join("state"), &roots);
        let (pt, rec) = store.create("ci", Scope::ReadOnly, &[], &roots).unwrap();
        assert_eq!(rec.scope.as_str(), "readonly");
        assert!(store.authenticate_token(&pt).is_some());
        assert!(store.authenticate_token("wrong").is_none());

        let raw = fs::read_to_string(store.path()).unwrap();
        assert!(!raw.contains(&pt), "plaintext never on disk");
        assert!(raw.contains(&rec.token_hash));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(store.path()).unwrap().permissions().mode() & 0o777, 0o600);
        }

        fs::write(store.path(), b"{not valid json").unwrap();
        assert!(store.reload(&roots).is_err());
        assert!(store.authenticate_token(&pt).is_some(), "bad reload keeps prior valid token");

        fs::write(store.path(), r#"[{"id":"x","token_hash":"zz","scope":"full"}]"#).unwrap();
        assert!(store.reload(&roots).is_err());
        assert!(store.authenticate_token(&pt).is_some());

        assert!(store.revoke(&rec.id).unwrap());
        assert!(store.authenticate_token(&pt).is_none());
        assert_eq!(store.count(), 0);
        assert_eq!(store.reload(&roots).unwrap(), 0);
        fs::remove_file(store.path()).unwrap();
        assert_eq!(store.reload(&roots).unwrap(), 0);
        let _ = fs::remove_dir_all(&root);
    }
}
