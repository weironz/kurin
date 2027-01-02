use dioxus::prelude::*;
use kurin_api::{ClusterList, ClusterView, ImportKubeconfigBody, Imported};

use crate::components::primitives::{Alert, EmptyState, Modal, Skeleton, Tag};
use crate::i18n::{t, t_vars, use_locale};
use crate::platform::{api_fetch_json, now_epoch_ms, set_document_title, sleep_ms, HttpMethod};
use crate::router::Route;
use crate::utils::format::{format_absolute, format_relative};

const POLL_INTERVAL_MS: u32 = 15_000;

fn health_badge(health: &str) -> (&'static str, &'static str) {
    match health {
        "healthy" => ("green", "cluster.health.healthy"),
        "degraded" => ("orange", "cluster.health.degraded"),
        "unreachable" => ("red", "cluster.health.unreachable"),
        "stale" => ("gold", "cluster.health.stale"),
        _ => ("default", "cluster.health.unknown"),
    }
}

fn access_mode_label(mode: &str) -> &'static str {
    match mode {
        "kubeconfig" => "clusters.accessMode.kubeconfig",
        "hybrid" => "clusters.accessMode.hybrid",
        "ssh" => "clusters.accessMode.ssh",
        _ => "clusters.accessMode.none",
    }
}

fn access_mode_color(mode: &str) -> &'static str {
    match mode {
        "kubeconfig" => "green",
        "hybrid" => "processing",
        "ssh" => "default",
        _ => "gold",
    }
}

fn format_nodes_ratio(cluster: &ClusterView) -> String {
    match cluster.nodes_ready {
        None => "—".to_string(),
        Some(ready) => {
            let total = cluster
                .nodes_total
                .map(|n| n.to_string())
                .unwrap_or_else(|| "—".to_string());
            format!("{ready}/{total}")
        }
    }
}

fn drift_summary_text(cluster: &ClusterView) -> String {
    let Some(drift) = cluster.drift.as_ref().filter(|d| d.has_drift) else {
        return String::new();
    };
    let mut parts = Vec::new();
    if let Some(vd) = &drift.version_drift {
        parts.push(t_vars(
            "clusterDetail.drift.version",
            &[("configured", &vd.configured), ("observed", &vd.observed)],
        ));
    }
    if !drift.unmanaged_nodes.is_empty() {
        parts.push(t_vars(
            "clusterDetail.drift.unmanaged",
            &[("nodes", &drift.unmanaged_nodes.join(", "))],
        ));
    }
    if !drift.missing_nodes.is_empty() {
        parts.push(t_vars(
            "clusterDetail.drift.missing",
            &[("nodes", &drift.missing_nodes.join(", "))],
        ));
    }
    parts.join("；")
}

#[component]
fn AdoptClusterModal(open: bool, on_close: EventHandler<()>) -> Element {
    let _locale = use_locale();
    let nav = use_navigator();
    let mut name = use_signal(String::new);
    let mut kubeconfig = use_signal(String::new);
    let mut state_record = use_signal(|| false);
    let mut submitting = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);

    let on_submit = move |_| {
        if *submitting.read() {
            return;
        }
        let yaml = kubeconfig.read().clone();
        if yaml.trim().is_empty() {
            error.set(Some(t("clusters.adopt.errorEmpty")));
            return;
        }
        let raw_name = name.read().trim().to_string();
        let req_name = (!raw_name.is_empty()).then_some(raw_name);
        let write_state = *state_record.read();
        submitting.set(true);
        error.set(None);
        spawn(async move {
            let body = serde_json::to_value(ImportKubeconfigBody {
                name: req_name,
                kubeconfig: yaml,
                state_record: write_state,
            })
            .unwrap_or_default();
            match api_fetch_json::<Imported>(
                HttpMethod::Post,
                "/clusters/import-kubeconfig",
                &[],
                Some(&body),
            )
            .await
            {
                Ok(resp) => {
                    name.set(String::new());
                    kubeconfig.set(String::new());
                    state_record.set(false);
                    on_close.call(());
                    nav.push(Route::ClusterDetailPage {
                        name: resp.cluster.name,
                    });
                }
                Err(err) => {
                    error.set(Some(err.message));
                }
            }
            submitting.set(false);
        });
    };

    let is_submitting = *submitting.read();
    let err_msg = error.read().clone();

    rsx! {
        Modal {
            open,
            large: true,
            title: t("clusters.adopt.title"),
            on_close,
            footer: Some(rsx! {
                button {
                    class: "btn",
                    r#type: "button",
                    disabled: is_submitting,
                    onclick: move |_| on_close.call(()),
                    "{t(\"common.cancel\")}"
                }
                button {
                    class: "btn btn-primary",
                    r#type: "button",
                    disabled: is_submitting,
                    "data-testid": "adopt-cluster-submit",
                    onclick: on_submit,
                    if is_submitting {
                        "{t(\"clusters.adopt.submitting\")}"
                    } else {
                        "{t(\"clusters.adopt.submit\")}"
                    }
                }
            }),
            div { class: "flex-col gap-sm", "data-testid": "adopt-cluster-modal",
                p { class: "text-secondary", style: "margin: 0;",
                    "{t(\"clusters.adopt.description\")}"
                }
                div { class: "form-item",
                    label { class: "form-label", r#for: "adopt-cluster-name",
                        "{t(\"clusters.adopt.name\")}"
                    }
                    input {
                        id: "adopt-cluster-name",
                        class: "input",
                        r#type: "text",
                        disabled: is_submitting,
                        placeholder: "{t(\"clusters.adopt.namePlaceholder\")}",
                        "data-testid": "adopt-cluster-name",
                        value: "{name.read()}",
                        oninput: move |ev| name.set(ev.value()),
                    }
                }
                div { class: "form-item",
                    label { class: "form-label form-required", r#for: "adopt-cluster-kubeconfig",
                        "{t(\"clusters.adopt.kubeconfig\")}"
                    }
                    textarea {
                        id: "adopt-cluster-kubeconfig",
                        class: "textarea",
                        rows: "9",
                        disabled: is_submitting,
                        placeholder: "{t(\"clusters.adopt.kubeconfigPlaceholder\")}",
                        "data-testid": "adopt-cluster-kubeconfig",
                        value: "{kubeconfig.read()}",
                        oninput: move |ev| kubeconfig.set(ev.value()),
                    }
                }
                label { class: "checkbox",
                    input {
                        r#type: "checkbox",
                        disabled: is_submitting,
                        checked: *state_record.read(),
                        "data-testid": "adopt-cluster-state-record",
                        onchange: move |ev| state_record.set(ev.checked()),
                    }
                    span { "{t(\"clusters.adopt.stateRecord\")}" }
                }
                if let Some(msg) = err_msg {
                    div { "data-testid": "adopt-cluster-error",
                        Alert { kind: "error".to_string(), message: msg }
                    }
                }
            }
        }
    }
}

#[component]
pub fn ClustersPage() -> Element {
    let locale = use_locale();
    let mut clusters = use_signal(|| None::<Vec<ClusterView>>);
    let mut loading = use_signal(|| true);
    let mut error = use_signal(|| None::<String>);
    let mut reload_tick = use_signal(|| 0u64);
    let mut adopt_open = use_signal(|| false);

    use_effect(move || {
        let _ = locale;
        set_document_title(&format!("{} · kurin", t("page.clusters.title")));
    });

    use_future(move || {
        let _ = *reload_tick.read();
        async move {
            loop {
                match api_fetch_json::<ClusterList>(HttpMethod::Get, "/clusters", &[], None).await {
                    Ok(list) => {
                        clusters.set(Some(list.clusters));
                        error.set(None);
                    }
                    Err(err) => {
                        error.set(Some(err.message));
                    }
                }
                loading.set(false);
                sleep_ms(POLL_INTERVAL_MS).await;
            }
        }
    });

    let retry = move |_| {
        if clusters.read().is_none() {
            loading.set(true);
        }
        error.set(None);
        let next = *reload_tick.read() + 1;
        reload_tick.set(next);
    };

    let is_loading = *loading.read();
    let err_msg = error.read().clone();
    let data = clusters.read().clone();
    let now_ms = now_epoch_ms() as i64;

    rsx! {
        div {
            div { class: "page-header",
                div {
                    h2 { class: "page-title", "{t(\"page.clusters.title\")}" }
                    p { class: "page-description", "{t(\"page.clusters.description\")}" }
                }
                div { class: "flex items-center gap-sm flex-wrap",
                    button {
                        class: "btn",
                        r#type: "button",
                        "data-testid": "clusters-adopt-open",
                        onclick: move |_| adopt_open.set(true),
                        "{t(\"clusters.adopt\")}"
                    }
                    Link {
                        class: "btn btn-primary",
                        to: Route::NewClusterPage {},
                        "{t(\"page.clusters.new\")}"
                    }
                }
            }

            AdoptClusterModal {
                open: *adopt_open.read(),
                on_close: move |_| adopt_open.set(false),
            }

            if is_loading {
                div { class: "card",
                    div { class: "card-body",
                        Skeleton { rows: 6 }
                    }
                }
            } else if let Some(msg) = err_msg.clone().filter(|_| data.is_none()) {
                div { class: "card",
                    div { class: "card-body flex-col gap-md",
                        Alert {
                            kind: "error".to_string(),
                            message: t("clusters.error.title"),
                            description: Some(msg),
                        }
                        div {
                            button {
                                class: "btn btn-primary",
                                r#type: "button",
                                onclick: retry,
                                "{t(\"common.retry\")}"
                            }
                        }
                    }
                }
            } else if let Some(list) = data {
                if let Some(msg) = err_msg {
                    div { class: "mb-md",
                        Alert {
                            kind: "error".to_string(),
                            message: t("clusters.error.title"),
                            description: Some(msg),
                        }
                    }
                }
                if list.is_empty() {
                    div { class: "card",
                        div { class: "card-body",
                            EmptyState {
                                title: t("clusters.empty.title"),
                                description: Some(t("clusters.empty.description")),
                                action: Some(rsx! {
                                    div { class: "flex items-center gap-sm flex-wrap justify-center",
                                        button {
                                            class: "btn",
                                            r#type: "button",
                                            onclick: move |_| adopt_open.set(true),
                                            "{t(\"clusters.adopt\")}"
                                        }
                                        Link {
                                            class: "btn btn-primary",
                                            to: Route::NewClusterPage {},
                                            "{t(\"clusters.empty.create\")}"
                                        }
                                    }
                                }),
                            }
                        }
                    }
                } else {
                    div { class: "card",
                        div { class: "table-wrap",
                            table { class: "table",
                                thead {
                                    tr {
                                        th { "{t(\"clusters.column.name\")}" }
                                        th { "{t(\"clusters.column.accessMode\")}" }
                                        th { "{t(\"clusters.column.distribution\")}" }
                                        th { "{t(\"clusters.column.k8sVersion\")}" }
                                        th { "{t(\"clusters.column.nodes\")}" }
                                        th { "{t(\"clusters.column.health\")}" }
                                        th { "{t(\"clusters.column.certMinDays\")}" }
                                        th { "{t(\"clusters.column.observedAt\")}" }
                                        th { "{t(\"clusters.column.operation\")}" }
                                    }
                                }
                                tbody {
                                    for cluster in list {
                                        {
                                            let (health_color, health_label_key) = health_badge(&cluster.health);
                                            let ratio = format_nodes_ratio(&cluster);
                                            let name = cluster.name.clone();
                                            let mode = if cluster.access_mode.is_empty() {
                                                "ssh"
                                            } else {
                                                cluster.access_mode.as_str()
                                            };
                                            let dist = if cluster.distribution.is_empty() {
                                                "—".to_string()
                                            } else {
                                                cluster.distribution.clone()
                                            };
                                            let k8s_ver = cluster
                                                .observed_version
                                                .clone()
                                                .filter(|s| !s.is_empty())
                                                .unwrap_or_else(|| {
                                                    if cluster.kubernetes_version.is_empty() {
                                                        "—".to_string()
                                                    } else {
                                                        cluster.kubernetes_version.clone()
                                                    }
                                                });
                                            let has_drift = cluster.drift.as_ref().is_some_and(|d| d.has_drift);
                                            let drift_tip = drift_summary_text(&cluster);
                                            let cert_days = cluster.cert_min_days;
                                            let observed = cluster.observed_at.clone();
                                            let active_op = cluster.active_operation.clone().filter(|id| !id.is_empty());
                                            rsx! {
                                                tr { key: "{name}",
                                                    td {
                                                        Link {
                                                            to: Route::ClusterDetailPage { name: name.clone() },
                                                            "{name}"
                                                        }
                                                    }
                                                    td {
                                                        Tag {
                                                            color: access_mode_color(mode).to_string(),
                                                            "{t(access_mode_label(mode))}"
                                                        }
                                                    }
                                                    td {
                                                        if dist == "—" {
                                                            "—"
                                                        } else {
                                                            Tag { "{dist}" }
                                                        }
                                                    }
                                                    td {
                                                        div { class: "flex items-center gap-xs flex-wrap",
                                                            span { "{k8s_ver}" }
                                                            if has_drift {
                                                                span {
                                                                    class: "tooltip",
                                                                    title: "{drift_tip}",
                                                                    Tag {
                                                                        color: "orange".to_string(),
                                                                        "{t(\"clusters.drift.tag\")}"
                                                                    }
                                                                    span { class: "tooltip-text", "{drift_tip}" }
                                                                }
                                                            }
                                                        }
                                                    }
                                                    td { "{ratio}" }
                                                    td {
                                                        Tag {
                                                            color: health_color.to_string(),
                                                            "{t(health_label_key)}"
                                                        }
                                                    }
                                                    td {
                                                        if let Some(days) = cert_days {
                                                            span {
                                                                class: if days < 30 { "text-danger" } else { "" },
                                                                "{t_vars(\"clusters.certDays\", &[(\"n\", &days.to_string())])}"
                                                            }
                                                        } else {
                                                            "—"
                                                        }
                                                    }
                                                    td {
                                                        if let Some(ts) = observed {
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
                                                    td {
                                                        if let Some(op_id) = active_op {
                                                            Link {
                                                                to: Route::OperationDetailPage { id: op_id.clone() },
                                                                code { "{op_id}" }
                                                            }
                                                        } else {
                                                            "—"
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
        }
    }
}
