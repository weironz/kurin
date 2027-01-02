//! Operation submission, status, log pagination, precheck and plan view DTOs.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clusters::EphemeralSshBody;
use crate::events;

/// `POST /api/v1/clusters/{name}/operations` request body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubmitBody {
    pub kind: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub confirm: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<EphemeralSshBody>,
}

/// Operation record view returned by submit/list/detail/cancel/retry endpoints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperationView {
    pub id: String,
    pub cluster: Option<String>,
    pub kind: String,
    pub state: String,
    pub config_rev: Option<i64>,
    pub params: Value,
    pub retry_of: Option<String>,
    pub actor: String,
    pub error: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub log_path: Option<String>,
    pub log_lines: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seq: Option<u64>,
    /// Structured result attached by the backend (precheck report, plan
    /// view, package report).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

/// `GET /api/v1/operations` query parameters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListQuery {
    pub cluster: Option<String>,
    pub state: Option<String>,
    pub kind: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

/// `GET /api/v1/operations` response body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperationList {
    pub operations: Vec<OperationView>,
}

/// `GET /api/v1/operations/{id}/events` query parameters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsQuery {
    pub after: Option<u64>,
}

/// `GET /api/v1/operations/{id}/logs` query parameters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogsQuery {
    pub after: Option<u64>,
    pub before: Option<u64>,
    pub limit: Option<usize>,
    pub node: Option<String>,
    pub level: Option<String>,
    pub q: Option<String>,
}

/// `GET /api/v1/operations/{id}/logs` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogPageView {
    pub items: Vec<events::Envelope>,
    pub next_after: Option<u64>,
    pub has_more: bool,
}

/// 202 response body returned by operation-submitting endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationSubmitted {
    pub operation: String,
    pub state: String,
    #[serde(default)]
    pub cluster: Option<String>,
}

/// One row of a precheck operation result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrecheckCheckRow {
    pub node: String,
    pub check: String,
    pub status: String,
    pub detail: String,
}

/// Structured result payload of a `precheck` operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrecheckReportResult {
    pub checks: Vec<PrecheckCheckRow>,
    pub failed: usize,
    pub warned: usize,
}

/// Drift annotation produced by `--dry-run --check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DriftView {
    /// The task's check matched: applying would be a no-op.
    Unchanged,
    /// The task would change the node, with the human reason.
    WouldChange { reason: String },
}

/// One task row of a [`PlanView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskView {
    /// Stable task identity (`<stage>/<kind>@<node>`).
    pub key: String,
    /// Node the task runs on.
    pub node: String,
    /// One-line human summary.
    pub describe: String,
    /// `None` until a `--check` probe annotated the plan.
    pub drift: Option<DriftView>,
}

/// One phase row of a [`PlanView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhaseView {
    /// Stable phase identifier.
    pub id: String,
    /// Display label.
    pub label: String,
    pub tasks: Vec<TaskView>,
}

/// Whole execution plan in execution/display order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanView {
    /// Operation kind (`create`, `certs-renew`, ...).
    pub op: String,
    pub phases: Vec<PhaseView>,
}
