use dioxus::prelude::*;
use kurin_api::{ArchiveResponse, ClusterDetail, OperationView, SubmitBody};
use serde_json::json;

use crate::components::ephemeral_ssh::{EphemeralSshDraft, EphemeralSshFields};
use crate::components::primitives::{Alert, Modal};
use crate::i18n::{t, t_vars, use_locale};
use crate::platform::{api_fetch_json, percent_encode, HttpMethod};
use crate::router::Route;

#[component]
pub fn ClusterDangerZone(detail: ClusterDetail) -> Element {
    let _locale = use_locale();
    let nav = use_navigator();

    let name = detail.cluster.name.clone();
    let busy = detail.cluster.active_operation.is_some();
    let has_ssh = detail.cluster.has_ssh;
    let desired_nodes = detail.desired_nodes.clone();

    let mut delete_node_open = use_signal(|| false);
    let mut selected_node = use_signal(String::new);
    let mut deleting_node = use_signal(|| false);
    let delete_node_ssh = use_signal(EphemeralSshDraft::default);

    let mut destroy_open = use_signal(|| false);
    let mut destroy_confirm = use_signal(String::new);
    let mut destroying = use_signal(|| false);
    let destroy_ssh = use_signal(EphemeralSshDraft::default);

    let mut archive_open = use_signal(|| false);
    let mut archiving = use_signal(|| false);

    let mut error = use_signal(|| None::<String>);

    let name_for_delete_node = name.clone();
    let on_delete_node_confirm = move |_| {
        let target_node = selected_node.read().clone();
        if target_node.is_empty() || *deleting_node.read() {
            return;
        }
        let ssh = if !has_ssh {
            match delete_node_ssh.read().to_body() {
                Ok(body) => Some(body),
                Err(key) => {
                    error.set(Some(t(key)));
                    return;
                }
            }
        } else {
            None
        };
        let cluster = name_for_delete_node.clone();
        deleting_node.set(true);
        error.set(None);
        spawn(async move {
            let path = format!("/clusters/{}/operations", percent_encode(&cluster));
            let body = serde_json::to_value(SubmitBody {
                kind: "delete-node".to_string(),
                params: json!({ "node": target_node }),
                confirm: Some(cluster),
                ssh,
            })
            .unwrap_or_else(|_| json!({}));
            match api_fetch_json::<OperationView>(HttpMethod::Post, &path, &[], Some(&body)).await {
                Ok(op) => {
                    delete_node_open.set(false);
                    nav.push(Route::OperationDetailPage { id: op.id });
                }
                Err(err) => {
                    delete_node_open.set(false);
                    error.set(Some(err.message));
                }
            }
            deleting_node.set(false);
        });
    };

    let name_for_destroy = name.clone();
    let name_for_destroy_check = name.clone();
    let on_destroy_confirm = move |_| {
        if *destroy_confirm.read() != name_for_destroy || *destroying.read() {
            return;
        }
        let ssh = if !has_ssh {
            match destroy_ssh.read().to_body() {
                Ok(body) => Some(body),
                Err(key) => {
                    error.set(Some(t(key)));
                    return;
                }
            }
        } else {
            None
        };
        let cluster = name_for_destroy.clone();
        destroying.set(true);
        error.set(None);
        spawn(async move {
            let path = format!("/clusters/{}/operations", percent_encode(&cluster));
            let body = serde_json::to_value(SubmitBody {
                kind: "delete-cluster".to_string(),
                params: json!({}),
                confirm: Some(cluster),
                ssh,
            })
            .unwrap_or_else(|_| json!({}));
            match api_fetch_json::<OperationView>(HttpMethod::Post, &path, &[], Some(&body)).await {
                Ok(op) => {
                    destroy_open.set(false);
                    nav.push(Route::OperationDetailPage { id: op.id });
                }
                Err(err) => {
                    destroy_open.set(false);
                    error.set(Some(err.message));
                }
            }
            destroying.set(false);
        });
    };

    let name_for_archive = name.clone();
    let on_archive_confirm = move |_| {
        if *archiving.read() {
            return;
        }
        let cluster = name_for_archive.clone();
        archiving.set(true);
        error.set(None);
        spawn(async move {
            let path = format!("/clusters/{}/archive", percent_encode(&cluster));
            match api_fetch_json::<ArchiveResponse>(HttpMethod::Post, &path, &[], None).await {
                Ok(_) => {
                    archive_open.set(false);
                    nav.push(Route::ClustersPage {});
                }
                Err(err) => {
                    archive_open.set(false);
                    error.set(Some(err.message));
                }
            }
            archiving.set(false);
        });
    };

    let current_node = selected_node.read().clone();
    let current_destroy_input = destroy_confirm.read().clone();
    let destroy_matched = current_destroy_input == name_for_destroy_check;
    let err_msg = error.read().clone();

    rsx! {
        div { class: "flex-col gap-md", "data-testid": "cluster-danger-zone",
            if busy {
                Alert {
                    kind: "info".to_string(),
                    message: t("danger.disabledByOperation"),
                }
            }
            if let Some(msg) = err_msg {
                div { "data-testid": "danger-error",
                    Alert {
                        kind: "error".to_string(),
                        message: t_vars("danger.error", &[("message", &msg)]),
                    }
                }
            }

            div { class: "card card-sm",
                div { class: "card-header", "{t(\"danger.title\")}" }
                div { class: "card-body flex-col gap-md",
                    p { class: "text-secondary", style: "margin: 0;", "{t(\"danger.description\")}" }

                    div { class: "card card-sm", "data-testid": "danger-delete-node",
                        div { class: "card-header", "{t(\"danger.deleteNode\")}" }
                        div { class: "card-body flex-col gap-sm",
                            p { class: "text-secondary", style: "margin: 0;", "{t(\"danger.deleteNodeDescription\")}" }
                            div { class: "flex items-center gap-sm flex-wrap",
                                select {
                                    class: "select",
                                    style: "min-width: 220px; width: auto;",
                                    disabled: busy,
                                    "data-testid": "danger-delete-node-select",
                                    value: "{current_node}",
                                    onchange: move |ev| selected_node.set(ev.value()),
                                    option { value: "", "{t(\"danger.deleteNode.select\")}" }
                                    for node in desired_nodes {
                                        option { key: "{node.name}", value: "{node.name}", "{node.name}" }
                                    }
                                }
                                button {
                                    class: "btn btn-danger-outline",
                                    r#type: "button",
                                    disabled: busy || current_node.is_empty(),
                                    "data-testid": "danger-delete-node-open",
                                    onclick: move |_| delete_node_open.set(true),
                                    "{t(\"danger.deleteNode\")}"
                                }
                            }
                        }
                    }

                    div { class: "card card-sm", "data-testid": "danger-destroy",
                        div { class: "card-header", "{t(\"danger.destroy\")}" }
                        div { class: "card-body flex-col gap-sm",
                            p { class: "text-secondary", style: "margin: 0;", "{t(\"danger.destroyDescription\")}" }
                            div {
                                button {
                                    class: "btn btn-danger",
                                    r#type: "button",
                                    disabled: busy,
                                    "data-testid": "danger-destroy-open",
                                    onclick: move |_| {
                                        destroy_confirm.set(String::new());
                                        destroy_open.set(true);
                                    },
                                    "{t(\"danger.destroy\")}"
                                }
                            }
                        }
                    }

                    div { class: "card card-sm", "data-testid": "danger-archive",
                        div { class: "card-header", "{t(\"danger.archive\")}" }
                        div { class: "card-body flex-col gap-sm",
                            p { class: "text-secondary", style: "margin: 0;", "{t(\"danger.archiveDescription\")}" }
                            div {
                                button {
                                    class: "btn",
                                    r#type: "button",
                                    disabled: busy,
                                    "data-testid": "danger-archive-open",
                                    onclick: move |_| archive_open.set(true),
                                    "{t(\"danger.archive\")}"
                                }
                            }
                        }
                    }
                }
            }

            Modal {
                open: *delete_node_open.read(),
                title: t_vars("danger.deleteNode.confirmTitle", &[("node", &current_node)]),
                on_close: move |_| delete_node_open.set(false),
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        onclick: move |_| delete_node_open.set(false),
                        "{t(\"common.cancel\")}"
                    }
                    button {
                        class: "btn btn-danger",
                        r#type: "button",
                        disabled: *deleting_node.read() || current_node.is_empty(),
                        "data-testid": "danger-delete-node-confirm",
                        onclick: on_delete_node_confirm,
                        "{t(\"danger.deleteNode\")}"
                    }
                }),
                div { class: "flex-col gap-sm", "data-testid": "danger-delete-node-modal",
                    p { style: "margin: 0;",
                        "{t_vars(\"danger.deleteNode.confirmContent\", &[(\"cluster\", &name), (\"node\", &current_node)])}"
                    }
                    if !has_ssh {
                        EphemeralSshFields { draft: delete_node_ssh, disabled: *deleting_node.read() }
                    }
                }
            }

            Modal {
                open: *destroy_open.read(),
                title: t_vars("danger.destroy.confirmTitle", &[("cluster", &name)]),
                on_close: move |_| destroy_open.set(false),
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        onclick: move |_| destroy_open.set(false),
                        "{t(\"common.cancel\")}"
                    }
                    button {
                        class: "btn btn-danger",
                        r#type: "button",
                        disabled: !destroy_matched || *destroying.read(),
                        "data-testid": "danger-destroy-confirm",
                        onclick: on_destroy_confirm,
                        "{t(\"danger.destroy\")}"
                    }
                }),
                div { class: "flex-col gap-sm", "data-testid": "danger-destroy-modal",
                    p { style: "margin: 0;",
                        "{t_vars(\"danger.destroy.confirmContent\", &[(\"cluster\", &name)])}"
                    }
                    input {
                        class: "input",
                        r#type: "text",
                        placeholder: "{t(\"danger.destroy.inputPlaceholder\")}",
                        "data-testid": "danger-destroy-input",
                        value: "{current_destroy_input}",
                        oninput: move |ev| destroy_confirm.set(ev.value()),
                    }
                    if !has_ssh {
                        EphemeralSshFields { draft: destroy_ssh, disabled: *destroying.read() }
                    }
                }
            }

            Modal {
                open: *archive_open.read(),
                title: t_vars("danger.archive.confirmTitle", &[("cluster", &name)]),
                on_close: move |_| archive_open.set(false),
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        onclick: move |_| archive_open.set(false),
                        "{t(\"common.cancel\")}"
                    }
                    button {
                        class: "btn btn-primary",
                        r#type: "button",
                        disabled: *archiving.read(),
                        "data-testid": "danger-archive-confirm",
                        onclick: on_archive_confirm,
                        "{t(\"danger.archive.ok\")}"
                    }
                }),
                div { "data-testid": "danger-archive-modal",
                    p { style: "margin: 0;",
                        "{t_vars(\"danger.archive.confirmContent\", &[(\"cluster\", &name)])}"
                    }
                }
            }
        }
    }
}
