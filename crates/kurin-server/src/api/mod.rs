//! Cluster, configuration and operation endpoints (UI §7, WP-52) plus
//! the WP-54 surface: meta, schema, config utilities, plan preview, node
//! probing/parsing, the addon catalog and package management.

pub(crate) mod clusters;
pub(crate) mod operations;
pub(crate) mod wp54;

use std::net::SocketAddr;

use axum::extract::connect_info::ConnectInfo;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::Extension;
use axum::Router;
use sha2::{Digest, Sha256};

use crate::session;
use crate::state::AppState;

/// Routes merged into the main router.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(wp54::router())
        .route(
            "/api/v1/clusters",
            get(clusters::list).post(clusters::create),
        )
        .route(
            "/api/v1/clusters/import-kubeconfig",
            post(clusters::import_kubeconfig),
        )
        .route("/api/v1/clusters/{name}", get(clusters::detail))
        .route(
            "/api/v1/clusters/{name}/config",
            get(clusters::get_config).put(clusters::put_config),
        )
        .route(
            "/api/v1/clusters/{name}/kubeconfig",
            axum::routing::put(clusters::update_kubeconfig),
        )
        .route(
            "/api/v1/clusters/{name}/sync",
            post(clusters::sync_from_cluster),
        )
        .route("/api/v1/clusters/{name}/refresh", post(clusters::refresh))
        .route("/api/v1/clusters/{name}/archive", post(clusters::archive))
        .route("/api/v1/clusters/{name}/nodes", post(clusters::add_nodes))
        .route(
            "/api/v1/clusters/{name}/operations",
            post(operations::submit),
        )
        .route("/api/v1/operations", get(operations::list))
        .route("/api/v1/operations/{id}", get(operations::detail))
        .route("/api/v1/operations/{id}/events", get(operations::events))
        .route("/api/v1/operations/{id}/logs", get(operations::logs))
        .route("/api/v1/operations/{id}/cancel", post(operations::cancel))
        .route("/api/v1/operations/{id}/retry", post(operations::retry))
}

/// Actor recorded on an operation: a short hash of the session id plus the
/// peer address (UI §6.7). The raw cookie value is a bearer credential and
/// never reaches the database.
pub(crate) fn actor(
    state: &AppState,
    headers: &HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> String {
    let session_id = session::cookie_value(headers, session::SESSION_COOKIE).unwrap_or_default();
    let username = state.get_session(&session_id).and_then(|r| r.username);
    let digest = Sha256::digest(session_id.as_bytes());
    let short = digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let ip = peer
        .map(|Extension(ConnectInfo(addr))| addr.ip().to_string())
        .unwrap_or_else(|| "unknown".into());
    match username {
        Some(user) => format!("{user}:{short}@{ip}"),
        None => format!("{short}@{ip}"),
    }
}
