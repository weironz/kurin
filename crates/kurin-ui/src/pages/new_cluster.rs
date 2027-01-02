use std::collections::BTreeSet;

use dioxus::prelude::*;
use kurin_api::{
    CatalogAddon, CatalogResponse, Diagnostic, MetaResponse, OperationView, PackageList,
    PackageView, RenderedConfig, SubmitBody, ValidResponse, ValidateBody,
};
use serde_json::json;

use crate::components::primitives::{Alert, Steps};
use crate::i18n::{t, t_vars, use_locale};
use crate::platform::{api_fetch_json, percent_encode, set_document_title, sleep_ms, HttpMethod};
use crate::router::Route;
use crate::wizard::dto::{build_render_body, parse_diagnostics};
use crate::wizard::model::{
    addon_closure, empty_form, index_capabilities, step_blocked, WizardForm, WizardStep, STEPS,
};
use crate::wizard::steps::{
    ensure_cluster_registered, AuthStep, BasicStep, ComponentsStep, ConfirmStep, NetworkStep,
    NodesStep, OfflineStep, ReviewState, ReviewStep, TemplateStep,
};

#[derive(Clone, Debug, PartialEq)]
struct StepValidation {
    toml: String,
    valid: bool,
    diagnostics: Vec<Diagnostic>,
}

#[component]
pub fn NewClusterPage() -> Element {
    let locale = use_locale();
    let nav = use_navigator();

    let mut step = use_signal(|| 0usize);
    let mut form: Signal<WizardForm> = use_signal(empty_form);
    let mut validation = use_signal(|| None::<StepValidation>);
    let mut validating = use_signal(|| false);
    let mut toml_text = use_signal(String::new);
    let mut submitting = use_signal(|| false);
    let mut submit_error = use_signal(|| None::<String>);
    let review: Signal<ReviewState> = use_signal(ReviewState::default);

    let mut meta: Signal<Option<MetaResponse>> = use_signal(|| None);
    let mut catalog: Signal<Vec<CatalogAddon>> = use_signal(Vec::new);
    let mut packages: Signal<Vec<PackageView>> = use_signal(Vec::new);

    let mut render_seq: CopyValue<u64> = use_hook(|| CopyValue::new(0));

    use_effect(move || {
        let _ = locale;
        set_document_title(&format!("{} · kurin", t("page.clusters.newTitle")));
    });

    // Load meta, addon catalog, and offline package inventory once on mount.
    use_hook(move || {
        spawn(async move {
            if let Ok(m) =
                api_fetch_json::<MetaResponse>(HttpMethod::Get, "/api/v1/meta", &[], None).await
            {
                meta.set(Some(m));
            }
        });
        spawn(async move {
            if let Ok(resp) = api_fetch_json::<CatalogResponse>(
                HttpMethod::Get,
                "/api/v1/addons/catalog",
                &[],
                None,
            )
            .await
            {
                catalog.set(resp.addons);
            }
        });
        spawn(async move {
            if let Ok(list) =
                api_fetch_json::<PackageList>(HttpMethod::Get, "/api/v1/packages", &[], None).await
            {
                packages.set(list.packages);
            }
        });
    });

    // Debounced 350ms server-side render -> validate loop on every form/catalog/package change.
    use_effect(move || {
        let current_form = form.read().clone();
        let current_catalog = catalog.read().clone();
        let current_packages = packages.read().clone();
        if current_form.template.is_none()
            && current_form.name.trim().is_empty()
            && current_form.nodes.is_empty()
        {
            let seq = *render_seq.peek() + 1;
            render_seq.set(seq);
            validation.set(None);
            validating.set(false);
            return;
        }
        let selected_pkg = current_form
            .package_id
            .as_deref()
            .and_then(|id| current_packages.iter().find(|p| p.id == id));
        let dto = build_render_body(&current_form, &current_catalog, selected_pkg);

        let seq = *render_seq.peek() + 1;
        render_seq.set(seq);

        spawn(async move {
            sleep_ms(350).await;
            if *render_seq.peek() != seq {
                return;
            }
            validating.set(true);
            let render_payload = match serde_json::to_value(&dto) {
                Ok(v) => v,
                Err(_) => {
                    if *render_seq.peek() == seq {
                        validation.set(None);
                        validating.set(false);
                    }
                    return;
                }
            };
            let rendered = api_fetch_json::<RenderedConfig>(
                HttpMethod::Post,
                "/api/v1/configs/render",
                &[],
                Some(&render_payload),
            )
            .await;

            if *render_seq.peek() != seq {
                return;
            }
            let Ok(rendered) = rendered else {
                validation.set(None);
                validating.set(false);
                return;
            };

            let validate_payload = match serde_json::to_value(ValidateBody {
                toml: rendered.toml.clone(),
            }) {
                Ok(v) => v,
                Err(_) => {
                    validation.set(None);
                    validating.set(false);
                    return;
                }
            };
            let validated = api_fetch_json::<ValidResponse>(
                HttpMethod::Post,
                "/api/v1/configs/validate",
                &[],
                Some(&validate_payload),
            )
            .await;

            if *render_seq.peek() != seq {
                return;
            }
            match validated {
                Ok(_) => {
                    validation.set(Some(StepValidation {
                        toml: rendered.toml,
                        valid: true,
                        diagnostics: Vec::new(),
                    }));
                }
                Err(err) if err.status == 422 => {
                    let diagnostics = parse_diagnostics(&err.diagnostics_json, &err.message);
                    validation.set(Some(StepValidation {
                        toml: rendered.toml,
                        valid: false,
                        diagnostics,
                    }));
                }
                Err(_) => {
                    validation.set(None);
                }
            }
            validating.set(false);
        });
    });

    let current_step_idx = *step.read();
    let current_step = STEPS[current_step_idx.min(STEPS.len() - 1)];
    let form_snap = form.read().clone();
    let catalog_snap = catalog.read().clone();
    let packages_snap = packages.read().clone();
    let meta_snap = meta.read().clone();
    let validation_snap = validation.read().clone();
    let review_snap = review.read().clone();

    let capabilities = index_capabilities(
        meta_snap
            .as_ref()
            .map(MetaResponse::parsed_capabilities)
            .unwrap_or_default(),
    );
    let selected_package = form_snap
        .package_id
        .as_deref()
        .and_then(|id| packages_snap.iter().find(|p| p.id == id));
    let offline_selected = form_snap.package_mode != "online";

    let blocked_reason = step_blocked(current_step, &form_snap);
    let precheck_failed = review_snap
        .precheck
        .as_ref()
        .map(|p| p.failed > 0)
        .unwrap_or(false)
        || review_snap.precheck_error.is_some();
    let warnings_unacked = review_snap
        .precheck
        .as_ref()
        .map(|p| p.warned > 0)
        .unwrap_or(false)
        && !review_snap.acknowledged;
    let create_blocked = precheck_failed || warnings_unacked;
    let review_ready = review_snap.precheck.is_some();

    let current_toml = validation_snap
        .as_ref()
        .map(|v| v.toml.clone())
        .unwrap_or_default();

    let explicit_addons: Vec<String> = form_snap.addons.keys().cloned().collect();
    let mut all_addons: BTreeSet<String> = addon_closure(&catalog_snap, &explicit_addons);
    all_addons.extend(explicit_addons);
    let addon_names: Vec<String> = all_addons.into_iter().collect();

    let package_label = if form_snap.package_mode == "online" {
        t("wizard.offline.mode.online")
    } else if let Some(pkg) = selected_package {
        format!("{} {} ({})", pkg.name, pkg.version, pkg.source)
    } else {
        form_snap.package_uri.clone()
    };

    let at_review = current_step == WizardStep::Review;
    let at_confirm = current_step == WizardStep::Confirm;
    let step_labels: Vec<String> = STEPS.iter().map(|s| t(s.title_key())).collect();

    let submit_create = move |_| {
        if *submitting.read() {
            return;
        }
        let cluster_name = form.read().name.clone();
        let toml = if form.read().toml_mode {
            toml_text.read().clone()
        } else {
            validation
                .read()
                .as_ref()
                .map(|v| v.toml.clone())
                .unwrap_or_default()
        };
        submitting.set(true);
        submit_error.set(None);
        spawn(async move {
            let result: Result<String, String> = async {
                ensure_cluster_registered(&cluster_name, &toml)
                    .await
                    .map_err(|e| e.message)?;
                let body = serde_json::to_value(SubmitBody {
                    kind: "create".to_string(),
                    params: json!({}),
                    confirm: None,
                    ssh: None,
                })
                .map_err(|e| e.to_string())?;
                let encoded = percent_encode(&cluster_name);
                let path = format!("/api/v1/clusters/{encoded}/operations");
                let submitted: OperationView =
                    api_fetch_json(HttpMethod::Post, &path, &[], Some(&body))
                        .await
                        .map_err(|e| e.message)?;
                Ok(submitted.id)
            }
            .await;

            submitting.set(false);
            match result {
                Ok(op_id) => {
                    nav.push(Route::OperationDetailPage { id: op_id });
                }
                Err(msg) => {
                    submit_error.set(Some(t_vars(
                        "wizard.confirm.submitFailed",
                        &[("message", msg.as_str())],
                    )));
                }
            }
        });
    };

    let toml_for_enter = current_toml.clone();

    rsx! {
        div { class: "flex-col gap-md",
            div { class: "page-header", style: "margin-bottom: 0;",
                div {
                    h2 { class: "page-title", "{t(\"page.clusters.newTitle\")}" }
                    p { class: "page-description", "{t(\"wizard.description\")}" }
                }
            }

            div { class: "card",
                div { class: "card-body",
                    Steps {
                        labels: step_labels,
                        current: current_step_idx,
                        on_select: Some(EventHandler::new(move |idx: usize| {
                            if idx < *step.read() {
                                step.set(idx);
                            }
                        })),
                    }
                }
            }

            match current_step {
                WizardStep::Template => rsx! { TemplateStep { form: form } },
                WizardStep::Basic => rsx! {
                    BasicStep {
                        form: form,
                        meta: meta_snap,
                        capabilities: capabilities,
                    }
                },
                WizardStep::Nodes => rsx! { NodesStep { form: form } },
                WizardStep::Auth => rsx! { AuthStep { form: form } },
                WizardStep::Network => rsx! {
                    NetworkStep {
                        form: form,
                        capabilities: capabilities,
                        offline_selected: offline_selected,
                    }
                },
                WizardStep::Components => rsx! {
                    ComponentsStep {
                        form: form,
                        capabilities: capabilities,
                        catalog: catalog_snap,
                        offline_selected: offline_selected,
                    }
                },
                WizardStep::Offline => rsx! {
                    OfflineStep {
                        form: form,
                        packages: packages_snap,
                    }
                },
                WizardStep::Review => rsx! {
                    ReviewStep {
                        form: form,
                        toml: current_toml,
                        state: review,
                    }
                },
                WizardStep::Confirm => rsx! {
                    ConfirmStep {
                        form: form_snap.clone(),
                        toml: current_toml,
                        toml_mode: form_snap.toml_mode,
                        toml_text: toml_text.read().clone(),
                        on_enter_toml_mode: move |_| {
                            toml_text.set(toml_for_enter.clone());
                            form.write().toml_mode = true;
                        },
                        on_toml_change: move |next: String| toml_text.set(next),
                        addon_names: addon_names,
                        package_label: package_label,
                    }
                },
            }

            div { class: "card card-sm",
                div { class: "card-body",
                    if *validating.read() {
                        span { class: "text-muted", "{t(\"wizard.rendering\")}" }
                    } else if let Some(val) = validation_snap.as_ref() {
                        if val.valid {
                            Alert { kind: "success".to_string(), message: t("wizard.valid") }
                        } else {
                            {
                                let n_s = val.diagnostics.len().to_string();
                                let msg = t_vars("wizard.validationErrors", &[("n", n_s.as_str())]);
                                rsx! {
                                    div { class: "alert alert-error", role: "alert",
                                        div { class: "alert-body",
                                            div { class: "alert-message", "{msg}" }
                                            ul { style: "margin: 6px 0 0; padding-left: 18px;",
                                                for (idx, diag) in val.diagnostics.iter().enumerate() {
                                                    li { key: "{idx}",
                                                        span { class: "text-danger", "{diag.message}" }
                                                        if let Some(help) = &diag.help {
                                                            span { class: "text-secondary", " — {help}" }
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

            div { class: "wizard-footer",
                button {
                    class: "btn",
                    r#type: "button",
                    disabled: current_step_idx == 0,
                    onclick: move |_| {
                        let cur = *step.read();
                        if cur > 0 {
                            step.set(cur - 1);
                        }
                    },
                    "{t(\"wizard.prev\")}"
                }
                if at_confirm {
                    button {
                        class: "btn btn-primary",
                        r#type: "button",
                        disabled: *submitting.read()
                            || create_blocked
                            || !review_ready
                            || !validation_snap.as_ref().map(|v| v.valid).unwrap_or(false),
                        "data-testid": "wizard-create",
                        onclick: submit_create,
                        if *submitting.read() {
                            "{t(\"wizard.confirm.submitting\")}"
                        } else {
                            "{t(\"wizard.create\")}"
                        }
                    }
                } else {
                    {
                        let next_disabled = blocked_reason.is_some()
                            || (at_review && (create_blocked || !review_ready));
                        let title_attr = blocked_reason.map(t).unwrap_or_default();
                        rsx! {
                            button {
                                class: "btn btn-primary",
                                r#type: "button",
                                disabled: next_disabled,
                                title: "{title_attr}",
                                "data-testid": "wizard-next",
                                onclick: move |_| {
                                    let cur = *step.read();
                                    if cur + 1 < STEPS.len() {
                                        step.set(cur + 1);
                                    }
                                },
                                if at_review {
                                    "{t(\"wizard.create\")}"
                                } else {
                                    "{t(\"wizard.next\")}"
                                }
                            }
                        }
                    }
                }
            }

            if at_review && !review_ready {
                Alert { kind: "info".to_string(), message: t("wizard.review.precheckRun") }
            }
            if let Some(err) = submit_error.read().clone() {
                Alert { kind: "error".to_string(), message: err }
            }
        }
    }
}
