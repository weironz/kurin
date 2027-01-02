//! Addon catalog, cluster addon inventory/operations and plan submission DTOs.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One row of the addon catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CatalogAddon {
    pub name: String,
    pub version: String,
    pub title: Option<String>,
    pub description: String,
    pub category: String,
    pub icon: Option<String>,
    pub namespace: String,
    pub requires: Vec<String>,
    pub conflicts: Vec<String>,
    /// The addon's values JSON Schema (`{}` when it takes no values).
    pub values_schema: Value,
    /// Where the addon came from (`builtin …`, `dir …`, `package …`).
    pub origin: String,
}

/// `GET /api/v1/addons/catalog` response body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogResponse {
    pub addons: Vec<CatalogAddon>,
}

/// `GET /api/v1/clusters/{name}/addons` response body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterAddonsView {
    pub cluster: String,
    pub addons: Value,
    pub note: String,
}

/// Request body for `POST`/`PUT`/`DELETE /api/v1/clusters/{name}/addons`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AddonOpBody {
    pub addon: String,
    #[serde(default)]
    pub version: Option<String>,
    /// `key=value` assignments (install/upgrade).
    #[serde(default)]
    pub values: Vec<String>,
    /// remove: keep recorded CRDs.
    #[serde(default)]
    pub keep_crds: bool,
    /// Render the plan only (install).
    #[serde(default)]
    pub dry_run: bool,
    /// Destructive removal requires the cluster name.
    #[serde(default)]
    pub confirm: Option<String>,
}

/// `POST /api/v1/clusters/{name}/plan` query parameters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlanQuery {
    pub check: Option<bool>,
}

/// `POST /api/v1/clusters/{name}/plan` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSubmitted {
    pub operation: String,
    pub state: String,
    pub cluster: Option<String>,
    pub check: bool,
}
