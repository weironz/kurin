//! `/operations` page: filterable operations list backed by `GET /api/v1/operations`.

use dioxus::prelude::*;
use kurin_api::operations::{OperationList, OperationView};

use crate::components::primitives::{Alert, Skeleton, Tag};
use crate::i18n::{t, use_locale};
use crate::operation::{
    is_operation_active, operation_kind_label, operation_state_color, operation_state_label,
};
use crate::platform::{api_fetch_json, now_epoch_ms, set_document_title, HttpMethod};
use crate::router::Route;
use crate::utils::format::{format_absolute, format_duration_between, format_duration_since};

const KIND_OPTIONS: &[&str] = &[
    "create",
    "add-nodes",
    "delete-node",
    "delete-cluster",
    "upgrade",
    "certs-renew",
    "precheck",
    "artifact",
    "package",
];

const STATE_OPTIONS: &[&str] = &[
    "queued",
    "running",
    "succeeded",
    "failed",
    "cancelled",
    "interrupted",
];

#[component]
pub fn OperationsPage() -> Element {
    let locale = use_locale();
    let mut cluster_filter = use_signal(String::new);
    let mut kind_filter = use_signal(String::new);
    let mut state_filter = use_signal(String::new);
    let mut reload_tick = use_signal(|| 0u64);

    let mut operations: Signal<Vec<OperationView>> = use_signal(Vec::new);
    let mut loading = use_signal(|| true);
    let mut error_msg: Signal<Option<String>> = use_signal(|| None);

    use_effect(use_reactive!(|(locale,)| {
        let _ = locale;
        set_document_title(&format!("{} · kurin", t("page.operations.title")));
    }));

    use_effect(move || {
        let cluster = cluster_filter.read().trim().to_string();
        let kind = kind_filter.read().clone();
        let state = state_filter.read().clone();
        let _tick = *reload_tick.read();

        loading.set(true);
        error_msg.set(None);
        spawn(async move {
            let query = [
                ("cluster", cluster.as_str()),
                ("kind", kind.as_str()),
                ("state", state.as_str()),
            ];
            match api_fetch_json::<OperationList>(HttpMethod::Get, "/operations", &query, None)
                .await
            {
                Ok(list) => {
                    operations.set(list.operations);
                    error_msg.set(None);
                }
                Err(err) => {
                    error_msg.set(Some(err.message));
                }
            }
            loading.set(false);
        });
    });

    let now_ms = now_epoch_ms() as i64;
    let ops = operations.read().clone();

    rsx! {
        div { "data-testid": "operations-page",
            div { class: "page-header",
                div {
                    h2 { class: "page-title", "{t(\"page.operations.title\")}" }
                    p { class: "page-description", "{t(\"page.operations.description\")}" }
                }
                button {
                    r#type: "button",
                    class: "btn",
                    onclick: move |_| {
                        let next = *reload_tick.peek() + 1;
                        reload_tick.set(next);
                    },
                    "{t(\"common.retry\")}"
                }
            }

            div { class: "card mb-md",
                div { class: "card-body flex flex-wrap items-center gap-sm",
                    input {
                        r#type: "text",
                        class: "input",
                        style: "max-width: 240px;",
                        "data-testid": "ops-filter-cluster",
                        placeholder: "{t(\"operations.column.cluster\")}",
                        value: "{cluster_filter}",
                        oninput: move |ev| cluster_filter.set(ev.value()),
                    }
                    select {
                        class: "select",
                        style: "max-width: 200px;",
                        "data-testid": "ops-filter-kind",
                        value: "{kind_filter}",
                        onchange: move |ev| kind_filter.set(ev.value()),
                        option { value: "", "{t(\"operations.column.kind\")}" }
                        for &k in KIND_OPTIONS {
                            option { key: "{k}", value: "{k}", "{operation_kind_label(k)}" }
                        }
                    }
                    select {
                        class: "select",
                        style: "max-width: 180px;",
                        "data-testid": "ops-filter-state",
                        value: "{state_filter}",
                        onchange: move |ev| state_filter.set(ev.value()),
                        option { value: "", "{t(\"operations.column.state\")}" }
                        for &s in STATE_OPTIONS {
                            option { key: "{s}", value: "{s}", "{operation_state_label(s)}" }
                        }
                    }
                }
            }

            if let Some(err) = error_msg.read().clone() {
                div { class: "mb-md",
                    Alert {
                        kind: "error".to_string(),
                        message: t("common.error"),
                        description: Some(err),
                    }
                }
            }

            div { class: "card",
                if *loading.read() {
                    div { class: "card-body",
                        Skeleton { rows: 5 }
                    }
                } else {
                    div { class: "table-wrap",
                        table { class: "table",
                            thead {
                                tr {
                                    th { "{t(\"operations.column.id\")}" }
                                    th { "{t(\"operations.column.cluster\")}" }
                                    th { "{t(\"operations.column.kind\")}" }
                                    th { "{t(\"operations.column.state\")}" }
                                    th { "{t(\"operations.column.started\")}" }
                                    th { "{t(\"operations.column.duration\")}" }
                                }
                            }
                            tbody {
                                if ops.is_empty() {
                                    tr {
                                        td { colspan: "6", class: "table-empty",
                                            "{t(\"operations.empty\")}"
                                        }
                                    }
                                } else {
                                    for op in ops {
                                        {
                                            let op_id = op.id.clone();
                                            let cluster_opt = op.cluster.clone();
                                            let state_color = operation_state_color(&op.state).to_string();
                                            let state_label = operation_state_label(&op.state);
                                            let kind_label = operation_kind_label(&op.kind);
                                            let started_str = op
                                                .started_at
                                                .as_deref()
                                                .map(format_absolute)
                                                .unwrap_or_else(|| "—".to_string());
                                            let duration_str = if is_operation_active(&op.state) {
                                                format_duration_since(op.started_at.as_deref(), now_ms)
                                            } else {
                                                format_duration_between(
                                                    op.started_at.as_deref(),
                                                    op.finished_at.as_deref(),
                                                )
                                            }
                                            .unwrap_or_else(|| "—".to_string());
                                            rsx! {
                                                tr { key: "{op.id}",
                                                    td {
                                                        Link {
                                                            class: "text-mono",
                                                            to: Route::OperationDetailPage { id: op_id },
                                                            "{op.id}"
                                                        }
                                                    }
                                                    td {
                                                        if let Some(cluster_name) = cluster_opt {
                                                            Link {
                                                                to: Route::ClusterDetailPage { name: cluster_name.clone() },
                                                                "{cluster_name}"
                                                            }
                                                        } else {
                                                            span { class: "text-muted", "—" }
                                                        }
                                                    }
                                                    td { "{kind_label}" }
                                                    td {
                                                        Tag { color: state_color, "{state_label}" }
                                                    }
                                                    td { "{started_str}" }
                                                    td { "{duration_str}" }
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
