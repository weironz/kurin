use dioxus::prelude::*;
use kurin_api::{
    AddNodeBody, AddNodesBody, ClusterDetail, ClusterView, DesiredNodeView, ObservedNodeView,
    OperationList, OperationSubmitted, OperationView, ParseNodesBody, ParsedNodes, SubmitBody,
    SyncClusterResponse, UpdateKubeconfigBody,
};
use serde_json::{json, Value};

use crate::components::ephemeral_ssh::{EphemeralSshDraft, EphemeralSshFields};
use crate::components::primitives::{Alert, EmptyState, Modal, Skeleton, TabItem, Tabs, Tag};
use crate::components::toml_editor::TomlEditor;
use crate::i18n::{t, t_vars, use_locale};
use crate::pages::cluster_danger::ClusterDangerZone;
use crate::pages::cluster_upgrade::ClusterUpgradeDialog;
use crate::platform::{
    api_fetch_json, now_epoch_ms, percent_encode, set_document_title, HttpMethod,
};
use crate::router::Route;
use crate::utils::format::{
    format_absolute, format_duration_between, format_duration_since, format_relative,
};

/// One row combining desired config node and observed snapshot node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergedNodeRow {
    pub name: String,
    pub desired: Option<DesiredNodeView>,
    pub observed: Option<ObservedNodeView>,
}

/// Merge desired and observed nodes by name.
///
/// Desired nodes come first in their config order; undeclared observed nodes are appended in
/// their snapshot order.
pub fn merge_nodes(
    desired: &[DesiredNodeView],
    observed: &[ObservedNodeView],
) -> Vec<MergedNodeRow> {
    let mut rows: Vec<MergedNodeRow> = desired
        .iter()
        .map(|node| MergedNodeRow {
            name: node.name.clone(),
            desired: Some(node.clone()),
            observed: None,
        })
        .collect();

    for obs in observed {
        if let Some(row) = rows.iter_mut().find(|r| r.name == obs.name) {
            row.observed = Some(obs.clone());
        } else {
            rows.push(MergedNodeRow {
                name: obs.name.clone(),
                desired: None,
                observed: Some(obs.clone()),
            });
        }
    }

    rows
}

/// Normalize parsed bulk-node role strings to match the server API (`control-plane`).
pub fn normalize_parsed_role(role: &str) -> String {
    match role {
        "controlplane" => "control-plane".to_string(),
        other => other.to_string(),
    }
}

fn lifecycle_meta(lifecycle: &str) -> (&'static str, &'static str) {
    match lifecycle {
        "provisioning" => ("processing", "cluster.lifecycle.provisioning"),
        "active" => ("green", "cluster.lifecycle.active"),
        "deleting" => ("orange", "cluster.lifecycle.deleting"),
        "deleted" => ("red", "cluster.lifecycle.deleted"),
        "archived" => ("default", "cluster.lifecycle.archived"),
        _ => ("default", "cluster.lifecycle.draft"),
    }
}

fn role_label(role: &str) -> String {
    match role {
        "control-plane" => t("cluster.role.control-plane"),
        "worker" => t("cluster.role.worker"),
        "lb" => t("cluster.role.lb"),
        "registry" => t("wizard.nodes.role.registry"),
        other => other.to_string(),
    }
}

fn operation_state_meta(state: &str) -> (&'static str, &'static str) {
    match state {
        "running" => ("processing", "operation.state.running"),
        "succeeded" => ("green", "operation.state.succeeded"),
        "failed" => ("red", "operation.state.failed"),
        "cancelled" => ("gold", "operation.state.cancelled"),
        "interrupted" => ("gold", "operation.state.interrupted"),
        _ => ("default", "operation.state.queued"),
    }
}

fn operation_kind_label(kind: &str) -> String {
    let key = match kind {
        "create" => "operation.kind.create",
        "add-nodes" => "operation.kind.add-nodes",
        "delete-node" => "operation.kind.delete-node",
        "delete-cluster" => "operation.kind.delete-cluster",
        "upgrade" => "operation.kind.upgrade",
        "certs-renew" => "operation.kind.certs-renew",
        "precheck" => "operation.kind.precheck",
        "artifact" => "operation.kind.artifact",
        "package" => "operation.kind.package",
        _ => "operation.kind.unknown",
    };
    t(key)
}

fn snapshot_pods_not_running(report: Option<&Value>) -> Option<usize> {
    report
        .and_then(|v| v.get("pods_not_running"))
        .and_then(Value::as_array)
        .map(Vec::len)
}

fn snapshot_etcd_ok(report: Option<&Value>) -> Option<bool> {
    report
        .and_then(|v| v.get("etcd_ok"))
        .and_then(Value::as_bool)
}

#[component]
fn ReadyTag(observed: Option<ObservedNodeView>) -> Element {
    let Some(obs) = observed else {
        return rsx! { "—" };
    };
    if obs.ready {
        rsx! { Tag { color: "green".to_string(), "{t(\"cluster.node.ready\")}" } }
    } else {
        rsx! { Tag { color: "red".to_string(), "{t(\"cluster.node.notReady\")}" } }
    }
}

#[component]
fn OverviewTab(detail: ClusterDetail) -> Element {
    let _locale = use_locale();
    let now_ms = now_epoch_ms() as i64;
    let snap = detail.snapshot.clone();
    let report = snap.as_ref().and_then(|s| s.report.as_ref());
    let pods_not_running = snapshot_pods_not_running(report);
    let etcd_ok = snapshot_etcd_ok(report);
    let nodes_ready_text = match detail.cluster.nodes_ready {
        Some(ready) => {
            let total = detail
                .cluster
                .nodes_total
                .map(|n| n.to_string())
                .unwrap_or_else(|| "—".to_string());
            format!("{ready}/{total}")
        }
        None => "—".to_string(),
    };

    rsx! {
        div { class: "flex-col gap-md",
            if let Some(err) = detail.cluster.collect_error.clone() {
                Alert {
                    kind: "error".to_string(),
                    message: t("clusterDetail.collectError"),
                    description: Some(err),
                }
            }

            if let Some(s) = snap {
                div { class: "card card-sm",
                    div { class: "descriptions descriptions-cols-3",
                        div { class: "descriptions-item",
                            div { class: "descriptions-label", "{t(\"clusterDetail.overview.observedAt\")}" }
                            div { class: "descriptions-value",
                                if let Some(ts) = s.observed_at {
                                    span {
                                        class: "tooltip",
                                        title: "{format_absolute(&ts)}",
                                        "{format_relative(&ts, now_ms)}"
                                        span { class: "tooltip-text", "{format_absolute(&ts)}" }
                                    }
                                } else {
                                    "—"
                                }
                            }
                        }
                        div { class: "descriptions-item",
                            div { class: "descriptions-label", "{t(\"clusterDetail.overview.nodesReady\")}" }
                            div { class: "descriptions-value", "{nodes_ready_text}" }
                        }
                        div { class: "descriptions-item",
                            div { class: "descriptions-label", "{t(\"clusterDetail.overview.podsNotRunning\")}" }
                            div { class: "descriptions-value",
                                {pods_not_running.map(|n| n.to_string()).unwrap_or_else(|| "—".to_string())}
                            }
                        }
                        div { class: "descriptions-item",
                            div { class: "descriptions-label", "{t(\"clusterDetail.overview.etcd\")}" }
                            div { class: "descriptions-value",
                                match etcd_ok {
                                    Some(true) => rsx! { Tag { color: "green".to_string(), "{t(\"cluster.etcd.ok\")}" } },
                                    Some(false) => rsx! { Tag { color: "red".to_string(), "{t(\"cluster.etcd.unreachable\")}" } },
                                    None => rsx! { "—" },
                                }
                            }
                        }
                        div { class: "descriptions-item",
                            div { class: "descriptions-label", "{t(\"clusterDetail.overview.certMinDays\")}" }
                            div { class: "descriptions-value",
                                if let Some(days) = s.cert_min_days {
                                    span {
                                        class: if days < 30 { "text-danger" } else { "" },
                                        "{t_vars(\"clusters.certDays\", &[(\"n\", &days.to_string())])}"
                                    }
                                } else {
                                    "—"
                                }
                            }
                        }
                    }
                }
            } else {
                div { class: "card card-sm",
                    div { class: "card-body",
                        EmptyState { title: t("clusterDetail.noSnapshot") }
                    }
                }
            }

            div { class: "card card-sm",
                div { class: "card-header", "{t(\"clusterDetail.overview.nodeTable\")}" }
                div { class: "table-wrap",
                    table { class: "table table-sm",
                        thead {
                            tr {
                                th { "{t(\"clusterDetail.nodes.column.name\")}" }
                                th { "{t(\"clusterDetail.nodes.column.ready\")}" }
                                th { "{t(\"clusterDetail.nodes.column.role\")}" }
                                th { "{t(\"clusterDetail.nodes.column.kubeletVersion\")}" }
                                th { "{t(\"clusterDetail.nodes.column.os\")}" }
                                th { "{t(\"clusterDetail.nodes.column.arch\")}" }
                            }
                        }
                        tbody {
                            if detail.observed_nodes.is_empty() {
                                tr {
                                    td { class: "table-empty", colspan: "6", "{t(\"clusterDetail.overview.noNodes\")}" }
                                }
                            } else {
                                for node in detail.observed_nodes.clone() {
                                    tr { key: "{node.name}",
                                        td { "{node.name}" }
                                        td { ReadyTag { observed: Some(node.clone()) } }
                                        td { "{node.roles}" }
                                        td { {node.version.unwrap_or_else(|| "—".to_string())} }
                                        td { {node.os_image.unwrap_or_else(|| "—".to_string())} }
                                        td { {node.arch.unwrap_or_else(|| "—".to_string())} }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn AddNodesModal(
    cluster: String,
    existing_names: Vec<String>,
    has_ssh: bool,
    open: bool,
    on_close: EventHandler<()>,
) -> Element {
    let _locale = use_locale();
    let nav = use_navigator();

    let mut input = use_signal(String::new);
    let mut rows = use_signal(Vec::<AddNodeBody>::new);
    let ssh_draft = use_signal(EphemeralSshDraft::default);
    let mut error = use_signal(|| None::<String>);
    let mut parsing = use_signal(|| false);
    let mut submitting = use_signal(|| false);

    let cluster_for_submit = cluster.clone();
    let existing_for_parse = existing_names.clone();

    let on_parse = move |_| {
        let raw = input.read().clone();
        if raw.trim().is_empty() || *parsing.read() {
            return;
        }
        let existing = existing_for_parse.clone();
        parsing.set(true);
        error.set(None);
        spawn(async move {
            let body = serde_json::to_value(ParseNodesBody {
                input: raw,
                existing,
            })
            .unwrap_or_else(|_| json!({}));
            match api_fetch_json::<ParsedNodes>(HttpMethod::Post, "/nodes/parse", &[], Some(&body))
                .await
            {
                Ok(parsed) => {
                    let mapped = parsed
                        .nodes
                        .into_iter()
                        .map(|n| AddNodeBody {
                            name: n.name,
                            address: n.address,
                            role: normalize_parsed_role(&n.role),
                        })
                        .collect();
                    rows.set(mapped);
                }
                Err(err) => {
                    error.set(Some(err.message));
                }
            }
            parsing.set(false);
        });
    };

    let on_submit = move |_| {
        let parsed_rows = rows.read().clone();
        if parsed_rows.is_empty() || *submitting.read() {
            return;
        }
        let ssh = if !has_ssh {
            match ssh_draft.read().to_body() {
                Ok(body) => Some(body),
                Err(key) => {
                    error.set(Some(t(key)));
                    return;
                }
            }
        } else {
            None
        };
        let target = cluster_for_submit.clone();
        submitting.set(true);
        error.set(None);
        spawn(async move {
            let path = format!("/clusters/{}/nodes", percent_encode(&target));
            let body = serde_json::to_value(AddNodesBody {
                nodes: parsed_rows,
                offline: None,
                ssh,
            })
            .unwrap_or_else(|_| json!({}));
            match api_fetch_json::<OperationSubmitted>(HttpMethod::Post, &path, &[], Some(&body))
                .await
            {
                Ok(receipt) => {
                    input.set(String::new());
                    rows.set(Vec::new());
                    on_close.call(());
                    nav.push(Route::OperationDetailPage {
                        id: receipt.operation,
                    });
                }
                Err(err) => {
                    error.set(Some(err.message));
                }
            }
            submitting.set(false);
        });
    };

    let current_rows = rows.read().clone();
    let is_parsing = *parsing.read();
    let is_submitting = *submitting.read();
    let can_parse = !input.read().trim().is_empty() && !is_parsing;
    let can_submit = !current_rows.is_empty() && !is_submitting;
    let err_msg = error.read().clone();

    rsx! {
        Modal {
            open,
            large: true,
            title: t("clusterDetail.nodes.addTitle"),
            on_close,
            footer: Some(rsx! {
                button {
                    class: "btn",
                    r#type: "button",
                    onclick: move |_| on_close.call(()),
                    "{t(\"common.cancel\")}"
                }
                button {
                    class: "btn btn-primary",
                    r#type: "button",
                    disabled: !can_submit,
                    "data-testid": "add-nodes-submit",
                    onclick: on_submit,
                    "{t(\"clusterDetail.nodes.addSubmit\")}"
                }
            }),
            div { class: "flex-col gap-sm", "data-testid": "add-nodes-modal",
                p { class: "text-secondary", style: "margin: 0;", "{t(\"clusterDetail.nodes.addDescription\")}" }
                textarea {
                    class: "textarea",
                    rows: "3",
                    placeholder: "192.168.10.22-23 worker",
                    "data-testid": "add-nodes-input",
                    value: "{input.read()}",
                    oninput: move |ev| input.set(ev.value()),
                }
                div {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: !can_parse,
                        "data-testid": "add-nodes-parse",
                        onclick: on_parse,
                        "{t(\"clusterDetail.nodes.addParse\")}"
                    }
                }
                if !has_ssh {
                    EphemeralSshFields { draft: ssh_draft, disabled: is_submitting }
                }
                if let Some(msg) = err_msg {
                    div { "data-testid": "add-nodes-error",
                        Alert { kind: "error".to_string(), message: msg }
                    }
                }
                if !current_rows.is_empty() {
                    div { class: "table-wrap", "data-testid": "add-nodes-table",
                        table { class: "table table-sm",
                            thead {
                                tr {
                                    th { "{t(\"clusterDetail.nodes.column.name\")}" }
                                    th { "{t(\"clusterDetail.nodes.column.address\")}" }
                                    th { "{t(\"clusterDetail.nodes.column.role\")}" }
                                }
                            }
                            tbody {
                                for node in current_rows {
                                    tr { key: "{node.name}",
                                        td { "{node.name}" }
                                        td { "{node.address}" }
                                        td { "{node.role}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn NodesTab(detail: ClusterDetail) -> Element {
    let _locale = use_locale();
    let mut add_open = use_signal(|| false);
    let busy = detail.cluster.active_operation.is_some();
    let rows = merge_nodes(&detail.desired_nodes, &detail.observed_nodes);
    let existing_names: Vec<String> = detail
        .desired_nodes
        .iter()
        .map(|n| n.name.clone())
        .collect();

    rsx! {
        div { class: "flex-col gap-md",
            div { class: "flex items-center gap-sm flex-wrap",
                button {
                    class: "btn btn-primary",
                    r#type: "button",
                    disabled: busy,
                    "data-testid": "cluster-add-nodes-open",
                    onclick: move |_| add_open.set(true),
                    "{t(\"clusterDetail.nodes.add\")}"
                }
                if busy {
                    span { class: "text-muted", "{t(\"danger.disabledByOperation\")}" }
                }
            }

            AddNodesModal {
                cluster: detail.cluster.name.clone(),
                existing_names,
                has_ssh: detail.cluster.has_ssh,
                open: *add_open.read(),
                on_close: move |_| add_open.set(false),
            }

            div { class: "card card-sm",
                div { class: "table-wrap",
                    table { class: "table",
                        thead {
                            tr {
                                th { "{t(\"clusterDetail.nodes.column.name\")}" }
                                th { "{t(\"clusterDetail.nodes.column.status\")}" }
                                th { "{t(\"clusterDetail.nodes.column.role\")}" }
                                th { "{t(\"clusterDetail.nodes.column.address\")}" }
                                th { "{t(\"clusterDetail.nodes.column.arch\")}" }
                                th { "{t(\"clusterDetail.nodes.column.os\")}" }
                                th { "{t(\"clusterDetail.nodes.column.kubeletVersion\")}" }
                                th { "{t(\"clusterDetail.nodes.column.ready\")}" }
                            }
                        }
                        tbody {
                            if rows.is_empty() {
                                tr {
                                    td { class: "table-empty", colspan: "8", "{t(\"clusterDetail.nodes.empty\")}" }
                                }
                            } else {
                                for row in rows {
                                    {
                                        let role_text = if let Some(d) = &row.desired {
                                            role_label(&d.role)
                                        } else if let Some(o) = &row.observed {
                                            o.roles.clone()
                                        } else {
                                            "—".to_string()
                                        };
                                        let addr = row
                                            .desired
                                            .as_ref()
                                            .map(|d| d.address.clone())
                                            .or_else(|| {
                                                row.observed
                                                    .as_ref()
                                                    .and_then(|o| o.internal_ip.clone())
                                            })
                                            .unwrap_or_else(|| "—".to_string());
                                        let arch = row.observed.as_ref().and_then(|o| o.arch.clone()).unwrap_or_else(|| "—".to_string());
                                        let os_image = row.observed.as_ref().and_then(|o| o.os_image.clone()).unwrap_or_else(|| "—".to_string());
                                        let version = row.observed.as_ref().and_then(|o| o.version.clone()).unwrap_or_else(|| "—".to_string());
                                        rsx! {
                                            tr { key: "{row.name}",
                                                td { "{row.name}" }
                                                td {
                                                    if row.desired.is_none() {
                                                        Tag { color: "orange".to_string(), "{t(\"clusterDetail.nodes.undeclared\")}" }
                                                    } else if row.observed.is_none() {
                                                        Tag { color: "red".to_string(), "{t(\"clusterDetail.nodes.missing\")}" }
                                                    } else {
                                                        "—"
                                                    }
                                                }
                                                td { "{role_text}" }
                                                td { "{addr}" }
                                                td { "{arch}" }
                                                td { "{os_image}" }
                                                td { "{version}" }
                                                td { ReadyTag { observed: row.observed } }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn DriftBanner(detail: ClusterDetail, on_reload: EventHandler<()>) -> Element {
    let _locale = use_locale();
    let mut syncing = use_signal(|| false);
    let mut notice = use_signal(|| None::<(String, String)>);
    let cluster_name = detail.cluster.name.clone();
    let busy = detail.cluster.active_operation.is_some();

    let Some(drift) = detail.cluster.drift.as_ref().filter(|d| d.has_drift) else {
        return rsx! {};
    };

    let mut lines = Vec::new();
    if let Some(vd) = &drift.version_drift {
        lines.push(t_vars(
            "clusterDetail.drift.version",
            &[("configured", &vd.configured), ("observed", &vd.observed)],
        ));
    }
    if !drift.unmanaged_nodes.is_empty() {
        lines.push(t_vars(
            "clusterDetail.drift.unmanaged",
            &[("nodes", &drift.unmanaged_nodes.join(", "))],
        ));
    }
    if !drift.missing_nodes.is_empty() {
        lines.push(t_vars(
            "clusterDetail.drift.missing",
            &[("nodes", &drift.missing_nodes.join(", "))],
        ));
    }

    let on_sync = move |_| {
        if *syncing.read() || busy {
            return;
        }
        let target = cluster_name.clone();
        syncing.set(true);
        notice.set(None);
        spawn(async move {
            let path = format!("/clusters/{}/sync", percent_encode(&target));
            match api_fetch_json::<SyncClusterResponse>(HttpMethod::Post, &path, &[], None).await {
                Ok(resp) => {
                    let msg = if resp.changed {
                        t_vars(
                            "clusterDetail.drift.synced",
                            &[("rev", &resp.rev.to_string())],
                        )
                    } else {
                        t("clusterDetail.drift.unchanged")
                    };
                    notice.set(Some(("success".to_string(), msg)));
                    on_reload.call(());
                }
                Err(err) => {
                    notice.set(Some((
                        "error".to_string(),
                        t_vars(
                            "clusterDetail.drift.syncFailed",
                            &[("message", &err.message)],
                        ),
                    )));
                }
            }
            syncing.set(false);
        });
    };

    let is_syncing = *syncing.read();
    let notice_val = notice.read().clone();

    rsx! {
        div { class: "flex-col gap-sm", "data-testid": "cluster-drift-banner",
            div { class: "alert alert-warning", role: "alert",
                div { class: "alert-body",
                    div { class: "flex items-center justify-between gap-sm flex-wrap",
                        div { class: "flex-col gap-xs",
                            div { class: "alert-message", "{t(\"clusterDetail.drift.title\")}" }
                            ul { style: "margin: 4px 0 0; padding-left: 18px;",
                                for (idx, line) in lines.iter().enumerate() {
                                    li { key: "{idx}", "{line}" }
                                }
                            }
                        }
                        button {
                            class: "btn btn-primary btn-sm",
                            r#type: "button",
                            disabled: is_syncing || busy,
                            "data-testid": "cluster-drift-sync",
                            onclick: on_sync,
                            if is_syncing {
                                "{t(\"clusterDetail.drift.syncing\")}"
                            } else {
                                "{t(\"clusterDetail.drift.sync\")}"
                            }
                        }
                    }
                }
            }
            if let Some((kind, msg)) = notice_val {
                Alert { kind, message: msg }
            }
        }
    }
}

#[component]
fn KubeconfigModal(
    cluster: String,
    has_kubeconfig: bool,
    open: bool,
    on_close: EventHandler<()>,
    on_saved: EventHandler<()>,
) -> Element {
    let _locale = use_locale();
    let mut yaml = use_signal(String::new);
    let mut saving = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);

    let cluster_save = cluster.clone();
    let cluster_clear = cluster;

    let on_save = move |_| {
        if *saving.read() {
            return;
        }
        let content = yaml.read().trim().to_string();
        if content.is_empty() {
            error.set(Some(t("clusters.adopt.errorEmpty")));
            return;
        }
        let target = cluster_save.clone();
        saving.set(true);
        error.set(None);
        spawn(async move {
            let path = format!("/clusters/{}/kubeconfig", percent_encode(&target));
            let body = serde_json::to_value(UpdateKubeconfigBody {
                kubeconfig: Some(content),
            })
            .unwrap_or_default();
            match api_fetch_json::<ClusterView>(HttpMethod::Put, &path, &[], Some(&body)).await {
                Ok(_) => {
                    yaml.set(String::new());
                    on_saved.call(());
                    on_close.call(());
                }
                Err(err) => {
                    error.set(Some(err.message));
                }
            }
            saving.set(false);
        });
    };

    let on_clear = move |_| {
        if *saving.read() {
            return;
        }
        let target = cluster_clear.clone();
        saving.set(true);
        error.set(None);
        spawn(async move {
            let path = format!("/clusters/{}/kubeconfig", percent_encode(&target));
            let body =
                serde_json::to_value(UpdateKubeconfigBody { kubeconfig: None }).unwrap_or_default();
            match api_fetch_json::<ClusterView>(HttpMethod::Put, &path, &[], Some(&body)).await {
                Ok(_) => {
                    yaml.set(String::new());
                    on_saved.call(());
                    on_close.call(());
                }
                Err(err) => {
                    error.set(Some(err.message));
                }
            }
            saving.set(false);
        });
    };

    let is_saving = *saving.read();
    let err_msg = error.read().clone();

    rsx! {
        Modal {
            open,
            large: true,
            title: t("clusterDetail.config.kubeconfigTitle"),
            on_close,
            footer: Some(rsx! {
                if has_kubeconfig {
                    button {
                        class: "btn btn-danger-outline",
                        r#type: "button",
                        disabled: is_saving,
                        onclick: on_clear,
                        "{t(\"clusterDetail.config.kubeconfigClear\")}"
                    }
                }
                button {
                    class: "btn",
                    r#type: "button",
                    disabled: is_saving,
                    onclick: move |_| on_close.call(()),
                    "{t(\"common.cancel\")}"
                }
                button {
                    class: "btn btn-primary",
                    r#type: "button",
                    disabled: is_saving,
                    onclick: on_save,
                    "{t(\"clusterDetail.config.kubeconfigSave\")}"
                }
            }),
            div { class: "flex-col gap-sm", "data-testid": "kubeconfig-modal",
                p { class: "text-secondary", style: "margin: 0;",
                    "{t(\"clusterDetail.config.kubeconfigDesc\")}"
                }
                textarea {
                    class: "textarea",
                    rows: "9",
                    disabled: is_saving,
                    placeholder: "{t(\"clusters.adopt.kubeconfigPlaceholder\")}",
                    value: "{yaml.read()}",
                    oninput: move |ev| yaml.set(ev.value()),
                }
                if let Some(msg) = err_msg {
                    Alert { kind: "error".to_string(), message: msg }
                }
            }
        }
    }
}

#[component]
fn ConfigTab(detail: ClusterDetail, on_reload: EventHandler<()>) -> Element {
    let _locale = use_locale();
    let mut advanced = use_signal(|| false);
    let mut kc_open = use_signal(|| false);
    let summary = detail.config_summary.clone();
    let ha_text = if summary.ha_mode == "none" {
        t("cluster.ha.none")
    } else {
        summary.ha_mode.clone()
    };
    let mode_key = match detail.cluster.access_mode.as_str() {
        "kubeconfig" => "clusters.accessMode.kubeconfig",
        "hybrid" => "clusters.accessMode.hybrid",
        "ssh" => "clusters.accessMode.ssh",
        _ => "clusters.accessMode.none",
    };

    rsx! {
        div { class: "flex-col gap-md",
            div { class: "card card-sm",
                div { class: "card-header",
                    span { "{t(\"clusterDetail.config.summaryTitle\")}" }
                    button {
                        class: "btn btn-sm",
                        r#type: "button",
                        "data-testid": "cluster-kubeconfig-manage",
                        onclick: move |_| kc_open.set(true),
                        "{t(\"clusterDetail.config.kubeconfigManage\")}"
                    }
                }
                div { class: "descriptions descriptions-cols-3",
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.config.accessMode\")}" }
                        div { class: "descriptions-value",
                            Tag { "{t(mode_key)}" }
                        }
                    }
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.config.kubeconfigServer\")}" }
                        div { class: "descriptions-value",
                            {detail.cluster.kubeconfig_server.clone().unwrap_or_else(|| "—".to_string())}
                        }
                    }
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.config.revision\")}" }
                        div { class: "descriptions-value", "#{detail.cluster.current_rev}" }
                    }
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.config.field.distribution\")}" }
                        div { class: "descriptions-value", "{summary.distribution}" }
                    }
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.config.field.kubernetesVersion\")}" }
                        div { class: "descriptions-value", "{summary.kubernetes_version}" }
                    }
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.config.field.runtime\")}" }
                        div { class: "descriptions-value", "{summary.runtime}" }
                    }
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.config.field.zone\")}" }
                        div { class: "descriptions-value", {summary.zone.unwrap_or_else(|| "—".to_string())} }
                    }
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.config.field.cni\")}" }
                        div { class: "descriptions-value", "{summary.cni}" }
                    }
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.config.field.podCidr\")}" }
                        div { class: "descriptions-value", "{summary.pod_cidr}" }
                    }
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.config.field.serviceCidr\")}" }
                        div { class: "descriptions-value", "{summary.service_cidr}" }
                    }
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.config.field.haMode\")}" }
                        div { class: "descriptions-value", "{ha_text}" }
                    }
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.config.field.vip\")}" }
                        div { class: "descriptions-value", {summary.vip.unwrap_or_else(|| "—".to_string())} }
                    }
                }
            }

            if *advanced.read() {
                TomlEditor { key: "{detail.cluster.name}", cluster: detail.cluster.name.clone() }
            } else {
                div { class: "card card-sm",
                    div { class: "card-header",
                        span { "{t(\"clusterDetail.config.editorTitle\")}" }
                        button {
                            class: "btn btn-sm",
                            r#type: "button",
                            "data-testid": "cluster-config-advanced",
                            onclick: move |_| advanced.set(true),
                            "{t(\"clusterDetail.config.advanced\")}"
                        }
                    }
                    div { class: "card-body text-secondary", "{t(\"clusterDetail.config.advancedHint\")}" }
                }
            }

            KubeconfigModal {
                cluster: detail.cluster.name.clone(),
                has_kubeconfig: detail.cluster.has_kubeconfig,
                open: *kc_open.read(),
                on_close: move |_| kc_open.set(false),
                on_saved: on_reload,
            }
        }
    }
}

#[component]
fn CertificatesTab(detail: ClusterDetail) -> Element {
    let _locale = use_locale();
    let nav = use_navigator();
    let mut force = use_signal(|| false);
    let ssh_draft = use_signal(EphemeralSshDraft::default);
    let mut submitting = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);

    let busy = detail.cluster.active_operation.is_some();
    let has_ssh = detail.cluster.has_ssh;
    let snap = detail.snapshot.clone();
    let cluster_name = detail.cluster.name.clone();

    let on_renew = move |_| {
        if busy || *submitting.read() {
            return;
        }
        let ssh = if !has_ssh {
            match ssh_draft.read().to_body() {
                Ok(body) => Some(body),
                Err(key) => {
                    error.set(Some(t(key)));
                    return;
                }
            }
        } else {
            None
        };
        let target = cluster_name.clone();
        let force_val = *force.read();
        submitting.set(true);
        error.set(None);
        spawn(async move {
            let path = format!("/clusters/{}/operations", percent_encode(&target));
            let body = serde_json::to_value(SubmitBody {
                kind: "certs-renew".to_string(),
                params: json!({ "force": force_val }),
                confirm: None,
                ssh,
            })
            .unwrap_or_else(|_| json!({}));
            match api_fetch_json::<OperationView>(HttpMethod::Post, &path, &[], Some(&body)).await {
                Ok(op) => {
                    nav.push(Route::OperationDetailPage { id: op.id });
                }
                Err(err) => {
                    error.set(Some(err.message));
                }
            }
            submitting.set(false);
        });
    };

    let cert_days = snap.as_ref().and_then(|s| s.cert_min_days);
    let observed_at = snap.as_ref().and_then(|s| s.observed_at.clone());
    let err_msg = error.read().clone();
    let is_submitting = *submitting.read();

    rsx! {
        div { class: "card card-sm", "data-testid": "certs-tab",
            div { class: "card-header", "{t(\"certs.title\")}" }
            div { class: "card-body flex-col gap-md",
                p { class: "text-secondary", style: "margin: 0;", "{t(\"certs.description\")}" }

                div { class: "descriptions descriptions-cols-2",
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"certs.certMinDays\")}" }
                        div { class: "descriptions-value",
                            span {
                                "data-testid": "certs-min-days",
                                class: if cert_days.is_some_and(|d| d < 30) { "text-danger" } else { "" },
                                if let Some(days) = cert_days {
                                    "{t_vars(\"clusters.certDays\", &[(\"n\", &days.to_string())])}"
                                } else {
                                    "{t(\"certs.notCollected\")}"
                                }
                            }
                        }
                    }
                    div { class: "descriptions-item",
                        div { class: "descriptions-label", "{t(\"clusterDetail.overview.observedAt\")}" }
                        div { class: "descriptions-value",
                            {observed_at.as_deref().map(format_absolute).unwrap_or_else(|| "—".to_string())}
                        }
                    }
                }

                div { class: "flex-col gap-sm",
                    label { class: "checkbox",
                        input {
                            r#type: "checkbox",
                            checked: *force.read(),
                            "data-testid": "certs-force",
                            onchange: move |ev| force.set(ev.checked()),
                        }
                        span { "{t(\"certs.force\")}" }
                    }
                    span { class: "text-muted", style: "font-size: 12px;", "{t(\"certs.forceExtra\")}" }
                    if !has_ssh {
                        EphemeralSshFields { draft: ssh_draft, disabled: busy || is_submitting }
                    }
                    div {
                        button {
                            class: "btn btn-danger",
                            r#type: "button",
                            disabled: busy || is_submitting,
                            "data-testid": "certs-renew",
                            onclick: on_renew,
                            "{t(\"certs.renew\")}"
                        }
                    }
                }

                if !has_ssh {
                    EphemeralSshFields { draft: ssh_draft, disabled: is_submitting }
                }
                if let Some(msg) = err_msg {
                    div { "data-testid": "certs-error",
                        Alert {
                            kind: "error".to_string(),
                            message: t_vars("certs.actionFailed", &[("message", &msg)]),
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn OperationsTab(name: String) -> Element {
    let _locale = use_locale();
    let mut operations = use_signal(Vec::<OperationView>::new);
    let mut loading = use_signal(|| true);
    let mut error = use_signal(|| None::<String>);

    let cluster_name = name.clone();
    use_future(move || {
        let cluster = cluster_name.clone();
        async move {
            match api_fetch_json::<OperationList>(
                HttpMethod::Get,
                "/operations",
                &[("cluster", &cluster)],
                None,
            )
            .await
            {
                Ok(list) => {
                    operations.set(list.operations);
                    error.set(None);
                }
                Err(err) => {
                    error.set(Some(err.message));
                }
            }
            loading.set(false);
        }
    });

    let now_ms = now_epoch_ms() as i64;
    let is_loading = *loading.read();
    let err_msg = error.read().clone();
    let ops = operations.read().clone();

    rsx! {
        div { class: "card card-sm",
            if is_loading {
                div { class: "card-body", Skeleton { rows: 4 } }
            } else if let Some(msg) = err_msg {
                div { class: "card-body",
                    Alert {
                        kind: "error".to_string(),
                        message: t("common.error"),
                        description: Some(msg),
                    }
                }
            } else {
                div { class: "table-wrap",
                    table { class: "table table-sm",
                        thead {
                            tr {
                                th { "{t(\"operations.column.id\")}" }
                                th { "{t(\"operations.column.state\")}" }
                                th { "{t(\"operations.column.kind\")}" }
                                th { "{t(\"operations.column.started\")}" }
                                th { "{t(\"operations.column.duration\")}" }
                            }
                        }
                        tbody {
                            if ops.is_empty() {
                                tr {
                                    td { class: "table-empty", colspan: "5", "{t(\"operations.empty\")}" }
                                }
                            } else {
                                for op in ops {
                                    {
                                        let (state_color, state_label_key) = operation_state_meta(&op.state);
                                        let started = op.started_at.as_deref().map(format_absolute).unwrap_or_else(|| "—".to_string());
                                        let duration = format_duration_between(op.started_at.as_deref(), op.finished_at.as_deref())
                                            .or_else(|| format_duration_since(op.started_at.as_deref(), now_ms))
                                            .unwrap_or_else(|| "—".to_string());
                                        let id = op.id.clone();
                                        rsx! {
                                            tr { key: "{id}",
                                                td {
                                                    Link {
                                                        to: Route::OperationDetailPage { id: id.clone() },
                                                        code { "{id}" }
                                                    }
                                                }
                                                td {
                                                    Tag {
                                                        color: state_color.to_string(),
                                                        "{t(state_label_key)}"
                                                    }
                                                }
                                                td { "{operation_kind_label(&op.kind)}" }
                                                td { "{started}" }
                                                td { "{duration}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ClusterDetailInner(name: String) -> Element {
    let locale = use_locale();
    let mut detail = use_signal(|| None::<ClusterDetail>);
    let mut loading = use_signal(|| true);
    let mut not_found = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut active_tab = use_signal(|| "overview".to_string());
    let mut upgrade_open = use_signal(|| false);
    let mut reload_tick = use_signal(|| 0u64);

    use_effect(move || {
        let _ = locale;
        set_document_title(&format!("{} · kurin", t("page.clusterDetail.title")));
    });

    let name_for_fetch = name.clone();
    use_future(move || {
        let _ = *reload_tick.read();
        let target = name_for_fetch.clone();
        async move {
            loading.set(true);
            not_found.set(false);
            error.set(None);
            let path = format!("/clusters/{}", percent_encode(&target));
            match api_fetch_json::<ClusterDetail>(HttpMethod::Get, &path, &[], None).await {
                Ok(resp) => {
                    detail.set(Some(resp));
                }
                Err(err) if err.status == 404 => {
                    not_found.set(true);
                    detail.set(None);
                }
                Err(err) => {
                    error.set(Some(err.message));
                    detail.set(None);
                }
            }
            loading.set(false);
        }
    });

    let is_loading = *loading.read();
    let is_not_found = *not_found.read();
    let err_msg = error.read().clone();
    let current_detail = detail.read().clone();
    let has_detail = current_detail.is_some();
    let busy = current_detail
        .as_ref()
        .is_some_and(|d| d.cluster.active_operation.is_some());

    let on_reload = EventHandler::new(move |_| {
        let next = *reload_tick.read() + 1;
        reload_tick.set(next);
    });

    let tabs = vec![
        TabItem::new("overview", t("clusterDetail.tab.overview")),
        TabItem::new("nodes", t("clusterDetail.tab.nodes")),
        TabItem::new("config", t("clusterDetail.tab.config")),
        TabItem::new("certificates", t("clusterDetail.tab.certificates")),
        TabItem::new("operations", t("clusterDetail.tab.operations")),
        TabItem::new("danger", t("clusterDetail.tab.danger")),
    ];
    let tab_key = active_tab.read().clone();

    rsx! {
        div {
            div { class: "page-header",
                div {
                    h2 { class: "page-title", "{t(\"page.clusterDetail.title\")}" }
                    div { class: "flex items-center gap-sm flex-wrap mt-sm",
                        code { "{name}" }
                        if let Some(d) = &current_detail {
                            {
                                let (lc_color, lc_label_key) = lifecycle_meta(&d.cluster.lifecycle);
                                rsx! {
                                    span { "data-testid": "cluster-lifecycle",
                                        Tag {
                                            color: lc_color.to_string(),
                                            "{t(lc_label_key)}"
                                        }
                                    }
                                }
                            }
                        }
                        span { class: "text-secondary", "{t(\"page.clusterDetail.description\")}" }
                    }
                }
                div { class: "flex items-center gap-sm flex-wrap",
                    Link {
                        class: "btn btn-sm",
                        to: Route::AddonsPage { name: name.clone() },
                        "{t(\"addons.link\")}"
                    }
                    button {
                        class: "btn btn-sm",
                        r#type: "button",
                        disabled: busy || !has_detail,
                        "data-testid": "cluster-upgrade-open",
                        onclick: move |_| upgrade_open.set(true),
                        "{t(\"upgrade.action\")}"
                    }
                }
            }

            if is_loading {
                div { class: "card",
                    div { class: "card-body", Skeleton { rows: 8 } }
                }
            } else if is_not_found {
                div { class: "card",
                    div { class: "card-body",
                        EmptyState {
                            title: t("clusterDetail.notFound"),
                            action: Some(rsx! {
                                Link {
                                    class: "btn btn-primary",
                                    to: Route::ClustersPage {},
                                    "{t(\"clusterDetail.backToList\")}"
                                }
                            }),
                        }
                    }
                }
            } else if let Some(msg) = err_msg {
                div { class: "card",
                    div { class: "card-body flex-col gap-md",
                        Alert {
                            kind: "error".to_string(),
                            message: t("clusterDetail.loadFailed"),
                            description: Some(msg),
                        }
                        div {
                            button {
                                class: "btn btn-primary",
                                r#type: "button",
                                onclick: move |_| {
                                    let next = *reload_tick.read() + 1;
                                    reload_tick.set(next);
                                },
                                "{t(\"common.retry\")}"
                            }
                        }
                    }
                }
            } else if let Some(d) = current_detail {
                div { class: "flex-col gap-md",
                    DriftBanner { detail: d.clone(), on_reload }
                    if let Some(op_id) = d.cluster.active_operation.clone().filter(|s| !s.is_empty()) {
                        div { class: "alert alert-info", role: "alert",
                            div { class: "alert-body",
                                div { class: "alert-message", "{t(\"clusterDetail.activeOperation\")}" }
                                div { class: "alert-description",
                                    Link {
                                        to: Route::OperationDetailPage { id: op_id.clone() },
                                        code { "{op_id}" }
                                    }
                                }
                            }
                        }
                    }

                    div { class: "tabs",
                        Tabs {
                            items: tabs,
                            active: tab_key.clone(),
                            on_change: move |next| active_tab.set(next),
                        }

                        match tab_key.as_str() {
                            "nodes" => rsx! { NodesTab { detail: d.clone() } },
                            "config" => rsx! { ConfigTab { detail: d.clone(), on_reload } },
                            "certificates" => rsx! { CertificatesTab { detail: d.clone() } },
                            "operations" => rsx! { OperationsTab { key: "{name}", name: name.clone() } },
                            "danger" => rsx! { ClusterDangerZone { detail: d.clone() } },
                            _ => rsx! { OverviewTab { detail: d.clone() } },
                        }
                    }

                    ClusterUpgradeDialog {
                        cluster: name.clone(),
                        current_version: d
                            .cluster
                            .observed_version
                            .clone()
                            .unwrap_or_else(|| d.cluster.kubernetes_version.clone()),
                        has_ssh: d.cluster.has_ssh,
                        open: *upgrade_open.read(),
                        busy,
                        on_close: move |_| upgrade_open.set(false),
                    }
                }
            }
        }
    }
}

#[component]
pub fn ClusterDetailPage(name: String) -> Element {
    rsx! {
        ClusterDetailInner { key: "{name}", name }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desired_node(name: &str, role: &str) -> DesiredNodeView {
        DesiredNodeView {
            name: name.to_string(),
            address: format!("10.0.0.{}", name.len()),
            role: role.to_string(),
            internal_address: None,
            arch: None,
        }
    }

    fn observed_node(name: &str, ready: bool) -> ObservedNodeView {
        ObservedNodeView {
            name: name.to_string(),
            ready,
            roles: "worker".to_string(),
            version: Some("v1.33.0".to_string()),
            internal_ip: None,
            os_image: None,
            arch: Some("amd64".to_string()),
            cpu_cores: None,
            memory_mb: None,
        }
    }

    #[test]
    fn merge_nodes_handles_matched_missing_undeclared_and_order() {
        let desired = vec![
            desired_node("cp-1", "control-plane"),
            desired_node("worker-1", "worker"),
            desired_node("worker-missing", "worker"),
        ];
        let observed = vec![
            observed_node("extra-2", true),
            observed_node("worker-1", false),
            observed_node("cp-1", true),
            observed_node("extra-1", true),
        ];

        let merged = merge_nodes(&desired, &observed);
        let names: Vec<&str> = merged.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["cp-1", "worker-1", "worker-missing", "extra-2", "extra-1"]
        );

        assert!(merged[0].desired.is_some() && merged[0].observed.is_some());
        assert!(merged[1].desired.is_some() && merged[1].observed.is_some());
        assert!(merged[2].desired.is_some() && merged[2].observed.is_none());
        assert!(merged[3].desired.is_none() && merged[3].observed.is_some());
        assert!(merged[4].desired.is_none() && merged[4].observed.is_some());
    }

    #[test]
    fn normalize_parsed_role_maps_controlplane() {
        assert_eq!(normalize_parsed_role("controlplane"), "control-plane");
        assert_eq!(normalize_parsed_role("control-plane"), "control-plane");
        assert_eq!(normalize_parsed_role("worker"), "worker");
        assert_eq!(normalize_parsed_role("lb"), "lb");
        assert_eq!(normalize_parsed_role("registry"), "registry");
    }
}
