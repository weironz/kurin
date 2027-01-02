//! Router and handlers (WP-50 surface: `/healthz`, `/session` and a
//! placeholder `/api/v1/meta`; cluster and operation APIs are merged from
//! [`crate::api`]).

use std::net::SocketAddr;
use std::time::SystemTime;

use axum::extract::connect_info::ConnectInfo;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use kurin_api::{
    AuthMethodsResponse, ChangePasswordRequest, ChangePasswordResponse, Healthz, LoginRequest,
    MetaResponse, SessionInfo,
};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::auth;
use crate::error::ApiError;
use crate::guard;
use crate::session::{self, AuthMethod};
use crate::state::AppState;

/// The WP-50 API surface behind the UI §6.10 guards. Layers run
/// outermost-last: the request logger wraps the guards, the guards wrap the
/// handlers (and the 404 fallback).
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/v1/healthz", get(healthz))
        .route("/api/v1/auth/methods", get(auth_methods))
        .route("/api/v1/auth/password", put(change_password))
        .route(
            "/api/v1/session",
            get(session_info)
                .post(create_session)
                .delete(delete_session),
        )
        .route("/api/v1/meta", get(meta))
        .merge(crate::api::router())
        .fallback(crate::assets::fallback)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            guard::guard,
        ))
        .layer(axum::middleware::from_fn(guard::log_request))
        .with_state(state)
}

/// `GET /healthz` — liveness, no auth (UI §6.10 exempts it).
async fn healthz() -> Json<Healthz> {
    Json(Healthz {
        status: "ok".to_string(),
    })
}

/// `GET /api/v1/auth/methods` — public capability probe for the login page.
async fn auth_methods(State(state): State<AppState>) -> Json<AuthMethodsResponse> {
    Json(AuthMethodsResponse {
        password: state.has_password(),
        token: state.token_enabled(),
    })
}

/// `POST /api/v1/session`: exchange either the bootstrap token or
/// `username` + `password` for an `HttpOnly; SameSite=Strict` session cookie.
async fn create_session(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    body: Result<Json<LoginRequest>, JsonRejection>,
) -> Response {
    let Json(body) = match body {
        Ok(body) => body,
        Err(rejection) => return ApiError::bad_json(&rejection).into_response(),
    };

    let client_ip = peer
        .map(|Extension(ConnectInfo(addr))| addr.ip().to_string())
        .unwrap_or_else(|| "unknown".into());

    if let Err(wait_secs) = state.check_login_rate(&client_ip) {
        return ApiError::TooManyRequests(format!("登录失败次数过多，请 {wait_secs} 秒后重试"))
            .into_response();
    }

    let token_presented = body
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_password_fields = body.username.is_some() || body.password.is_some();

    let (auth_method, username) = if let Some(token) = token_presented {
        if !state.token_enabled() {
            state.record_login_failure(&client_ip);
            return ApiError::unauthorized("令牌登录已禁用，请使用账号密码登录").into_response();
        }
        if !state.verify_token(token) {
            state.record_login_failure(&client_ip);
            return ApiError::unauthorized("令牌无效").into_response();
        }
        (AuthMethod::Token, state.admin_username())
    } else if has_password_fields {
        let user = body.username.as_deref().unwrap_or("").trim().to_string();
        let pass = body.password.as_deref().unwrap_or("").to_string();
        if user.is_empty() || pass.is_empty() {
            return ApiError::BadRequest("请输入用户名和密码".into()).into_response();
        }
        let Some(cred) = state.password_credential() else {
            state.record_login_failure(&client_ip);
            return ApiError::unauthorized("尚未配置账号密码登录，请使用访问令牌登录")
                .into_response();
        };
        let verified =
            tokio::task::spawn_blocking(move || auth::verify_credential(&cred, &user, &pass))
                .await
                .unwrap_or(false);
        if !verified {
            state.record_login_failure(&client_ip);
            return ApiError::unauthorized("用户名或密码错误").into_response();
        }
        (AuthMethod::Password, state.admin_username())
    } else if body.token.is_some() {
        // Explicit `{ "token": "" }` (backward compatibility with empty-token tests).
        state.record_login_failure(&client_ip);
        return ApiError::unauthorized("令牌无效").into_response();
    } else {
        return ApiError::BadRequest("请提供 token 或 username + password".into()).into_response();
    };

    state.reset_login_rate(&client_ip);
    let created = state.create_session(auth_method, username);
    respond_with_cookie(
        Json(SessionInfo {
            expires_at: rfc3339(created.expires_at),
            version: state.version().to_string(),
            username: created.username,
            auth_method: Some(created.auth_method.as_str().to_string()),
            password_configured: Some(state.has_password()),
        })
        .into_response(),
        session::session_cookie(&created.id, state.secure_cookies()),
    )
}

/// `PUT /api/v1/auth/password`: initialize or change the administrator password
/// online, persisting `<data>/auth.json` (0600), invalidating all previous
/// sessions, and issuing a fresh session cookie for the caller.
async fn change_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<ChangePasswordRequest>, JsonRejection>,
) -> Response {
    let Json(body) = match body {
        Ok(body) => body,
        Err(rejection) => return ApiError::bad_json(&rejection).into_response(),
    };
    let Some(id) = session::cookie_value(&headers, session::SESSION_COOKIE) else {
        return ApiError::unauthorized("未登录").into_response();
    };
    let Some(record) = state.get_session(&id) else {
        return ApiError::unauthorized("未登录").into_response();
    };

    let target_username = match body
        .username
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(u) => u.to_string(),
        None => state
            .admin_username()
            .unwrap_or_else(|| auth::DEFAULT_ADMIN_USERNAME.to_string()),
    };
    if let Err(msg) = auth::validate_username(&target_username) {
        return ApiError::BadRequest(msg).into_response();
    }
    if let Err(msg) = auth::validate_password(&body.new_password) {
        return ApiError::BadRequest(msg).into_response();
    }

    if let Some(existing) = state.password_credential() {
        let supplied_current = body
            .current_password
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        match (record.auth_method, supplied_current) {
            (AuthMethod::Password, None) => {
                return ApiError::BadRequest("修改密码需要提供当前密码".into()).into_response();
            }
            (_, Some(cur_pw)) => {
                let expected_user = existing.username.clone();
                let ok = tokio::task::spawn_blocking(move || {
                    auth::verify_credential(&existing, &expected_user, &cur_pw)
                })
                .await
                .unwrap_or(false);
                if !ok {
                    return ApiError::unauthorized("当前密码错误").into_response();
                }
            }
            // Token-authenticated admin session can reset a forgotten password directly.
            (AuthMethod::Token, None) => {}
        }
    }

    let new_pw = body.new_password;
    let hash_res = tokio::task::spawn_blocking(move || auth::hash_password(&new_pw))
        .await
        .map_err(|e| format!("密码哈希任务异常：{e}"))
        .and_then(|r| r);
    let password_hash = match hash_res {
        Ok(h) => h,
        Err(msg) => return ApiError::Internal(msg).into_response(),
    };

    let stored = match state.update_password(target_username.clone(), password_hash, "ui") {
        Ok(cred) => cred,
        Err(e) => return ApiError::Internal(format!("保存密码失败：{e}")).into_response(),
    };

    let fresh = state.create_session(AuthMethod::Password, Some(stored.username.clone()));
    let session_info = SessionInfo {
        expires_at: rfc3339(fresh.expires_at),
        version: state.version().to_string(),
        username: fresh.username,
        auth_method: Some(fresh.auth_method.as_str().to_string()),
        password_configured: Some(true),
    };
    respond_with_cookie(
        Json(ChangePasswordResponse {
            username: stored.username,
            updated_at: stored.updated_at,
            session: session_info,
        })
        .into_response(),
        session::session_cookie(&fresh.id, state.secure_cookies()),
    )
}

/// `GET /api/v1/session`: metadata of the current session.
async fn session_info(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<SessionInfo>, ApiError> {
    let id = session::cookie_value(&headers, session::SESSION_COOKIE)
        .ok_or_else(|| ApiError::unauthorized("未登录"))?;
    let record = state
        .get_session(&id)
        .ok_or_else(|| ApiError::unauthorized("未登录"))?;
    Ok(Json(SessionInfo {
        expires_at: rfc3339(record.expires_at),
        version: state.version().to_string(),
        username: record.username,
        auth_method: Some(record.auth_method.as_str().to_string()),
        password_configured: Some(state.has_password()),
    }))
}

/// `DELETE /api/v1/session`: log out and clear the cookie.
async fn delete_session(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(id) = session::cookie_value(&headers, session::SESSION_COOKIE) {
        state.remove_session(&id);
    }
    respond_with_cookie(
        StatusCode::NO_CONTENT.into_response(),
        session::clearing_cookie(state.secure_cookies()),
    )
}

/// `GET /api/v1/meta`: kurin version, the component version table
/// (`create config --print-versions`) and the capability table (WP-54).
async fn meta(State(state): State<AppState>) -> Json<MetaResponse> {
    Json(crate::api::wp54::meta_body(state.version()))
}

fn respond_with_cookie(mut response: Response, cookie: String) -> Response {
    let value = HeaderValue::from_str(&cookie).expect("cookie value is ASCII");
    response.headers_mut().append(header::SET_COOKIE, value);
    response
}

/// RFC 3339 UTC timestamp (the frontend `Timestamp` is a string).
fn rfc3339(timestamp: SystemTime) -> String {
    OffsetDateTime::from(timestamp)
        .format(&Rfc3339)
        .expect("RFC 3339 formatting cannot fail")
}
