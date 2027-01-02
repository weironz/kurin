use std::collections::{BTreeMap, BTreeSet};

use dioxus::prelude::*;
use kurin_api::addons::{AddonOpBody, CatalogAddon, CatalogResponse, ClusterAddonsView};
use kurin_api::clusters::ClusterDetail;
use kurin_api::operations::OperationSubmitted;
use serde_json::{json, Value};

use crate::components::primitives::{Alert, EmptyState, Modal, Skeleton, Tag};
use crate::i18n::{t, t_vars, use_locale};
use crate::platform::{api_fetch_json, percent_encode, set_document_title, HttpMethod};
use crate::router::Route;
use crate::wizard::schema_form::AddonValuesForm;

/// Fixed display order for known addon categories; unknown categories follow alphabetically.
const CATEGORY_ORDER: &[&str] = &[
    "monitoring",
    "ingress",
    "security",
    "storage",
    "networking",
    "dashboard",
];

fn category_label(category: &str) -> String {
    match category {
        "monitoring" => t("addons.category.monitoring"),
        "ingress" => t("addons.category.ingress"),
        "security" => t("addons.category.security"),
        "storage" => t("addons.category.storage"),
        "networking" => t("addons.category.networking"),
        "dashboard" => t("addons.category.dashboard"),
        other => other.to_string(),
    }
}

/// Defensively parsed installed addon row from `ClusterAddonsView.addons`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledAddonRow {
    pub name: String,
    pub version: Option<String>,
    pub status: Option<String>,
    pub values_summary: Option<String>,
}

/// Serialize a JSON value as a TOML literal matching `web/src/wizard/dto.ts`.
fn toml_literal(value: &Value) -> String {
    match value {
        Value::String(s) => serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string()),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "\"\"".to_string(),
        Value::Array(_) | Value::Object(_) => {
            let inner = serde_json::to_string(value).unwrap_or_default();
            serde_json::to_string(&inner).unwrap_or_else(|_| "\"\"".to_string())
        }
    }
}

fn flatten_values_inner(prefix: &str, value: &Value, out: &mut Vec<String>) {
    if let Value::Object(map) = value {
        for (key, child) in map {
            let next_prefix = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            flatten_values_inner(&next_prefix, child, out);
        }
        return;
    }
    if !prefix.is_empty() {
        out.push(format!("{prefix}={}", toml_literal(value)));
    }
}

/// Flatten a nested JSON values object into dotted `key=toml_literal` assignments.
pub fn flatten_values(values: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if matches!(values, Value::Object(_)) {
        flatten_values_inner("", values, &mut out);
    }
    out
}

/// Defensively parse `ClusterAddonsView.addons` into installed addon rows.
/// Non-object payloads yield an empty list instead of failing.
pub fn parse_addon_inventory(view: &ClusterAddonsView) -> Vec<InstalledAddonRow> {
    let Some(map) = view.addons.as_object() else {
        return Vec::new();
    };
    let mut rows = Vec::with_capacity(map.len());
    for (name, entry) in map {
        let obj = entry.as_object();
        let version = obj
            .and_then(|m| m.get("version"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let status = obj
            .and_then(|m| m.get("status"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let flat = obj
            .and_then(|m| m.get("values"))
            .map(flatten_values)
            .unwrap_or_default();
        let values_summary = if flat.is_empty() {
            None
        } else {
            Some(flat.join(", "))
        };
        rows.push(InstalledAddonRow {
            name: name.clone(),
            version,
            status,
            values_summary,
        });
    }
    rows
}

/// Compatibility state of a catalog addon relative to the installed inventory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddonState {
    Installable,
    Installed,
    Upgrade,
}

/// Compatibility evaluation result for one catalog addon card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddonCompatibility {
    pub installed: bool,
    pub installed_version: Option<String>,
    pub conflicts: Vec<String>,
    pub missing_requires: Vec<String>,
    pub state: AddonState,
}

/// Compute bidirectional conflict, dependency, and install/upgrade state for `name`.
pub fn addon_compatibility(
    catalog: &[CatalogAddon],
    inventory: &[InstalledAddonRow],
    name: &str,
) -> AddonCompatibility {
    let by_name: BTreeMap<&str, &CatalogAddon> =
        catalog.iter().map(|a| (a.name.as_str(), a)).collect();
    let entry = by_name.get(name).copied();
    let installed_map: BTreeMap<&str, &InstalledAddonRow> =
        inventory.iter().map(|r| (r.name.as_str(), r)).collect();

    let mine: BTreeSet<&str> = entry
        .map(|e| e.conflicts.iter().map(String::as_str).collect())
        .unwrap_or_default();

    let conflicts: Vec<String> = installed_map
        .keys()
        .filter(|other| {
            mine.contains(**other)
                || by_name
                    .get(**other)
                    .map(|cat| cat.conflicts.iter().any(|c| c == name))
                    .unwrap_or(false)
        })
        .map(|s| (*s).to_string())
        .collect();

    let missing_requires: Vec<String> = entry
        .map(|e| {
            e.requires
                .iter()
                .filter(|dep| !installed_map.contains_key(dep.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let installed_row = installed_map.get(name).copied();
    let installed = installed_row.is_some();
    let installed_version = installed_row.and_then(|r| r.version.clone());

    let state = if !installed {
        AddonState::Installable
    } else if installed_version.is_some()
        && entry.is_some_and(|e| installed_version.as_deref() == Some(e.version.as_str()))
    {
        AddonState::Installed
    } else {
        AddonState::Upgrade
    };

    AddonCompatibility {
        installed,
        installed_version,
        conflicts,
        missing_requires,
        state,
    }
}

/// Group of catalog entries sharing a category key.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogGroup {
    pub category: String,
    pub addons: Vec<CatalogAddon>,
}

/// Group catalog entries by category in `CATEGORY_ORDER`, then alphabetically.
pub fn group_catalog_by_category(catalog: &[CatalogAddon]) -> Vec<CatalogGroup> {
    let mut grouped: BTreeMap<String, Vec<CatalogAddon>> = BTreeMap::new();
    for addon in catalog {
        let key = if addon.category.is_empty() {
            "other".to_string()
        } else {
            addon.category.clone()
        };
        grouped.entry(key).or_default().push(addon.clone());
    }

    let mut result = Vec::with_capacity(grouped.len());
    for &known in CATEGORY_ORDER {
        if let Some(addons) = grouped.remove(known) {
            result.push(CatalogGroup {
                category: known.to_string(),
                addons,
            });
        }
    }
    for (category, addons) in grouped {
        result.push(CatalogGroup { category, addons });
    }
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialogMode {
    Install,
    Upgrade,
}

#[derive(Clone, Debug, PartialEq)]
struct AddonDialog {
    mode: DialogMode,
    entry: CatalogAddon,
}

#[component]
fn StatusTag(row: InstalledAddonRow) -> Element {
    let status = row.status.as_deref().unwrap_or("installed");
    match status {
        "installed" => rsx! {
            span { class: "tag tag-green", "data-testid": "addons-status-{row.name}",
                "{t(\"addons.status.installed\")}"
            }
        },
        "failed" => rsx! {
            span { class: "tag tag-red", "data-testid": "addons-status-{row.name}",
                "{t(\"addons.status.failed\")}"
            }
        },
        "" => rsx! { span { "—" } },
        other => rsx! { Tag { "{other}" } },
    }
}

#[component]
fn CompatibilityTag(name: String, compat: AddonCompatibility) -> Element {
    match compat.state {
        AddonState::Installed => rsx! {
            span { class: "tag tag-green", "data-testid": "addons-state-installed-{name}",
                "{t(\"addons.card.installed\")}"
            }
        },
        AddonState::Upgrade => {
            let from = compat.installed_version.as_deref().unwrap_or("—");
            let label = t_vars("addons.card.upgradeFrom", &[("from", from)]);
            rsx! {
                span { class: "tag tag-blue", "data-testid": "addons-state-upgrade-{name}",
                    "{label}"
                }
            }
        }
        AddonState::Installable => rsx! {},
    }
}

#[component]
fn CatalogCard(
    entry: CatalogAddon,
    compat: AddonCompatibility,
    disabled: bool,
    on_open_dialog: EventHandler<(DialogMode, CatalogAddon)>,
) -> Element {
    let conflict_blocked = !compat.conflicts.is_empty();
    let title = entry.title.clone().unwrap_or_else(|| entry.name.clone());
    let entry_for_install = entry.clone();
    let entry_for_upgrade = entry.clone();

    rsx! {
        div {
            class: "card card-sm",
            "data-testid": "addons-catalog-{entry.name}",
            div { class: "card-header",
                div { class: "flex flex-wrap items-center gap-sm",
                    span { "{title}" }
                    Tag { "{entry.version}" }
                    CompatibilityTag { name: entry.name.clone(), compat: compat.clone() }
                }
            }
            div { class: "card-body flex-col gap-sm",
                p { class: "text-secondary", style: "margin: 0;", "{entry.description}" }
                div { class: "flex flex-wrap gap-xs",
                    Tag { color: "geekblue".to_string(),
                        "{t(\"addons.card.namespace\")}: {entry.namespace}"
                    }
                    Tag { "{t(\"addons.card.origin\")}: {entry.origin}" }
                    for dep in entry.requires.iter() {
                        {
                            let color = if compat.missing_requires.contains(dep) {
                                "orange"
                            } else {
                                "default"
                            };
                            rsx! {
                                Tag { key: "{dep}", color: color.to_string(),
                                    "{t(\"addons.card.requires\")}: {dep}"
                                }
                            }
                        }
                    }
                }
                if conflict_blocked {
                    {
                        let names = compat.conflicts.join(", ");
                        let msg = t_vars("addons.card.conflict", &[("names", &names)]);
                        rsx! {
                            div {
                                class: "text-danger",
                                style: "font-size: 13px;",
                                "data-testid": "addons-conflict-{entry.name}",
                                "{msg}"
                            }
                        }
                    }
                }
                if !compat.missing_requires.is_empty() {
                    {
                        let names = compat.missing_requires.join(", ");
                        let msg = t_vars("addons.card.requiresMissing", &[("names", &names)]);
                        rsx! {
                            div { class: "text-warning", style: "font-size: 13px;",
                                "{msg}"
                            }
                        }
                    }
                }
                div { class: "flex justify-end gap-sm mt-sm",
                    if compat.state == AddonState::Installable {
                        button {
                            class: "btn btn-primary btn-sm",
                            r#type: "button",
                            disabled: disabled || conflict_blocked,
                            "data-testid": "addons-install-{entry.name}",
                            onclick: move |_| {
                                on_open_dialog.call((DialogMode::Install, entry_for_install.clone()));
                            },
                            "{t(\"addons.action.install\")}"
                        }
                    }
                    if compat.state == AddonState::Upgrade {
                        button {
                            class: "btn btn-primary btn-sm",
                            r#type: "button",
                            disabled: disabled || conflict_blocked,
                            "data-testid": "addons-upgrade-{entry.name}",
                            onclick: move |_| {
                                on_open_dialog.call((DialogMode::Upgrade, entry_for_upgrade.clone()));
                            },
                            "{t(\"addons.action.upgrade\")}"
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn AddonsPage(name: String) -> Element {
    let nav = use_navigator();
    let locale = use_locale();

    let mut cluster_loading = use_signal(|| true);
    let mut cluster_detail = use_signal(|| None::<ClusterDetail>);
    let mut cluster_error = use_signal(|| None::<(u16, String)>);

    let mut catalog_loading = use_signal(|| true);
    let mut catalog_items = use_signal(Vec::<CatalogAddon>::new);
    let mut catalog_error = use_signal(|| None::<String>);

    let mut inventory_loading = use_signal(|| true);
    let mut inventory_rows = use_signal(Vec::<InstalledAddonRow>::new);
    let mut inventory_note = use_signal(String::new);
    let mut inventory_error = use_signal(|| None::<String>);

    let mut dialog = use_signal(|| None::<AddonDialog>);
    let mut dialog_values = use_signal(|| json!({}));
    let mut install_pending = use_signal(|| false);
    let mut install_error = use_signal(|| None::<String>);

    let mut uninstall_target = use_signal(|| None::<InstalledAddonRow>);
    let mut uninstall_pending = use_signal(|| false);
    let mut uninstall_error = use_signal(|| None::<String>);

    let mut reload_tick = use_signal(|| 0u32);

    use_effect(move || {
        let _ = locale;
        set_document_title(&format!("{} · kurin", t("page.addons.title")));
    });

    use_effect(use_reactive((&name,), move |(cluster_name,)| {
        let _ = *reload_tick.read();
        let encoded = percent_encode(&cluster_name);
        let encoded_addons = encoded.clone();

        cluster_loading.set(true);
        cluster_error.set(None);
        catalog_loading.set(true);
        catalog_error.set(None);
        inventory_loading.set(true);
        inventory_error.set(None);

        spawn(async move {
            let path = format!("/clusters/{encoded}");
            match api_fetch_json::<ClusterDetail>(HttpMethod::Get, &path, &[], None).await {
                Ok(detail) => {
                    cluster_detail.set(Some(detail));
                    cluster_error.set(None);
                }
                Err(err) => {
                    cluster_detail.set(None);
                    cluster_error.set(Some((err.status, err.message)));
                }
            }
            cluster_loading.set(false);
        });

        spawn(async move {
            match api_fetch_json::<CatalogResponse>(HttpMethod::Get, "/addons/catalog", &[], None)
                .await
            {
                Ok(resp) => {
                    catalog_items.set(resp.addons);
                    catalog_error.set(None);
                }
                Err(err) => {
                    catalog_error.set(Some(err.message));
                }
            }
            catalog_loading.set(false);
        });

        spawn(async move {
            let path = format!("/clusters/{encoded_addons}/addons");
            match api_fetch_json::<ClusterAddonsView>(HttpMethod::Get, &path, &[], None).await {
                Ok(view) => {
                    inventory_rows.set(parse_addon_inventory(&view));
                    inventory_note.set(view.note);
                    inventory_error.set(None);
                }
                Err(err) => {
                    inventory_error.set(Some(err.message));
                }
            }
            inventory_loading.set(false);
        });
    }));

    if *cluster_loading.read() {
        return rsx! {
            div { class: "card",
                div { class: "card-body",
                    Skeleton { rows: 8 }
                }
            }
        };
    }

    if let Some((status, msg)) = cluster_error.read().clone() {
        let title = if status == 404 {
            t("clusterDetail.notFound")
        } else {
            t("clusterDetail.loadFailed")
        };
        let description = if status == 404 { None } else { Some(msg) };
        return rsx! {
            div { class: "card",
                div { class: "card-body flex-col gap-md",
                    Alert {
                        kind: "error".to_string(),
                        message: title,
                        description: description,
                    }
                    div { class: "flex gap-sm",
                        Link { class: "btn", to: Route::ClustersPage {},
                            "{t(\"clusterDetail.backToList\")}"
                        }
                        if status != 404 {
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
            }
        };
    }

    let active_op = cluster_detail
        .read()
        .as_ref()
        .and_then(|d| d.cluster.active_operation.clone());
    let busy = active_op.is_some();

    let catalog = catalog_items.read().clone();
    let inventory = inventory_rows.read().clone();
    let groups = group_catalog_by_category(&catalog);
    let inv_note = inventory_note.read().clone();

    let cluster_for_submit = name.clone();
    let submit_install_upgrade = move |_| {
        let Some(current) = dialog.read().clone() else {
            return;
        };
        if *install_pending.read() {
            return;
        }
        install_pending.set(true);
        install_error.set(None);

        let cluster = cluster_for_submit.clone();
        let values = flatten_values(&dialog_values.read());
        let body_struct = AddonOpBody {
            addon: current.entry.name.clone(),
            version: Some(current.entry.version.clone()),
            values,
            keep_crds: false,
            dry_run: false,
            confirm: None,
        };
        let method = match current.mode {
            DialogMode::Install => HttpMethod::Post,
            DialogMode::Upgrade => HttpMethod::Put,
        };
        let nav_clone = nav;

        spawn(async move {
            let encoded = percent_encode(&cluster);
            let path = format!("/clusters/{encoded}/addons");
            let payload = match serde_json::to_value(&body_struct) {
                Ok(v) => v,
                Err(e) => {
                    install_error.set(Some(e.to_string()));
                    install_pending.set(false);
                    return;
                }
            };
            match api_fetch_json::<OperationSubmitted>(method, &path, &[], Some(&payload)).await {
                Ok(receipt) => {
                    dialog.set(None);
                    install_pending.set(false);
                    nav_clone.push(Route::OperationDetailPage {
                        id: receipt.operation,
                    });
                }
                Err(err) => {
                    install_error.set(Some(err.message));
                    install_pending.set(false);
                }
            }
        });
    };

    let cluster_for_uninstall = name.clone();
    let submit_uninstall = move |_| {
        let Some(target) = uninstall_target.read().clone() else {
            return;
        };
        if *uninstall_pending.read() {
            return;
        }
        uninstall_pending.set(true);
        uninstall_error.set(None);

        let cluster = cluster_for_uninstall.clone();
        let body_struct = AddonOpBody {
            addon: target.name,
            version: None,
            values: Vec::new(),
            keep_crds: false,
            dry_run: false,
            confirm: Some(cluster.clone()),
        };
        let nav_clone = nav;

        spawn(async move {
            let encoded = percent_encode(&cluster);
            let path = format!("/clusters/{encoded}/addons");
            let payload = match serde_json::to_value(&body_struct) {
                Ok(v) => v,
                Err(e) => {
                    uninstall_error.set(Some(e.to_string()));
                    uninstall_pending.set(false);
                    return;
                }
            };
            match api_fetch_json::<OperationSubmitted>(
                HttpMethod::Delete,
                &path,
                &[],
                Some(&payload),
            )
            .await
            {
                Ok(receipt) => {
                    uninstall_target.set(None);
                    uninstall_pending.set(false);
                    nav_clone.push(Route::OperationDetailPage {
                        id: receipt.operation,
                    });
                }
                Err(err) => {
                    uninstall_error.set(Some(err.message));
                    uninstall_pending.set(false);
                }
            }
        });
    };

    let current_dialog = dialog.read().clone();
    let dialog_title = current_dialog
        .as_ref()
        .map(|d| {
            let addon_label = d.entry.title.as_deref().unwrap_or(d.entry.name.as_str());
            let key = match d.mode {
                DialogMode::Install => "addons.install.title",
                DialogMode::Upgrade => "addons.upgrade.title",
            };
            t_vars(key, &[("addon", addon_label)])
        })
        .unwrap_or_default();
    let dialog_ok_text = current_dialog
        .as_ref()
        .map(|d| match d.mode {
            DialogMode::Install => t("addons.action.install"),
            DialogMode::Upgrade => t("addons.action.upgrade"),
        })
        .unwrap_or_else(|| t("addons.action.install"));

    let current_uninstall = uninstall_target.read().clone();
    let uninstall_title = current_uninstall
        .as_ref()
        .map(|row| t_vars("addons.uninstall.title", &[("addon", &row.name)]))
        .unwrap_or_default();

    rsx! {
        div { class: "flex-col gap-md",
            div { class: "page-header", style: "margin-bottom: 0;",
                div {
                    h2 { class: "page-title", "{t(\"page.addons.title\")}" }
                    div { class: "flex flex-wrap items-center gap-sm mt-sm",
                        code { "{name}" }
                        span { class: "text-muted", "{t(\"page.addons.description\")}" }
                        Link {
                            to: Route::ClusterDetailPage { name: name.clone() },
                            "{t(\"addons.backToCluster\")}"
                        }
                    }
                }
            }

            if let Some(op_id) = active_op {
                div { class: "alert alert-info", role: "alert",
                    div { class: "alert-body",
                        div { class: "alert-message", "{t(\"addons.activeOperation\")}" }
                        div { class: "alert-description",
                            Link {
                                to: Route::OperationDetailPage { id: op_id.clone() },
                                code { "{op_id}" }
                            }
                        }
                    }
                }
            }

            if let Some(err) = inventory_error.read().clone() {
                Alert {
                    kind: "error".to_string(),
                    message: t_vars("addons.actionFailed", &[("message", &err)]),
                }
            }

            if let Some(err) = catalog_error.read().clone() {
                Alert {
                    kind: "error".to_string(),
                    message: t_vars("addons.actionFailed", &[("message", &err)]),
                }
            }

            div {
                class: "card card-sm",
                "data-testid": "addons-installed-table",
                div { class: "card-header", "{t(\"addons.installed.title\")}" }
                div { class: "table-wrap",
                    if *inventory_loading.read() {
                        div { class: "card-body",
                            Skeleton { rows: 3 }
                        }
                    } else if inventory.is_empty() {
                        EmptyState {
                            title: if inv_note.is_empty() {
                                t("addons.installed.empty")
                            } else {
                                t_vars("addons.installed.note", &[("note", &inv_note)])
                            },
                        }
                    } else {
                        table { class: "table table-sm",
                            thead {
                                tr {
                                    th { "{t(\"addons.column.name\")}" }
                                    th { "{t(\"addons.column.version\")}" }
                                    th { "{t(\"addons.column.status\")}" }
                                    th { "{t(\"addons.column.values\")}" }
                                    th { "{t(\"addons.column.actions\")}" }
                                }
                            }
                            tbody {
                                for row in inventory.iter() {
                                    {
                                        let row_for_btn = row.clone();
                                        let version_text = row.version.as_deref().unwrap_or("—");
                                        let values_text = row.values_summary.as_deref().unwrap_or("—");
                                        rsx! {
                                            tr { key: "{row.name}",
                                                td { code { "{row.name}" } }
                                                td { "{version_text}" }
                                                td { StatusTag { row: row.clone() } }
                                                td { "{values_text}" }
                                                td {
                                                    button {
                                                        class: "btn btn-danger-outline btn-sm",
                                                        r#type: "button",
                                                        disabled: busy,
                                                        "data-testid": "addons-uninstall-{row.name}",
                                                        onclick: move |_| {
                                                            uninstall_error.set(None);
                                                            uninstall_target.set(Some(row_for_btn.clone()));
                                                        },
                                                        "{t(\"addons.action.uninstall\")}"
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

            if *catalog_loading.read() {
                div { class: "card card-sm",
                    div { class: "card-body",
                        Skeleton { rows: 4 }
                    }
                }
            } else {
                for group in groups {
                    div {
                        key: "{group.category}",
                        class: "card card-sm",
                        div { class: "card-header", "{category_label(&group.category)}" }
                        div { class: "card-body",
                            div { class: "wizard-grid",
                                for entry in group.addons {
                                    {
                                        let compat = addon_compatibility(&catalog, &inventory, &entry.name);
                                        rsx! {
                                            CatalogCard {
                                                key: "{entry.name}",
                                                entry: entry,
                                                compat: compat,
                                                disabled: busy,
                                                on_open_dialog: move |(mode, selected): (DialogMode, CatalogAddon)| {
                                                    install_error.set(None);
                                                    dialog_values.set(json!({}));
                                                    dialog.set(Some(AddonDialog { mode, entry: selected }));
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

            Modal {
                open: current_dialog.is_some(),
                title: dialog_title,
                large: true,
                on_close: move |_| {
                    if !*install_pending.read() {
                        install_error.set(None);
                        dialog.set(None);
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: *install_pending.read(),
                        onclick: move |_| {
                            install_error.set(None);
                            dialog.set(None);
                        },
                        "{t(\"common.cancel\")}"
                    }
                    button {
                        class: "btn btn-primary",
                        r#type: "button",
                        disabled: *install_pending.read(),
                        "data-testid": "addons-install-confirm",
                        onclick: submit_install_upgrade,
                        "{dialog_ok_text}"
                    }
                }),
                if let Some(d) = current_dialog {
                    div {
                        class: "flex-col gap-md",
                        "data-testid": "addons-install-modal",
                        div { class: "flex flex-wrap gap-xs",
                            Tag { color: "geekblue".to_string(),
                                "{t(\"addons.install.cluster\")}: {name}"
                            }
                            Tag { "{t(\"addons.install.addon\")}: {d.entry.name}" }
                            Tag { "{t(\"addons.install.version\")}: {d.entry.version}" }
                            Tag { "{t(\"addons.card.namespace\")}: {d.entry.namespace}" }
                        }
                        AddonValuesForm {
                            schema: d.entry.values_schema.clone(),
                            values: dialog_values.read().clone(),
                            on_change: move |next: Value| dialog_values.set(next),
                        }
                        if let Some(err) = install_error.read().clone() {
                            Alert {
                                kind: "error".to_string(),
                                message: t_vars("addons.actionFailed", &[("message", &err)]),
                            }
                        }
                    }
                }
            }

            Modal {
                open: current_uninstall.is_some(),
                title: uninstall_title,
                on_close: move |_| {
                    if !*uninstall_pending.read() {
                        uninstall_error.set(None);
                        uninstall_target.set(None);
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: *uninstall_pending.read(),
                        onclick: move |_| {
                            uninstall_error.set(None);
                            uninstall_target.set(None);
                        },
                        "{t(\"common.cancel\")}"
                    }
                    button {
                        class: "btn btn-danger",
                        r#type: "button",
                        disabled: *uninstall_pending.read(),
                        "data-testid": "addons-uninstall-confirm",
                        onclick: submit_uninstall,
                        "{t(\"addons.action.uninstall\")}"
                    }
                }),
                if let Some(target) = current_uninstall {
                    div {
                        class: "flex-col gap-md",
                        "data-testid": "addons-uninstall-modal",
                        p { style: "margin: 0;",
                            "{t_vars(\"addons.uninstall.content\", &[(\"cluster\", &name), (\"addon\", &target.name)])}"
                        }
                        if let Some(err) = uninstall_error.read().clone() {
                            Alert {
                                kind: "error".to_string(),
                                message: t_vars("addons.actionFailed", &[("message", &err)]),
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog_entry(
        name: &str,
        version: &str,
        category: &str,
        requires: &[&str],
        conflicts: &[&str],
    ) -> CatalogAddon {
        CatalogAddon {
            name: name.to_string(),
            version: version.to_string(),
            title: None,
            description: format!("{name} desc"),
            category: category.to_string(),
            icon: None,
            namespace: "default".to_string(),
            requires: requires.iter().map(|s| (*s).to_string()).collect(),
            conflicts: conflicts.iter().map(|s| (*s).to_string()).collect(),
            values_schema: json!({}),
            origin: "builtin".to_string(),
        }
    }

    #[test]
    fn parse_addon_inventory_is_defensive() {
        let non_obj = ClusterAddonsView {
            cluster: "demo".to_string(),
            addons: json!(["bad", 123]),
            note: "none".to_string(),
        };
        assert!(parse_addon_inventory(&non_obj).is_empty());

        let view = ClusterAddonsView {
            cluster: "demo".to_string(),
            addons: json!({
                "prometheus": {
                    "version": "1.2.3",
                    "status": "installed",
                    "values": {
                        "retention": "7d",
                        "replicas": 2,
                        "alert": { "enabled": true }
                    }
                },
                "legacy": "corrupted-shape",
                "minimal": {}
            }),
            note: String::new(),
        };
        let rows = parse_addon_inventory(&view);
        assert_eq!(rows.len(), 3);

        let legacy = rows.iter().find(|r| r.name == "legacy").unwrap();
        assert_eq!(legacy.version, None);
        assert_eq!(legacy.status, None);
        assert_eq!(legacy.values_summary, None);

        let minimal = rows.iter().find(|r| r.name == "minimal").unwrap();
        assert_eq!(minimal.version, None);
        assert_eq!(minimal.values_summary, None);

        let prom = rows.iter().find(|r| r.name == "prometheus").unwrap();
        assert_eq!(prom.version.as_deref(), Some("1.2.3"));
        assert_eq!(prom.status.as_deref(), Some("installed"));
        assert_eq!(
            prom.values_summary.as_deref(),
            Some("alert.enabled=true, replicas=2, retention=\"7d\"")
        );
    }

    #[test]
    fn addon_compatibility_checks_bidirectional_conflicts_requires_and_state() {
        let catalog = vec![
            catalog_entry("ingress-nginx", "1.10.0", "ingress", &[], &["traefik"]),
            catalog_entry("traefik", "2.11.0", "ingress", &[], &[]),
            catalog_entry("grafana", "10.0.0", "monitoring", &["prometheus"], &[]),
            catalog_entry("prometheus", "2.50.0", "monitoring", &[], &[]),
        ];
        let inventory = vec![
            InstalledAddonRow {
                name: "ingress-nginx".to_string(),
                version: Some("1.10.0".to_string()),
                status: Some("installed".to_string()),
                values_summary: None,
            },
            InstalledAddonRow {
                name: "prometheus".to_string(),
                version: Some("2.49.0".to_string()),
                status: Some("installed".to_string()),
                values_summary: None,
            },
        ];

        // Same version -> Installed
        let nginx_compat = addon_compatibility(&catalog, &inventory, "ingress-nginx");
        assert_eq!(nginx_compat.state, AddonState::Installed);
        assert!(nginx_compat.conflicts.is_empty());

        // Reverse conflict: traefik doesn't declare conflict, ingress-nginx does
        let traefik_compat = addon_compatibility(&catalog, &inventory, "traefik");
        assert_eq!(traefik_compat.state, AddonState::Installable);
        assert_eq!(traefik_compat.conflicts, vec!["ingress-nginx"]);

        // Older version -> Upgrade
        let prom_compat = addon_compatibility(&catalog, &inventory, "prometheus");
        assert_eq!(prom_compat.state, AddonState::Upgrade);
        assert_eq!(prom_compat.installed_version.as_deref(), Some("2.49.0"));

        // Satisfied requires
        let grafana_compat = addon_compatibility(&catalog, &inventory, "grafana");
        assert_eq!(grafana_compat.state, AddonState::Installable);
        assert!(grafana_compat.missing_requires.is_empty());

        // Missing requires when prometheus is absent
        let grafana_missing = addon_compatibility(&catalog, &[], "grafana");
        assert_eq!(grafana_missing.missing_requires, vec!["prometheus"]);

        // Forward conflict: ingress-nginx conflicts with installed traefik
        let traefik_installed = vec![InstalledAddonRow {
            name: "traefik".to_string(),
            version: Some("2.11.0".to_string()),
            status: None,
            values_summary: None,
        }];
        let nginx_conflict = addon_compatibility(&catalog, &traefik_installed, "ingress-nginx");
        assert_eq!(nginx_conflict.conflicts, vec!["traefik"]);
    }

    #[test]
    fn group_catalog_by_category_orders_known_then_alpha() {
        let catalog = vec![
            catalog_entry("z-app", "1.0.0", "zebra", &[], &[]),
            catalog_entry("dash", "1.0.0", "dashboard", &[], &[]),
            catalog_entry("prom", "1.0.0", "monitoring", &[], &[]),
            catalog_entry("misc", "1.0.0", "", &[], &[]),
            catalog_entry("alpha-app", "1.0.0", "alpha", &[], &[]),
            catalog_entry("ing", "1.0.0", "ingress", &[], &[]),
            catalog_entry("graf", "1.0.0", "monitoring", &[], &[]),
        ];

        let groups = group_catalog_by_category(&catalog);
        let categories: Vec<&str> = groups.iter().map(|g| g.category.as_str()).collect();
        assert_eq!(
            categories,
            vec![
                "monitoring",
                "ingress",
                "dashboard",
                "alpha",
                "other",
                "zebra"
            ]
        );
        let monitoring_names: Vec<&str> =
            groups[0].addons.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(monitoring_names, vec!["prom", "graf"]);
    }

    #[test]
    fn flatten_values_formats_nested_toml_literals() {
        assert!(flatten_values(&json!({})).is_empty());
        assert!(flatten_values(&json!(null)).is_empty());
        let flat = flatten_values(&json!({
            "enabled": true,
            "count": 3,
            "name": "a\"b",
            "empty": null,
            "nested": {
                "ratio": 0.5,
                "items": ["x", "y"]
            }
        }));
        assert_eq!(
            flat,
            vec![
                "count=3",
                "empty=\"\"",
                "enabled=true",
                "name=\"a\\\"b\"",
                "nested.items=\"[\\\"x\\\",\\\"y\\\"]\"",
                "nested.ratio=0.5",
            ]
        );
    }
}
