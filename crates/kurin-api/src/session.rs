//! Session and liveness wire DTOs.

use serde::{Deserialize, Serialize};

/// `GET /healthz` and `GET /api/v1/healthz` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Healthz {
    pub status: String,
}

/// `POST /api/v1/session` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginRequest {
    pub token: String,
}

/// `POST`/`GET /api/v1/session` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub expires_at: String,
    pub version: String,
}
