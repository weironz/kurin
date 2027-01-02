//! Cluster registration, detail, node and configuration revision DTOs.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `POST /api/v1/clusters` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCluster {
    /// Optional explicit name; must match the document's `name`.
    #[serde(default)]
    pub name: Option<String>,
    /// TOML document (v1alpha1 or v1alpha2).
    pub toml: String,
}

/// Cluster overview row returned by list/create/detail responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterView {
    pub name: String,
    pub lifecycle: String,
    pub current_rev: i64,
    pub created_at: String,
    pub updated_at: String,
    pub distribution: String,
    pub kubernetes_version: String,
    /// Ready nodes of the last good snapshot; `None` without one.
    pub nodes_ready: Option<u64>,
    pub nodes_total: Option<u64>,
    /// Health badge: healthy / degraded / unreachable / stale / unknown.
    pub health: String,
    pub cert_min_days: Option<i64>,
    pub observed_at: Option<String>,
    pub collect_error: Option<String>,
    pub active_operation: Option<String>,
}

/// `POST /api/v1/clusters` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Imported {
    pub cluster: ClusterView,
    pub rev: i64,
    pub sha256: String,
}

/// `GET /api/v1/clusters` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterList {
    pub clusters: Vec<ClusterView>,
}

/// The raw snapshot row persisted by the collector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotView {
    pub attempted_at: String,
    pub observed_at: Option<String>,
    /// The `StatusReport` JSON of the last successful collection.
    pub report: Option<Value>,
    pub error: Option<String>,
    pub certs_at: Option<String>,
    pub cert_min_days: Option<i64>,
}

/// A configuration revision summary without its (potentially secret) body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionSummary {
    pub rev: i64,
    pub sha256: String,
    pub created_at: String,
    pub note: Option<String>,
}

/// One desired node from the current configuration revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesiredNodeView {
    pub name: String,
    pub address: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
}

/// One observed node from the collector's snapshot report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedNodeView {
    pub name: String,
    pub ready: bool,
    pub roles: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_cores: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u64>,
}

/// Read-only configuration summary shown on the cluster detail page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigSummaryView {
    pub distribution: String,
    pub kubernetes_version: String,
    pub runtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    pub cni: String,
    pub pod_cidr: String,
    pub service_cidr: String,
    pub ha_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vip: Option<String>,
}

/// `GET /api/v1/clusters/{name}` response body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterDetail {
    #[serde(flatten)]
    pub cluster: ClusterView,
    /// The collector's last snapshot row (report JSON included).
    pub snapshot: Option<SnapshotView>,
    pub revisions: Vec<RevisionSummary>,
    pub desired_nodes: Vec<DesiredNodeView>,
    pub observed_nodes: Vec<ObservedNodeView>,
    pub config_summary: ConfigSummaryView,
}

/// `POST /api/v1/clusters/{name}/refresh` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshResponse {
    pub scheduled: bool,
    /// Why the request was not scheduled, when it was not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One node entry in [`AddNodesBody`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddNodeBody {
    pub name: String,
    pub address: String,
    /// worker / control-plane / lb / registry.
    pub role: String,
}

/// `POST /api/v1/clusters/{name}/nodes` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddNodesBody {
    pub nodes: Vec<AddNodeBody>,
    #[serde(default)]
    pub offline: Option<String>,
}

/// `POST /api/v1/clusters/{name}/archive` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveResponse {
    pub name: String,
    pub lifecycle: String,
}

/// `GET /api/v1/clusters/{name}/config` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigView {
    pub rev: i64,
    pub toml: String,
    pub sha256: String,
}

/// `PUT /api/v1/clusters/{name}/config` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveConfig {
    pub toml: String,
    pub base_rev: i64,
}

/// `PUT /api/v1/clusters/{name}/config` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub rev: i64,
    pub sha256: String,
}
