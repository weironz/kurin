//! Shared server state: the token store, the sessions, the host allowlist
//! and the drain flag, all behind one `Arc` handed to the router.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::assets::StaticAssets;
use crate::auth::{LoginRateLimiter, PasswordStore, StoredCredential, TokenStore};
use crate::collector::Collector;
use crate::config::ServeOptions;
use crate::host::HostAllowlist;
use crate::ops::{BusRegistry, OpRunner, OperationBackend};
use crate::session::{AuthMethod, Session, SessionRecord, SessionStore};
use crate::store::{Store, StoreError};

/// Cloneable handle to the server state.
#[derive(Clone)]
pub struct AppState(Arc<Inner>);

struct Inner {
    token: Mutex<TokenStore>,
    password: Mutex<PasswordStore>,
    token_enabled: bool,
    login_limiter: LoginRateLimiter,
    sessions: SessionStore,
    hosts: HostAllowlist,
    version: &'static str,
    shutdown: AtomicBool,
    secure_cookies: bool,
    store: Store,
    runner: OpRunner,
    collector: Collector,
    assets: std::sync::RwLock<StaticAssets>,
}

impl AppState {
    /// Wrap an already loaded token store and open the store/runner.
    ///
    /// Startup recovery happens here: operations left `queued`/`running` by
    /// a previous process become `interrupted` before the API serves a
    /// request (UI §6.4).
    pub fn new(
        opts: &ServeOptions,
        token: TokenStore,
        password: PasswordStore,
        store: Store,
        backend: Arc<dyn OperationBackend>,
    ) -> Result<Self, StoreError> {
        let registry = BusRegistry::new();
        let runner = OpRunner::new(
            store.clone(),
            backend,
            opts.max_concurrent_ops,
            registry.clone(),
        );
        runner.recover_interrupted()?;
        let collector = Collector::new(store.clone());
        Ok(Self(Arc::new(Inner {
            token: Mutex::new(token),
            password: Mutex::new(password),
            token_enabled: !opts.disable_token,
            login_limiter: LoginRateLimiter::new(),
            sessions: SessionStore::new(),
            hosts: HostAllowlist::new(opts.listen.port(), &opts.public_hosts),
            version: env!("CARGO_PKG_VERSION"),
            shutdown: AtomicBool::new(false),
            secure_cookies: opts.tls.is_some(),
            store,
            runner,
            collector,
            assets: std::sync::RwLock::new(StaticAssets::embedded()),
        })))
    }

    /// The SQLite store (clusters, revisions, operations).
    pub fn store(&self) -> &Store {
        &self.0.store
    }

    /// The operation runner.
    pub fn runner(&self) -> &OpRunner {
        &self.0.runner
    }

    /// The embedded SPA assets (WP-55).
    pub fn assets(&self) -> StaticAssets {
        self.0
            .assets
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Replace the asset set (tests, and a future `serve --dev`).
    pub fn set_assets(&self, assets: StaticAssets) {
        *self
            .0
            .assets
            .write()
            .unwrap_or_else(|error| error.into_inner()) = assets;
    }

    /// The status collector (WP-53).
    pub fn collector(&self) -> &Collector {
        &self.0.collector
    }

    /// Bus registry used by the process-wide tracing router.
    pub fn bus_registry(&self) -> BusRegistry {
        self.0.runner.registry()
    }

    /// kurin version reported by `/api/v1/meta` and the session info.
    pub fn version(&self) -> &'static str {
        self.0.version
    }

    /// Whether bootstrap token login is enabled.
    pub fn token_enabled(&self) -> bool {
        self.0.token_enabled
    }

    /// Whether administrator username + password authentication is configured.
    pub fn has_password(&self) -> bool {
        self.password().is_configured()
    }

    /// Configured administrator username, if password auth is enabled.
    pub fn admin_username(&self) -> Option<String> {
        self.password().username()
    }

    /// Clone of the stored credential for off-thread bcrypt verification.
    pub(crate) fn password_credential(&self) -> Option<StoredCredential> {
        self.password().credential()
    }

    /// Persist a new administrator credential and drop every existing session.
    pub(crate) fn update_password(
        &self,
        username: String,
        password_hash: String,
        source: &str,
    ) -> std::io::Result<StoredCredential> {
        let cred = self.password().update(username, password_hash, source)?;
        self.0.sessions.invalidate_all();
        Ok(cred)
    }

    /// Constant-time token check (the login exchange).
    pub fn verify_token(&self, presented: &str) -> bool {
        self.0.token_enabled && self.token().verify(presented)
    }

    /// Check login failure rate limit for `key` (client IP).
    pub(crate) fn check_login_rate(&self, key: &str) -> Result<(), u64> {
        self.0.login_limiter.check(key)
    }

    /// Record a failed login attempt for `key` (client IP).
    pub(crate) fn record_login_failure(&self, key: &str) {
        self.0.login_limiter.record_failure(key);
    }

    /// Reset failed login counter for `key` after a successful login.
    pub(crate) fn reset_login_rate(&self, key: &str) {
        self.0.login_limiter.reset(key);
    }

    /// Generate a fresh token, persist it and drop every session
    /// (`kurin serve --rotate-token`).
    pub fn rotate_token(&self) -> std::io::Result<()> {
        self.token().rotate()?;
        self.0.sessions.invalidate_all();
        Ok(())
    }

    /// The current token value — only for building the one-time login link.
    pub(crate) fn token_value(&self) -> String {
        self.token().current().to_string()
    }

    /// Create a session (the login exchange succeeded).
    pub fn create_session(&self, auth_method: AuthMethod, username: Option<String>) -> Session {
        self.0.sessions.create(auth_method, username)
    }

    /// True when `id` names a live session.
    pub fn validate_session(&self, id: &str) -> bool {
        self.0.sessions.validate(id)
    }

    /// Metadata of a live session, if any.
    pub fn get_session(&self, id: &str) -> Option<SessionRecord> {
        self.0.sessions.get(id)
    }

    /// Remove a session (logout).
    pub fn remove_session(&self, id: &str) {
        self.0.sessions.remove(id);
    }

    /// Deadline of a live session, if any.
    pub fn session_deadline(&self, id: &str) -> Option<SystemTime> {
        self.0.sessions.deadline(id)
    }

    /// `Host` allowlist check (UI §6.10).
    pub fn allowed_host(&self, host: &str) -> bool {
        self.0.hosts.allows(host)
    }

    /// Enter drain mode: `/api/v1` answers 503 while in-flight requests
    /// finish (UI §7).
    pub fn begin_shutdown(&self) {
        self.0.shutdown.store(true, Ordering::SeqCst);
        // Draining stops the collector loop too; in-flight collections
        // finish their write without starting new ones.
        self.0.collector.shutdown();
    }

    /// True once the shutdown started.
    pub fn is_shutting_down(&self) -> bool {
        self.0.shutdown.load(Ordering::SeqCst)
    }

    /// Whether cookies carry the `Secure` attribute (TLS only).
    pub fn secure_cookies(&self) -> bool {
        self.0.secure_cookies
    }

    fn token(&self) -> std::sync::MutexGuard<'_, TokenStore> {
        self.0.token.lock().expect("token store poisoned")
    }

    fn password(&self) -> std::sync::MutexGuard<'_, PasswordStore> {
        self.0.password.lock().expect("password store poisoned")
    }
}
