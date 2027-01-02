use dioxus::prelude::*;
use kurin_api::MetaResponse;

use crate::components::primitives::{Alert, Skeleton, Tag};
use crate::i18n::{t, use_locale};
use crate::platform::{api_fetch_json, set_document_title, HttpMethod};

fn offline_tag_color(offline: &str) -> &'static str {
    match offline {
        "bundle" => "green",
        "rejected" => "red",
        "online-only" => "gold",
        _ => "default",
    }
}

#[component]
pub fn AboutPage() -> Element {
    let locale = use_locale();
    let mut meta = use_signal(|| None::<MetaResponse>);
    let mut loading = use_signal(|| true);
    let mut error = use_signal(|| None::<String>);
    let mut reload_tick = use_signal(|| 0u64);

    use_effect(move || {
        let _ = locale;
        set_document_title(&format!("{} · kurin", t("page.about.title")));
    });

    use_future(move || {
        let _ = *reload_tick.read();
        async move {
            loading.set(true);
            error.set(None);
            match api_fetch_json::<MetaResponse>(HttpMethod::Get, "/meta", &[], None).await {
                Ok(resp) => meta.set(Some(resp)),
                Err(err) => error.set(Some(err.message)),
            }
            loading.set(false);
        }
    });

    let is_loading = *loading.read();
    let err_msg = error.read().clone();
    let data = meta.read().clone();

    rsx! {
        div { class: "flex-col gap-lg",
            div { class: "page-header", style: "margin-bottom: 0;",
                div {
                    h2 { class: "page-title", "{t(\"page.about.title\")}" }
                    p { class: "page-description", "{t(\"page.about.description\")}" }
                }
            }

            if is_loading {
                div { class: "card",
                    div { class: "card-body", Skeleton { rows: 6 } }
                }
            } else if let Some(msg) = err_msg {
                div { class: "card",
                    div { class: "card-body flex-col gap-md",
                        Alert {
                            kind: "error".to_string(),
                            message: t("common.error"),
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
            } else if let Some(info) = data {
                {
                    let capabilities = info.parsed_capabilities();
                    let components: Vec<(String, String)> = info.components.into_iter().collect();
                    rsx! {
                        div { class: "card card-sm",
                            div { class: "descriptions",
                                div { class: "descriptions-item",
                                    div { class: "descriptions-label", "kurin" }
                                    div { class: "descriptions-value", "{info.version}" }
                                }
                            }
                        }

                        div { class: "card card-sm",
                            div { class: "card-header", "{t(\"about.componentVersions\")}" }
                            div { class: "table-wrap",
                                table { class: "table table-sm",
                                    thead {
                                        tr {
                                            th { "{t(\"about.column.component\")}" }
                                            th { "{t(\"about.column.version\")}" }
                                        }
                                    }
                                    tbody {
                                        if components.is_empty() {
                                            tr {
                                                td { class: "table-empty", colspan: "2", "{t(\"common.empty\")}" }
                                            }
                                        } else {
                                            for (name, version) in components {
                                                tr { key: "{name}",
                                                    td { "{name}" }
                                                    td { "{version}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        div { class: "card card-sm",
                            div { class: "card-header", "{t(\"about.capabilities\")}" }
                            div { class: "table-wrap",
                                table { class: "table table-sm",
                                    thead {
                                        tr {
                                            th { "{t(\"about.column.constraint\")}" }
                                            th { "{t(\"about.column.reason\")}" }
                                        }
                                    }
                                    tbody {
                                        if capabilities.is_empty() {
                                            tr {
                                                td { class: "table-empty", colspan: "2", "{t(\"common.empty\")}" }
                                            }
                                        } else {
                                            for cap in capabilities {
                                                tr { key: "{cap.id}",
                                                    td { code { "{cap.id}" } }
                                                    td {
                                                        Tag {
                                                            color: offline_tag_color(&cap.offline).to_string(),
                                                            "{cap.offline}"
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
