//! Offline package registry DTOs.

use serde::{Deserialize, Serialize};

/// One registered package row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PackageView {
    pub id: String,
    pub source: String,
    pub origin: String,
    pub kind: String,
    pub name: String,
    pub version: String,
    pub distribution: String,
    pub arch: Vec<String>,
    pub size: i64,
    pub index: String,
    pub signatures: i64,
    pub sbom: Option<String>,
    pub created_at: String,
    pub verified_at: String,
}

/// `GET /api/v1/packages` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageList {
    pub packages: Vec<PackageView>,
}

/// `POST /api/v1/packages` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPackageBody {
    pub source: String,
}

/// `POST /api/v1/packages/{id}/push` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushBody {
    pub destination: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub password_env: Option<String>,
}

/// `POST /api/v1/packages/create-base` request body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateBaseBody {
    pub kubernetes: Option<String>,
    pub distribution: Option<String>,
    pub arch: Option<String>,
    pub cni: Option<String>,
    /// Output target: `oci-layout://DIR` or `file://X.tar[.zst]`.
    pub output: String,
}
