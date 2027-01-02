//! Kurin web service (WP-50/51/52): the axum router, the UI §6.10 security
//! guards, the SQLite store and the operation runner (events, SSE, logs).
//!
//! Design: `docs/ui/ui-architecture-final.md` §3.1/§6.4/§6.7/§6.8/§7.
//!
//! The auth flow:
//!
//! 1. first start generates a 256-bit token into `<data>/token` (0600) and
//!    prints the `…/#token=…` login link exactly once;
//! 2. the frontend exchanges the token for a `kurin_session` cookie
//!    (`HttpOnly; SameSite=Strict`) via `POST /api/v1/session`;
//! 3. every other `/api/v1` call needs that cookie — even on loopback;
//! 4. `DELETE /api/v1/session` logs out, `--rotate-token` starts a fresh
//!    token and invalidates every session.

mod api;
mod assets;
mod auth;
mod collector;
mod config;
mod error;
mod guard;
mod host;
pub mod ops;
mod routes;
mod session;
mod state;
pub mod store;

use std::os::unix::fs::DirBuilderExt;
use std::time::Duration;

use axum::Router;

pub use assets::StaticAssets;
pub use auth::{PasswordStore, TokenStore};
pub use collector::{
    Collection, Collector, CollectorSettings, KurinStatusProvider, RefreshOutcome, StatusProvider,
    DEFAULT_CERT_INTERVAL, DEFAULT_CONCURRENCY, DEFAULT_INTERVAL, DEFAULT_REFRESH_DEDUPE,
    DEFAULT_TIMEOUT, STALE_AFTER,
};
pub use config::{
    default_data_dir, default_listen, validate, ServeOptions, TlsPaths, DEFAULT_LISTEN,
};
pub use error::{ApiError, Diagnostic, Label};
pub use host::HostAllowlist;
pub use ops::{
    BusRegistry, KurinBackend, LogFilter, LogPage, OpContext, OpExecution, OpRunner,
    OperationBackend, RouterLayer, SubmitRequest,
};
pub use routes::router;
pub use session::{AuthMethod, SessionRecord, SessionStore, SESSION_COOKIE, SESSION_TTL};
pub use state::AppState;
pub use store::{
    ClusterRecord, ConfigRevision, Lifecycle, NewOperation, OperationFilter, OperationRecord,
    OperationState, PackageRegistration, RevisionSummary, SnapshotRecord, Store, StoreError,
    StoreOptions, SECRET_SENTINEL,
};

/// Failures of `kurin serve` itself (bad arguments, IO).
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("serve 参数错误：{0}")]
    InvalidArgs(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Result of [`startup`]: the ready state plus startup status metadata.
pub struct Startup {
    pub state: AppState,
    /// A token was generated (first start or `--rotate-token`): the caller
    /// prints the login link exactly once (unless `--disable-token` is set).
    pub fresh_token: bool,
    /// Optional human-readable notice about password auth initialization.
    pub auth_notice: Option<String>,
}

/// Validate `opts`, load (create/rotate) auth stores and build the state.
pub fn startup(opts: &ServeOptions) -> Result<Startup, ServeError> {
    let (token, fresh, password, auth_notice) = load_auth(opts)?;
    let store = Store::open_with(StoreOptions::new(&opts.data_dir))?;
    let backend = std::sync::Arc::new(KurinBackend::new(store.clone()));
    startup_with_backend_and_store(opts, token, fresh, password, auth_notice, store, backend)
}

/// [`startup`] with a caller-supplied backend (tests drive deterministic
/// operations without SSH).
pub fn startup_with_backend(
    opts: &ServeOptions,
    backend: std::sync::Arc<dyn OperationBackend>,
) -> Result<Startup, ServeError> {
    let (token, fresh, password, auth_notice) = load_auth(opts)?;
    let store = Store::open_with(StoreOptions::new(&opts.data_dir))?;
    startup_with_backend_and_store(opts, token, fresh, password, auth_notice, store, backend)
}

fn load_auth(
    opts: &ServeOptions,
) -> Result<(TokenStore, bool, PasswordStore, Option<String>), ServeError> {
    validate(opts).map_err(ServeError::InvalidArgs)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&opts.data_dir)?;
    let (mut token, mut fresh) = TokenStore::load_or_create(&opts.data_dir)?;
    if opts.rotate_token {
        token.rotate()?;
        fresh = true;
    }
    let (password, auth_notice) =
        PasswordStore::load_or_init(&opts.data_dir, opts).map_err(ServeError::InvalidArgs)?;
    if opts.disable_token && !password.is_configured() {
        return Err(ServeError::InvalidArgs(
            "启用 --disable-token 时必须先配置管理员账号密码（通过 KURIN_ADMIN_PASSWORD / KURIN_ADMIN_PASSWORD_HASH / --admin-password-file 或已有 auth.json）".into(),
        ));
    }
    Ok((token, fresh, password, auth_notice))
}

fn startup_with_backend_and_store(
    opts: &ServeOptions,
    token: TokenStore,
    fresh: bool,
    password: PasswordStore,
    auth_notice: Option<String>,
    store: Store,
    backend: std::sync::Arc<dyn OperationBackend>,
) -> Result<Startup, ServeError> {
    let state = AppState::new(opts, token, password, store, backend)?;
    Ok(Startup {
        state,
        fresh_token: fresh,
        auth_notice,
    })
}

/// Run the server until SIGINT/SIGTERM, then drain: `/api/v1` answers 503,
/// in-flight requests get 30 s to finish (UI §6.4/§7).
pub async fn serve(opts: ServeOptions) -> Result<(), ServeError> {
    let startup = startup(&opts)?;
    install_logger(startup.state.bus_registry());
    if let Some(notice) = startup.auth_notice.as_deref() {
        eprintln!("[serve] {notice}");
    }
    if let Some(user) = startup.state.admin_username() {
        let token_status = if startup.state.token_enabled() {
            "备用启用"
        } else {
            "已禁用"
        };
        eprintln!("[serve] 已启用账号密码登录（管理员：{user}；令牌登录：{token_status}）");
    }
    if startup.fresh_token && startup.state.token_enabled() {
        println!(
            "登录链接（仅此一次）：{}",
            login_url(&opts, startup.state.token_value())
        );
        eprintln!(
            "[serve] 令牌已写入 {}（0600）；丢失令牌时用 `kurin serve --rotate-token` 重新生成",
            opts.data_dir.join("token").display()
        );
    }
    if !opts.listen.ip().is_loopback() && opts.tls.is_none() {
        eprintln!(
            "[serve] 警告：明文 HTTP 监听非回环地址 {}，令牌与会话 cookie 将以明文传输",
            opts.listen
        );
    }
    let assets = startup.state.assets();
    if assets.is_empty() {
        tracing::info!("未嵌入前端（构建时没有 --features ui）");
    } else {
        tracing::info!(files = assets.len(), "已嵌入前端 gzip 资源");
    }
    let collector_task = startup.state.collector().start();

    let app: Router = router(startup.state.clone());
    let handle = axum_server::Handle::new();
    let draining = drain(handle.clone(), startup.state.clone());
    let drain_task = tokio::spawn(draining);
    match opts.tls.as_ref() {
        Some(tls) => {
            install_crypto_provider();
            let config =
                axum_server::tls_rustls::RustlsConfig::from_pem_file(&tls.cert, &tls.key).await?;
            axum_server::bind_rustls(opts.listen, config)
                .handle(handle)
                .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>())
                .await?;
        }
        None => {
            axum_server::bind(opts.listen)
                .handle(handle)
                .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>())
                .await?;
        }
    }
    let _ = drain_task.await;
    // The drain flipped the collector's cancellation token; joining keeps
    // a late scheduling round from racing the process exit.
    let _ = collector_task.await;
    startup.state.runner().finish_shutdown().await;
    Ok(())
}

/// On the shutdown signal: flip the drain flag (API → 503), stop accepting
/// and give in-flight requests 30 s.
async fn drain(handle: axum_server::Handle<std::net::SocketAddr>, state: AppState) {
    shutdown_signal().await;
    state.begin_shutdown();
    state.runner().begin_shutdown();
    tracing::info!(target: guard::REQUEST_TARGET, "shutdown signal received; draining");
    handle.graceful_shutdown(Some(Duration::from_secs(30)));
}

/// SIGINT or SIGTERM, whichever comes first.
async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut terminate = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = ctrl_c => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = ctrl_c.await;
    }
}

/// The one-time login link (UI §3.1). Loopback bindings print `127.0.0.1`;
/// a widened listener uses the first `--public-host`, else its own address.
fn login_url(opts: &ServeOptions, token: String) -> String {
    let scheme = if opts.tls.is_some() { "https" } else { "http" };
    let authority = if opts.listen.ip().is_loopback() {
        format!("127.0.0.1:{}", opts.listen.port())
    } else {
        opts.public_hosts
            .iter()
            .find(|host| !host.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| opts.listen.to_string())
    };
    format!("{scheme}://{authority}/#token={token}")
}

/// stderr log at INFO. Request logs use the `kurin_server::request` target
/// (see [`guard::REQUEST_TARGET`]) so they stay separable from operation
/// output. WP-52 will compose the per-operation `TracingLayer` into this
/// subscriber instead of installing a second global one.
fn install_logger(registry: BusRegistry) {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    use tracing_subscriber::Layer;

    let _ = tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_target(true)
                .with_filter(tracing::level_filters::LevelFilter::INFO),
        )
        .with(RouterLayer::new(registry))
        .try_init();
}

/// rustls needs one process-wide crypto provider; ring is what russh and
/// kurin-kube already ship (UI §5.2), so no second crypto library links in.
fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
