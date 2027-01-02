//! Cluster registration, import and configuration revisions (UI §6.6/§7).

use std::path::Path;
use std::time::Duration;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kurin_api::{
    AddNodesBody, ArchiveResponse, ClusterDetail, ClusterDriftView, ClusterList, ClusterView,
    ConfigSummaryView, ConfigView, CreateCluster, DesiredNodeView, ImportKubeconfigBody, Imported,
    ObservedNodeView, OperationSubmitted, RefreshResponse, SaveConfig, Saved, SnapshotView,
    SyncClusterResponse, UpdateKubeconfigBody, VersionDriftView,
};

use crate::api::wp54::load_spec;
use crate::collector::{RefreshOutcome, STALE_AFTER};
use crate::error::ApiError;
use crate::state::AppState;
use crate::store::{ClusterRecord, Lifecycle, SnapshotRecord};

/// Build a [`ClusterView`] with overview data filled in. `spec` is the parsed
/// current revision (also the distribution/version source); `snapshot`
/// the collector's last row.
fn cluster_overview(
    record: &ClusterRecord,
    spec: Option<&kurin_config::Cluster>,
    snapshot: Option<&SnapshotRecord>,
    active: Option<String>,
) -> ClusterView {
    let report = snapshot
        .and_then(|row| row.report.as_deref())
        .and_then(parse_report);
    let nodes = report.as_ref().map(|value| {
        let nodes = value
            .get("nodes")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        let total = nodes.len() as u64;
        let ready = nodes
            .iter()
            .filter(|node| node.get("ready").and_then(serde_json::Value::as_bool) == Some(true))
            .count() as u64;
        (ready, total)
    });
    let observed_version = report
        .as_ref()
        .and_then(|v| v.get("observed_version"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let has_ssh = spec.map(|s| s.has_ssh_credentials()).unwrap_or(false);
    let access_mode = match (record.has_kubeconfig, has_ssh) {
        (true, true) => "hybrid",
        (true, false) => "kubeconfig",
        (false, true) => "ssh",
        (false, false) => "none",
    }
    .to_string();
    let drift = compute_drift(spec, report.as_ref());
    ClusterView {
        name: record.name.clone(),
        lifecycle: record.lifecycle.as_str().to_string(),
        current_rev: record.current_rev,
        created_at: record.created_at.clone(),
        updated_at: record.updated_at.clone(),
        distribution: spec
            .map(|spec| match spec.distribution {
                kurin_config::Distribution::K3s => "k3s",
                kurin_config::Distribution::K8s => "kubeadm",
            })
            .unwrap_or_default()
            .to_string(),
        kubernetes_version: spec
            .map(|spec| format!("v{}", spec.kubernetes_version))
            .unwrap_or_default(),
        observed_version,
        has_kubeconfig: record.has_kubeconfig,
        has_ssh,
        access_mode,
        kubeconfig_server: record.kubeconfig_server.clone(),
        drift,
        nodes_ready: nodes.map(|(ready, _)| ready),
        nodes_total: nodes.map(|(_, total)| total),
        health: derive_health(snapshot, report.as_ref()).to_string(),
        cert_min_days: snapshot.and_then(|row| row.cert_min_days),
        observed_at: snapshot.and_then(|row| row.observed_at.clone()),
        collect_error: snapshot.and_then(|row| row.error.clone()),
        active_operation: active,
    }
}

/// Compare configured spec against the last observed report. Nodes with
/// `role = "lb"` or `role = "registry"` are never flagged missing because
/// they do not register as Kubernetes `v1/Node` objects.
pub(crate) fn compute_drift(
    spec: Option<&kurin_config::Cluster>,
    report: Option<&serde_json::Value>,
) -> Option<ClusterDriftView> {
    let spec = spec?;
    let report = report?;
    let configured_ver = spec.kubernetes_version.to_string();
    let version_drift = report
        .get("observed_version")
        .and_then(serde_json::Value::as_str)
        .and_then(|obs_raw| {
            let obs_norm = kurin_components::live::normalize_k8s_version(obs_raw);
            if !obs_norm.is_empty() && obs_norm != configured_ver {
                Some(VersionDriftView {
                    configured: format!("v{configured_ver}"),
                    observed: obs_raw.to_string(),
                })
            } else {
                None
            }
        });

    let observed_names: Vec<String> = report
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|n| n.get("name").and_then(serde_json::Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let desired_all: std::collections::BTreeSet<&str> =
        spec.nodes.iter().map(|n| n.name.as_str()).collect();
    let unmanaged_nodes: Vec<String> = observed_names
        .iter()
        .filter(|name| !desired_all.contains(name.as_str()))
        .cloned()
        .collect();

    let missing_nodes: Vec<String> = if observed_names.is_empty() {
        Vec::new()
    } else {
        let obs_set: std::collections::BTreeSet<&str> =
            observed_names.iter().map(String::as_str).collect();
        spec.nodes
            .iter()
            .filter(|n| {
                matches!(
                    n.role,
                    kurin_config::NodeRole::ControlPlane | kurin_config::NodeRole::Worker
                )
            })
            .filter(|n| !obs_set.contains(n.name.as_str()))
            .map(|n| n.name.clone())
            .collect()
    };

    let has_drift =
        version_drift.is_some() || !unmanaged_nodes.is_empty() || !missing_nodes.is_empty();
    Some(ClusterDriftView {
        has_drift,
        version_drift,
        unmanaged_nodes,
        missing_nodes,
    })
}

/// The stored report JSON, when it parses.
fn parse_report(report: &str) -> Option<serde_json::Value> {
    serde_json::from_str(report).ok()
}

/// The UI §8.1 health badge from the snapshot row:
///
/// - `unknown` — never collected;
/// - `unreachable` — the last attempt failed (never show old data as
///   current, UI §6.9) or the cluster never succeeded;
/// - `stale` — the last good snapshot is older than [`STALE_AFTER`];
/// - `healthy` / `degraded` — the fresh report's own verdict.
fn derive_health<'a>(
    snapshot: Option<&'a SnapshotRecord>,
    report: Option<&'a serde_json::Value>,
) -> &'a str {
    let Some(row) = snapshot else {
        return "unknown";
    };
    let Some(report) = report else {
        return "unreachable";
    };
    if row.error.is_some() {
        return "unreachable";
    }
    if row
        .observed_at
        .as_deref()
        .and_then(|ts| {
            time::OffsetDateTime::parse(ts, &time::format_description::well_known::Rfc3339).ok()
        })
        .map(|observed| {
            std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::from(observed))
                .unwrap_or_default()
                > STALE_AFTER
        })
        .unwrap_or(true)
    {
        return "stale";
    }
    if report.get("healthy").and_then(serde_json::Value::as_bool) == Some(true) {
        "healthy"
    } else {
        "degraded"
    }
}

/// `POST /api/v1/clusters`: register and import revision 1.
pub(crate) async fn create(
    State(state): State<AppState>,
    body: Result<Json<CreateCluster>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(body) = body.map_err(|rejection| ApiError::bad_json(&rejection))?;
    let spec = kurin_config::parse_str(Path::new("cluster.toml"), &body.toml)
        .map_err(|error| ApiError::BadRequest(format!("{error}")))?;
    kurin_components::component::validate(&spec)
        .map_err(|error| ApiError::BadRequest(format!("{error}")))?;
    if let Some(name) = &body.name {
        if name != &spec.name {
            return Err(ApiError::BadRequest(format!(
                "请求中的 name {name:?} 与配置中的 name {:?} 不一致",
                spec.name
            )));
        }
    }
    if spec.name == "import-kubeconfig" {
        return Err(ApiError::BadRequest(
            "集群名不能使用保留字 import-kubeconfig".into(),
        ));
    }
    let store = state.store();
    let existing = store.get_cluster(&spec.name)?;
    match existing {
        Some(record) if record.current_rev > 0 => {
            return Err(ApiError::Conflict(format!(
                "集群 {:?} 已有配置（rev {}）；请用 PUT /config 提交新修订",
                spec.name, record.current_rev
            )))
        }
        Some(_) => {}
        None => {
            store.register_cluster(&spec.name, Lifecycle::Draft)?;
        }
    }
    let revision = store.import_cluster(&spec.name, &body.toml, Some("HTTP 导入".into()))?;
    let record = store.get_cluster(&spec.name)?.ok_or(ApiError::NotFound)?;
    Ok((
        StatusCode::CREATED,
        Json(Imported {
            cluster: cluster_overview(&record, Some(&spec), None, None),
            rev: revision.rev,
            sha256: revision.sha256,
        }),
    )
        .into_response())
}

/// `GET /api/v1/clusters`: list + latest snapshot + current active
/// operation (UI §7/§8.1).
pub(crate) async fn list(State(state): State<AppState>) -> Result<Json<ClusterList>, ApiError> {
    let store = state.store();
    let clusters = store
        .list_clusters()?
        .into_iter()
        .map(|record| {
            let spec = current_spec(store, &record.name);
            let snapshot = store.get_snapshot(&record.name).ok().flatten();
            let active = store
                .active_operation(&record.name)
                .ok()
                .flatten()
                .map(|operation| operation.id);
            cluster_overview(&record, spec.as_ref(), snapshot.as_ref(), active)
        })
        .collect();
    Ok(Json(ClusterList { clusters }))
}

fn snapshot_view(record: SnapshotRecord) -> SnapshotView {
    SnapshotView {
        attempted_at: record.attempted_at,
        observed_at: record.observed_at,
        report: record.report.as_deref().and_then(parse_report),
        error: record.error,
        certs_at: record.certs_at,
        cert_min_days: record.cert_min_days,
    }
}

/// `GET /api/v1/clusters/{name}`.
pub(crate) async fn detail(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<ClusterDetail>, ApiError> {
    let store = state.store();
    let record = store.get_cluster(&name)?.ok_or(ApiError::NotFound)?;
    let spec = current_spec(store, &name);
    let snapshot = store.get_snapshot(&name).ok().flatten();
    let active = store.active_operation(&name)?.map(|operation| operation.id);
    let revisions = store.list_revisions(&name).unwrap_or_default();
    let desired = desired_nodes(spec.as_ref());
    let observed = observed_nodes(snapshot.as_ref());
    let config_summary = config_summary_view(spec.as_ref());
    Ok(Json(ClusterDetail {
        cluster: cluster_overview(&record, spec.as_ref(), snapshot.as_ref(), active),
        snapshot: snapshot.map(snapshot_view),
        revisions,
        desired_nodes: desired,
        observed_nodes: observed,
        config_summary,
    }))
}

/// `POST /api/v1/clusters/{name}/refresh`: request an immediate
/// collection (UI §7). The collector deduplicates over 10 s so several
/// browser tabs cannot amplify the SSH scan (UI §6.9).
pub(crate) async fn refresh(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<RefreshResponse>, ApiError> {
    let record = state
        .store()
        .get_cluster(&name)?
        .ok_or(ApiError::NotFound)?;
    let (scheduled, reason) = match state.collector().request_refresh(&record) {
        RefreshOutcome::Scheduled => (true, None),
        RefreshOutcome::Deduplicated => (false, Some("deduplicated".to_string())),
        RefreshOutcome::Inactive => (false, Some("inactive".to_string())),
    };
    Ok(Json(RefreshResponse { scheduled, reason }))
}

/// The cluster's current configuration revision parsed into a spec, when
/// it exists and still parses. The overview reads distribution and
/// version from it; a broken revision degrades those to empty strings
/// rather than failing the whole listing.
fn current_spec(store: &crate::store::Store, name: &str) -> Option<kurin_config::Cluster> {
    let revision = store.current_revision(name).ok().flatten()?;
    kurin_config::parse_str(Path::new("cluster.toml"), &revision.toml).ok()
}

/// `POST /api/v1/clusters/{name}/nodes`: append nodes to the current
/// revision with `toml_edit` and submit the `add-nodes` operation (UI
/// §8.1 nodes tab). The structured action keeps comments and key order
/// intact; the TOML editor remains the escape hatch.
pub(crate) async fn add_nodes(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    body: Result<Json<AddNodesBody>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(body) = body.map_err(|rejection| ApiError::bad_json(&rejection))?;
    if body.nodes.is_empty() {
        return Err(ApiError::BadRequest("至少需要一个节点".into()));
    }
    let store = state.store();
    let revision = store
        .current_revision(&name)?
        .ok_or_else(|| ApiError::Conflict(format!("集群 {name:?} 还没有配置，请先导入")))?;
    let mut doc: toml_edit::DocumentMut = revision
        .toml
        .parse()
        .map_err(|e: toml_edit::TomlError| ApiError::BadRequest(e.to_string()))?;

    let mut patch = kurin_config::quick::patch::ConfigPatch::default();
    for node in &body.nodes {
        let address = node
            .address
            .parse()
            .map_err(|_| ApiError::BadRequest(format!("节点地址不合法：{}", node.address)))?;
        let role = match node.role.as_str() {
            "worker" => kurin_config::config::NodeRole::Worker,
            "control-plane" => kurin_config::config::NodeRole::ControlPlane,
            "lb" => kurin_config::config::NodeRole::Lb,
            "registry" => kurin_config::config::NodeRole::Registry,
            other => {
                return Err(ApiError::BadRequest(format!(
                    "未知的节点角色 {other:?}（worker|control-plane|lb|registry）"
                )))
            }
        };
        patch.nodes.push(kurin_config::quick::patch::PatchNode {
            name: Some(node.name.clone()),
            address,
            role,
            internal_address: None,
            user: None,
            port: None,
            labels: Default::default(),
            auth: None,
        });
    }
    patch
        .apply(&mut doc)
        .map_err(|e| ApiError::BadRequest(e.to_string()))?;

    let document = doc.to_string();
    // Validate before saving so a bad patch never becomes a revision.
    load_spec(&document)?;
    store.save_config(&name, &document, revision.rev, Some("添加节点".into()))?;
    let record = state.runner().submit(crate::ops::SubmitRequest {
        cluster: name,
        kind: "add-nodes".into(),
        params: serde_json::json!({ "offline": body.offline }),
        actor: "api".into(),
        retry_of: None,
        ephemeral_ssh: body.ssh,
    })?;
    Ok((
        StatusCode::ACCEPTED,
        Json(OperationSubmitted {
            operation: record.id,
            state: record.state.as_str().to_string(),
            cluster: record.cluster,
        }),
    )
        .into_response())
}

fn config_summary_view(spec: Option<&kurin_config::Cluster>) -> ConfigSummaryView {
    let Some(spec) = spec else {
        return ConfigSummaryView {
            distribution: String::new(),
            kubernetes_version: String::new(),
            runtime: String::new(),
            zone: None,
            cni: String::new(),
            pod_cidr: String::new(),
            service_cidr: String::new(),
            ha_mode: String::new(),
            vip: None,
        };
    };
    let cni = serde_json::to_value(&spec.cni)
        .ok()
        .and_then(|value| {
            value
                .get("kind")
                .and_then(|kind| kind.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let ha_mode = serde_json::to_value(spec.ha_mode)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default();
    ConfigSummaryView {
        distribution: match spec.distribution {
            kurin_config::Distribution::K8s => "kubeadm".to_string(),
            kurin_config::Distribution::K3s => "k3s".to_string(),
        },
        kubernetes_version: spec.kubernetes_version.to_string(),
        runtime: match spec.runtime {
            kurin_config::RuntimeKind::Containerd => "containerd".to_string(),
            kurin_config::RuntimeKind::Crio => "cri-o".to_string(),
        },
        zone: spec.packages.zone.clone(),
        cni,
        pod_cidr: spec.pod_cidr.to_string(),
        service_cidr: spec.service_cidr.to_string(),
        ha_mode,
        vip: spec.vip.map(|vip| vip.to_string()),
    }
}

/// Desired nodes from the lowered spec.
fn desired_nodes(spec: Option<&kurin_config::Cluster>) -> Vec<DesiredNodeView> {
    spec.map(|spec| {
        spec.nodes
            .iter()
            .map(|node| DesiredNodeView {
                name: node.name.clone(),
                address: node.address.to_string(),
                role: serde_json::to_value(node.role)
                    .ok()
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_else(|| "worker".to_string()),
                internal_address: (node.internal_address != node.address)
                    .then(|| node.internal_address.to_string()),
                arch: node.arch.clone(),
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Observed nodes from the snapshot report's `nodes` array.
fn observed_nodes(snapshot: Option<&SnapshotRecord>) -> Vec<ObservedNodeView> {
    let Some(report) = snapshot
        .and_then(|row| row.report.as_deref())
        .and_then(parse_report)
    else {
        return Vec::new();
    };
    report
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .map(|nodes| {
            nodes
                .iter()
                .map(|node| ObservedNodeView {
                    name: node
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    ready: node
                        .get("ready")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                    roles: node
                        .get("roles")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    version: node
                        .get("kubelet_version")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    internal_ip: node
                        .get("internal_ip")
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.is_empty() && *s != "?")
                        .map(str::to_string),
                    os_image: node
                        .get("os_image")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    arch: node
                        .get("arch")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    cpu_cores: node.get("cpu_cores").and_then(serde_json::Value::as_u64),
                    memory_mb: node.get("memory_mb").and_then(serde_json::Value::as_u64),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `POST /api/v1/clusters/{name}/archive`: stop managing the cluster
/// without touching the remote hosts (UI §8.1 dangerous zone). The
/// collector skips archived clusters and no operation may run on them.
pub(crate) async fn archive(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<ArchiveResponse>, ApiError> {
    let store = state.store();
    store.get_cluster(&name)?.ok_or(ApiError::NotFound)?;
    if let Some(active) = store.active_operation(&name)? {
        return Err(ApiError::Conflict(format!(
            "集群有活动操作 {}，不能移除纳管",
            active.id
        )));
    }
    let record = store.set_lifecycle(&name, Lifecycle::Archived)?;
    Ok(Json(ArchiveResponse {
        name: record.name,
        lifecycle: record.lifecycle.as_str().to_string(),
    }))
}

/// `GET /api/v1/clusters/{name}/config`: current revision with secrets
/// replaced by the sentinel.
pub(crate) async fn get_config(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<ConfigView>, ApiError> {
    let store = state.store();
    let revision = store
        .current_revision(&name)?
        .ok_or_else(|| ApiError::Conflict(format!("集群 {name:?} 还没有配置")))?;
    let toml = store
        .read_config(&name)?
        .ok_or_else(|| ApiError::Conflict(format!("集群 {name:?} 还没有配置")))?;
    Ok(Json(ConfigView {
        rev: revision.rev,
        toml,
        sha256: revision.sha256,
    }))
}

/// `POST /api/v1/clusters/import-kubeconfig`: adopt an existing cluster
/// purely via a (preferably read-only) kubeconfig YAML — zero SSH credentials
/// required and zero in-cluster writes by default.
pub(crate) async fn import_kubeconfig(
    State(state): State<AppState>,
    body: Result<Json<ImportKubeconfigBody>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(body) = body.map_err(|rejection| ApiError::bad_json(&rejection))?;
    let yaml = body.kubeconfig.trim();
    if yaml.is_empty() {
        return Err(ApiError::BadRequest("kubeconfig 内容不能为空".into()));
    }
    let resolved_name = body
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| kurin_kube::kubeconfig_cluster_name(yaml))
        .ok_or_else(|| {
            ApiError::BadRequest("无法从 kubeconfig 推断集群名称，请显式填写 name".into())
        })?;
    if resolved_name == "import-kubeconfig" {
        return Err(ApiError::BadRequest(
            "集群名不能使用保留字 import-kubeconfig".into(),
        ));
    }
    let store = state.store();
    if store.get_cluster(&resolved_name)?.is_some() {
        return Err(ApiError::Conflict(format!("集群 {resolved_name:?} 已存在")));
    }

    let api = tokio::time::timeout(
        Duration::from_secs(20),
        kurin_kube::connect_kubeconfig(yaml),
    )
    .await
    .map_err(|_| ApiError::BadRequest("连接 Kubernetes API 超时（20s）".into()))?
    .map_err(|e| ApiError::BadRequest(format!("kubeconfig 无效或无法连接集群：{e}")))?;

    let (live, report, addons) = tokio::time::timeout(Duration::from_secs(20), async {
        let live = kurin_components::live::inspect_live(api.as_ref()).await?;
        let report =
            kurin_components::status::collect_with_api(api.as_ref(), Some(live.distribution), None)
                .await?;
        let addons = kurin_components::live::discover_live_addons(api.as_ref()).await;
        Ok::<_, miette::Report>((live, report, addons))
    })
    .await
    .map_err(|_| ApiError::BadRequest("探测集群实时状态超时（20s）".into()))?
    .map_err(|e| ApiError::BadRequest(format!("读取集群实时状态失败：{e}")))?;

    let toml = kurin_components::live::render_discovered_toml(
        &resolved_name,
        &live,
        None,
        body.state_record,
    );
    let spec = load_spec(&toml)?;
    store.register_cluster(&resolved_name, Lifecycle::Active)?;
    let revision =
        store.import_cluster(&resolved_name, &toml, Some("Kubeconfig 纳管导入".into()))?;
    let _ = store.set_lifecycle(&resolved_name, Lifecycle::Active)?;
    store.set_kubeconfig(&resolved_name, Some(yaml))?;

    let addons_json = serde_json::to_string(&addons).ok();
    if let Ok(report_json) = serde_json::to_string(&report) {
        let _ = store.save_snapshot_success(
            &resolved_name,
            &report_json,
            false,
            None,
            addons_json.as_deref(),
        );
    }

    let record = store
        .get_cluster(&resolved_name)?
        .ok_or(ApiError::NotFound)?;
    let snapshot = store.get_snapshot(&resolved_name).ok().flatten();
    Ok((
        StatusCode::CREATED,
        Json(Imported {
            cluster: cluster_overview(&record, Some(&spec), snapshot.as_ref(), None),
            rev: revision.rev,
            sha256: revision.sha256,
        }),
    )
        .into_response())
}

/// `PUT /api/v1/clusters/{name}/kubeconfig`: attach, replace, or clear the
/// stored kubeconfig for an existing cluster.
pub(crate) async fn update_kubeconfig(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    body: Result<Json<UpdateKubeconfigBody>, JsonRejection>,
) -> Result<Json<ClusterView>, ApiError> {
    let Json(body) = body.map_err(|rejection| ApiError::bad_json(&rejection))?;
    let store = state.store();
    store.get_cluster(&name)?.ok_or(ApiError::NotFound)?;
    let cleaned = body
        .kubeconfig
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(yaml) = cleaned {
        let api = tokio::time::timeout(
            Duration::from_secs(15),
            kurin_kube::connect_kubeconfig(yaml),
        )
        .await
        .map_err(|_| ApiError::BadRequest("连接 Kubernetes API 超时（15s）".into()))?
        .map_err(|e| ApiError::BadRequest(format!("kubeconfig 无效或无法连接：{e}")))?;
        tokio::time::timeout(Duration::from_secs(15), api.get_raw("/version"))
            .await
            .map_err(|_| ApiError::BadRequest("验证 kubeconfig 超时（15s）".into()))?
            .map_err(|e| ApiError::BadRequest(format!("kubeconfig 无法访问 /version：{e}")))?;
    }
    store.set_kubeconfig(&name, cleaned)?;
    let record = store.get_cluster(&name)?.ok_or(ApiError::NotFound)?;
    if cleaned.is_some() {
        let _ = state.collector().request_refresh(&record);
    }
    let spec = current_spec(store, &name);
    let snapshot = store.get_snapshot(&name).ok().flatten();
    let active = store.active_operation(&name)?.map(|op| op.id);
    Ok(Json(cluster_overview(
        &record,
        spec.as_ref(),
        snapshot.as_ref(),
        active,
    )))
}

/// `POST /api/v1/clusters/{name}/sync`: align stored configuration revision
/// with live Kubernetes API state (preserving comments, SSH credentials,
/// addons, registry, and lb/registry nodes).
pub(crate) async fn sync_from_cluster(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<SyncClusterResponse>, ApiError> {
    let store = state.store();
    store.get_cluster(&name)?.ok_or(ApiError::NotFound)?;
    let revision = store
        .current_revision(&name)?
        .ok_or_else(|| ApiError::Conflict(format!("集群 {name:?} 还没有配置")))?;
    let spec = kurin_config::parse_str(Path::new("cluster.toml"), &revision.toml)
        .map_err(|e| ApiError::BadRequest(format!("{e}")))?;
    let kubeconfig = store.get_kubeconfig(&name)?;

    let api: std::sync::Arc<dyn kurin_kube::ClusterApi> = if let Some(yaml) = kubeconfig.as_deref()
    {
        tokio::time::timeout(
            Duration::from_secs(20),
            kurin_kube::connect_kubeconfig(yaml),
        )
        .await
        .map_err(|_| ApiError::BadRequest("连接 Kubernetes API 超时（20s）".into()))?
        .map_err(|e| ApiError::BadRequest(format!("无法通过 kubeconfig 连接集群：{e}")))?
    } else if spec.has_ssh_credentials() {
        let secrets = spec
            .resolve_secrets()
            .map_err(|e| ApiError::BadRequest(format!("{e}")))?;
        let pool: std::sync::Arc<dyn kurin_core::executor::SessionPool> = std::sync::Arc::new(
            kurin_ssh::SshSessionPool::from_cluster(&spec, &secrets)
                .map_err(|e| ApiError::BadRequest(format!("{e}")))?,
        );
        let anchors: Vec<String> = spec.control_plane().map(|n| n.name.clone()).collect();
        let mut log = |_msg: &str| {};
        kurin_kube::connect(
            &pool,
            &anchors,
            spec.distribution.into(),
            None,
            anchors.len() >= 2,
            &mut log,
        )
        .await
        .map_err(|e| ApiError::BadRequest(format!("无法通过 SSH 连接集群 API：{e}")))?
        .api
    } else {
        return Err(ApiError::BadRequest(
            "集群既未配置 kubeconfig，也未保存 SSH 凭据，无法从集群同步".into(),
        ));
    };

    let (live, report, addons) = tokio::time::timeout(Duration::from_secs(25), async {
        let live = kurin_components::live::inspect_live(api.as_ref()).await?;
        let report = kurin_components::status::collect_with_api(
            api.as_ref(),
            Some(spec.distribution),
            Some(spec.control_plane().count()),
        )
        .await?;
        let addons = kurin_components::live::discover_live_addons(api.as_ref()).await;
        Ok::<_, miette::Report>((live, report, addons))
    })
    .await
    .map_err(|_| ApiError::BadRequest("从集群同步状态超时（25s）".into()))?
    .map_err(|e| ApiError::BadRequest(format!("读取集群实时状态失败：{e}")))?;

    let addons_json = serde_json::to_string(&addons).ok();
    if let Ok(report_json) = serde_json::to_string(&report) {
        let _ =
            store.save_snapshot_success(&name, &report_json, false, None, addons_json.as_deref());
    }

    let (synced_toml, summary) = kurin_components::live::sync_toml_with_live(&revision.toml, &live)
        .map_err(|e| ApiError::BadRequest(format!("{e}")))?;
    let (rev, sha256) = if summary.changed {
        let saved = store.save_config(
            &name,
            &synced_toml,
            revision.rev,
            Some("从集群实时状态同步".into()),
        )?;
        (saved.rev, saved.sha256)
    } else {
        (revision.rev, revision.sha256)
    };

    Ok(Json(SyncClusterResponse {
        changed: summary.changed,
        rev,
        sha256,
        version_from: summary.version_from,
        version_to: summary.version_to,
        nodes_added: summary.nodes_added,
        nodes_removed: summary.nodes_removed,
        nodes_updated: summary.nodes_updated,
    }))
}

/// `PUT /api/v1/clusters/{name}/config`: append a revision; a stale
/// `base_rev` is a 409 (UI §6.6).
pub(crate) async fn put_config(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    body: Result<Json<SaveConfig>, JsonRejection>,
) -> Result<Json<Saved>, ApiError> {
    let Json(body) = body.map_err(|rejection| ApiError::bad_json(&rejection))?;
    let revision = state
        .store()
        .save_config(&name, &body.toml, body.base_rev, None)?;
    Ok(Json(Saved {
        rev: revision.rev,
        sha256: revision.sha256,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_drift_ignores_lb_and_registry_nodes() {
        let toml = r#"version = "v1alpha2"
name = "drift-test"
[kubernetes]
version = "1.37.4"
distribution = "kubeadm"
[ssh]
user = "root"
[ssh.auth]
method = "none"
[nodes.cp-1]
address = "10.0.0.11"
role = "control-plane"
[nodes.w-old]
address = "10.0.0.21"
role = "worker"
[nodes.lb-1]
address = "10.0.0.50"
role = "lb"
[nodes.reg-1]
address = "10.0.0.60"
role = "registry"
"#;
        let spec = kurin_config::parse_str(Path::new("cluster.toml"), toml).expect("spec");
        let report = serde_json::json!({
            "observed_version": "v1.38.0",
            "nodes": [
                { "name": "cp-1", "ready": true },
                { "name": "w-new", "ready": true }
            ]
        });
        let drift = compute_drift(Some(&spec), Some(&report)).expect("drift");
        assert!(drift.has_drift);
        assert_eq!(
            drift.version_drift,
            Some(VersionDriftView {
                configured: "v1.37.4".into(),
                observed: "v1.38.0".into(),
            })
        );
        assert_eq!(drift.unmanaged_nodes, vec!["w-new"]);
        assert_eq!(drift.missing_nodes, vec!["w-old"]);
    }

    #[test]
    fn compute_drift_clean_when_version_and_kube_nodes_match() {
        let toml = r#"version = "v1alpha2"
name = "clean-test"
[kubernetes]
version = "1.38.0"
distribution = "kubeadm"
[ssh]
user = "root"
[ssh.auth]
method = "none"
[nodes.cp-1]
address = "10.0.0.11"
role = "control-plane"
[nodes.lb-1]
address = "10.0.0.50"
role = "lb"
"#;
        let spec = kurin_config::parse_str(Path::new("cluster.toml"), toml).expect("spec");
        let report = serde_json::json!({
            "observed_version": "v1.38.0+k3s1",
            "nodes": [{ "name": "cp-1", "ready": true }]
        });
        let drift = compute_drift(Some(&spec), Some(&report)).expect("drift");
        assert!(!drift.has_drift);
        assert!(drift.version_drift.is_none());
        assert!(drift.unmanaged_nodes.is_empty());
        assert!(drift.missing_nodes.is_empty());
    }
}
