//! Latest Kubernetes resource readiness table aggregated from `Body::Resource` events.

use dioxus::prelude::*;

use crate::components::primitives::Tag;
use crate::i18n::t;
use crate::operation::timeline::ResourceRow;
use crate::operation::TimelineHandle;

#[component]
pub fn ResourceTable(timeline: TimelineHandle, resource_version: u64) -> Element {
    let _ = resource_version;
    let rows: Vec<(String, ResourceRow)> = timeline
        .0
        .borrow()
        .resources
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    rsx! {
        div { "data-testid": "resource-table",
            h4 { class: "section-title", "{t(\"operationDetail.resources\")}" }
            div { class: "table-wrap",
                table { class: "table table-sm",
                    thead {
                        tr {
                            th { "{t(\"operationDetail.resources.column.kind\")}" }
                            th { "{t(\"operationDetail.resources.column.namespace\")}" }
                            th { "{t(\"operationDetail.resources.column.name\")}" }
                            th { "{t(\"operationDetail.resources.column.ready\")}" }
                            th { "{t(\"operationDetail.resources.column.detail\")}" }
                        }
                    }
                    tbody {
                        if rows.is_empty() {
                            tr {
                                td { colspan: "5", class: "table-empty",
                                    "{t(\"operationDetail.resources.empty\")}"
                                }
                            }
                        } else {
                            for (key, row) in rows {
                                {
                                    let ns_display = row.namespace.as_deref().filter(|s| !s.is_empty()).unwrap_or("—").to_string();
                                    let detail_display = if row.status.is_empty() {
                                        row.ts.format_hms_ms()
                                    } else {
                                        row.status.clone()
                                    };
                                    let ready_color = if row.ready { "green" } else { "processing" };
                                    let ready_label = if row.ready {
                                        t("operationDetail.resources.ready")
                                    } else {
                                        t("operationDetail.resources.notReady")
                                    };
                                    rsx! {
                                        tr { key: "{key}",
                                            td { "{row.kind}" }
                                            td { "{ns_display}" }
                                            td { class: "text-mono", "{row.name}" }
                                            td {
                                                Tag { color: ready_color.to_string(), "{ready_label}" }
                                            }
                                            td { "{detail_display}" }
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
