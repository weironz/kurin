//! The bootstrap access token (UI §3.1 / §6.10).
//!
//! Generated once on the first start, stored in `<data>/token` with 0600 and
//! printed exactly once as a `#token=` login link. `--rotate-token` replaces
//! it, which also invalidates every session. The value must never appear in
//! logs, events or error text (R8); [`TokenStore::current`] exists only so
//! the one-time link can be built.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use rand::Rng;
use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::config::ServeOptions;

/// Token entropy (256-bit), hex-encoded to 64 characters.
const TOKEN_BYTES: usize = 32;

/// File name of the token inside the data directory.
const TOKEN_FILE: &str = "token";

/// File name of the persisted admin password credential inside `<data>`.
const AUTH_FILE: &str = "auth.json";

/// Default administrator username when password auth is configured without an
/// explicit username.
pub const DEFAULT_ADMIN_USERNAME: &str = "admin";

/// Minimum password length (characters).
pub const MIN_PASSWORD_LEN: usize = 8;

/// bcrypt silently truncates inputs longer than 72 bytes; reject longer
/// passwords upfront so users are never surprised.
pub const MAX_PASSWORD_BYTES: usize = 72;

/// bcrypt cost factor (2^10 rounds: strong against offline brute force while
/// keeping interactive login & tests responsive).
const BCRYPT_COST: u32 = 10;

/// Login failure rate-limit window and threshold per client IP.
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(300);
const RATE_LIMIT_MAX_FAILURES: usize = 10;
const RATE_LIMIT_MAX_KEYS: usize = 4096;

/// The current access token, backed by `<data>/token`.
#[derive(Debug)]
pub struct TokenStore {
    path: PathBuf,
    current: String,
}

impl TokenStore {
    /// Load `<data>/token`, creating it (0600) on the first start. The
    /// returned flag tells the caller to print the one-time login link.
    pub fn load_or_create(data_dir: &Path) -> io::Result<(Self, bool)> {
        let path = data_dir.join(TOKEN_FILE);
        if let Ok(text) = fs::read_to_string(&path) {
            let token = text.trim();
            if !token.is_empty() {
                return Ok((
                    Self {
                        path,
                        current: token.to_string(),
                    },
                    false,
                ));
            }
        }
        let store = Self {
            path,
            current: random_hex(TOKEN_BYTES),
        };
        store.persist()?;
        Ok((store, true))
    }

    /// Replace the token with a fresh one and persist it. Callers must also
    /// drop every session (see [`crate::state::AppState::rotate_token`]).
    pub fn rotate(&mut self) -> io::Result<()> {
        self.current = random_hex(TOKEN_BYTES);
        self.persist()
    }

    /// Constant-time check of a presented token.
    pub fn verify(&self, presented: &str) -> bool {
        constant_time_eq(presented.as_bytes(), self.current.as_bytes())
    }

    /// The raw token value. Only for building the one-time login link;
    /// never log or serialize it.
    pub fn current(&self) -> &str {
        &self.current
    }

    /// Write the token atomically: a 0600 temp file, then rename over the
    /// old value so a crash never leaves a truncated token behind.
    fn persist(&self) -> io::Result<()> {
        let tmp = self.path.with_extension("tmp");
        write_private(&tmp, &self.current)?;
        fs::rename(&tmp, &self.path)
    }
}

/// Write `content` (plus newline) to `path` with mode 0600.
fn write_private(path: &Path, content: &str) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(content.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()
}

/// `n` random bytes as lowercase hex: tokens and session ids.
pub(super) fn random_hex(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    rand::rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Constant-time equality: no early exit on the first differing byte, so a
/// timing side channel cannot reveal how much of a guessed token matched.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// Validate an administrator username (`1..=64` ASCII `[A-Za-z0-9._-]`).
pub fn validate_username(raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err("用户名长度必须在 1 到 64 个字符之间".into());
    }
    if trimmed != raw {
        return Err("用户名不能包含前后空白字符".into());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err("用户名只能包含字母、数字、点(.)、下划线(_)或连字符(-)".into());
    }
    Ok(())
}

/// Validate a plaintext password (`8..=72` bytes).
pub fn validate_password(password: &str) -> Result<(), String> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(format!("密码长度至少需要 {MIN_PASSWORD_LEN} 位"));
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(format!("密码长度不能超过 {MAX_PASSWORD_BYTES} 字节"));
    }
    Ok(())
}

/// Basic structural check on a pre-computed bcrypt hash (`$2a$` / `$2b$` / `$2y$`).
pub fn validate_bcrypt_hash(hash: &str) -> Result<(), String> {
    let valid_prefix =
        hash.starts_with("$2a$") || hash.starts_with("$2b$") || hash.starts_with("$2y$");
    if !valid_prefix || hash.len() != 60 {
        return Err("KURIN_ADMIN_PASSWORD_HASH 不是合法的 bcrypt 哈希（应为 60 字符的 $2a$/$2b$/$2y$ 哈希）".into());
    }
    Ok(())
}

/// Hash a validated plaintext password with bcrypt.
pub fn hash_password(password: &str) -> Result<String, String> {
    validate_password(password)?;
    bcrypt::hash(password, BCRYPT_COST).map_err(|e| format!("密码哈希失败：{e}"))
}

/// Persisted administrator credential stored in `<data>/auth.json` (0600).
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredCredential {
    pub username: String,
    pub password_hash: String,
    pub updated_at: String,
    #[serde(default)]
    pub source: String,
}

impl std::fmt::Debug for StoredCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredCredential")
            .field("username", &self.username)
            .field("password_hash", &"[REDACTED]")
            .field("updated_at", &self.updated_at)
            .field("source", &self.source)
            .finish()
    }
}

/// Administrator password store backed by `<data>/auth.json` (0600).
#[derive(Debug)]
pub struct PasswordStore {
    path: PathBuf,
    credential: Option<StoredCredential>,
}

impl PasswordStore {
    /// Load `<data>/auth.json` if present, or initialize it from `ServeOptions`.
    ///
    /// Returns `(store, optional_startup_notice)`. Existing persisted credentials
    /// are preserved across restarts unless `opts.reset_admin_password` is true,
    /// so passwords changed in the UI are never silently reverted by an `.env`
    /// bootstrap password.
    pub fn load_or_init(
        data_dir: &Path,
        opts: &ServeOptions,
    ) -> Result<(Self, Option<String>), String> {
        let path = data_dir.join(AUTH_FILE);
        let existing = if path.exists() {
            let text = fs::read_to_string(&path)
                .map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
            let cred: StoredCredential = serde_json::from_str(&text)
                .map_err(|e| format!("解析 {} 失败：{e}", path.display()))?;
            validate_username(&cred.username)?;
            validate_bcrypt_hash(&cred.password_hash)?;
            Some(cred)
        } else {
            None
        };

        let has_bootstrap = opts.admin_password.is_some() || opts.admin_password_hash.is_some();

        if let Some(cred) = existing {
            if !opts.reset_admin_password {
                let notice = if has_bootstrap && cred.source == "ui" {
                    Some(format!(
                        "检测到通过 UI 修改的持久化密码（{}），已忽略环境变量中的初始密码；如需强制重置请加 --reset-admin-password",
                        path.display()
                    ))
                } else {
                    None
                };
                return Ok((
                    Self {
                        path,
                        credential: Some(cred),
                    },
                    notice,
                ));
            }
            if !has_bootstrap {
                return Err(
                    "指定了 --reset-admin-password，但未提供 KURIN_ADMIN_PASSWORD / KURIN_ADMIN_PASSWORD_HASH / --admin-password-file".into(),
                );
            }
        } else if opts.reset_admin_password && !has_bootstrap {
            return Err(
                "指定了 --reset-admin-password，但未提供 KURIN_ADMIN_PASSWORD / KURIN_ADMIN_PASSWORD_HASH / --admin-password-file".into(),
            );
        }

        if has_bootstrap {
            let username = opts
                .admin_username
                .clone()
                .unwrap_or_else(|| DEFAULT_ADMIN_USERNAME.to_string());
            validate_username(&username)?;
            let password_hash = match (&opts.admin_password_hash, &opts.admin_password) {
                (Some(hash), None) => {
                    validate_bcrypt_hash(hash)?;
                    hash.clone()
                }
                (None, Some(plain)) => hash_password(plain)?,
                _ => unreachable!("validate() rejects both set"),
            };
            let mut store = Self {
                path,
                credential: None,
            };
            store
                .update(username, password_hash, "env")
                .map_err(|e| format!("写入 {} 失败：{e}", store.path.display()))?;
            let notice = if opts.reset_admin_password {
                Some(format!(
                    "已重置管理员密码并持久化至 {}",
                    store.path.display()
                ))
            } else {
                None
            };
            return Ok((store, notice));
        }

        Ok((
            Self {
                path,
                credential: None,
            },
            None,
        ))
    }

    pub fn is_configured(&self) -> bool {
        self.credential.is_some()
    }

    pub fn username(&self) -> Option<String> {
        self.credential.as_ref().map(|c| c.username.clone())
    }

    pub fn credential(&self) -> Option<StoredCredential> {
        self.credential.clone()
    }

    /// Persist a new username + bcrypt hash atomically with mode 0600.
    pub fn update(
        &mut self,
        username: String,
        password_hash: String,
        source: &str,
    ) -> io::Result<StoredCredential> {
        let cred = StoredCredential {
            username,
            password_hash,
            updated_at: now_rfc3339(),
            source: source.to_string(),
        };
        let json = serde_json::to_string_pretty(&cred).map_err(io::Error::other)?;
        let tmp = self.path.with_extension("json.tmp");
        write_private(&tmp, &json)?;
        fs::rename(&tmp, &self.path)?;
        self.credential = Some(cred.clone());
        Ok(cred)
    }
}

/// Verify `(username, password)` against a stored credential.
/// Always runs `bcrypt::verify` before checking the username so response timing
/// does not reveal whether the username matched.
pub fn verify_credential(cred: &StoredCredential, username: &str, password: &str) -> bool {
    let pw_ok = bcrypt::verify(password, &cred.password_hash).unwrap_or(false);
    let user_ok = constant_time_eq(username.as_bytes(), cred.username.as_bytes());
    pw_ok && user_ok
}

fn now_rfc3339() -> String {
    OffsetDateTime::from(SystemTime::now())
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into())
}

/// Sliding-window login failure rate limiter keyed by client IP.
#[derive(Default)]
pub struct LoginRateLimiter {
    failures: Mutex<HashMap<String, Vec<Instant>>>,
}

impl LoginRateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return `Err(retry_after_secs)` when `key` has reached the failure cap
    /// inside the sliding window.
    pub fn check(&self, key: &str) -> Result<(), u64> {
        let now = Instant::now();
        let mut map = self.failures.lock().expect("login limiter poisoned");
        let Some(entries) = map.get_mut(key) else {
            return Ok(());
        };
        entries.retain(|ts| now.duration_since(*ts) < RATE_LIMIT_WINDOW);
        if entries.is_empty() {
            map.remove(key);
            return Ok(());
        }
        if entries.len() >= RATE_LIMIT_MAX_FAILURES {
            let oldest = entries[0];
            let wait = RATE_LIMIT_WINDOW
                .saturating_sub(now.duration_since(oldest))
                .as_secs()
                .max(1);
            return Err(wait);
        }
        Ok(())
    }

    pub fn record_failure(&self, key: &str) {
        let now = Instant::now();
        let mut map = self.failures.lock().expect("login limiter poisoned");
        if map.len() >= RATE_LIMIT_MAX_KEYS && !map.contains_key(key) {
            map.retain(|_, v| {
                v.retain(|ts| now.duration_since(*ts) < RATE_LIMIT_WINDOW);
                !v.is_empty()
            });
            if map.len() >= RATE_LIMIT_MAX_KEYS {
                map.clear();
            }
        }
        let entries = map.entry(key.to_string()).or_default();
        entries.retain(|ts| now.duration_since(*ts) < RATE_LIMIT_WINDOW);
        entries.push(now);
    }

    pub fn reset(&self, key: &str) {
        self.failures
            .lock()
            .expect("login limiter poisoned")
            .remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_start_creates_a_0600_token_exactly_once() {
        let dir = tempfile::tempdir().unwrap();
        let (store, created) = TokenStore::load_or_create(dir.path()).unwrap();
        assert!(created);
        assert_eq!(store.current().len(), TOKEN_BYTES * 2);

        use std::os::unix::fs::MetadataExt;
        let mode = fs::metadata(dir.path().join(TOKEN_FILE)).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);

        // A restart keeps the same token and does not ask for a re-print.
        let (reloaded, created_again) = TokenStore::load_or_create(dir.path()).unwrap();
        assert!(!created_again);
        assert_eq!(reloaded.current(), store.current());
    }

    #[test]
    fn rotate_replaces_the_token_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, _) = TokenStore::load_or_create(dir.path()).unwrap();
        let before = store.current().to_string();
        store.rotate().unwrap();
        assert_ne!(store.current(), before);

        let (reloaded, _) = TokenStore::load_or_create(dir.path()).unwrap();
        assert_eq!(reloaded.current(), store.current());
        assert!(!reloaded.verify(&before));
        assert!(reloaded.verify(store.current()));
    }

    #[test]
    fn verify_rejects_prefixes_and_case_flips() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = TokenStore::load_or_create(dir.path()).unwrap();
        let token = store.current();
        assert!(!store.verify(&token[..token.len() - 1]));
        assert!(!store.verify(&token.to_uppercase()));
        assert!(!store.verify(""));
    }
}
