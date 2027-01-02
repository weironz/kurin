//! Session and liveness wire DTOs.

use serde::{Deserialize, Serialize};

/// `GET /healthz` and `GET /api/v1/healthz` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Healthz {
    pub status: String,
}

/// `GET /api/v1/auth/methods` response body (unauthenticated).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthMethodsResponse {
    /// True when username + password login is configured.
    pub password: bool,
    /// True when bootstrap token login is enabled.
    pub token: bool,
}

/// `POST /api/v1/session` request body.
///
/// Supports either bootstrap token login (`{ "token": "…" }`) or
/// username + password login (`{ "username": "…", "password": "…" }`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

impl std::fmt::Debug for LoginRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginRequest")
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

/// `POST`/`GET /api/v1/session` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub expires_at: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Authentication method that established this session (`"token"` or `"password"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    /// Whether username + password authentication is currently configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_configured: Option<bool>,
}

/// `PUT /api/v1/auth/password` request body.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangePasswordRequest {
    /// Required when updating an existing password from a password-authenticated
    /// session; optional when initializing a password for the first time or
    /// resetting from a token-authenticated session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_password: Option<String>,
    /// Optional admin username (defaults to the current configured username or `"admin"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    pub new_password: String,
}

impl std::fmt::Debug for ChangePasswordRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChangePasswordRequest")
            .field(
                "current_password",
                &self.current_password.as_ref().map(|_| "[REDACTED]"),
            )
            .field("username", &self.username)
            .field("new_password", &"[REDACTED]")
            .finish()
    }
}

/// `PUT /api/v1/auth/password` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangePasswordResponse {
    pub username: String,
    pub updated_at: String,
    pub session: SessionInfo,
}
