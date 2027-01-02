use std::collections::BTreeSet;

use dioxus::prelude::*;
use kurin_api::{
    CatalogAddon, ConfigView, CreateCluster, Imported, MetaResponse, OperationView, PackageView,
    ParseNodesBody, ParsedNodes, PlanSubmitted, PlanView, PrecheckReportResult, ProbeResponse,
    SaveConfig, Saved, SubmitBody,
};
use serde_json::{json, Value};

use crate::components::primitives::{Alert, Modal, Spinner, Tag};
use crate::i18n::{t, t_vars};
use crate::platform::{
    api_fetch_json, download_text, percent_encode, sleep_ms, ClientApiError, HttpMethod,
};
use crate::wizard::dto::{parse_role_to_form, probe_request_for};
use crate::wizard::model::{
    addon_closure, addon_conflicts_with, apply_template, build_node_row, check_package_coverage,
    option_disabled, CapabilityIndex, NodeRoleForm, NodeRow, ProbeState, WizardForm, CNI_OPTIONS,
    HA_OPTIONS, NODE_ROLES, REGISTRY_OPTIONS, RUNTIME_OPTIONS, TEMPLATES,
};
use crate::wizard::schema_form::AddonValuesForm;

const POLL_INTERVAL_MS: u32 = 800;
const POLL_MAX_ATTEMPTS: usize = 150;

pub fn is_terminal_state(state: &str) -> bool {
    matches!(state, "succeeded" | "failed" | "cancelled" | "interrupted")
}

/// Register the cluster draft (`POST /api/v1/clusters`); on 409 fetch current config and update
/// via `PUT /api/v1/clusters/{name}/config` if the rendered TOML changed.
pub async fn ensure_cluster_registered(name: &str, toml: &str) -> Result<i64, ClientApiError> {
    let payload = serde_json::to_value(CreateCluster {
        name: Some(name.to_string()),
        toml: toml.to_string(),
    })
    .map_err(|e| ClientApiError::network(format!("failed to encode cluster payload: {e}")))?;

    match api_fetch_json::<Imported>(HttpMethod::Post, "/api/v1/clusters", &[], Some(&payload))
        .await
    {
        Ok(created) => Ok(created.rev),
        Err(err) if err.status == 409 => {
            let encoded = percent_encode(name);
            let config_path = format!("/api/v1/clusters/{encoded}/config");
            let current: ConfigView =
                api_fetch_json(HttpMethod::Get, &config_path, &[], None).await?;
            if current.toml == toml {
                return Ok(current.rev);
            }
            let save_payload = serde_json::to_value(SaveConfig {
                toml: toml.to_string(),
                base_rev: current.rev,
            })
            .map_err(|e| ClientApiError::network(format!("failed to encode save payload: {e}")))?;
            let saved: Saved =
                api_fetch_json(HttpMethod::Put, &config_path, &[], Some(&save_payload)).await?;
            Ok(saved.rev)
        }
        Err(err) => Err(err),
    }
}

/// Poll `GET /api/v1/operations/{id}` every 800ms until it enters a terminal state.
pub async fn wait_for_operation(id: &str) -> Result<OperationView, ClientApiError> {
    let encoded = percent_encode(id);
    let path = format!("/api/v1/operations/{encoded}");
    let mut last: Option<OperationView> = None;
    for attempt in 0..POLL_MAX_ATTEMPTS {
        if attempt > 0 {
            sleep_ms(POLL_INTERVAL_MS).await;
        }
        let op: OperationView = api_fetch_json(HttpMethod::Get, &path, &[], None).await?;
        let done = is_terminal_state(&op.state);
        last = Some(op);
        if done {
            break;
        }
    }
    match last {
        Some(op) => Ok(op),
        None => Err(ClientApiError::network(
            "operation polling produced no result",
        )),
    }
}

fn sudo_label(sudo: &str) -> String {
    match sudo {
        "none" => t("wizard.nodes.sudo.none"),
        "passwordless" => t("wizard.nodes.sudo.passwordless"),
        "needs-password" => t("wizard.nodes.sudo.needs-password"),
        _ => t("wizard.nodes.sudo.unknown"),
    }
}

fn first_diagnostic_message(err: &ClientApiError) -> Option<String> {
    err.diagnostics_json
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("message"))
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

/* ------------------------------ Step 1: Template ------------------------------ */

#[component]
pub fn TemplateStep(form: Signal<WizardForm>) -> Element {
    let selected = form.read().template;
    rsx! {
        div { class: "card",
            div { class: "card-body",
                div { class: "wizard-grid",
                    for template in TEMPLATES {
                        {
                            let is_selected = selected == Some(template);
                            let card_class = if is_selected {
                                "template-card selected"
                            } else {
                                "template-card"
                            };
                            rsx! {
                                div {
                                    key: "{template.as_str()}",
                                    class: "{card_class}",
                                    role: "radio",
                                    aria_checked: "{is_selected}",
                                    onclick: move |_| {
                                        let mut draft = form.write();
                                        apply_template(&mut draft, template);
                                    },
                                    div { class: "flex items-center gap-sm",
                                        input {
                                            r#type: "radio",
                                            name: "wizard-template",
                                            checked: is_selected,
                                            onchange: move |_| {
                                                let mut draft = form.write();
                                                apply_template(&mut draft, template);
                                            },
                                        }
                                        strong { "{t(template.title_key())}" }
                                    }
                                    p { class: "text-secondary", style: "margin: 0; font-size: 13px;",
                                        "{t(template.description_key())}"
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

/* ------------------------------- Step 2: Basic -------------------------------- */

#[component]
pub fn BasicStep(
    form: Signal<WizardForm>,
    meta: Option<MetaResponse>,
    capabilities: CapabilityIndex,
) -> Element {
    let current = form.read().clone();
    let is_k3s = current.distribution == "k3s";
    let name_invalid =
        !current.name.is_empty() && !crate::wizard::model::is_valid_cluster_name(&current.name);

    let mut k8s_versions: Vec<(String, String)> = meta
        .as_ref()
        .map(|m| {
            m.components
                .iter()
                .filter(|(k, _)| k.as_str() == "kubernetes" || k.as_str() == "kubernetes.k3s")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    k8s_versions.sort_by(|a, b| a.0.cmp(&b.0));

    let effective_runtime = if is_k3s {
        "containerd".to_string()
    } else {
        current.runtime.clone()
    };

    rsx! {
        div { class: "card",
            div { class: "card-body form",
                div { class: "form-item",
                    label { class: "form-label", r#for: "wizard-name", "{t(\"wizard.basic.name\")}" }
                    input {
                        id: "wizard-name",
                        class: "input",
                        r#type: "text",
                        placeholder: "prod",
                        "data-testid": "wizard-name",
                        value: "{current.name}",
                        oninput: move |ev| form.write().name = ev.value(),
                    }
                    span { class: "form-extra", "{t(\"wizard.basic.nameExtra\")}" }
                    if name_invalid {
                        span { class: "form-error", "{t(\"wizard.blocked.name\")}" }
                    }
                }

                div { class: "form-item",
                    span { class: "form-label", "{t(\"wizard.basic.distribution\")}" }
                    div { class: "radio-group",
                        button {
                            class: if current.distribution == "kubeadm" { "radio-btn radio-btn-active" } else { "radio-btn" },
                            r#type: "button",
                            onclick: move |_| form.write().distribution = "kubeadm".to_string(),
                            "{t(\"wizard.distribution.kubeadm\")}"
                        }
                        button {
                            class: if current.distribution == "k3s" { "radio-btn radio-btn-active" } else { "radio-btn" },
                            r#type: "button",
                            onclick: move |_| form.write().distribution = "k3s".to_string(),
                            "{t(\"wizard.distribution.k3s\")}"
                        }
                    }
                }

                div { class: "form-item",
                    label { class: "form-label", r#for: "wizard-k8s-version", "{t(\"wizard.basic.k8sVersion\")}" }
                    select {
                        id: "wizard-k8s-version",
                        class: "select",
                        "data-testid": "wizard-k8s-version",
                        value: "{current.kubernetes_version}",
                        onchange: move |ev| form.write().kubernetes_version = ev.value(),
                        option {
                            value: "",
                            selected: current.kubernetes_version.is_empty(),
                            if k8s_versions.is_empty() {
                                "—"
                            } else {
                                "{t(\"wizard.basic.k8sVersionPlaceholder\")}"
                            }
                        }
                        for (comp_name, version) in k8s_versions {
                            {
                                let prefix = if comp_name == "kubernetes.k3s" { "k3s" } else { "kubeadm" };
                                let selected = current.kubernetes_version == version;
                                rsx! {
                                    option {
                                        key: "{comp_name}-{version}",
                                        value: "{version}",
                                        selected: selected,
                                        "{prefix} {version}"
                                    }
                                }
                            }
                        }
                    }
                    span { class: "form-extra", "{t(\"wizard.basic.k8sVersionExtra\")}" }
                }

                div { class: "form-item",
                    span { class: "form-label", "{t(\"wizard.basic.runtime\")}" }
                    div { class: "radio-group",
                        for opt in RUNTIME_OPTIONS {
                            {
                                let blocked = option_disabled(&capabilities, opt.component_id, &current.distribution, false);
                                let disabled = is_k3s || blocked.is_some();
                                let active = effective_runtime == opt.value;
                                let cls = if active { "radio-btn radio-btn-active" } else { "radio-btn" };
                                let label = match blocked {
                                    Some(reason) => format!("{} ({})", t(opt.title_key), t(reason)),
                                    None => t(opt.title_key),
                                };
                                let val = opt.value;
                                rsx! {
                                    button {
                                        key: "{val}",
                                        class: "{cls}",
                                        r#type: "button",
                                        disabled: disabled,
                                        onclick: move |_| form.write().runtime = val.to_string(),
                                        "{label}"
                                    }
                                }
                            }
                        }
                    }
                    if is_k3s {
                        span { class: "form-extra", "{t(\"wizard.runtime.k3sFixed\")}" }
                    }
                }

                div { class: "form-item",
                    span { class: "form-label", "{t(\"wizard.basic.zone\")}" }
                    div { class: "radio-group",
                        button {
                            class: if current.zone == "global" { "radio-btn radio-btn-active" } else { "radio-btn" },
                            r#type: "button",
                            onclick: move |_| form.write().zone = "global".to_string(),
                            "{t(\"wizard.zone.global\")}"
                        }
                        button {
                            class: if current.zone == "cn" { "radio-btn radio-btn-active" } else { "radio-btn" },
                            r#type: "button",
                            onclick: move |_| form.write().zone = "cn".to_string(),
                            "{t(\"wizard.zone.cn\")}"
                        }
                    }
                }
            }
        }
    }
}

/* ------------------------------- Step 3: Nodes -------------------------------- */

async fn run_single_probe(mut form: Signal<WizardForm>, row_key: String) {
    let snapshot = form.read().clone();
    let Some(row) = snapshot.nodes.iter().find(|n| n.key == row_key).cloned() else {
        return;
    };
    if row.address.is_empty() {
        return;
    }
    if let Some(target) = form.write().nodes.iter_mut().find(|n| n.key == row_key) {
        target.probe = Some(ProbeState::Probing);
    }
    let req = probe_request_for(&row, &snapshot);
    let outcome = match serde_json::to_value(&req) {
        Ok(payload) => match api_fetch_json::<ProbeResponse>(
            HttpMethod::Post,
            "/api/v1/nodes/probe",
            &[],
            Some(&payload),
        )
        .await
        {
            Ok(resp) => {
                let f = resp.facts;
                let disk_root_mib = f.disk_free_mib.get("/").copied().unwrap_or(0);
                ProbeState::Ok {
                    arch: f.arch,
                    os: f.os,
                    os_version: f.os_version,
                    cpus: f.cpus,
                    mem_mib: f.mem_mib,
                    disk_root_mib,
                    sudo: f.sudo,
                    is_root: f.is_root,
                }
            }
            Err(err) => ProbeState::Failed { error: err.message },
        },
        Err(e) => ProbeState::Failed {
            error: e.to_string(),
        },
    };
    if let Some(target) = form.write().nodes.iter_mut().find(|n| n.key == row_key) {
        target.probe = Some(outcome);
    }
}

#[component]
pub fn NodesStep(form: Signal<WizardForm>) -> Element {
    let mut bulk = use_signal(String::new);
    let mut bulk_error = use_signal(|| None::<String>);
    let mut parsing = use_signal(|| false);

    let apply_bulk = move |_| {
        let input = bulk.read().clone();
        if input.trim().is_empty() || *parsing.read() {
            return;
        }
        parsing.set(true);
        bulk_error.set(None);
        let existing: Vec<String> = form
            .read()
            .nodes
            .iter()
            .filter(|n| !n.name.is_empty())
            .map(|n| n.name.clone())
            .collect();
        spawn(async move {
            let body = serde_json::to_value(ParseNodesBody { input, existing });
            match body {
                Ok(payload) => {
                    match api_fetch_json::<ParsedNodes>(
                        HttpMethod::Post,
                        "/api/v1/nodes/parse",
                        &[],
                        Some(&payload),
                    )
                    .await
                    {
                        Ok(parsed) => {
                            let new_rows: Vec<NodeRow> = parsed
                                .nodes
                                .into_iter()
                                .map(|n| {
                                    build_node_row(&n.name, &n.address, parse_role_to_form(&n.role))
                                })
                                .collect();
                            form.write().nodes.extend(new_rows);
                            bulk.set(String::new());
                        }
                        Err(err) => {
                            let msg = first_diagnostic_message(&err).unwrap_or_else(|| {
                                if err.message.is_empty() {
                                    t("wizard.nodes.bulkError")
                                } else {
                                    err.message
                                }
                            });
                            bulk_error.set(Some(msg));
                        }
                    }
                }
                Err(e) => bulk_error.set(Some(e.to_string())),
            }
            parsing.set(false);
        });
    };

    let probe_all = move |_| {
        let targets: Vec<String> = form
            .read()
            .nodes
            .iter()
            .filter(|n| !n.address.is_empty())
            .map(|n| n.key.clone())
            .collect();
        spawn(async move {
            for row_key in targets {
                run_single_probe(form, row_key).await;
            }
        });
    };

    let nodes = form.read().nodes.clone();
    let has_nodes = !nodes.is_empty();

    rsx! {
        div { class: "card",
            div { class: "card-body flex-col gap-md",
                div { class: "card card-sm", "data-testid": "wizard-bulk-card",
                    div { class: "card-header", "{t(\"wizard.nodes.bulkTitle\")}" }
                    div { class: "card-body flex-col gap-sm",
                        textarea {
                            class: "textarea",
                            rows: 4,
                            placeholder: "{t(\"wizard.nodes.bulkPlaceholder\")}",
                            "data-testid": "wizard-bulk-input",
                            value: "{bulk.read()}",
                            oninput: move |ev| bulk.set(ev.value()),
                        }
                        div {
                            button {
                                class: "btn",
                                r#type: "button",
                                disabled: *parsing.read() || bulk.read().trim().is_empty(),
                                "data-testid": "wizard-bulk-parse",
                                onclick: apply_bulk,
                                if *parsing.read() {
                                    Spinner { size: "sm".to_string() }
                                }
                                "{t(\"wizard.nodes.bulkParse\")}"
                            }
                        }
                        if let Some(err_msg) = bulk_error.read().clone() {
                            Alert { kind: "error".to_string(), message: err_msg }
                        }
                    }
                }

                div { class: "table-wrap",
                    table { class: "table table-sm",
                        thead {
                            tr {
                                th { style: "min-width: 110px;", "{t(\"wizard.nodes.column.name\")}" }
                                th { style: "min-width: 140px;", "{t(\"wizard.nodes.column.address\")}" }
                                th { style: "min-width: 130px;", "{t(\"wizard.nodes.column.internalAddress\")}" }
                                th { style: "min-width: 120px;", "{t(\"wizard.nodes.column.role\")}" }
                                th { style: "min-width: 96px;", "{t(\"wizard.nodes.column.user\")}" }
                                th { style: "min-width: 78px;", "{t(\"wizard.nodes.column.port\")}" }
                                th { style: "min-width: 140px;", "{t(\"wizard.nodes.column.labels\")}" }
                                th { style: "min-width: 180px;", "{t(\"wizard.nodes.column.facts\")}" }
                                th { style: "min-width: 132px;", "{t(\"wizard.nodes.column.actions\")}" }
                            }
                        }
                        tbody {
                            if nodes.is_empty() {
                                tr {
                                    td { class: "table-empty", colspan: 9, "{t(\"common.empty\")}" }
                                }
                            }
                            for row in nodes {
                                {
                                    let row_key = row.key.clone();
                                    let key_name = row_key.clone();
                                    let key_addr = row_key.clone();
                                    let key_internal = row_key.clone();
                                    let key_role = row_key.clone();
                                    let key_user = row_key.clone();
                                    let key_port = row_key.clone();
                                    let key_labels = row_key.clone();
                                    let key_probe = row_key.clone();
                                    let key_remove = row_key.clone();
                                    let row_class = if matches!(row.probe, Some(ProbeState::Failed { .. })) {
                                        "wizard-row-failed"
                                    } else {
                                        ""
                                    };
                                    let probing = matches!(row.probe, Some(ProbeState::Probing));
                                    let name_aria = format!("{} {}", t("wizard.nodes.column.name"), row.key);
                                    let addr_aria = format!("{} {}", t("wizard.nodes.column.address"), row.key);
                                    let probe_testid = format!("wizard-probe-{}", row.key);
                                    let addr_empty = row.address.is_empty();
                                    rsx! {
                                        tr { key: "{row_key}", class: "{row_class}",
                                            td {
                                                input {
                                                    class: "input input-sm",
                                                    r#type: "text",
                                                    aria_label: "{name_aria}",
                                                    value: "{row.name}",
                                                    oninput: move |ev| {
                                                        if let Some(n) = form.write().nodes.iter_mut().find(|x| x.key == key_name) {
                                                            n.name = ev.value();
                                                        }
                                                    },
                                                }
                                            }
                                            td {
                                                input {
                                                    class: "input input-sm",
                                                    r#type: "text",
                                                    aria_label: "{addr_aria}",
                                                    value: "{row.address}",
                                                    oninput: move |ev| {
                                                        if let Some(n) = form.write().nodes.iter_mut().find(|x| x.key == key_addr) {
                                                            n.address = ev.value();
                                                        }
                                                    },
                                                }
                                            }
                                            td {
                                                input {
                                                    class: "input input-sm",
                                                    r#type: "text",
                                                    value: "{row.internal_address}",
                                                    oninput: move |ev| {
                                                        if let Some(n) = form.write().nodes.iter_mut().find(|x| x.key == key_internal) {
                                                            n.internal_address = ev.value();
                                                        }
                                                    },
                                                }
                                            }
                                            td {
                                                select {
                                                    class: "select select-sm",
                                                    value: "{row.role.as_str()}",
                                                    onchange: move |ev| {
                                                        if let Some(n) = form.write().nodes.iter_mut().find(|x| x.key == key_role) {
                                                            n.role = NodeRoleForm::from_value(&ev.value());
                                                        }
                                                    },
                                                    for r in NODE_ROLES {
                                                        option {
                                                            key: "{r.as_str()}",
                                                            value: "{r.as_str()}",
                                                            selected: row.role == r,
                                                            "{t(r.label_key())}"
                                                        }
                                                    }
                                                }
                                            }
                                            td {
                                                input {
                                                    class: "input input-sm",
                                                    r#type: "text",
                                                    placeholder: "—",
                                                    value: "{row.user}",
                                                    oninput: move |ev| {
                                                        if let Some(n) = form.write().nodes.iter_mut().find(|x| x.key == key_user) {
                                                            n.user = ev.value();
                                                        }
                                                    },
                                                }
                                            }
                                            td {
                                                input {
                                                    class: "input input-sm",
                                                    r#type: "text",
                                                    placeholder: "—",
                                                    value: "{row.port}",
                                                    oninput: move |ev| {
                                                        if let Some(n) = form.write().nodes.iter_mut().find(|x| x.key == key_port) {
                                                            n.port = ev.value();
                                                        }
                                                    },
                                                }
                                            }
                                            td {
                                                input {
                                                    class: "input input-sm",
                                                    r#type: "text",
                                                    placeholder: "zone=a,env=prod",
                                                    value: "{row.labels}",
                                                    oninput: move |ev| {
                                                        if let Some(n) = form.write().nodes.iter_mut().find(|x| x.key == key_labels) {
                                                            n.labels = ev.value();
                                                        }
                                                    },
                                                }
                                            }
                                            td {
                                                match &row.probe {
                                                    Some(ProbeState::Probing) => rsx! { Spinner { size: "sm".to_string() } },
                                                    Some(ProbeState::Failed { error }) => {
                                                        let msg = t_vars("wizard.nodes.probeFailed", &[("error", error.as_str())]);
                                                        rsx! {
                                                            span { class: "text-danger", "data-testid": "wizard-probe-error", "{msg}" }
                                                        }
                                                    }
                                                    Some(ProbeState::Ok { arch, os, os_version, cpus, mem_mib, disk_root_mib, sudo, .. }) => {
                                                        let cpus_s = cpus.to_string();
                                                        let mem_s = ((mem_mib + 512) / 1024).to_string();
                                                        let disk_s = ((disk_root_mib + 512) / 1024).to_string();
                                                        let sudo_s = sudo_label(sudo);
                                                        let msg = t_vars(
                                                            "wizard.nodes.probeOk",
                                                            &[
                                                                ("os", os.as_str()),
                                                                ("osVersion", os_version.as_str()),
                                                                ("arch", arch.as_str()),
                                                                ("cpus", cpus_s.as_str()),
                                                                ("mem", mem_s.as_str()),
                                                                ("disk", disk_s.as_str()),
                                                                ("sudo", sudo_s.as_str()),
                                                            ],
                                                        );
                                                        rsx! {
                                                            span { "data-testid": "wizard-probe-ok", "{msg}" }
                                                        }
                                                    }
                                                    None => rsx! { span { class: "text-muted", "—" } },
                                                }
                                            }
                                            td {
                                                div { class: "flex items-center gap-xs",
                                                    button {
                                                        class: "btn btn-sm",
                                                        r#type: "button",
                                                        disabled: addr_empty,
                                                        "data-testid": "{probe_testid}",
                                                        onclick: move |_| {
                                                            let key = key_probe.clone();
                                                            spawn(async move {
                                                                run_single_probe(form, key).await;
                                                            });
                                                        },
                                                        if probing {
                                                            "{t(\"wizard.nodes.probing\")}"
                                                        } else {
                                                            "{t(\"wizard.nodes.probe\")}"
                                                        }
                                                    }
                                                    button {
                                                        class: "btn btn-sm btn-danger-outline",
                                                        r#type: "button",
                                                        onclick: move |_| {
                                                            form.write().nodes.retain(|n| n.key != key_remove);
                                                        },
                                                        "{t(\"wizard.nodes.removeNode\")}"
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

                div { class: "flex items-center gap-sm",
                    button {
                        class: "btn",
                        r#type: "button",
                        "data-testid": "wizard-add-node",
                        onclick: move |_| {
                            form.write().nodes.push(build_node_row("", "", NodeRoleForm::Worker));
                        },
                        "{t(\"wizard.nodes.addNode\")}"
                    }
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: !has_nodes,
                        onclick: probe_all,
                        "{t(\"wizard.nodes.probeAll\")}"
                    }
                }
            }
        }
    }
}

/* -------------------------------- Step 4: Auth -------------------------------- */

#[component]
pub fn AuthStep(form: Signal<WizardForm>) -> Element {
    let current = form.read().clone();
    rsx! {
        div { class: "card",
            div { class: "card-body form",
                div { class: "flex gap-md flex-wrap",
                    div { class: "form-item", style: "min-width: 200px;",
                        label { class: "form-label", r#for: "wizard-ssh-user", "{t(\"wizard.auth.user\")}" }
                        input {
                            id: "wizard-ssh-user",
                            class: "input",
                            r#type: "text",
                            "data-testid": "wizard-ssh-user",
                            value: "{current.ssh_user}",
                            oninput: move |ev| form.write().ssh_user = ev.value(),
                        }
                    }
                    div { class: "form-item", style: "min-width: 140px;",
                        label { class: "form-label", r#for: "wizard-ssh-port", "{t(\"wizard.auth.port\")}" }
                        input {
                            id: "wizard-ssh-port",
                            class: "input",
                            r#type: "number",
                            min: "1",
                            max: "65535",
                            "data-testid": "wizard-ssh-port",
                            value: "{current.ssh_port}",
                            oninput: move |ev| form.write().ssh_port = ev.value(),
                        }
                    }
                }

                div { class: "form-item",
                    span { class: "form-label", "{t(\"wizard.auth.method\")}" }
                    div { class: "flex gap-md flex-wrap", "data-testid": "wizard-auth-method",
                        for (val, label_key) in [
                            ("key", "wizard.auth.method.key"),
                            ("password-env", "wizard.auth.method.password-env"),
                            ("password-file", "wizard.auth.method.password-file"),
                        ] {
                            {
                                let checked = current.auth_method == val;
                                rsx! {
                                    label { key: "{val}", class: "checkbox",
                                        input {
                                            r#type: "radio",
                                            name: "wizard-auth-method",
                                            value: "{val}",
                                            checked: checked,
                                            onchange: move |_| form.write().auth_method = val.to_string(),
                                        }
                                        span { "{t(label_key)}" }
                                    }
                                }
                            }
                        }
                    }
                }

                if current.auth_method == "key" {
                    div { class: "form-item",
                        label { class: "form-label", r#for: "wizard-key-path", "{t(\"wizard.auth.keyPath\")}" }
                        input {
                            id: "wizard-key-path",
                            class: "input",
                            r#type: "text",
                            placeholder: "/root/.ssh/id_ed25519",
                            "data-testid": "wizard-key-path",
                            value: "{current.key_path}",
                            oninput: move |ev| form.write().key_path = ev.value(),
                        }
                    }
                    div { class: "form-item",
                        label { class: "form-label", r#for: "wizard-key-passphrase", "{t(\"wizard.auth.keyPassphraseEnv\")}" }
                        input {
                            id: "wizard-key-passphrase",
                            class: "input",
                            r#type: "text",
                            value: "{current.key_passphrase_env}",
                            oninput: move |ev| form.write().key_passphrase_env = ev.value(),
                        }
                    }
                }

                if current.auth_method == "password-env" {
                    div { class: "form-item",
                        label { class: "form-label", r#for: "wizard-password-env", "{t(\"wizard.auth.passwordEnv\")}" }
                        input {
                            id: "wizard-password-env",
                            class: "input",
                            r#type: "text",
                            placeholder: "KURIN_SSH_PASSWORD",
                            "data-testid": "wizard-password-env",
                            value: "{current.password_env}",
                            oninput: move |ev| form.write().password_env = ev.value(),
                        }
                        span { class: "form-extra", "{t(\"wizard.auth.passwordEnvExtra\")}" }
                    }
                }

                if current.auth_method == "password-file" {
                    div { class: "form-item",
                        label { class: "form-label", r#for: "wizard-password-file", "{t(\"wizard.auth.passwordFile\")}" }
                        input {
                            id: "wizard-password-file",
                            class: "input",
                            r#type: "text",
                            "data-testid": "wizard-password-file",
                            value: "{current.password_file}",
                            oninput: move |ev| form.write().password_file = ev.value(),
                        }
                        span { class: "form-extra", "{t(\"wizard.auth.passwordFileExtra\")}" }
                    }
                }

                div { class: "form-item",
                    span { class: "form-label", "{t(\"wizard.auth.become\")}" }
                    label { class: "checkbox",
                        input {
                            r#type: "checkbox",
                            "data-testid": "wizard-become",
                            checked: current.r#become,
                            onchange: move |ev| form.write().r#become = ev.checked(),
                        }
                        span { "sudo" }
                    }
                    span { class: "form-extra", "{t(\"wizard.auth.becomeExtra\")}" }
                }

                if current.r#become {
                    div { class: "form-item",
                        label { class: "form-label", r#for: "wizard-become-pw", "{t(\"wizard.auth.becomePasswordEnv\")}" }
                        input {
                            id: "wizard-become-pw",
                            class: "input",
                            r#type: "text",
                            value: "{current.become_password_env}",
                            oninput: move |ev| form.write().become_password_env = ev.value(),
                        }
                    }
                }

                div { class: "form-item", style: "max-width: 260px;",
                    label { class: "form-label", r#for: "wizard-known-hosts", "{t(\"wizard.auth.knownHosts\")}" }
                    select {
                        id: "wizard-known-hosts",
                        class: "select",
                        value: "{current.known_hosts}",
                        onchange: move |ev| form.write().known_hosts = ev.value(),
                        option { value: "tofu", selected: current.known_hosts == "tofu", "{t(\"wizard.auth.knownHosts.tofu\")}" }
                        option { value: "strict", selected: current.known_hosts == "strict", "{t(\"wizard.auth.knownHosts.strict\")}" }
                        option { value: "accept-new", selected: current.known_hosts == "accept-new", "{t(\"wizard.auth.knownHosts.accept-new\")}" }
                    }
                }

                Alert { kind: "info".to_string(), message: t("wizard.auth.note") }
            }
        }
    }
}

/* ------------------------------ Step 5: Network ------------------------------- */

#[component]
pub fn NetworkStep(
    form: Signal<WizardForm>,
    capabilities: CapabilityIndex,
    offline_selected: bool,
) -> Element {
    let current = form.read().clone();
    rsx! {
        div { class: "card",
            div { class: "card-body form",
                div { class: "flex gap-md flex-wrap",
                    div { class: "form-item", style: "min-width: 200px;",
                        label { class: "form-label", r#for: "wizard-pod-cidr", "{t(\"wizard.network.podCidr\")}" }
                        input {
                            id: "wizard-pod-cidr",
                            class: "input",
                            r#type: "text",
                            "data-testid": "wizard-pod-cidr",
                            value: "{current.pod_cidr}",
                            oninput: move |ev| form.write().pod_cidr = ev.value(),
                        }
                    }
                    div { class: "form-item", style: "min-width: 200px;",
                        label { class: "form-label", r#for: "wizard-service-cidr", "{t(\"wizard.network.serviceCidr\")}" }
                        input {
                            id: "wizard-service-cidr",
                            class: "input",
                            r#type: "text",
                            "data-testid": "wizard-service-cidr",
                            value: "{current.service_cidr}",
                            oninput: move |ev| form.write().service_cidr = ev.value(),
                        }
                    }
                    div { class: "form-item", style: "min-width: 200px;",
                        label { class: "form-label", r#for: "wizard-dns-domain", "{t(\"wizard.network.dnsDomain\")}" }
                        input {
                            id: "wizard-dns-domain",
                            class: "input",
                            r#type: "text",
                            value: "{current.dns_domain}",
                            oninput: move |ev| form.write().dns_domain = ev.value(),
                        }
                    }
                }

                div { class: "form-item",
                    span { class: "form-label", "{t(\"wizard.network.cni\")}" }
                    div { class: "wizard-grid",
                        for opt in CNI_OPTIONS {
                            {
                                let blocked = option_disabled(&capabilities, opt.component_id, &current.distribution, offline_selected);
                                let disabled = blocked.is_some();
                                let selected = current.cni == opt.value;
                                let card_cls = match (selected, disabled) {
                                    (_, true) => "cni-card disabled",
                                    (true, false) => "cni-card selected",
                                    (false, false) => "cni-card",
                                };
                                let testid = format!("wizard-cni-{}", opt.value);
                                let val = opt.value;
                                let title = match blocked {
                                    Some(reason) => format!("{} ({})", t(opt.title_key), t(reason)),
                                    None => t(opt.title_key),
                                };
                                rsx! {
                                    div {
                                        key: "{val}",
                                        class: "{card_cls}",
                                        onclick: move |_| {
                                            if !disabled {
                                                form.write().cni = val.to_string();
                                            }
                                        },
                                        label { class: "checkbox",
                                            input {
                                                r#type: "radio",
                                                name: "wizard-cni",
                                                checked: selected,
                                                disabled: disabled,
                                                "data-testid": "{testid}",
                                                onchange: move |_| {
                                                    if !disabled {
                                                        form.write().cni = val.to_string();
                                                    }
                                                },
                                            }
                                            span { "{title}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                div { class: "form-item",
                    span { class: "form-label", "{t(\"wizard.network.haMode\")}" }
                    div { class: "radio-group",
                        for opt in HA_OPTIONS {
                            {
                                let blocked = option_disabled(&capabilities, opt.component_id, &current.distribution, offline_selected);
                                let disabled = blocked.is_some();
                                let active = current.ha_mode == opt.value;
                                let cls = if active { "radio-btn radio-btn-active" } else { "radio-btn" };
                                let testid = format!("wizard-ha-{}", opt.value);
                                let val = opt.value;
                                let label = match blocked {
                                    Some(reason) => format!("{} ({})", t(opt.title_key), t(reason)),
                                    None => t(opt.title_key),
                                };
                                rsx! {
                                    button {
                                        key: "{val}",
                                        class: "{cls}",
                                        r#type: "button",
                                        disabled: disabled,
                                        "data-testid": "{testid}",
                                        onclick: move |_| form.write().ha_mode = val.to_string(),
                                        "{label}"
                                    }
                                }
                            }
                        }
                    }
                }

                if current.ha_mode != "none" {
                    div { class: "form-item", style: "max-width: 240px;",
                        label { class: "form-label", r#for: "wizard-vip", "{t(\"wizard.network.vip\")}" }
                        input {
                            id: "wizard-vip",
                            class: "input",
                            r#type: "text",
                            placeholder: "192.168.10.100",
                            "data-testid": "wizard-vip",
                            value: "{current.vip}",
                            oninput: move |ev| form.write().vip = ev.value(),
                        }
                    }
                }
            }
        }
    }
}

/* ----------------------------- Step 6: Components ----------------------------- */

#[component]
pub fn ComponentsStep(
    form: Signal<WizardForm>,
    capabilities: CapabilityIndex,
    catalog: Vec<CatalogAddon>,
    offline_selected: bool,
) -> Element {
    let current = form.read().clone();
    let selected_names: Vec<String> = current.addons.keys().cloned().collect();
    let required: BTreeSet<String> = addon_closure(&catalog, &selected_names);

    rsx! {
        div { class: "card",
            div { class: "card-body form",
                div { class: "form-item",
                    span { class: "form-label", "{t(\"wizard.components.registry\")}" }
                    div { class: "radio-group", "data-testid": "wizard-registry",
                        for opt in REGISTRY_OPTIONS {
                            {
                                let blocked = option_disabled(&capabilities, opt.component_id, &current.distribution, offline_selected);
                                let disabled = blocked.is_some();
                                let active = current.registry_choice == opt.value;
                                let cls = if active { "radio-btn radio-btn-active" } else { "radio-btn" };
                                let testid = format!("wizard-registry-{}", opt.value);
                                let val = opt.value;
                                let label = match blocked {
                                    Some(reason) => format!("{} ({})", t(opt.title_key), t(reason)),
                                    None => t(opt.title_key),
                                };
                                rsx! {
                                    button {
                                        key: "{val}",
                                        class: "{cls}",
                                        r#type: "button",
                                        disabled: disabled,
                                        "data-testid": "{testid}",
                                        onclick: move |_| form.write().registry_choice = val.to_string(),
                                        "{label}"
                                    }
                                }
                            }
                        }
                    }
                }

                if current.registry_choice == "external" {
                    div { class: "form-item", style: "max-width: 420px;",
                        label { class: "form-label", r#for: "wizard-registry-address", "{t(\"wizard.components.externalAddress\")}" }
                        input {
                            id: "wizard-registry-address",
                            class: "input",
                            r#type: "text",
                            placeholder: "https://registry.example.com:5000",
                            "data-testid": "wizard-registry-address",
                            value: "{current.external_registry_address}",
                            oninput: move |ev| form.write().external_registry_address = ev.value(),
                        }
                    }
                }

                div {
                    h4 { class: "section-title", "{t(\"wizard.components.addons\")}" }
                    div { class: "flex-col gap-sm",
                        if catalog.is_empty() {
                            div { class: "text-muted", "{t(\"common.empty\")}" }
                        }
                        for entry in catalog.iter() {
                            {
                                let is_explicit = current.addons.contains_key(&entry.name);
                                let conflicts = addon_conflicts_with(&catalog, &selected_names, &entry.name);
                                let auto_required = !is_explicit && required.contains(&entry.name);
                                let disabled = !conflicts.is_empty();
                                let checked = is_explicit || auto_required;
                                let card_testid = format!("wizard-addon-{}", entry.name);
                                let check_testid = format!("wizard-addon-check-{}", entry.name);
                                let title = entry.title.clone().unwrap_or_else(|| entry.name.clone());
                                let name_for_toggle = entry.name.clone();
                                let name_for_values = entry.name.clone();
                                let current_values = current
                                    .addons
                                    .get(&entry.name)
                                    .map(|sel| sel.values.clone())
                                    .unwrap_or_else(|| json!({}));
                                let conflict_joined = conflicts.join(", ");
                                rsx! {
                                    div {
                                        key: "{entry.name}",
                                        class: "card card-sm",
                                        "data-testid": "{card_testid}",
                                        div { class: "card-header",
                                            div { class: "flex items-center gap-sm flex-wrap",
                                                label { class: "checkbox",
                                                    input {
                                                        r#type: "checkbox",
                                                        checked: checked,
                                                        disabled: disabled,
                                                        "data-testid": "{check_testid}",
                                                        onchange: move |ev| {
                                                            let mut draft = form.write();
                                                            if ev.checked() {
                                                                draft.addons.insert(
                                                                    name_for_toggle.clone(),
                                                                    crate::wizard::model::AddonSelection::empty(name_for_toggle.clone()),
                                                                );
                                                            } else {
                                                                draft.addons.remove(&name_for_toggle);
                                                            }
                                                        },
                                                    }
                                                    span { "{title}" }
                                                }
                                                Tag { "{entry.version}" }
                                                Tag { "{entry.category}" }
                                                if disabled {
                                                    span { class: "text-danger", style: "font-size: 12px; font-weight: 400;",
                                                        "{t_vars(\"wizard.components.addonConflict\", &[(\"name\", conflict_joined.as_str())])}"
                                                    }
                                                }
                                                if auto_required {
                                                    span { class: "text-muted", style: "font-size: 12px; font-weight: 400;",
                                                        "{t_vars(\"wizard.components.addonAutoCheck\", &[(\"name\", entry.name.as_str())])}"
                                                    }
                                                }
                                            }
                                        }
                                        div { class: "card-body",
                                            p { class: "text-secondary", style: "margin: 0 0 8px; font-size: 13px;",
                                                "{entry.description}"
                                            }
                                            if checked && !disabled {
                                                AddonValuesForm {
                                                    schema: entry.values_schema.clone(),
                                                    values: current_values,
                                                    on_change: move |next_vals| {
                                                        form.write().addons.insert(
                                                            name_for_values.clone(),
                                                            crate::wizard::model::AddonSelection {
                                                                name: name_for_values.clone(),
                                                                values: next_vals,
                                                            },
                                                        );
                                                    },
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

/* ------------------------------ Step 7: Offline ------------------------------- */

#[component]
pub fn OfflineStep(form: Signal<WizardForm>, packages: Vec<PackageView>) -> Element {
    let current = form.read().clone();
    let selected_pkg = current
        .package_id
        .as_deref()
        .and_then(|id| packages.iter().find(|p| p.id == id));

    let archs: Vec<String> = {
        let mut set = BTreeSet::new();
        for node in &current.nodes {
            if let Some(ProbeState::Ok { arch, .. }) = &node.probe {
                if !arch.is_empty() {
                    set.insert(arch.clone());
                }
            }
        }
        set.into_iter().collect()
    };
    let coverage = check_package_coverage(selected_pkg, &current, &archs);

    rsx! {
        div { class: "card",
            div { class: "card-body form",
                div { class: "form-item",
                    span { class: "form-label", "{t(\"wizard.offline.mode\")}" }
                    div { class: "radio-group", "data-testid": "wizard-package-mode",
                        button {
                            class: if current.package_mode == "online" { "radio-btn radio-btn-active" } else { "radio-btn" },
                            r#type: "button",
                            "data-testid": "wizard-package-online",
                            onclick: move |_| form.write().package_mode = "online".to_string(),
                            "{t(\"wizard.offline.mode.online\")}"
                        }
                        button {
                            class: if current.package_mode == "existing" { "radio-btn radio-btn-active" } else { "radio-btn" },
                            r#type: "button",
                            "data-testid": "wizard-package-existing",
                            onclick: move |_| form.write().package_mode = "existing".to_string(),
                            "{t(\"wizard.offline.mode.existing\")}"
                        }
                        button {
                            class: if current.package_mode == "uri" { "radio-btn radio-btn-active" } else { "radio-btn" },
                            r#type: "button",
                            "data-testid": "wizard-package-uri",
                            onclick: move |_| form.write().package_mode = "uri".to_string(),
                            "{t(\"wizard.offline.mode.uri\")}"
                        }
                    }
                }

                if current.package_mode == "existing" {
                    div { class: "form-item", style: "max-width: 480px;",
                        label { class: "form-label", r#for: "wizard-package-select", "{t(\"wizard.offline.selectPackage\")}" }
                        select {
                            id: "wizard-package-select",
                            class: "select",
                            "data-testid": "wizard-package-select",
                            value: "{current.package_id.clone().unwrap_or_default()}",
                            onchange: move |ev| {
                                let v = ev.value();
                                form.write().package_id = (!v.is_empty()).then_some(v);
                            },
                            option {
                                value: "",
                                selected: current.package_id.is_none(),
                                if packages.is_empty() {
                                    "{t(\"wizard.offline.noPackage\")}"
                                } else {
                                    "—"
                                }
                            }
                            for pkg in &packages {
                                {
                                    let is_selected = current.package_id.as_deref() == Some(pkg.id.as_str());
                                    let label = format!("{} {} ({}, {})", pkg.name, pkg.version, pkg.distribution, pkg.arch.join("/"));
                                    rsx! {
                                        option {
                                            key: "{pkg.id}",
                                            value: "{pkg.id}",
                                            selected: is_selected,
                                            "{label}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                if current.package_mode == "uri" {
                    div { class: "form-item", style: "max-width: 480px;",
                        label { class: "form-label", r#for: "wizard-package-uri-input", "{t(\"wizard.offline.packageUri\")}" }
                        input {
                            id: "wizard-package-uri-input",
                            class: "input",
                            r#type: "text",
                            placeholder: "file:///media/usb/kurin-offline-v1.33.1.tar.zst",
                            "data-testid": "wizard-package-uri-input",
                            value: "{current.package_uri}",
                            oninput: move |ev| form.write().package_uri = ev.value(),
                        }
                        span { class: "form-extra", "{t(\"wizard.offline.packageUriExtra\")}" }
                    }
                }

                if current.package_mode != "online" && selected_pkg.is_some() {
                    div { class: "card card-sm",
                        div { class: "card-header", "{t(\"wizard.offline.coverage\")}" }
                        div { class: "card-body flex-col gap-sm",
                            if coverage.is_empty() {
                                Alert { kind: "success".to_string(), message: t("wizard.valid") }
                            } else {
                                for (idx, issue) in coverage.iter().enumerate() {
                                    {
                                        let kind = if issue.severity == "error" { "error" } else { "warning" };
                                        let borrowed: Vec<(&str, &str)> = issue
                                            .vars
                                            .iter()
                                            .map(|(k, v)| (*k, v.as_str()))
                                            .collect();
                                        let msg = t_vars(issue.message_key, &borrowed);
                                        rsx! {
                                            Alert { key: "{idx}", kind: kind.to_string(), message: msg }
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

/* ------------------------------- Step 8: Review ------------------------------- */

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReviewState {
    pub precheck: Option<PrecheckReportResult>,
    pub precheck_error: Option<String>,
    pub precheck_running: bool,
    pub plan: Option<PlanView>,
    pub plan_error: Option<String>,
    pub plan_running: bool,
    pub acknowledged: bool,
}

#[component]
pub fn ReviewStep(form: Signal<WizardForm>, toml: String, state: Signal<ReviewState>) -> Element {
    let snap = state.read().clone();
    let failed = snap.precheck.as_ref().map(|p| p.failed).unwrap_or(0);
    let warned = snap.precheck.as_ref().map(|p| p.warned).unwrap_or(0);
    let total = snap.precheck.as_ref().map(|p| p.checks.len()).unwrap_or(0);
    let ok = total.saturating_sub(failed + warned);
    let has_failures = failed > 0 || snap.precheck_error.is_some();
    let needs_ack = warned > 0;

    let toml_for_precheck = toml.clone();
    let run_precheck = move |_| {
        if toml_for_precheck.is_empty() {
            state.write().precheck_error = Some(t("wizard.review.precheckWaiting"));
            return;
        }
        let cluster_name = form.read().name.clone();
        let doc = toml_for_precheck.clone();
        {
            let mut s = state.write();
            s.precheck_running = true;
            s.precheck_error = None;
        }
        spawn(async move {
            let result: Result<Option<PrecheckReportResult>, String> = async {
                ensure_cluster_registered(&cluster_name, &doc)
                    .await
                    .map_err(|e| e.message)?;
                let submit_body = serde_json::to_value(SubmitBody {
                    kind: "precheck".to_string(),
                    params: json!({}),
                    confirm: None,
                    ssh: None,
                })
                .map_err(|e| e.to_string())?;
                let encoded = percent_encode(&cluster_name);
                let ops_path = format!("/api/v1/clusters/{encoded}/operations");
                let submitted: OperationView =
                    api_fetch_json(HttpMethod::Post, &ops_path, &[], Some(&submit_body))
                        .await
                        .map_err(|e| e.message)?;
                let outcome = wait_for_operation(&submitted.id)
                    .await
                    .map_err(|e| e.message)?;
                if outcome.state != "succeeded" {
                    return Err(outcome.error.unwrap_or(outcome.state));
                }
                match outcome.result {
                    Some(val) => serde_json::from_value::<PrecheckReportResult>(val)
                        .map(Some)
                        .map_err(|e| format!("failed to parse precheck result: {e}")),
                    None => Ok(None),
                }
            }
            .await;

            let mut s = state.write();
            s.precheck_running = false;
            match result {
                Ok(report) => s.precheck = report,
                Err(msg) => s.precheck_error = Some(msg),
            }
        });
    };

    let toml_for_plan = toml.clone();
    let run_plan = move |_| {
        if toml_for_plan.is_empty() {
            state.write().plan_error = Some(t("wizard.review.precheckWaiting"));
            return;
        }
        let cluster_name = form.read().name.clone();
        let doc = toml_for_plan.clone();
        {
            let mut s = state.write();
            s.plan_running = true;
            s.plan_error = None;
        }
        spawn(async move {
            let result: Result<Option<PlanView>, String> = async {
                ensure_cluster_registered(&cluster_name, &doc)
                    .await
                    .map_err(|e| e.message)?;
                let encoded = percent_encode(&cluster_name);
                let plan_path = format!("/api/v1/clusters/{encoded}/plan");
                let submitted: PlanSubmitted =
                    api_fetch_json(HttpMethod::Post, &plan_path, &[], None)
                        .await
                        .map_err(|e| e.message)?;
                let outcome = wait_for_operation(&submitted.operation)
                    .await
                    .map_err(|e| e.message)?;
                if outcome.state != "succeeded" {
                    return Err(outcome.error.unwrap_or(outcome.state));
                }
                match outcome.result {
                    Some(val) => serde_json::from_value::<PlanView>(val)
                        .map(Some)
                        .map_err(|e| format!("failed to parse plan result: {e}")),
                    None => Ok(None),
                }
            }
            .await;

            let mut s = state.write();
            s.plan_running = false;
            match result {
                Ok(plan) => s.plan = plan,
                Err(msg) => s.plan_error = Some(msg),
            }
        });
    };

    rsx! {
        div { class: "card",
            div { class: "card-body flex-col gap-md",
                div { class: "card card-sm",
                    div { class: "card-header",
                        span { "{t(\"wizard.review.precheck\")}" }
                        button {
                            class: "btn btn-sm",
                            r#type: "button",
                            disabled: toml.is_empty() || snap.precheck_running,
                            "data-testid": "wizard-precheck-run",
                            onclick: run_precheck,
                            if snap.precheck_running {
                                Spinner { size: "sm".to_string() }
                            }
                            "{t(\"wizard.review.precheckRun\")}"
                        }
                    }
                    div { class: "card-body flex-col gap-sm",
                        if let Some(err) = snap.precheck_error {
                            Alert { kind: "error".to_string(), message: err }
                        }
                        if let Some(precheck) = snap.precheck {
                            {
                                let kind = if failed > 0 {
                                    "error"
                                } else if warned > 0 {
                                    "warning"
                                } else {
                                    "success"
                                };
                                let fail_s = failed.to_string();
                                let ok_s = ok.to_string();
                                let total_s = total.to_string();
                                let warn_s = warned.to_string();
                                let summary = if failed > 0 {
                                    t_vars("wizard.review.precheckFailed", &[("fail", fail_s.as_str())])
                                } else {
                                    t_vars(
                                        "wizard.review.precheckPassed",
                                        &[("ok", ok_s.as_str()), ("n", total_s.as_str()), ("warn", warn_s.as_str())],
                                    )
                                };
                                rsx! {
                                    Alert { kind: kind.to_string(), message: summary }
                                    div { class: "table-wrap",
                                        table { class: "table table-sm", "data-testid": "wizard-precheck-table",
                                            thead {
                                                tr {
                                                    th { "{t(\"wizard.nodes.column.name\")}" }
                                                    th { "{t(\"operationDetail.grid.stage\")}" }
                                                    th { "{t(\"operations.column.state\")}" }
                                                    th { "{t(\"operationDetail.resources.column.detail\")}" }
                                                }
                                            }
                                            tbody {
                                                for row in precheck.checks {
                                                    {
                                                        let tag_color = match row.status.as_str() {
                                                            "ok" => "green",
                                                            "warn" => "orange",
                                                            _ => "red",
                                                        };
                                                        let key = format!("{}/{}", row.node, row.check);
                                                        rsx! {
                                                            tr { key: "{key}",
                                                                td { "{row.node}" }
                                                                td { "{row.check}" }
                                                                td { Tag { color: tag_color.to_string(), "{row.status}" } }
                                                                td { "{row.detail}" }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if needs_ack {
                                        label { class: "checkbox mt-sm",
                                            input {
                                                r#type: "checkbox",
                                                "data-testid": "wizard-ack-warnings",
                                                checked: snap.acknowledged,
                                                onchange: move |ev| state.write().acknowledged = ev.checked(),
                                            }
                                            span { "{t(\"wizard.review.acknowledge\")}" }
                                        }
                                    }
                                }
                            }
                        } else {
                            span { class: "text-muted", "{t(\"wizard.review.precheckRun\")}" }
                        }
                    }
                }

                div { class: "card card-sm",
                    div { class: "card-header",
                        span { "{t(\"wizard.review.plan\")}" }
                        button {
                            class: "btn btn-sm",
                            r#type: "button",
                            disabled: toml.is_empty() || snap.plan_running,
                            "data-testid": "wizard-plan-run",
                            onclick: run_plan,
                            if snap.plan_running {
                                Spinner { size: "sm".to_string() }
                            }
                            "{t(\"wizard.review.planRun\")}"
                        }
                    }
                    div { class: "card-body flex-col gap-sm",
                        if let Some(err) = snap.plan_error {
                            Alert { kind: "error".to_string(), message: err }
                        }
                        if let Some(plan) = snap.plan {
                            {
                                let phase_count = plan.phases.len();
                                let tasks: Vec<_> = plan
                                    .phases
                                    .into_iter()
                                    .flat_map(|p| p.tasks)
                                    .collect();
                                let n_s = tasks.len().to_string();
                                let m_s = phase_count.to_string();
                                rsx! {
                                    div { class: "text-secondary", style: "font-size: 13px;",
                                        "{t_vars(\"wizard.review.planTasks\", &[(\"n\", n_s.as_str()), (\"m\", m_s.as_str())])}"
                                    }
                                    div { class: "table-wrap",
                                        table { class: "table table-sm", "data-testid": "wizard-plan-table",
                                            thead {
                                                tr {
                                                    th { "{t(\"operationDetail.grid.stage\")}" }
                                                    th { "{t(\"wizard.nodes.column.name\")}" }
                                                    th { "{t(\"operationDetail.resources.column.detail\")}" }
                                                }
                                            }
                                            tbody {
                                                for task in tasks {
                                                    {
                                                        let stage = task.key.split('/').next().unwrap_or("");
                                                        rsx! {
                                                            tr { key: "{task.key}",
                                                                td { "{stage}" }
                                                                td { "{task.node}" }
                                                                td { "{task.describe}" }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        } else {
                            span { class: "text-muted", "{t(\"wizard.review.emptyPlan\")}" }
                        }
                    }
                }

                if has_failures {
                    Alert { kind: "error".to_string(), message: t("wizard.review.createBlocked") }
                }
            }
        }
    }
}

/* ------------------------------- Step 9: Confirm ------------------------------ */

#[component]
pub fn ConfirmStep(
    form: WizardForm,
    toml: String,
    toml_mode: bool,
    toml_text: String,
    on_enter_toml_mode: EventHandler<()>,
    on_toml_change: EventHandler<String>,
    addon_names: Vec<String>,
    package_label: String,
) -> Element {
    let mut confirm_open = use_signal(|| false);

    let toml_for_download = if toml_mode {
        toml_text.clone()
    } else {
        toml.clone()
    };
    let filename = format!(
        "{}.kurin.toml",
        if form.name.is_empty() {
            "cluster"
        } else {
            &form.name
        }
    );

    let ha_label = if form.ha_mode == "none" {
        t("cluster.ha.none")
    } else {
        form.ha_mode.clone()
    };
    let vip_label = if form.vip.is_empty() {
        "—".to_string()
    } else {
        form.vip.clone()
    };
    let addons_label = if addon_names.is_empty() {
        "—".to_string()
    } else {
        addon_names.join(", ")
    };

    rsx! {
        div { class: "card",
            div { class: "card-body flex-col gap-md",
                div { class: "card card-sm",
                    div { class: "card-header", "{t(\"wizard.confirm.summary\")}" }
                    div { class: "card-body",
                        div { class: "descriptions descriptions-cols-2", "data-testid": "wizard-summary",
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.name\")}" }
                                div { class: "descriptions-value", strong { "{form.name}" } }
                            }
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.distribution\")}" }
                                div { class: "descriptions-value", "{form.distribution}" }
                            }
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.k8sVersion\")}" }
                                div { class: "descriptions-value", "{form.kubernetes_version}" }
                            }
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.runtime\")}" }
                                div { class: "descriptions-value", "{form.runtime}" }
                            }
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.zone\")}" }
                                div { class: "descriptions-value", "{form.zone}" }
                            }
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.cni\")}" }
                                div { class: "descriptions-value", "{form.cni}" }
                            }
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.ha\")}" }
                                div { class: "descriptions-value", "{ha_label}" }
                            }
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.vip\")}" }
                                div { class: "descriptions-value", "{vip_label}" }
                            }
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.podCidr\")}" }
                                div { class: "descriptions-value", "{form.pod_cidr}" }
                            }
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.serviceCidr\")}" }
                                div { class: "descriptions-value", "{form.service_cidr}" }
                            }
                            div { class: "descriptions-item", style: "grid-column: span 2;",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.nodes\")}" }
                                div { class: "descriptions-value flex gap-xs flex-wrap",
                                    for node in &form.nodes {
                                        {
                                            let role_txt = t(node.role.label_key());
                                            rsx! {
                                                Tag { key: "{node.key}",
                                                    "{node.name} ({node.address} · {role_txt})"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            div { class: "descriptions-item", style: "grid-column: span 2;",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.addons\")}" }
                                div { class: "descriptions-value", "{addons_label}" }
                            }
                            div { class: "descriptions-item", style: "grid-column: span 2;",
                                div { class: "descriptions-label", "{t(\"wizard.confirm.field.package\")}" }
                                div { class: "descriptions-value", "{package_label}" }
                            }
                        }
                    }
                }

                div { class: "card card-sm",
                    div { class: "card-header",
                        span {
                            if toml_mode {
                                "{t(\"wizard.confirm.tomlMode\")}"
                            } else {
                                "{t(\"wizard.confirm.toml\")}"
                            }
                        }
                        div { class: "flex items-center gap-sm",
                            button {
                                class: "btn btn-sm",
                                r#type: "button",
                                "data-testid": "wizard-download-toml",
                                onclick: move |_| {
                                    download_text(&filename, &toml_for_download, "application/toml");
                                },
                                "{t(\"wizard.confirm.download\")}"
                            }
                            if !toml_mode {
                                button {
                                    class: "btn btn-sm btn-danger-outline",
                                    r#type: "button",
                                    "data-testid": "wizard-advanced-toml",
                                    onclick: move |_| confirm_open.set(true),
                                    "{t(\"wizard.confirm.advanced\")}"
                                }
                            }
                        }
                    }
                    div { class: "card-body",
                        if toml_mode {
                            textarea {
                                class: "textarea text-mono",
                                rows: 20,
                                "data-testid": "wizard-toml-editor",
                                value: "{toml_text}",
                                oninput: move |ev| on_toml_change.call(ev.value()),
                            }
                        } else {
                            textarea {
                                class: "textarea text-mono",
                                rows: 20,
                                readonly: true,
                                "data-testid": "wizard-toml-preview",
                                value: "{toml}",
                            }
                        }
                    }
                }
            }
        }

        Modal {
            open: *confirm_open.read(),
            title: t("wizard.confirm.advancedConfirmTitle"),
            on_close: move |_| confirm_open.set(false),
            footer: Some(rsx! {
                button {
                    class: "btn",
                    r#type: "button",
                    onclick: move |_| confirm_open.set(false),
                    "{t(\"common.cancel\")}"
                }
                button {
                    class: "btn btn-danger",
                    r#type: "button",
                    onclick: move |_| {
                        confirm_open.set(false);
                        on_enter_toml_mode.call(());
                    },
                    "{t(\"wizard.confirm.advancedConfirmOk\")}"
                }
            }),
            p { style: "margin: 0;", "{t(\"wizard.confirm.advancedConfirmContent\")}" }
        }
    }
}
