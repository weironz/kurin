use dioxus::prelude::*;
use kurin_api::operations::OperationSubmitted;
use kurin_api::packages::{CreateBaseBody, ImportPackageBody, PackageList, PackageView, PushBody};

use crate::components::primitives::{Alert, EmptyState, Modal, Skeleton, Tag};
use crate::i18n::{t, t_vars, use_locale};
use crate::platform::{
    api_fetch_empty, api_fetch_json, percent_encode, set_document_title, HttpMethod,
};
use crate::router::Route;
use crate::utils::format::{format_absolute, format_bytes};
use crate::utils::semver::is_valid_semver;

fn origin_label(origin: &str) -> String {
    match origin {
        "imported" => t("packages.origin.imported"),
        "create-base" => t("packages.origin.create-base"),
        other => other.to_string(),
    }
}

fn opt_trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn validate_push_destination(dest: &str) -> Option<String> {
    let trimmed = dest.trim();
    if trimmed.is_empty() {
        return Some(t("packages.push.destination"));
    }
    if !trimmed.starts_with("oci://") {
        return Some(t("packages.push.destinationInvalid"));
    }
    None
}

fn validate_create_base(kubernetes: &str, output: &str) -> (Option<String>, Option<String>) {
    let k8s_err = {
        let trimmed = kubernetes.trim();
        if !trimmed.is_empty() && !is_valid_semver(trimmed) {
            Some(t("upgrade.targetInvalid"))
        } else {
            None
        }
    };
    let out_err = if output.trim().is_empty() {
        Some(t("packages.createBase.output"))
    } else {
        None
    };
    (k8s_err, out_err)
}

#[component]
fn ImportModal(
    open: bool,
    on_close: EventHandler<()>,
    on_imported: EventHandler<PackageView>,
) -> Element {
    let mut source = use_signal(String::new);
    let mut validation_error = use_signal(|| None::<String>);
    let mut submit_error = use_signal(|| None::<String>);
    let mut pending = use_signal(|| false);

    let on_submit = move |_| {
        if *pending.read() {
            return;
        }
        let val = source.read().trim().to_string();
        if val.is_empty() {
            validation_error.set(Some(t("packages.import.source")));
            return;
        }
        validation_error.set(None);
        submit_error.set(None);
        pending.set(true);

        spawn(async move {
            let body = ImportPackageBody { source: val };
            let payload = match serde_json::to_value(&body) {
                Ok(v) => v,
                Err(e) => {
                    submit_error.set(Some(e.to_string()));
                    pending.set(false);
                    return;
                }
            };
            match api_fetch_json::<PackageView>(HttpMethod::Post, "/packages", &[], Some(&payload))
                .await
            {
                Ok(row) => {
                    source.set(String::new());
                    pending.set(false);
                    on_imported.call(row);
                }
                Err(err) => {
                    submit_error.set(Some(err.message));
                    pending.set(false);
                }
            }
        });
    };

    let close = move |_| {
        if !*pending.read() {
            validation_error.set(None);
            submit_error.set(None);
            on_close.call(());
        }
    };

    rsx! {
        Modal {
            open: open,
            title: t("packages.import.title"),
            on_close: close,
            footer: Some(rsx! {
                button {
                    class: "btn",
                    r#type: "button",
                    disabled: *pending.read(),
                    onclick: move |_| {
                        if !*pending.read() {
                            validation_error.set(None);
                            submit_error.set(None);
                            on_close.call(());
                        }
                    },
                    "{t(\"common.cancel\")}"
                }
                button {
                    class: "btn btn-primary",
                    r#type: "button",
                    disabled: *pending.read(),
                    "data-testid": "packages-import-confirm",
                    onclick: on_submit,
                    "{t(\"packages.import\")}"
                }
            }),
            div { class: "form", "data-testid": "packages-import-modal",
                div { class: "form-item",
                    label { class: "form-label form-required", "{t(\"packages.import.source\")}" }
                    input {
                        class: "input",
                        r#type: "text",
                        placeholder: "file:///media/usb/kurin-offline.tar.zst",
                        "data-testid": "packages-import-source",
                        value: "{source}",
                        oninput: move |ev| {
                            validation_error.set(None);
                            source.set(ev.value());
                        },
                    }
                    div { class: "form-extra", "{t(\"packages.import.sourceExtra\")}" }
                    if let Some(msg) = validation_error.read().clone() {
                        div { class: "form-error", "{msg}" }
                    }
                }
                if let Some(err) = submit_error.read().clone() {
                    div { "data-testid": "packages-import-error",
                        Alert {
                            kind: "error".to_string(),
                            message: t_vars("packages.import.failed", &[("message", &err)]),
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn PushModal(
    target: Option<PackageView>,
    on_close: EventHandler<()>,
    on_submitted: EventHandler<OperationSubmitted>,
) -> Element {
    let mut destination = use_signal(String::new);
    let mut user = use_signal(String::new);
    let mut password_env = use_signal(String::new);
    let mut dest_error = use_signal(|| None::<String>);
    let mut submit_error = use_signal(|| None::<String>);
    let mut pending = use_signal(|| false);

    let title = target
        .as_ref()
        .map(|row| t_vars("packages.push.title", &[("name", &row.name)]))
        .unwrap_or_default();
    let target_id = target.as_ref().map(|r| r.id.clone()).unwrap_or_default();

    let on_submit = move |_| {
        if *pending.read() || target_id.is_empty() {
            return;
        }
        let dest_val = destination.read().trim().to_string();
        if let Some(err) = validate_push_destination(&dest_val) {
            dest_error.set(Some(err));
            return;
        }
        dest_error.set(None);
        submit_error.set(None);
        pending.set(true);

        let body = PushBody {
            destination: dest_val,
            user: opt_trimmed(&user.read()),
            password_env: opt_trimmed(&password_env.read()),
        };
        let id = target_id.clone();

        spawn(async move {
            let encoded = percent_encode(&id);
            let path = format!("/packages/{encoded}/push");
            let payload = match serde_json::to_value(&body) {
                Ok(v) => v,
                Err(e) => {
                    submit_error.set(Some(e.to_string()));
                    pending.set(false);
                    return;
                }
            };
            match api_fetch_json::<OperationSubmitted>(HttpMethod::Post, &path, &[], Some(&payload))
                .await
            {
                Ok(receipt) => {
                    destination.set(String::new());
                    user.set(String::new());
                    password_env.set(String::new());
                    pending.set(false);
                    on_submitted.call(receipt);
                }
                Err(err) => {
                    submit_error.set(Some(err.message));
                    pending.set(false);
                }
            }
        });
    };

    let close = move |_| {
        if !*pending.read() {
            dest_error.set(None);
            submit_error.set(None);
            on_close.call(());
        }
    };

    rsx! {
        Modal {
            open: target.is_some(),
            title: title,
            on_close: close,
            footer: Some(rsx! {
                button {
                    class: "btn",
                    r#type: "button",
                    disabled: *pending.read(),
                    onclick: move |_| {
                        if !*pending.read() {
                            dest_error.set(None);
                            submit_error.set(None);
                            on_close.call(());
                        }
                    },
                    "{t(\"common.cancel\")}"
                }
                button {
                    class: "btn btn-primary",
                    r#type: "button",
                    disabled: *pending.read(),
                    "data-testid": "packages-push-confirm",
                    onclick: on_submit,
                    "{t(\"packages.push\")}"
                }
            }),
            div { class: "form", "data-testid": "packages-push-modal",
                p { class: "text-secondary", style: "margin: 0;", "{t(\"packages.push.description\")}" }
                div { class: "form-item",
                    label { class: "form-label form-required", "{t(\"packages.push.destination\")}" }
                    input {
                        class: "input",
                        r#type: "text",
                        placeholder: "oci://registry.local:5000/kurin/base",
                        "data-testid": "packages-push-destination",
                        value: "{destination}",
                        oninput: move |ev| {
                            dest_error.set(None);
                            destination.set(ev.value());
                        },
                    }
                    div { class: "form-extra", "{t(\"packages.push.destinationExtra\")}" }
                    if let Some(msg) = dest_error.read().clone() {
                        div { class: "form-error", "{msg}" }
                    }
                }
                div { class: "form-item",
                    label { class: "form-label", "{t(\"packages.push.user\")}" }
                    input {
                        class: "input",
                        r#type: "text",
                        autocomplete: "off",
                        "data-testid": "packages-push-user",
                        value: "{user}",
                        oninput: move |ev| user.set(ev.value()),
                    }
                }
                div { class: "form-item",
                    label { class: "form-label", "{t(\"packages.push.passwordEnv\")}" }
                    input {
                        class: "input",
                        r#type: "text",
                        "data-testid": "packages-push-password-env",
                        value: "{password_env}",
                        oninput: move |ev| password_env.set(ev.value()),
                    }
                    div { class: "form-extra", "{t(\"packages.push.passwordEnvExtra\")}" }
                }
                if let Some(err) = submit_error.read().clone() {
                    div { "data-testid": "packages-push-error",
                        Alert {
                            kind: "error".to_string(),
                            message: t_vars("packages.actionFailed", &[("message", &err)]),
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn CreateBaseModal(
    open: bool,
    on_close: EventHandler<()>,
    on_submitted: EventHandler<OperationSubmitted>,
) -> Element {
    let mut kubernetes = use_signal(String::new);
    let mut distribution = use_signal(|| "kubeadm".to_string());
    let mut arch = use_signal(String::new);
    let mut cni = use_signal(String::new);
    let mut output = use_signal(String::new);
    let mut k8s_error = use_signal(|| None::<String>);
    let mut output_error = use_signal(|| None::<String>);
    let mut submit_error = use_signal(|| None::<String>);
    let mut pending = use_signal(|| false);

    let on_submit = move |_| {
        if *pending.read() {
            return;
        }
        let k8s_val = kubernetes.read().clone();
        let out_val = output.read().clone();
        let (k_err, o_err) = validate_create_base(&k8s_val, &out_val);
        k8s_error.set(k_err.clone());
        output_error.set(o_err.clone());
        if k_err.is_some() || o_err.is_some() {
            return;
        }

        submit_error.set(None);
        pending.set(true);

        let body = CreateBaseBody {
            kubernetes: opt_trimmed(&k8s_val),
            distribution: opt_trimmed(&distribution.read()),
            arch: opt_trimmed(&arch.read()),
            cni: opt_trimmed(&cni.read()),
            output: out_val.trim().to_string(),
        };

        spawn(async move {
            let payload = match serde_json::to_value(&body) {
                Ok(v) => v,
                Err(e) => {
                    submit_error.set(Some(e.to_string()));
                    pending.set(false);
                    return;
                }
            };
            match api_fetch_json::<OperationSubmitted>(
                HttpMethod::Post,
                "/packages/create-base",
                &[],
                Some(&payload),
            )
            .await
            {
                Ok(receipt) => {
                    kubernetes.set(String::new());
                    distribution.set("kubeadm".to_string());
                    arch.set(String::new());
                    cni.set(String::new());
                    output.set(String::new());
                    pending.set(false);
                    on_submitted.call(receipt);
                }
                Err(err) => {
                    submit_error.set(Some(err.message));
                    pending.set(false);
                }
            }
        });
    };

    let close = move |_| {
        if !*pending.read() {
            k8s_error.set(None);
            output_error.set(None);
            submit_error.set(None);
            on_close.call(());
        }
    };

    rsx! {
        Modal {
            open: open,
            title: t("packages.createBase.title"),
            on_close: close,
            footer: Some(rsx! {
                button {
                    class: "btn",
                    r#type: "button",
                    disabled: *pending.read(),
                    onclick: move |_| {
                        if !*pending.read() {
                            k8s_error.set(None);
                            output_error.set(None);
                            submit_error.set(None);
                            on_close.call(());
                        }
                    },
                    "{t(\"common.cancel\")}"
                }
                button {
                    class: "btn btn-primary",
                    r#type: "button",
                    disabled: *pending.read(),
                    "data-testid": "packages-create-base-confirm",
                    onclick: on_submit,
                    "{t(\"packages.createBase\")}"
                }
            }),
            div { class: "form", "data-testid": "packages-create-base-modal",
                p { class: "text-secondary", style: "margin: 0;",
                    "{t(\"packages.createBase.description\")}"
                }
                div { class: "form-item",
                    label { class: "form-label", "{t(\"packages.createBase.kubernetes\")}" }
                    input {
                        class: "input",
                        r#type: "text",
                        placeholder: "1.33.1",
                        "data-testid": "packages-create-base-kubernetes",
                        value: "{kubernetes}",
                        oninput: move |ev| {
                            k8s_error.set(None);
                            kubernetes.set(ev.value());
                        },
                    }
                    if let Some(msg) = k8s_error.read().clone() {
                        div { class: "form-error", "{msg}" }
                    }
                }
                div { class: "form-item",
                    label { class: "form-label", "{t(\"packages.createBase.distribution\")}" }
                    select {
                        class: "select",
                        "data-testid": "packages-create-base-distribution",
                        value: "{distribution}",
                        onchange: move |ev| distribution.set(ev.value()),
                        option { value: "kubeadm", "kubeadm" }
                        option { value: "k3s", "k3s" }
                    }
                }
                div { class: "form-item",
                    label { class: "form-label", "{t(\"packages.createBase.arch\")}" }
                    input {
                        class: "input",
                        r#type: "text",
                        placeholder: "amd64",
                        "data-testid": "packages-create-base-arch",
                        value: "{arch}",
                        oninput: move |ev| arch.set(ev.value()),
                    }
                }
                div { class: "form-item",
                    label { class: "form-label", "{t(\"packages.createBase.cni\")}" }
                    input {
                        class: "input",
                        r#type: "text",
                        placeholder: "calico",
                        "data-testid": "packages-create-base-cni",
                        value: "{cni}",
                        oninput: move |ev| cni.set(ev.value()),
                    }
                }
                div { class: "form-item",
                    label { class: "form-label form-required", "{t(\"packages.createBase.output\")}" }
                    input {
                        class: "input",
                        r#type: "text",
                        placeholder: "oci-layout:///opt/kurin/base",
                        "data-testid": "packages-create-base-output",
                        value: "{output}",
                        oninput: move |ev| {
                            output_error.set(None);
                            output.set(ev.value());
                        },
                    }
                    div { class: "form-extra", "{t(\"packages.createBase.outputExtra\")}" }
                    if let Some(msg) = output_error.read().clone() {
                        div { class: "form-error", "{msg}" }
                    }
                }
                if let Some(err) = submit_error.read().clone() {
                    div { "data-testid": "packages-create-base-error",
                        Alert {
                            kind: "error".to_string(),
                            message: t_vars("packages.actionFailed", &[("message", &err)]),
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn PackagesPage() -> Element {
    let nav = use_navigator();
    let locale = use_locale();

    let mut packages = use_signal(Vec::<PackageView>::new);
    let mut loading = use_signal(|| true);
    let mut fetching = use_signal(|| false);
    let mut list_error = use_signal(|| None::<String>);
    let mut row_error = use_signal(|| None::<String>);
    let mut success_notice = use_signal(|| None::<String>);
    let mut refresh_tick = use_signal(|| 0u32);

    let mut import_open = use_signal(|| false);
    let mut push_target = use_signal(|| None::<PackageView>);
    let mut create_base_open = use_signal(|| false);
    let mut delete_target = use_signal(|| None::<PackageView>);

    let mut verifying_id = use_signal(|| None::<String>);
    let mut delete_pending = use_signal(|| false);
    let mut delete_error = use_signal(|| None::<String>);

    use_effect(move || {
        let _ = locale;
        set_document_title(&format!("{} · kurin", t("page.packages.title")));
    });

    use_effect(move || {
        let _ = *refresh_tick.read();
        fetching.set(true);
        list_error.set(None);

        spawn(async move {
            match api_fetch_json::<PackageList>(HttpMethod::Get, "/packages", &[], None).await {
                Ok(list) => {
                    packages.set(list.packages);
                    list_error.set(None);
                }
                Err(err) => {
                    list_error.set(Some(err.message));
                }
            }
            loading.set(false);
            fetching.set(false);
        });
    });

    let mut trigger_verify = move |id: String| {
        if verifying_id.read().is_some() {
            return;
        }
        row_error.set(None);
        success_notice.set(None);
        verifying_id.set(Some(id.clone()));
        let nav_clone = nav;

        spawn(async move {
            let encoded = percent_encode(&id);
            let path = format!("/packages/{encoded}/verify");
            match api_fetch_json::<OperationSubmitted>(HttpMethod::Post, &path, &[], None).await {
                Ok(receipt) => {
                    verifying_id.set(None);
                    nav_clone.push(Route::OperationDetailPage {
                        id: receipt.operation,
                    });
                }
                Err(err) => {
                    verifying_id.set(None);
                    row_error.set(Some(err.message));
                }
            }
        });
    };

    let confirm_delete = move |_| {
        let Some(target) = delete_target.read().clone() else {
            return;
        };
        if *delete_pending.read() {
            return;
        }
        delete_pending.set(true);
        delete_error.set(None);

        spawn(async move {
            let encoded = percent_encode(&target.id);
            let path = format!("/packages/{encoded}");
            match api_fetch_empty(HttpMethod::Delete, &path, &[], None).await {
                Ok(()) => {
                    delete_pending.set(false);
                    delete_target.set(None);
                    let next = *refresh_tick.read() + 1;
                    refresh_tick.set(next);
                }
                Err(err) => {
                    delete_pending.set(false);
                    delete_error.set(Some(err.message));
                }
            }
        });
    };

    let current_rows = packages.read().clone();
    let current_delete = delete_target.read().clone();
    let delete_title = current_delete
        .as_ref()
        .map(|row| t_vars("packages.delete.title", &[("name", &row.name)]))
        .unwrap_or_default();

    rsx! {
        div { class: "flex-col gap-md",
            div { class: "page-header", style: "margin-bottom: 0;",
                div {
                    h2 { class: "page-title", "{t(\"page.packages.title\")}" }
                    div { class: "flex flex-wrap items-center gap-sm mt-sm",
                        span { class: "text-muted", "{t(\"page.packages.description\")}" }
                        button {
                            class: "btn btn-sm",
                            r#type: "button",
                            disabled: *fetching.read(),
                            "data-testid": "packages-refresh",
                            onclick: move |_| {
                                let next = *refresh_tick.read() + 1;
                                refresh_tick.set(next);
                            },
                            "{t(\"packages.refresh\")}"
                        }
                    }
                }
            }

            if let Some(msg) = success_notice.read().clone() {
                Alert { kind: "success".to_string(), message: msg }
            }

            if let Some(err) = list_error.read().clone() {
                div { class: "alert alert-error", role: "alert",
                    div { class: "alert-body flex flex-between items-center gap-sm",
                        div { class: "alert-message",
                            "{t_vars(\"packages.actionFailed\", &[(\"message\", &err)])}"
                        }
                        button {
                            class: "btn btn-sm",
                            r#type: "button",
                            onclick: move |_| {
                                let next = *refresh_tick.read() + 1;
                                refresh_tick.set(next);
                            },
                            "{t(\"common.retry\")}"
                        }
                    }
                }
            }

            if let Some(err) = row_error.read().clone() {
                div { "data-testid": "packages-row-error",
                    Alert {
                        kind: "error".to_string(),
                        message: t_vars("packages.actionFailed", &[("message", &err)]),
                    }
                }
            }

            div { class: "card card-sm",
                div { class: "card-body flex flex-wrap gap-sm",
                    button {
                        class: "btn btn-primary",
                        r#type: "button",
                        "data-testid": "packages-import",
                        onclick: move |_| {
                            success_notice.set(None);
                            import_open.set(true);
                        },
                        "{t(\"packages.import\")}"
                    }
                    button {
                        class: "btn",
                        r#type: "button",
                        "data-testid": "packages-create-base",
                        onclick: move |_| {
                            success_notice.set(None);
                            create_base_open.set(true);
                        },
                        "{t(\"packages.createBase\")}"
                    }
                }
                div { class: "table-wrap", "data-testid": "packages-table",
                    if *loading.read() {
                        div { class: "card-body",
                            Skeleton { rows: 4 }
                        }
                    } else if current_rows.is_empty() {
                        EmptyState { title: t("packages.empty") }
                    } else {
                        table { class: "table table-sm",
                            thead {
                                tr {
                                    th { "{t(\"packages.column.name\")}" }
                                    th { "{t(\"packages.column.kind\")}" }
                                    th { "{t(\"packages.column.version\")}" }
                                    th { "{t(\"packages.column.distribution\")}" }
                                    th { "{t(\"packages.column.arch\")}" }
                                    th { "{t(\"packages.column.size\")}" }
                                    th { "{t(\"packages.column.origin\")}" }
                                    th { "{t(\"packages.column.signatures\")}" }
                                    th { "{t(\"packages.column.sbom\")}" }
                                    th { "{t(\"packages.column.verifiedAt\")}" }
                                    th { "{t(\"packages.column.actions\")}" }
                                }
                            }
                            tbody {
                                for row in current_rows {
                                    {
                                        let id_verify = row.id.clone();
                                        let is_verifying = verifying_id.read().as_deref() == Some(row.id.as_str());
                                        let row_for_push = row.clone();
                                        let row_for_delete = row.clone();
                                        let size_text = format_bytes(u64::try_from(row.size).unwrap_or(0));
                                        let origin_text = origin_label(&row.origin);
                                        let sbom_text = if row.sbom.is_some() {
                                            t("packages.sbom.yes")
                                        } else {
                                            t("packages.sbom.none")
                                        };
                                        let verified_text = format_absolute(&row.verified_at);
                                        rsx! {
                                            tr { key: "{row.id}",
                                                td { code { "{row.name}" } }
                                                td { Tag { "{row.kind}" } }
                                                td { "{row.version}" }
                                                td { "{row.distribution}" }
                                                td {
                                                    if row.arch.is_empty() {
                                                        "—"
                                                    } else {
                                                        div { class: "flex flex-wrap gap-xs",
                                                            for arch in row.arch.iter() {
                                                                Tag { key: "{arch}", "{arch}" }
                                                            }
                                                        }
                                                    }
                                                }
                                                td { "{size_text}" }
                                                td { "{origin_text}" }
                                                td { "{row.signatures}" }
                                                td { "{sbom_text}" }
                                                td { title: "{verified_text}", "{verified_text}" }
                                                td {
                                                    div { class: "flex flex-wrap gap-xs",
                                                        button {
                                                            class: "btn btn-sm",
                                                            r#type: "button",
                                                            disabled: is_verifying,
                                                            "data-testid": "packages-verify-{row.id}",
                                                            onclick: move |_| trigger_verify(id_verify.clone()),
                                                            "{t(\"packages.verify\")}"
                                                        }
                                                        button {
                                                            class: "btn btn-sm",
                                                            r#type: "button",
                                                            "data-testid": "packages-push-{row.id}",
                                                            onclick: move |_| push_target.set(Some(row_for_push.clone())),
                                                            "{t(\"packages.push\")}"
                                                        }
                                                        button {
                                                            class: "btn btn-danger-outline btn-sm",
                                                            r#type: "button",
                                                            "data-testid": "packages-delete-{row.id}",
                                                            onclick: move |_| {
                                                                delete_error.set(None);
                                                                delete_target.set(Some(row_for_delete.clone()));
                                                            },
                                                            "{t(\"packages.delete\")}"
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

            ImportModal {
                open: *import_open.read(),
                on_close: move |_| import_open.set(false),
                on_imported: move |row: PackageView| {
                    import_open.set(false);
                    success_notice.set(Some(t_vars("packages.imported", &[("name", &row.name)])));
                    let next = *refresh_tick.read() + 1;
                    refresh_tick.set(next);
                },
            }

            PushModal {
                target: push_target.read().clone(),
                on_close: move |_| push_target.set(None),
                on_submitted: move |receipt: OperationSubmitted| {
                    push_target.set(None);
                    nav.push(Route::OperationDetailPage {
                        id: receipt.operation,
                    });
                },
            }

            CreateBaseModal {
                open: *create_base_open.read(),
                on_close: move |_| create_base_open.set(false),
                on_submitted: move |receipt: OperationSubmitted| {
                    create_base_open.set(false);
                    nav.push(Route::OperationDetailPage {
                        id: receipt.operation,
                    });
                },
            }

            Modal {
                open: current_delete.is_some(),
                title: delete_title,
                on_close: move |_| {
                    if !*delete_pending.read() {
                        delete_error.set(None);
                        delete_target.set(None);
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: *delete_pending.read(),
                        onclick: move |_| {
                            delete_error.set(None);
                            delete_target.set(None);
                        },
                        "{t(\"common.cancel\")}"
                    }
                    button {
                        class: "btn btn-danger",
                        r#type: "button",
                        disabled: *delete_pending.read(),
                        "data-testid": "packages-delete-confirm",
                        onclick: confirm_delete,
                        "{t(\"packages.delete\")}"
                    }
                }),
                if let Some(target) = current_delete {
                    div {
                        class: "flex-col gap-md",
                        "data-testid": "packages-delete-modal",
                        p { style: "margin: 0;", "{t(\"packages.delete.content\")}" }
                        p { style: "margin: 0;", code { "{target.source}" } }
                        if let Some(err) = delete_error.read().clone() {
                            Alert {
                                kind: "error".to_string(),
                                message: t_vars("packages.actionFailed", &[("message", &err)]),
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

    #[test]
    fn push_destination_requires_oci_prefix() {
        assert!(validate_push_destination("").is_some());
        assert!(validate_push_destination("https://registry.local/pkg").is_some());
        assert!(validate_push_destination("oci://registry.local:5000/kurin/base").is_none());
    }

    #[test]
    fn create_base_validates_optional_semver_and_required_output() {
        assert_eq!(
            validate_create_base("", "file:///tmp/out.tar.zst"),
            (None, None)
        );
        assert_eq!(
            validate_create_base("1.33.1", "oci-layout:///opt/kurin/base"),
            (None, None)
        );
        assert!(validate_create_base("bad-ver", "file:///tmp/out.tar.zst")
            .0
            .is_some());
        assert!(validate_create_base("", "   ").1.is_some());
    }

    #[test]
    fn opt_trimmed_maps_blank_to_none() {
        assert_eq!(opt_trimmed(""), None);
        assert_eq!(opt_trimmed("   "), None);
        assert_eq!(opt_trimmed("  alice "), Some("alice".to_string()));
    }
}
