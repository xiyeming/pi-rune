#![forbid(unsafe_code)]
//! Minisign plugin package verification, publisher trust store, and update review.
//!
//! Signing payload (`canonical_package_bytes`): every non-excluded regular file in a plugin
//! directory is encoded as `u32_le path_byte_len || utf8_path || u64_le file_byte_len || file_bytes`,
//! with forward-slash relative paths sorted ascending by UTF-8 bytes. Symlinks and special files
//! are rejected, and package size is bounded (256 files, 8 MiB per file, 16 MiB total).
//!
//! Minisign notes (`minisign-verify` 0.3.0):
//! - Only modern prehashed signatures (`ED`, Blake2b-512 digest of the payload signed with
//!   Ed25519) are accepted: verification calls `PublicKey::verify(bytes, &sig, false)` with
//!   `allow_legacy = false`, rejecting legacy non-prehashed (`Ed`) signatures.
//! - Standard minisign line 2 is 74 decoded bytes (`alg[2] || key_id[8] || signature[64]`) and does
//!   NOT contain the signer's public key. `plugin.minisig` therefore carries the signer's 42-byte
//!   minisign public key (`"Ed" || key_id[8] || ed25519_pubkey[32]` in standard base64) as a
//!   whitespace-separated token on line 1 (e.g. `untrusted comment: key=RWQ...`) or on a
//!   `public key: <base64>` line after line 4 (both ignored by `Signature::decode`, which reads
//!   only the first four lines). As a fallback for externally produced signatures,
//!   `verify_plugin_dir` also accepts `<dir>/plugin.minisig.pub`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Directory names (at any depth) excluded from the signed package payload: bytecode caches,
/// VCS metadata, and plugin runtime data directories.
pub const EXCLUDED_DIR_NAMES: &[&str] = &[".psbc", ".git", "data", "plugin-data"];

/// Exact file names excluded from the signed package payload: detached signature files,
/// embedded public key sidecars, and runtime state snapshots.
pub const EXCLUDED_FILE_NAMES: &[&str] =
    &["plugin.minisig", "plugin.minisig.pub", "signature.json", "state.json"];

/// Maximum number of regular files in a signed package.
pub const MAX_PACKAGE_FILES: usize = 256;
/// Maximum size of a single file in a signed package (8 MiB).
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum encoded canonical payload size in bytes (16 MiB).
pub const MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum size of `plugin.minisig` read from disk (64 KiB).
pub const MAX_MINISIG_BYTES: u64 = 64 * 1024;
/// Maximum number of `FileChange` entries included in `UpdateReview::files`.
pub const MAX_REVIEW_FILES: usize = 500;

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Returns true if a package-relative path (forward or back slashes) is excluded from signing.
///
/// Exclusions keep signature files, bytecode caches (`.psbc` directories and `.psbc` files),
/// `.git` metadata, and runtime state (`data/`, `plugin-data/`, `state.json`) from invalidating
/// a package signature when they change at runtime.
pub fn is_excluded_rel_path(rel: &str) -> bool {
    let normalized = rel.replace('\\', "/");
    let parts: Vec<&str> = normalized
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.is_empty() {
        return false;
    }
    for part in &parts {
        if EXCLUDED_DIR_NAMES.contains(part) {
            return true;
        }
    }
    if let Some(&last) = parts.last()
        && (EXCLUDED_FILE_NAMES.contains(&last) || last == ".git" || last.ends_with(".psbc")) {
            return true;
        }
    false
}

/// Builds the deterministic canonical byte sequence that minisign signs for a plugin directory.
pub fn canonical_package_bytes(dir: &Path) -> Result<Vec<u8>, String> {
    let mut collected: Vec<(String, Vec<u8>)> = Vec::new();
    let mut encoded_bytes: u64 = 0;
    walk_package(dir, |rel, abs, meta| {
        if meta.len() > MAX_FILE_BYTES {
            return Err(format!(
                "file {rel} is {} bytes, exceeding the 8 MiB per-file limit",
                meta.len()
            ));
        }
        let mut buf = Vec::new();
        let file = fs::File::open(abs).map_err(|e| format!("cannot open {rel}: {e}"))?;
        file.take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("cannot read {rel}: {e}"))?;
        if (buf.len() as u64) > MAX_FILE_BYTES {
            return Err(format!("file {rel} exceeds the 8 MiB per-file limit"));
        }
        encoded_bytes = encoded_bytes
            .saturating_add(12)
            .saturating_add(rel.len() as u64)
            .saturating_add(buf.len() as u64);
        if encoded_bytes > MAX_TOTAL_BYTES {
            return Err(format!(
                "package exceeds the 16 MiB total size limit while reading {rel}"
            ));
        }
        collected.push((rel.to_owned(), buf));
        Ok(())
    })?;

    if collected.len() > MAX_PACKAGE_FILES {
        return Err(format!(
            "package has {} files, exceeding the {MAX_PACKAGE_FILES}-file limit",
            collected.len()
        ));
    }
    collected.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::with_capacity(encoded_bytes.min(MAX_TOTAL_BYTES) as usize);
    for (rel, bytes) in &collected {
        let path_len = u32::try_from(rel.len())
            .map_err(|_| format!("relative path is too long: {rel}"))?;
        out.extend_from_slice(&path_len.to_le_bytes());
        out.extend_from_slice(rel.as_bytes());
        let file_len = u64::try_from(bytes.len())
            .map_err(|_| format!("file length overflow for {rel}"))?;
        out.extend_from_slice(&file_len.to_le_bytes());
        out.extend_from_slice(bytes);
    }
    Ok(out)
}

/// Walks non-excluded regular files under `dir`, rejecting symlinks and special files.
fn walk_package<F>(dir: &Path, mut visit: F) -> Result<(), String>
where
    F: FnMut(&str, &Path, &fs::Metadata) -> Result<(), String>,
{
    let root_meta = fs::symlink_metadata(dir)
        .map_err(|e| format!("cannot stat package directory {}: {e}", dir.display()))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(format!(
            "package root {} must be a real directory (not a symlink)",
            dir.display()
        ));
    }

    let mut stack: Vec<(PathBuf, String)> = vec![(dir.to_path_buf(), String::new())];
    while let Some((current, prefix)) = stack.pop() {
        let entries = fs::read_dir(&current)
            .map_err(|e| format!("cannot list directory {}: {e}", current.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("directory entry error: {e}"))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| format!("non-UTF-8 file name in {}", current.display()))?;
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let abs = entry.path();
            let meta = fs::symlink_metadata(&abs)
                .map_err(|e| format!("cannot stat {rel}: {e}"))?;
            if meta.file_type().is_symlink() {
                return Err(format!("symlink is not allowed in plugin package: {rel}"));
            }
            if is_excluded_rel_path(&rel) {
                continue;
            }
            if meta.is_dir() {
                stack.push((abs, rel));
            } else if meta.is_file() {
                visit(&rel, &abs, &meta)?;
            } else {
                return Err(format!(
                    "non-regular file is not allowed in plugin package: {rel}"
                ));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SignatureStatus {
    #[default]
    Unsigned,
    Invalid,
    ValidUntrusted,
    ValidTrusted,
}

impl SignatureStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            SignatureStatus::Unsigned => "unsigned",
            SignatureStatus::Invalid => "invalid",
            SignatureStatus::ValidUntrusted => "valid-untrusted",
            SignatureStatus::ValidTrusted => "valid-trusted",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerificationResult {
    pub status: SignatureStatus,
    pub public_key_base64: Option<String>,
    /// First 16 hex chars of FNV-1a-64 (offset basis `0xcbf29ce484222325`, prime
    /// `0x100000001b3`) over the 32-byte Ed25519 public key bytes. Display-only, non-cryptographic.
    /// Empty when the public key is unknown.
    pub key_fingerprint: String,
    pub trusted_comment: Option<String>,
    pub detail: String,
}

impl Default for VerificationResult {
    fn default() -> Self {
        Self {
            status: SignatureStatus::Unsigned,
            public_key_base64: None,
            key_fingerprint: String::new(),
            trusted_comment: None,
            detail: "not checked".to_owned(),
        }
    }
}

impl VerificationResult {
    fn without_key(status: SignatureStatus, detail: impl Into<String>) -> Self {
        Self {
            status,
            public_key_base64: None,
            key_fingerprint: String::new(),
            trusted_comment: None,
            detail: detail.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPublisher {
    pub name: String,
    pub public_key_base64: String,
    pub fingerprint: String,
    pub added_at: u64,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustStore {
    #[serde(default)]
    pub publishers: Vec<TrustedPublisher>,
}

impl TrustStore {
    /// Loads the trust store from JSON; missing or malformed files yield an empty store.
    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    /// Atomically saves the trust store via a same-directory temp file and rename (mode 0600 on Unix).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create trust store directory: {e}"))?;
            }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("cannot serialize trust store: {e}"))?;
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let base = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("trusted-publishers.json");
        let tmp_path = dir.join(format!(".{base}.{}.tmp", std::process::id()));

        let write_result = (|| -> Result<(), String> {
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts
                .open(&tmp_path)
                .map_err(|e| format!("cannot open temporary trust store: {e}"))?;
            file.write_all(json.as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(|e| format!("cannot write temporary trust store: {e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))
                    .map_err(|e| format!("cannot set trust store permissions: {e}"))?;
            }
            Ok(())
        })();

        if let Err(e) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
        if let Err(e) = fs::rename(&tmp_path, path) {
            if path.exists() {
                if let Err(remove_err) = fs::remove_file(path) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(format!(
                        "cannot replace trust store ({e}; remove failed: {remove_err})"
                    ));
                }
                if let Err(rename_err) = fs::rename(&tmp_path, path) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(format!("cannot finalize trust store rename: {rename_err}"));
                }
            } else {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!("cannot rename trust store into place: {e}"));
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn contains_key(&self, public_key_base64: &str) -> bool {
        let canonical = canonical_public_key_base64(public_key_base64);
        self.publishers.iter().any(|p| match &canonical {
            Some(c) => p.public_key_base64 == *c
                || canonical_public_key_base64(&p.public_key_base64).as_deref() == Some(c.as_str()),
            None => p.public_key_base64 == public_key_base64,
        })
    }

    pub fn name_for_key(&self, public_key_base64: &str) -> Option<&str> {
        let canonical = canonical_public_key_base64(public_key_base64);
        self.publishers
            .iter()
            .find(|p| match &canonical {
                Some(c) => p.public_key_base64 == *c
                    || canonical_public_key_base64(&p.public_key_base64).as_deref()
                        == Some(c.as_str()),
                None => p.public_key_base64 == public_key_base64,
            })
            .map(|p| p.name.as_str())
    }

    pub fn upsert(
        &mut self,
        name: &str,
        public_key_base64: &str,
        now_unix: u64,
    ) -> Result<(), String> {
        let canonical = canonical_public_key_base64(public_key_base64)
            .ok_or_else(|| "invalid minisign public key (expected 42-byte Ed base64)".to_owned())?;
        let fingerprint = fingerprint_for_base64_key(&canonical).unwrap_or_default();
        let trimmed_name = name.trim();
        if let Some(existing) = self.publishers.iter_mut().find(|p| {
            p.public_key_base64 == canonical
                || canonical_public_key_base64(&p.public_key_base64).as_deref()
                    == Some(canonical.as_str())
        }) {
            existing.name = trimmed_name.to_owned();
            existing.public_key_base64 = canonical;
            existing.fingerprint = fingerprint;
            existing.added_at = now_unix;
        } else {
            self.publishers.push(TrustedPublisher {
                name: trimmed_name.to_owned(),
                public_key_base64: canonical,
                fingerprint,
                added_at: now_unix,
            });
        }
        Ok(())
    }

    pub fn remove(&mut self, public_key_base64: &str) -> bool {
        let canonical = canonical_public_key_base64(public_key_base64);
        let before = self.publishers.len();
        self.publishers.retain(|p| match &canonical {
            Some(c) => !(p.public_key_base64 == *c
                || canonical_public_key_base64(&p.public_key_base64).as_deref() == Some(c.as_str())),
            None => p.public_key_base64 != public_key_base64,
        });
        self.publishers.len() != before
    }
}

/// Pure verification of canonical `package_bytes` against detached `.minisig` text, using a
/// public key embedded in `minisig_text` (line 1 token or `public key:` line).
pub fn verify_package_bytes(
    package_bytes: &[u8],
    minisig_text: &str,
    trust: &TrustStore,
) -> VerificationResult {
    let embedded = extract_embedded_pubkey(minisig_text);
    verify_with_pubkey(package_bytes, minisig_text, embedded, trust)
}

/// Verifies `<dir>/plugin.minisig` over `dir`'s canonical package bytes. Falls back to
/// `<dir>/plugin.minisig.pub` for externally produced minisign signatures without an embedded key.
pub fn verify_plugin_dir(dir: &Path, trust: &TrustStore) -> VerificationResult {
    let sig_path = dir.join("plugin.minisig");
    let meta = match fs::symlink_metadata(&sig_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return VerificationResult::without_key(SignatureStatus::Unsigned, "no plugin.minisig");
        }
        Err(e) => {
            return VerificationResult::without_key(
                SignatureStatus::Invalid,
                format!("cannot stat plugin.minisig: {e}"),
            );
        }
    };
    if !meta.is_file() || meta.len() > MAX_MINISIG_BYTES {
        return VerificationResult::without_key(
            SignatureStatus::Invalid,
            if meta.is_file() {
                "plugin.minisig exceeds 64 KiB limit"
            } else {
                "plugin.minisig is not a regular file"
            },
        );
    }
    let minisig_text = match read_bounded_string(&sig_path, MAX_MINISIG_BYTES) {
        Ok(text) => text,
        Err(e) => {
            return VerificationResult::without_key(
                SignatureStatus::Invalid,
                format!("cannot read plugin.minisig: {e}"),
            );
        }
    };

    let package_bytes = match canonical_package_bytes(dir) {
        Ok(bytes) => bytes,
        Err(e) => {
            return VerificationResult::without_key(
                SignatureStatus::Invalid,
                format!("cannot canonicalize package: {e}"),
            );
        }
    };

    let embedded = extract_embedded_pubkey(&minisig_text).or_else(|| {
        let pub_path = dir.join("plugin.minisig.pub");
        let raw = read_bounded_string(&pub_path, MAX_MINISIG_BYTES).ok()?;
        raw.lines()
            .map(str::trim)
            .find_map(canonical_public_key_base64)
    });

    if embedded.is_none() {
        // Standard external `minisign -Sm` output has no embedded pubkey and may not ship
        // `plugin.minisig.pub`: try already-trusted publisher keys (key_id is checked inside).
        for entry in &trust.publishers {
            let res = verify_with_pubkey(
                &package_bytes,
                &minisig_text,
                Some(entry.public_key_base64.clone()),
                trust,
            );
            if res.status == SignatureStatus::ValidTrusted {
                return res;
            }
        }
    }
    verify_with_pubkey(&package_bytes, &minisig_text, embedded, trust)
}

fn read_bounded_string(path: &Path, max_bytes: u64) -> Result<String, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if (buf.len() as u64) > max_bytes {
        return Err("file exceeds size limit".to_owned());
    }
    String::from_utf8(buf).map_err(|_| "file is not valid UTF-8".to_owned())
}

fn verify_with_pubkey(
    package_bytes: &[u8],
    minisig_text: &str,
    candidate_b64: Option<String>,
    trust: &TrustStore,
) -> VerificationResult {
    let sig = match Signature::decode(minisig_text) {
        Ok(s) => s,
        Err(e) => {
            return VerificationResult::without_key(
                SignatureStatus::Invalid,
                format!("invalid minisign signature format: {e}"),
            );
        }
    };
    let trusted_comment = Some(sig.trusted_comment().to_owned());
    let canonical_pk = match candidate_b64
        .as_deref()
        .and_then(canonical_public_key_base64)
    {
        Some(c) => c,
        None => {
            return VerificationResult {
                status: SignatureStatus::Invalid,
                public_key_base64: None,
                key_fingerprint: String::new(),
                trusted_comment,
                detail: "no valid public key found in signature (or plugin.minisig.pub)".to_owned(),
            };
        }
    };
    let fingerprint = fingerprint_for_base64_key(&canonical_pk).unwrap_or_default();
    let pk = match PublicKey::from_base64(&canonical_pk) {
        Ok(k) => k,
        Err(e) => {
            return VerificationResult {
                status: SignatureStatus::Invalid,
                public_key_base64: Some(canonical_pk),
                key_fingerprint: fingerprint,
                trusted_comment,
                detail: format!("invalid public key encoding: {e}"),
            };
        }
    };

    // allow_legacy = false: require prehashed ("ED") signatures, matching modern minisign.
    match pk.verify(package_bytes, &sig, false) {
        Ok(()) => {
            let (status, detail) = if trust.contains_key(&canonical_pk) {
                let detail = match trust.name_for_key(&canonical_pk) {
                    Some(name) if !name.is_empty() => {
                        format!("valid signature from trusted publisher '{name}'")
                    }
                    _ => "valid signature from a trusted key".to_owned(),
                };
                (SignatureStatus::ValidTrusted, detail)
            } else {
                (
                    SignatureStatus::ValidUntrusted,
                    "valid signature, but signer is not in the trust store".to_owned(),
                )
            };
            VerificationResult {
                status,
                public_key_base64: Some(canonical_pk),
                key_fingerprint: fingerprint,
                trusted_comment,
                detail,
            }
        }
        Err(e) => VerificationResult {
            status: SignatureStatus::Invalid,
            public_key_base64: Some(canonical_pk),
            key_fingerprint: fingerprint,
            trusted_comment,
            detail: format!("signature verification failed: {e}"),
        },
    }
}

/// Extracts a 42-byte minisign public key base64 carried in `minisig_text` whose 8-byte key id
/// matches the key id on line 2 (`alg[2] || key_id[8] || signature[64]`).
fn extract_embedded_pubkey(minisig_text: &str) -> Option<String> {
    let lines: Vec<&str> = minisig_text.lines().collect();
    let sig_bin = lines.get(1).and_then(|l| base64_decode(l.trim()))?;
    if sig_bin.len() != 74 {
        return None;
    }
    let key_id = &sig_bin[2..10];
    let mut fallback: Option<String> = None;
    for line in &lines {
        for token in line.split_whitespace() {
            let cleaned = token.trim_matches(|c: char| c == ',' || c == ';');
            let candidate = cleaned
                .strip_prefix("key=")
                .or_else(|| cleaned.strip_prefix("pubkey="))
                .unwrap_or(cleaned);
            if let Some(canonical) = canonical_public_key_base64(candidate) {
                if let Some(bytes) = base64_decode(&canonical)
                    && bytes.len() == 42 && &bytes[2..10] == key_id {
                        return Some(canonical);
                    }
                if fallback.is_none() {
                    fallback = Some(canonical);
                }
            }
        }
    }
    fallback
}

/// Validates a minisign public key base64 string via `PublicKey::from_base64` and normalizes it
/// to canonical standard base64 of the 42-byte (`alg || key_id || pubkey`) representation.
fn canonical_public_key_base64(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    PublicKey::from_base64(trimmed).ok()?;
    let bytes = base64_decode(trimmed)?;
    if bytes.len() != 42 {
        return None;
    }
    Some(base64_encode(&bytes))
}

fn fingerprint_for_base64_key(canonical_b64: &str) -> Option<String> {
    let bytes = base64_decode(canonical_b64)?;
    if bytes.len() != 42 {
        return None;
    }
    let hash = fnv1a64(&bytes[10..42]);
    let hex = format!("{hash:016x}");
    Some(hex.chars().take(16).collect())
}

fn fnv1a64(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in data {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64_ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_ALPHABET[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_value(c: u8) -> Option<u32> {
    match c {
        b'A'..=b'Z' => Some(u32::from(c - b'A')),
        b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Strict standard base64 decoder; rejects non-canonical trailing bits and stray characters.
fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let (chunks, _) = bytes.as_chunks::<4>();
    let mut out = Vec::with_capacity(chunks.len() * 3);
    let chunk_count = chunks.len();
    for (i, chunk) in chunks.iter().enumerate() {
        let is_last = i + 1 == chunk_count;
        let pad = if is_last {
            if chunk[3] == b'=' {
                if chunk[2] == b'=' { 2 } else { 1 }
            } else {
                0
            }
        } else {
            0
        };
        if chunk[0] == b'=' || chunk[1] == b'=' || (pad == 0 && (chunk[2] == b'=' || chunk[3] == b'=')) {
            return None;
        }
        let c0 = base64_value(chunk[0])?;
        let c1 = base64_value(chunk[1])?;
        let c2 = if pad == 2 { 0 } else { base64_value(chunk[2])? };
        let c3 = if pad > 0 { 0 } else { base64_value(chunk[3])? };
        let triple = (c0 << 18) | (c1 << 12) | (c2 << 6) | c3;
        out.push(((triple >> 16) & 0xff) as u8);
        if pad < 2 {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if pad == 0 {
            out.push((triple & 0xff) as u8);
        }
    }
    if base64_encode(&out) != input {
        return None;
    }
    Some(out)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    /// `"added"`, `"modified"`, or `"removed"`.
    pub kind: String,
    pub old_bytes: u64,
    pub new_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestSummary {
    pub id: Option<String>,
    pub version: Option<String>,
    pub entry: Option<String>,
    pub permissions: Vec<String>,
    pub capabilities: Vec<String>,
}

/// Reads `plugin.json` (via serde_json) and `plugin.toml` (via a tolerant line parser) into a
/// comparable summary for update review. Never panics on malformed manifests.
pub fn summarize_dir(dir: &Path) -> ManifestSummary {
    let mut summary = ManifestSummary::default();

    if let Ok(raw) = fs::read_to_string(dir.join("plugin.json"))
        && let Ok(value) = serde_json::from_str::<Value>(&raw) {
            summary.id = value.get("id").and_then(Value::as_str).map(str::to_owned);
            summary.version = value
                .get("version")
                .and_then(Value::as_str)
                .map(str::to_owned);
            summary.entry = value
                .get("entry")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    value
                        .get("main")
                        .and_then(|m| m.get("command"))
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.first())
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                });
            summary.permissions = extract_named_strings(value.get("permissions"));
            summary.capabilities = extract_named_strings(value.get("capabilities"));
        }

    if let Ok(toml_raw) = fs::read_to_string(dir.join("plugin.toml")) {
        let parsed = parse_plugin_toml(&toml_raw);
        if parsed.id.is_some() {
            summary.id = parsed.id;
        }
        if parsed.version.is_some() {
            summary.version = parsed.version;
        }
        if parsed.entry.is_some() {
            summary.entry = parsed.entry;
        }
        if !parsed.capabilities.is_empty() {
            summary.capabilities = parsed.capabilities;
        }
    }

    summary.permissions.sort();
    summary.permissions.dedup();
    summary.capabilities.sort();
    summary.capabilities.dedup();
    summary
}

fn extract_named_strings(value: Option<&Value>) -> Vec<String> {
    let mut out = Vec::new();
    match value {
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(s) = item.as_str() {
                    out.push(s.to_owned());
                } else if let Some(obj) = item.as_object() {
                    let name = obj
                        .get("name")
                        .and_then(Value::as_str)
                        .or_else(|| obj.get("id").and_then(Value::as_str));
                    if let Some(n) = name {
                        out.push(n.to_owned());
                    }
                }
            }
        }
        Some(Value::Object(map)) => {
            for key in map.keys() {
                out.push(key.clone());
            }
        }
        _ => {}
    }
    out.sort();
    out.dedup();
    out
}

fn strip_toml_comment(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in line.chars() {
        if let Some(q) = quote {
            out.push(ch);
            if q == '"' && escaped {
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
            out.push(ch);
        } else if ch == '#' {
            break;
        } else {
            out.push(ch);
        }
    }
    out
}

fn extract_quoted_strings(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '"' && ch != '\'' {
            continue;
        }
        let quote = ch;
        let mut value = String::new();
        while let Some(c) = chars.next() {
            if c == quote {
                break;
            }
            if c == '\\' && quote == '"' {
                match chars.next() {
                    Some('n') => value.push('\n'),
                    Some('t') => value.push('\t'),
                    Some('r') => value.push('\r'),
                    Some(other) => value.push(other),
                    None => break,
                }
            } else {
                value.push(c);
            }
        }
        out.push(value);
    }
    out
}

fn brackets_balanced(input: &str) -> bool {
    let mut depth: i32 = 0;
    let mut saw_open = false;
    let mut quote: Option<char> = None;
    for ch in input.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '[' {
            depth += 1;
            saw_open = true;
        } else if ch == ']' {
            depth -= 1;
        }
    }
    saw_open && depth <= 0
}

fn parse_plugin_toml(raw: &str) -> ManifestSummary {
    let mut summary = ManifestSummary::default();
    let cleaned: Vec<String> = raw.lines().map(strip_toml_comment).collect();
    let mut in_table = false;
    let mut i = 0usize;

    while i < cleaned.len() {
        let trimmed = cleaned[i].trim().to_owned();
        i += 1;
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') && !trimmed.contains('=') {
            in_table = true;
            continue;
        }
        if in_table {
            continue;
        }
        let Some((key_part, value_part)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key_part.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            continue;
        }
        let mut value = value_part.trim().to_owned();
        if key == "capabilities" && !brackets_balanced(&value) {
            let mut extra_lines = 0;
            while i < cleaned.len() && extra_lines < 128 && !brackets_balanced(&value) {
                value.push(' ');
                value.push_str(cleaned[i].trim());
                i += 1;
                extra_lines += 1;
            }
        }
        let strings = extract_quoted_strings(&value);
        match key {
            "id" => summary.id = strings.first().cloned(),
            "version" => summary.version = strings.first().cloned(),
            "entry" => summary.entry = strings.first().cloned(),
            "capabilities" => summary.capabilities = strings,
            _ => {}
        }
    }
    summary
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateReview {
    pub old_version: Option<String>,
    pub new_version: Option<String>,
    pub id_changed: bool,
    /// Sorted by `path` ascending, capped at 500 entries (`added_count` etc. are full totals).
    pub files: Vec<FileChange>,
    pub added_count: usize,
    pub modified_count: usize,
    pub removed_count: usize,
    pub added_permissions: Vec<String>,
    pub removed_permissions: Vec<String>,
    pub added_capabilities: Vec<String>,
    pub removed_capabilities: Vec<String>,
    pub before: VerificationResult,
    pub after: VerificationResult,
    pub requires_reapproval: bool,
    pub summary: String,
}

/// Reviews replacing the plugin in `old_dir` with `new_dir`, diffing non-excluded files and
/// manifest permissions/capabilities and checking package signatures on both sides.
pub fn review_update(
    old_dir: &Path,
    new_dir: &Path,
    trust: &TrustStore,
) -> Result<UpdateReview, String> {
    let old_summary = summarize_dir(old_dir);
    let new_summary = summarize_dir(new_dir);
    let old_exists = old_dir.is_dir();
    let before = if old_exists {
        verify_plugin_dir(old_dir, trust)
    } else {
        VerificationResult::without_key(SignatureStatus::Unsigned, "new plugin (no previous version)")
    };
    let after = verify_plugin_dir(new_dir, trust);

    let mut old_files = BTreeMap::new();
    if old_exists {
        walk_package(old_dir, |rel, _abs, meta| {
            old_files.insert(rel.to_owned(), meta.len());
            Ok(())
        })?;
    }
    let mut new_files = BTreeMap::new();
    walk_package(new_dir, |rel, _abs, meta| {
        new_files.insert(rel.to_owned(), meta.len());
        Ok(())
    })?;

    let mut all_paths: BTreeSet<&String> = old_files.keys().collect();
    all_paths.extend(new_files.keys());

    let mut changes: Vec<FileChange> = Vec::new();
    for path in all_paths {
        match (old_files.get(path), new_files.get(path)) {
            (None, Some(&new_bytes)) => changes.push(FileChange {
                path: path.clone(),
                kind: "added".to_owned(),
                old_bytes: 0,
                new_bytes,
            }),
            (Some(&old_bytes), None) => changes.push(FileChange {
                path: path.clone(),
                kind: "removed".to_owned(),
                old_bytes,
                new_bytes: 0,
            }),
            (Some(&old_bytes), Some(&new_bytes)) => {
                let same = if old_bytes != new_bytes {
                    false
                } else {
                    files_content_equal(&old_dir.join(path), &new_dir.join(path))?
                };
                if !same {
                    changes.push(FileChange {
                        path: path.clone(),
                        kind: "modified".to_owned(),
                        old_bytes,
                        new_bytes,
                    });
                }
            }
            (None, None) => {}
        }
    }

    changes.sort_by(|a, b| a.path.cmp(&b.path));
    let added_count = changes.iter().filter(|c| c.kind == "added").count();
    let modified_count = changes.iter().filter(|c| c.kind == "modified").count();
    let removed_count = changes.iter().filter(|c| c.kind == "removed").count();
    let truncated_note = if changes.len() > MAX_REVIEW_FILES {
        format!(" (showing first {MAX_REVIEW_FILES})")
    } else {
        String::new()
    };
    changes.truncate(MAX_REVIEW_FILES);

    let added_permissions = set_diff(&new_summary.permissions, &old_summary.permissions);
    let removed_permissions = set_diff(&old_summary.permissions, &new_summary.permissions);
    let added_capabilities = set_diff(&new_summary.capabilities, &old_summary.capabilities);
    let removed_capabilities = set_diff(&old_summary.capabilities, &new_summary.capabilities);

    let id_changed = old_summary.id != new_summary.id;
    let requires_reapproval = id_changed
        || !added_permissions.is_empty()
        || !added_capabilities.is_empty()
        || after.status != SignatureStatus::ValidTrusted;

    let id_label = new_summary
        .id
        .as_deref()
        .or(old_summary.id.as_deref())
        .unwrap_or("unknown-plugin");
    let old_v = old_summary.version.as_deref().unwrap_or("unknown");
    let new_v = new_summary.version.as_deref().unwrap_or("unknown");

    use std::fmt::Write as FmtWrite;
    let mut summary_text = String::new();
    let _ = writeln!(summary_text, "Update {id_label}: {old_v} -> {new_v}");
    if id_changed {
        let _ = writeln!(
            summary_text,
            "Plugin id changes ({} -> {})!",
            old_summary.id.as_deref().unwrap_or("none"),
            new_summary.id.as_deref().unwrap_or("none")
        );
    }
    let _ = writeln!(
        summary_text,
        "Files: {added_count} added, {modified_count} modified, {removed_count} removed{truncated_note}"
    );
    let _ = writeln!(
        summary_text,
        "Permissions added: {}; removed: {}",
        display_list(&added_permissions),
        display_list(&removed_permissions)
    );
    let _ = writeln!(
        summary_text,
        "Capabilities added: {}; removed: {}",
        display_list(&added_capabilities),
        display_list(&removed_capabilities)
    );
    let _ = writeln!(
        summary_text,
        "Signature: {} -> {} ({})",
        before.status.as_str(),
        after.status.as_str(),
        after.detail
    );
    let reason = if id_changed {
        "plugin id changed"
    } else if !added_permissions.is_empty() || !added_capabilities.is_empty() {
        "new permissions or capabilities requested"
    } else if after.status != SignatureStatus::ValidTrusted {
        "new package is not signed by a trusted publisher"
    } else {
        "trusted signature and no new permissions or capabilities"
    };
    let _ = writeln!(
        summary_text,
        "Re-approval required: {} ({reason})",
        if requires_reapproval { "yes" } else { "no" }
    );

    Ok(UpdateReview {
        old_version: old_summary.version,
        new_version: new_summary.version,
        id_changed,
        files: changes,
        added_count,
        modified_count,
        removed_count,
        added_permissions,
        removed_permissions,
        added_capabilities,
        removed_capabilities,
        before,
        after,
        requires_reapproval,
        summary: summary_text,
    })
}

fn files_content_equal(a: &Path, b: &Path) -> Result<bool, String> {
    let mut fa = fs::File::open(a).map_err(|e| format!("cannot open {}: {e}", a.display()))?;
    let mut fb = fs::File::open(b).map_err(|e| format!("cannot open {}: {e}", b.display()))?;
    let mut bufa = [0u8; 8 * 1024];
    let mut bufb = [0u8; 8 * 1024];
    loop {
        let na = fa
            .read(&mut bufa)
            .map_err(|e| format!("cannot read {}: {e}", a.display()))?;
        let mut total_b = 0usize;
        while total_b < na {
            let nb = fb
                .read(&mut bufb[total_b..na])
                .map_err(|e| format!("cannot read {}: {e}", b.display()))?;
            if nb == 0 {
                return Ok(false);
            }
            total_b += nb;
        }
        if na == 0 {
            let mut extra = [0u8; 1];
            let extra_n = fb
                .read(&mut extra)
                .map_err(|e| format!("cannot read {}: {e}", b.display()))?;
            return Ok(extra_n == 0);
        }
        if bufa[..na] != bufb[..na] {
            return Ok(false);
        }
    }
}

fn set_diff(a: &[String], b: &[String]) -> Vec<String> {
    let set_b: BTreeSet<&String> = b.iter().collect();
    let mut out: Vec<String> = a
        .iter()
        .filter(|item| !set_b.contains(item))
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

fn display_list(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use blake2::digest::consts::U64;
    use blake2::{Blake2b, Digest};
    use ed25519_dalek::{Signer, SigningKey};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "pi-rune-sig-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn signing_key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    /// Builds the 42-byte minisign public key base64 (`"Ed" + key_id + pubkey`).
    fn pubkey_b64(key: &SigningKey) -> String {
        let mut raw = Vec::with_capacity(42);
        raw.extend_from_slice(b"Ed");
        let vk = key.verifying_key().to_bytes();
        // 8-byte minisign key_id (arbitrary but fixed per key, matching standard layout).
        raw.extend_from_slice(&vk[..8]);
        raw.extend_from_slice(&vk);
        base64_encode(&raw)
    }

    /// Produces a real prehashed ("ED") minisign `.minisig` file string for `message`.
    fn make_minisig(key: &SigningKey, message: &[u8], trusted_comment: &str) -> String {
        let mut hasher = Blake2b::<U64>::new();
        hasher.update(message);
        let digest = hasher.finalize();
        let sig1 = key.sign(&digest).to_bytes();
        let pk_line_bytes = base64_decode(&pubkey_b64(key)).unwrap();
        let key_id = &pk_line_bytes[2..10];

        let mut bin1 = Vec::with_capacity(74);
        bin1.extend_from_slice(b"ED"); // prehashed algorithm id
        bin1.extend_from_slice(key_id);
        bin1.extend_from_slice(&sig1);

        let mut global_msg = Vec::with_capacity(64 + trusted_comment.len());
        global_msg.extend_from_slice(&sig1);
        global_msg.extend_from_slice(trusted_comment.as_bytes());
        let global_sig = key.sign(&global_msg).to_bytes();

        format!(
            "untrusted comment: signature from pi-rune test key key={}\n{}\ntrusted comment: {trusted_comment}\n{}\n",
            pubkey_b64(key),
            base64_encode(&bin1),
            base64_encode(&global_sig)
        )
    }

    #[test]
    fn canonical_bytes_deterministic_and_exclusions() {
        let d1 = temp_dir("det1");
        let d2 = temp_dir("det2");
        fs::write(d1.join("b.txt"), b"second").unwrap();
        fs::create_dir(d1.join("sub")).unwrap();
        fs::write(d1.join("sub/a.txt"), b"first").unwrap();
        fs::write(d1.join("a.txt"), b"root").unwrap();

        fs::create_dir(d2.join("sub")).unwrap();
        fs::write(d2.join("a.txt"), b"root").unwrap();
        fs::write(d2.join("sub/a.txt"), b"first").unwrap();
        fs::write(d2.join("b.txt"), b"second").unwrap();

        assert_eq!(
            canonical_package_bytes(&d1).unwrap(),
            canonical_package_bytes(&d2).unwrap()
        );

        fs::write(d2.join("plugin.minisig"), b"sig").unwrap();
        fs::write(d2.join("plugin.minisig.pub"), b"pub").unwrap();
        fs::write(d2.join("signature.json"), b"{}").unwrap();
        fs::write(d2.join("state.json"), b"{}").unwrap();
        fs::create_dir(d2.join(".psbc")).unwrap();
        fs::write(d2.join(".psbc/cache.psbc"), b"cache").unwrap();
        fs::write(d2.join("x.psbc"), b"cache").unwrap();
        fs::create_dir(d2.join(".git")).unwrap();
        fs::write(d2.join(".git/HEAD"), b"ref: main").unwrap();
        fs::create_dir(d2.join("data")).unwrap();
        fs::write(d2.join("data/cache.db"), b"data").unwrap();
        fs::create_dir(d2.join("plugin-data")).unwrap();
        fs::write(d2.join("plugin-data/state"), b"data").unwrap();

        assert_eq!(
            canonical_package_bytes(&d1).unwrap(),
            canonical_package_bytes(&d2).unwrap()
        );

        assert!(is_excluded_rel_path("a/.psbc/x.psbc"));
        assert!(is_excluded_rel_path("plugin.minisig"));
        assert!(!is_excluded_rel_path("src/plugin.minisig.rs"));
        assert!(is_excluded_rel_path(".\\plugin.minisig"));

        fs::remove_dir_all(&d1).unwrap();
        fs::remove_dir_all(&d2).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn canonical_bytes_rejects_symlinks_and_limits() {
        use std::os::unix::fs::symlink;
        let dir = temp_dir("symlink");
        fs::write(dir.join("real.txt"), b"hi").unwrap();
        symlink("real.txt", dir.join("link.txt")).unwrap();
        assert!(canonical_package_bytes(&dir).is_err());
        fs::remove_file(dir.join("link.txt")).unwrap();

        symlink("real.txt", dir.join(".git")).unwrap();
        assert!(canonical_package_bytes(&dir).is_err());
        fs::remove_file(dir.join(".git")).unwrap();

        // 8 MiB + 1 single-file limit
        let big = dir.join("big.bin");
        fs::write(&big, vec![0u8; 1024]).unwrap();
        let f = fs::OpenOptions::new().write(true).open(&big).unwrap();
        f.set_len(MAX_FILE_BYTES + 1).unwrap();
        drop(f);
        let err = canonical_package_bytes(&dir).unwrap_err();
        assert!(err.contains("8 MiB"), "{err}");
        fs::remove_file(&big).unwrap();

        // 256-file limit
        for i in 0..(MAX_PACKAGE_FILES + 1) {
            fs::write(dir.join(format!("f{i:04}.txt")), b"").unwrap();
        }
        let err = canonical_package_bytes(&dir).unwrap_err();
        assert!(err.contains("256"), "{err}");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn canonical_bytes_rejects_total_over_16mib() {
        let dir = temp_dir("total-limit");
        for i in 0..3 {
            let path = dir.join(format!("part{i}.bin"));
            let f = fs::File::create(&path).unwrap();
            f.set_len(6 * 1024 * 1024).unwrap(); // sparse 6 MiB files; 3 * 6 = 18 MiB total
        }
        let err = canonical_package_bytes(&dir).unwrap_err();
        assert!(err.contains("16 MiB"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sign_verify_trust_and_tamper_flow() {
        let dir = temp_dir("flow");
        fs::write(dir.join("plugin.json"), br#"{"id":"demo","version":"1.0.0","permissions":[]}"#).unwrap();
        fs::write(dir.join("main.js"), b"console.log('v1');").unwrap();

        // Unsigned before signing.
        let empty_trust = TrustStore::default();
        let r = verify_plugin_dir(&dir, &empty_trust);
        assert_eq!(r.status, SignatureStatus::Unsigned);
        assert_eq!(r.status.as_str(), "unsigned");
        assert_eq!(r.detail, "no plugin.minisig");
        assert!(r.public_key_base64.is_none());

        // Sign canonical bytes with real Ed25519 + Blake2b-512 (prehashed "ED").
        let key = signing_key(7);
        let bytes = canonical_package_bytes(&dir).unwrap();
        let sig_text = make_minisig(&key, &bytes, "timestamp:1700000000\tfile:plugin");
        fs::write(dir.join("plugin.minisig"), &sig_text).unwrap();

        let r = verify_plugin_dir(&dir, &empty_trust);
        assert_eq!(r.status, SignatureStatus::ValidUntrusted, "{:?}", r.detail);
        assert_eq!(r.key_fingerprint.len(), 16);
        assert_eq!(r.trusted_comment.as_deref(), Some("timestamp:1700000000\tfile:plugin"));
        assert_eq!(r.public_key_base64.as_deref(), Some(pubkey_b64(&key).as_str()));

        // Wrong pubkey in TrustStore -> still ValidUntrusted.
        let mut trust = TrustStore::default();
        trust.upsert("Other", &pubkey_b64(&signing_key(8)), 100).unwrap();
        assert_eq!(verify_plugin_dir(&dir, &trust).status, SignatureStatus::ValidUntrusted);

        // Add correct pubkey -> ValidTrusted, detail includes signer name.
        trust.upsert("Alice", &pubkey_b64(&key), 101).unwrap();
        let trusted = verify_plugin_dir(&dir, &trust);
        assert_eq!(trusted.status, SignatureStatus::ValidTrusted);
        assert!(trusted.detail.contains("Alice"), "{}", trusted.detail);

        // verify_package_bytes pure function works too.
        assert_eq!(
            verify_package_bytes(&bytes, &sig_text, &trust).status,
            SignatureStatus::ValidTrusted
        );

        // Tamper a file byte -> Invalid.
        fs::write(dir.join("main.js"), b"console.log('hacked');").unwrap();
        assert_eq!(verify_plugin_dir(&dir, &trust).status, SignatureStatus::Invalid);

        // Excluded runtime state change does NOT invalidate.
        fs::write(dir.join("main.js"), b"console.log('v1');").unwrap();
        fs::write(dir.join("state.json"), b"{\"x\":1}").unwrap();
        fs::create_dir_all(dir.join(".psbc")).unwrap();
        fs::write(dir.join(".psbc/cache"), b"compiled").unwrap();
        assert_eq!(verify_plugin_dir(&dir, &trust).status, SignatureStatus::ValidTrusted);

        // Forged signature: signed by attacker key, but victim's key_id in header and victim pubkey.
        let attacker = signing_key(99);
        let forged = make_minisig(&attacker, &bytes, "forged");
        let mut forged_lines: Vec<String> = forged.lines().map(str::to_owned).collect();
        // Replace embedded pubkey in line 1 with victim pubkey (matching victim key_id).
        forged_lines[0] = format!("untrusted comment: key={}", pubkey_b64(&key));
        // Keep line 2 signed by attacker (attacker key_id != victim key_id, also fails key_id check).
        let forged_text = forged_lines.join("\n");
        assert_eq!(
            verify_package_bytes(&bytes, &forged_text, &trust).status,
            SignatureStatus::Invalid
        );

        // Forged where attacker uses victim's key_id in header too -> Ed25519 check fails.
        let victim_pk_raw = base64_decode(&pubkey_b64(&key)).unwrap();
        let victim_key_id = &victim_pk_raw[2..10];
        let mut attacker_bin1 = base64_decode(
            forged.lines().nth(1).unwrap()
        ).unwrap();
        attacker_bin1[2..10].copy_from_slice(victim_key_id);
        forged_lines[1] = base64_encode(&attacker_bin1);
        let forged2 = forged_lines.join("\n");
        assert_eq!(
            verify_package_bytes(&bytes, &forged2, &trust).status,
            SignatureStatus::Invalid
        );

        // Legacy "Ed" signature rejected when allow_legacy = false.
        let legacy_bytes_sig = key.sign(&bytes).to_bytes();
        let mut legacy_bin1 = Vec::new();
        legacy_bin1.extend_from_slice(b"Ed");
        legacy_bin1.extend_from_slice(victim_key_id);
        legacy_bin1.extend_from_slice(&legacy_bytes_sig);
        let legacy_sig = format!(
            "untrusted comment: key={}\n{}\ntrusted comment: legacy\n{}\n",
            pubkey_b64(&key),
            base64_encode(&legacy_bin1),
            base64_encode(&[0u8; 64])
        );
        let lr = verify_package_bytes(&bytes, &legacy_sig, &trust);
        assert_eq!(lr.status, SignatureStatus::Invalid);

        // Garbage minisig -> Invalid, never panics.
        assert_eq!(
            verify_package_bytes(&bytes, "not a minisig\n", &trust).status,
            SignatureStatus::Invalid
        );

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn external_pub_file_fallback() {
        let dir = temp_dir("pubfallback");
        fs::write(dir.join("init.js"), b"1+1").unwrap();
        let key = signing_key(21);
        let bytes = canonical_package_bytes(&dir).unwrap();
        // Strip embedded pubkey from line 1 like real `minisign -S` output.
        let full_sig = make_minisig(&key, &bytes, "file:plugin");
        let mut lines: Vec<String> = full_sig.lines().map(str::to_owned).collect();
        lines[0] = "untrusted comment: signature from minisign secret key".to_owned();
        fs::write(dir.join("plugin.minisig"), lines.join("\n") + "\n").unwrap();
        fs::write(
            dir.join("plugin.minisig.pub"),
            format!("untrusted comment: minisign public key\n{}\n", pubkey_b64(&key)),
        )
        .unwrap();

        let mut trust = TrustStore::default();
        trust.upsert("Bob", &pubkey_b64(&key), 50).unwrap();
        assert_eq!(verify_plugin_dir(&dir, &trust).status, SignatureStatus::ValidTrusted);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn trust_store_persistence_dedup_remove_and_modes() {
        let dir = temp_dir("trust");
        let path = dir.join("nested").join("trust.json");
        let missing = TrustStore::load(&path);
        assert!(missing.publishers.is_empty());

        let key1 = pubkey_b64(&signing_key(1));
        let key2 = pubkey_b64(&signing_key(2));
        let mut store = TrustStore::default();
        assert!(store.upsert("Alice", &key1, 100).is_ok());
        assert!(store.upsert("bad", "not-a-key", 100).is_err());
        store.upsert("Alice Renamed", &key1, 200).unwrap();
        assert_eq!(store.publishers.len(), 1, "dedup by canonical key");
        assert_eq!(store.name_for_key(&key1), Some("Alice Renamed"));
        assert_eq!(store.publishers[0].added_at, 200);
        store.upsert("Bob", &key2, 300).unwrap();
        assert_eq!(store.publishers.len(), 2);

        store.save(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let loaded = TrustStore::load(&path);
        assert_eq!(loaded, store);
        assert!(loaded.contains_key(&key1));

        assert!(store.remove(&key2));
        assert!(!store.remove(&key2));
        assert!(!store.contains_key(&key2));

        fs::write(&path, b"{corrupt json!!").unwrap();
        let corrupt = TrustStore::load(&path);
        assert!(corrupt.publishers.is_empty());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn review_update_diff_and_reapproval_rules() {
        let old_dir = temp_dir("review-old");
        let new_dir = temp_dir("review-new");
        fs::write(
            old_dir.join("plugin.json"),
            br#"{"id":"acme","version":"1.0.0","permissions":["fs.read"]}"#,
        )
        .unwrap();
        fs::write(old_dir.join("main.js"), b"old").unwrap();
        fs::write(old_dir.join("gone.js"), b"bye").unwrap();

        fs::write(
            new_dir.join("plugin.json"),
            br#"{"id":"acme","version":"1.1.0","permissions":[{"name":"fs.read"},{"id":"net.http"}]}"#,
        )
        .unwrap();
        fs::write(new_dir.join("main.js"), b"new-content").unwrap();
        fs::write(new_dir.join("added.js"), b"added").unwrap();

        let mut trust = TrustStore::default();
        // Both unsigned -> requires reapproval even with trusted=False.
        let r = review_update(&old_dir, &new_dir, &trust).unwrap();
        assert!(r.requires_reapproval);
        assert_eq!(r.old_version.as_deref(), Some("1.0.0"));
        assert_eq!(r.new_version.as_deref(), Some("1.1.0"));
        assert!(!r.id_changed);
        assert_eq!(r.added_count, 1);
        assert_eq!(r.modified_count, 2, "main.js and plugin.json changed: {:?}", r.files);
        assert_eq!(r.removed_count, 1);
        assert_eq!(r.files.len(), 4);
        assert!(r.files.windows(2).all(|w| w[0].path < w[1].path));
        assert_eq!(r.added_permissions, vec!["net.http".to_owned()]);
        assert!(r.removed_permissions.is_empty());
        assert!(r.summary.contains("net.http"));

        // Sign both with same key and add to trust; keep permissions identical + bump version -> no reapproval.
        let key = signing_key(42);
        let pk = pubkey_b64(&key);
        trust.upsert("Acme", &pk, 1).unwrap();

        // Make file sets identical except content change, same permissions & capabilities.
        fs::remove_file(old_dir.join("gone.js")).unwrap();
        fs::write(old_dir.join("added.js"), b"added").unwrap();
        fs::write(
            new_dir.join("plugin.json"),
            br#"{"id":"acme","version":"1.1.0","permissions":["fs.read","net.http"]}"#,
        )
        .unwrap();
        fs::write(
            old_dir.join("plugin.json"),
            br#"{"id":"acme","version":"1.0.0","permissions":["fs.read","net.http"]}"#,
        )
        .unwrap();
        fs::write(old_dir.join("plugin.minisig"), make_minisig(&key, &canonical_package_bytes(&old_dir).unwrap(), "old")).unwrap();
        fs::write(new_dir.join("plugin.minisig"), make_minisig(&key, &canonical_package_bytes(&new_dir).unwrap(), "new")).unwrap();

        let r2 = review_update(&old_dir, &new_dir, &trust).unwrap();
        assert_eq!(r2.before.status, SignatureStatus::ValidTrusted);
        assert_eq!(r2.after.status, SignatureStatus::ValidTrusted);
        // main.js and plugin.json (version bump) are modified; added.js and minisig excluded.
        assert_eq!((r2.added_count, r2.modified_count, r2.removed_count), (0, 2, 0));
        assert!(r2.added_permissions.is_empty());
        assert!(!r2.requires_reapproval, "summary: {}", r2.summary);

        // New untrusted signer for new version -> requires reapproval.
        let other_key = signing_key(43);
        fs::write(
            new_dir.join("plugin.minisig"),
            make_minisig(&other_key, &canonical_package_bytes(&new_dir).unwrap(), "other"),
        )
        .unwrap();
        let r3 = review_update(&old_dir, &new_dir, &trust).unwrap();
        assert_eq!(r3.after.status, SignatureStatus::ValidUntrusted);
        assert!(r3.requires_reapproval);

        // Changing plugin id forces reapproval even when otherwise trusted.
        fs::write(
            new_dir.join("plugin.minisig"),
            make_minisig(&key, &canonical_package_bytes(&new_dir).unwrap(), "new"),
        )
        .unwrap();
        fs::write(
            new_dir.join("plugin.json"),
            br#"{"id":"other-id","version":"1.1.0","permissions":["fs.read","net.http"]}"#,
        )
        .unwrap();
        fs::write(
            new_dir.join("plugin.minisig"),
            make_minisig(&key, &canonical_package_bytes(&new_dir).unwrap(), "new"),
        )
        .unwrap();
        let r4 = review_update(&old_dir, &new_dir, &trust).unwrap();
        assert_eq!(r4.after.status, SignatureStatus::ValidTrusted);
        assert!(r4.id_changed);
        assert!(r4.requires_reapproval);

        fs::remove_dir_all(&old_dir).unwrap();
        fs::remove_dir_all(&new_dir).unwrap();
    }

    #[test]
    fn plugin_toml_parser_handles_arrays_comments_and_multiline() {
        let dir = temp_dir("toml");
        let raw = r#"
# comment
id = "script.demo" # trailing comment with # inside
name = "Demo #1"
version = '0.2.0'
entry = "index.js" # entry comment
capabilities = ["network", "process"] # inline array

[settings]
id = "should-not-override"
"#;
        fs::write(dir.join("plugin.toml"), raw).unwrap();
        let s1 = summarize_dir(&dir);
        assert_eq!(s1.id.as_deref(), Some("script.demo"));
        assert_eq!(s1.version.as_deref(), Some("0.2.0"));
        assert_eq!(s1.entry.as_deref(), Some("index.js"));
        assert_eq!(s1.capabilities, vec!["network".to_owned(), "process".to_owned()]);

        let multiline = r#"
id = "script.demo"
version = "0.3.0"
entry = "main.js"
capabilities = [
  "network", # http
  "workspace-write", "clipboard-read"
]
"#;
        fs::write(dir.join("plugin.toml"), multiline).unwrap();
        let s2 = summarize_dir(&dir);
        assert_eq!(
            s2.capabilities,
            vec!["clipboard-read".to_owned(), "network".to_owned(), "workspace-write".to_owned()]
        );

        let old_raw = r#"id = "script.demo"
version = "0.2.0"
entry = "index.js"
capabilities = ["network"]
"#;
        let new_dir = temp_dir("toml-new");
        fs::write(dir.join("plugin.toml"), old_raw).unwrap();
        fs::write(new_dir.join("plugin.toml"), multiline).unwrap();
        let trust = TrustStore::default();
        let review = review_update(&dir, &new_dir, &trust).unwrap();
        assert_eq!(
            review.added_capabilities,
            vec!["clipboard-read".to_owned(), "workspace-write".to_owned()]
        );
        assert!(review.removed_capabilities.is_empty());
        assert!(review.requires_reapproval);

        fs::remove_dir_all(&dir).unwrap();
        fs::remove_dir_all(&new_dir).unwrap();
    }

    #[test]
    fn base64_roundtrip_and_public_key_vectors() {
        let pk = PublicKey::from_base64("RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3");
        assert!(pk.is_ok());
        for len in 0..100usize {
            let data: Vec<u8> = (0..len).map(|i| (i * 37 % 256) as u8).collect();
            let enc = base64_encode(&data);
            assert_eq!(base64_decode(&enc), Some(data));
        }
        assert!(base64_decode("aGVsbG8").is_none());
        assert_eq!(base64_decode("aGVsbG8="), Some(b"hello".to_vec()));
        assert_eq!(canonical_public_key_base64("RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3").as_deref(), Some("RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3"));
    }
}
