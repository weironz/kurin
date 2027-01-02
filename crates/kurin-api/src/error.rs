//! Error envelope, diagnostic types and machine-readable error codes.

use serde::{Deserialize, Serialize};

/// 400 — malformed request (machine code).
pub const CODE_INVALID_REQUEST: &str = "invalid-request";
/// 401 — not authenticated (machine code).
pub const CODE_UNAUTHORIZED: &str = "unauthorized";
/// 403 — Host header outside the allowlist (machine code).
pub const CODE_FORBIDDEN_HOST: &str = "forbidden-host";
/// 404 — unknown resource (machine code).
pub const CODE_NOT_FOUND: &str = "not-found";
/// 409 — conflict: rev conflict / active operation / lock held / duplicate.
pub const CODE_CONFLICT: &str = "conflict";
/// 422 — validation failure (machine code).
pub const CODE_VALIDATION_FAILED: &str = "validation-failed";
/// 429 — too many failed authentication attempts (machine code).
pub const CODE_TOO_MANY_REQUESTS: &str = "too-many-requests";

/// 503 — the server is shutting down (machine code).
pub const CODE_UNAVAILABLE: &str = "unavailable";
/// 500 — an unexpected server-side failure (database, filesystem).
pub const CODE_INTERNAL: &str = "internal";

/// One span of a validation diagnostic: `text` is the offending source
/// snippet at `offset`/`len` inside the submitted document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    pub offset: usize,
    pub len: usize,
    pub text: String,
}

/// A validation diagnostic (`POST /configs/validate` and 422 responses).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<Label>,
}

impl Diagnostic {
    /// A bare message without span or help text.
    pub fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            help: None,
            labels: Vec::new(),
        }
    }
}

/// The JSON error response body returned by every API error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
}
