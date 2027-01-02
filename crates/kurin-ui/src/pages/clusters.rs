use dioxus::prelude::*;
use kurin_api::{ClusterList, ClusterView};

use crate::components::primitives::{Alert, EmptyState, Skeleton, Tag};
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

#[component]
pub fn ClustersPage() -> Element {
    let locale = use_locale();
    let mut clusters = use_signal(|| None::<Vec<ClusterView>>);
    let mut loading = use_signal(|| true);
    let mut error = use_signal(|| None::<String>);
    let mut reload_tick = use_signal(|| 0u64);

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
                Link {
                    class: "btn btn-primary",
                    to: Route::NewClusterPage {},
                    "{t(\"page.clusters.new\")}"
                }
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
                                    Link {
                                        class: "btn btn-primary",
                                        to: Route::NewClusterPage {},
                                        "{t(\"clusters.empty.create\")}"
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
                                            let dist = if cluster.distribution.is_empty() {
                                                "—".to_string()
                                            } else {
                                                cluster.distribution.clone()
                                            };
                                            let k8s_ver = if cluster.kubernetes_version.is_empty() {
                                                "—".to_string()
                                            } else {
                                                cluster.kubernetes_version.clone()
                                            };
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
                                                        if dist == "—" {
                                                            "—"
                                                        } else {
                                                            Tag { "{dist}" }
                                                        }
                                                    }
                                                    td { "{k8s_ver}" }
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
