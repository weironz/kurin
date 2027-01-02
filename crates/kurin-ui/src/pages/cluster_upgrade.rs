use dioxus::prelude::*;
use kurin_api::{OperationView, SubmitBody};
use serde_json::json;

use crate::components::ephemeral_ssh::{EphemeralSshDraft, EphemeralSshFields};
use crate::components::primitives::{Alert, Modal};
use crate::i18n::{t, t_vars, use_locale};
use crate::platform::{api_fetch_json, percent_encode, HttpMethod};
use crate::router::Route;
use crate::utils::semver::is_valid_semver;

/// Validated upgrade dialog input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedUpgradeInput {
    pub target: String,
    pub batch: u64,
}

/// Validation failure keys for [`validate_upgrade_input`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpgradeValidationErrors {
    pub target: Option<&'static str>,
    pub batch: Option<&'static str>,
}

/// Validate upgrade target version (semver) and batch size (integer >= 1).
pub fn validate_upgrade_input(
    target: &str,
    batch_raw: &str,
) -> Result<ValidatedUpgradeInput, UpgradeValidationErrors> {
    let trimmed_target = target.trim();
    let target_err = if trimmed_target.is_empty() {
        Some("upgrade.targetRequired")
    } else if !is_valid_semver(trimmed_target) {
        Some("upgrade.targetInvalid")
    } else {
        None
    };

    let parsed_batch = batch_raw.trim().parse::<u64>().ok().filter(|n| *n >= 1);
    let batch_err = if parsed_batch.is_none() {
        Some("upgrade.batchInvalid")
    } else {
        None
    };

    match (target_err, batch_err, parsed_batch) {
        (None, None, Some(batch)) => Ok(ValidatedUpgradeInput {
            target: trimmed_target.to_string(),
            batch,
        }),
        _ => Err(UpgradeValidationErrors {
            target: target_err,
            batch: batch_err,
        }),
    }
}

#[component]
pub fn ClusterUpgradeDialog(
    cluster: String,
    current_version: String,
    has_ssh: bool,
    open: bool,
    busy: bool,
    on_close: EventHandler<()>,
) -> Element {
    let _locale = use_locale();
    let nav = use_navigator();

    let mut target = use_signal(String::new);
    let mut batch = use_signal(|| "1".to_string());
    let mut force_drain_failure = use_signal(|| false);
    let mut ssh_draft = use_signal(EphemeralSshDraft::default);
    let mut target_error = use_signal(|| None::<&'static str>);
    let mut batch_error = use_signal(|| None::<&'static str>);
    let mut submit_error = use_signal(|| None::<String>);
    let mut submitting = use_signal(|| false);
    let mut was_open = use_signal(|| false);

    use_effect(use_reactive!(|open| {
        let prev = *was_open.peek();
        if open && !prev {
            target.set(String::new());
            batch.set("1".to_string());
            force_drain_failure.set(false);
            ssh_draft.set(EphemeralSshDraft::default());
            target_error.set(None);
            batch_error.set(None);
            submit_error.set(None);
        }
        if prev != open {
            was_open.set(open);
        }
    }));

    let trigger_submit = move |cluster_name: String, dry_run: bool| {
        if busy || *submitting.read() {
            return;
        }
        let target_val = target.read().clone();
        let batch_val = batch.read().clone();
        let validated = match validate_upgrade_input(&target_val, &batch_val) {
            Ok(v) => {
                target_error.set(None);
                batch_error.set(None);
                v
            }
            Err(errs) => {
                target_error.set(errs.target);
                batch_error.set(errs.batch);
                return;
            }
        };

        let ssh = if !has_ssh && !dry_run {
            match ssh_draft.read().to_body() {
                Ok(body) => Some(body),
                Err(key) => {
                    submit_error.set(Some(t(key)));
                    return;
                }
            }
        } else {
            None
        };

        let force_drain = *force_drain_failure.read();
        submitting.set(true);
        submit_error.set(None);
        spawn(async move {
            let path = format!("/clusters/{}/operations", percent_encode(&cluster_name));
            let body = serde_json::to_value(SubmitBody {
                kind: "upgrade".to_string(),
                params: json!({
                    "target": validated.target,
                    "batch": validated.batch,
                    "dry_run": dry_run,
                    "force_drain_failure": force_drain,
                }),
                confirm: None,
                ssh,
            })
            .unwrap_or_else(|_| json!({}));
            match api_fetch_json::<OperationView>(HttpMethod::Post, &path, &[], Some(&body)).await {
                Ok(op) => {
                    on_close.call(());
                    nav.push(Route::OperationDetailPage { id: op.id });
                }
                Err(err) => {
                    submit_error.set(Some(err.message));
                }
            }
            submitting.set(false);
        });
    };
    let mut submit_preview = trigger_submit;
    let mut submit_execute = trigger_submit;
    let cluster_for_preview = cluster.clone();
    let cluster_for_execute = cluster.clone();

    let target_err = *target_error.read();
    let batch_err = *batch_error.read();
    let api_err = submit_error.read().clone();
    let is_submitting = *submitting.read();
    let disabled = busy || is_submitting;

    rsx! {
        Modal {
            open,
            title: t_vars("upgrade.title", &[("cluster", &cluster)]),
            on_close,
            div { class: "form", "data-testid": "cluster-upgrade-modal",
                div { class: "form-item",
                    span { class: "form-label", "{t(\"upgrade.currentVersion\")}" }
                    span { "data-testid": "cluster-upgrade-current", "{current_version}" }
                }

                div { class: "form-item",
                    label { class: "form-label form-required", r#for: "upgrade-target", "{t(\"upgrade.target\")}" }
                    input {
                        id: "upgrade-target",
                        class: "input",
                        r#type: "text",
                        disabled,
                        placeholder: "{t(\"upgrade.targetPlaceholder\")}",
                        "data-testid": "cluster-upgrade-target",
                        value: "{target.read()}",
                        oninput: move |ev| {
                            target.set(ev.value());
                            target_error.set(None);
                        },
                    }
                    if let Some(key) = target_err {
                        span { class: "form-error", "{t(key)}" }
                    }
                }

                div { class: "form-item",
                    label { class: "form-label form-required", r#for: "upgrade-batch", "{t(\"upgrade.batch\")}" }
                    input {
                        id: "upgrade-batch",
                        class: "input",
                        r#type: "number",
                        step: "1",
                        disabled,
                        "data-testid": "cluster-upgrade-batch",
                        value: "{batch.read()}",
                        oninput: move |ev| {
                            batch.set(ev.value());
                            batch_error.set(None);
                        },
                    }
                    span { class: "form-extra", "{t(\"upgrade.batchExtra\")}" }
                    if let Some(key) = batch_err {
                        span { class: "form-error", "{t(key)}" }
                    }
                }

                div { class: "form-item",
                    label { class: "checkbox",
                        input {
                            r#type: "checkbox",
                            disabled,
                            checked: *force_drain_failure.read(),
                            "data-testid": "cluster-upgrade-force-drain",
                            onchange: move |ev| force_drain_failure.set(ev.checked()),
                        }
                        span { "{t(\"upgrade.forceDrainFailure\")}" }
                    }
                    span { class: "form-extra", "{t(\"upgrade.forceDrainFailureExtra\")}" }
                }

                if !has_ssh {
                    EphemeralSshFields { draft: ssh_draft, disabled }
                }

                if let Some(msg) = api_err {
                    div { "data-testid": "cluster-upgrade-error",
                        Alert {
                            kind: "error".to_string(),
                            message: t_vars("upgrade.actionFailed", &[("message", &msg)]),
                        }
                    }
                }

                div { class: "flex items-center gap-sm justify-end",
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled,
                        "data-testid": "cluster-upgrade-preview",
                        onclick: move |_| submit_preview(cluster_for_preview.clone(), true),
                        "{t(\"upgrade.preview\")}"
                    }
                    button {
                        class: "btn btn-danger",
                        r#type: "button",
                        disabled,
                        "data-testid": "cluster-upgrade-execute",
                        onclick: move |_| submit_execute(cluster_for_execute.clone(), false),
                        "{t(\"upgrade.execute\")}"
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
    fn upgrade_input_validation_cases() {
        assert_eq!(
            validate_upgrade_input("1.34.0", "2"),
            Ok(ValidatedUpgradeInput {
                target: "1.34.0".to_string(),
                batch: 2,
            })
        );
        assert_eq!(
            validate_upgrade_input(" v1.34.1 ", "1"),
            Ok(ValidatedUpgradeInput {
                target: "v1.34.1".to_string(),
                batch: 1,
            })
        );

        let empty_target = validate_upgrade_input("   ", "1").unwrap_err();
        assert_eq!(empty_target.target, Some("upgrade.targetRequired"));
        assert_eq!(empty_target.batch, None);

        let bad_target = validate_upgrade_input("1.34", "0").unwrap_err();
        assert_eq!(bad_target.target, Some("upgrade.targetInvalid"));
        assert_eq!(bad_target.batch, Some("upgrade.batchInvalid"));

        assert_eq!(
            validate_upgrade_input("1.34.0", "-1").unwrap_err().batch,
            Some("upgrade.batchInvalid")
        );
        assert_eq!(
            validate_upgrade_input("1.34.0", "1.5").unwrap_err().batch,
            Some("upgrade.batchInvalid")
        );
        assert_eq!(
            validate_upgrade_input("1.34.0", "abc").unwrap_err().batch,
            Some("upgrade.batchInvalid")
        );
    }
}
