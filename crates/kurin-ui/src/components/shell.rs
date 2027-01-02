use dioxus::prelude::*;

use serde_json::json;

use crate::app::SessionContext;
use crate::components::primitives::{Alert, Modal};
use crate::i18n::{set_locale, t, use_locale, Locale};
use crate::platform::{api_fetch_empty, api_fetch_json, HttpMethod};
use crate::router::Route;

fn nav_active(current: &Route, section: &str) -> bool {
    match section {
        "clusters" => matches!(
            current,
            Route::ClustersPage {}
                | Route::NewClusterPage {}
                | Route::ClusterDetailPage { .. }
                | Route::AddonsPage { .. }
        ),
        "operations" => matches!(
            current,
            Route::OperationsPage {} | Route::OperationDetailPage { .. }
        ),
        "packages" => matches!(current, Route::PackagesPage {}),
        "about" => matches!(current, Route::AboutPage {}),
        _ => false,
    }
}

#[component]
pub fn AppShell() -> Element {
    let locale = use_locale();
    let route = use_route::<Route>();
    let mut session = use_context::<SessionContext>();
    let mut logging_out = use_signal(|| false);
    let mut password_modal_open = use_signal(|| false);

    let session_snapshot = session.info.read().clone();
    let current_username = session_snapshot
        .as_ref()
        .and_then(|v| v.get("username"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let password_configured = session_snapshot
        .as_ref()
        .and_then(|v| v.get("passwordConfigured"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let auth_method = session_snapshot
        .as_ref()
        .and_then(|v| v.get("authMethod"))
        .and_then(|v| v.as_str())
        .unwrap_or("token")
        .to_string();
    let password_btn_label = if password_configured {
        t("auth.changePassword")
    } else {
        t("auth.setPassword")
    };

    let on_locale_change = move |ev: FormEvent| {
        if let Some(next) = Locale::from_str(&ev.value()) {
            set_locale(next);
        }
    };

    let on_logout = move |_| {
        if *logging_out.read() {
            return;
        }
        logging_out.set(true);
        spawn(async move {
            let _ = api_fetch_empty(HttpMethod::Delete, "/api/v1/session", &[], None).await;
            session.info.set(None);
            logging_out.set(false);
        });
    };

    let clusters_cls = if nav_active(&route, "clusters") {
        "app-nav-link active"
    } else {
        "app-nav-link"
    };
    let ops_cls = if nav_active(&route, "operations") {
        "app-nav-link active"
    } else {
        "app-nav-link"
    };
    let pkgs_cls = if nav_active(&route, "packages") {
        "app-nav-link active"
    } else {
        "app-nav-link"
    };
    let about_cls = if nav_active(&route, "about") {
        "app-nav-link active"
    } else {
        "app-nav-link"
    };

    rsx! {
        div { class: "app-shell",
            header { class: "app-header",
                h1 { class: "app-header-title", "{t(\"app.title\")}" }
                div { class: "app-header-actions",
                    if let Some(user) = &current_username {
                        span { class: "app-header-user", "{user}" }
                    }
                    select {
                        class: "locale-select",
                        aria_label: "{t(\"app.language\")}",
                        "data-testid": "locale-switch",
                        value: "{locale.as_str()}",
                        onchange: on_locale_change,
                        option { value: "zh-CN", selected: locale == Locale::ZhCn, "中文" }
                        option { value: "en", selected: locale == Locale::En, "English" }
                    }
                    button {
                        class: "btn btn-text",
                        r#type: "button",
                        onclick: move |_| password_modal_open.set(true),
                        "{password_btn_label}"
                    }
                    button {
                        class: "btn btn-text",
                        r#type: "button",
                        disabled: *logging_out.read(),
                        onclick: on_logout,
                        "{t(\"common.logout\")}"
                    }
                }
            }
            div { class: "app-body",
                aside { class: "app-sider",
                    nav { class: "app-nav",
                        Link {
                            class: "{clusters_cls}",
                            to: Route::ClustersPage {},
                            "{t(\"nav.clusters\")}"
                        }
                        Link {
                            class: "{ops_cls}",
                            to: Route::OperationsPage {},
                            "{t(\"nav.operations\")}"
                        }
                        Link {
                            class: "{pkgs_cls}",
                            to: Route::PackagesPage {},
                            "{t(\"nav.packages\")}"
                        }
                        Link {
                            class: "{about_cls}",
                            to: Route::AboutPage {},
                            "{t(\"nav.about\")}"
                        }
                    }
                }
                main { class: "app-content",
                    Outlet::<Route> {}
                }
            }
            PasswordModal {
                open: *password_modal_open.read(),
                initial_username: current_username.unwrap_or_else(|| "admin".to_string()),
                password_configured,
                auth_method,
                on_close: move |_| password_modal_open.set(false),
                on_updated: move |next_session| {
                    session.info.set(Some(next_session));
                },
            }
        }
    }
}

#[component]
fn PasswordModal(
    open: bool,
    initial_username: String,
    password_configured: bool,
    auth_method: String,
    on_close: EventHandler<()>,
    on_updated: EventHandler<serde_json::Value>,
) -> Element {
    let _locale = use_locale();
    let mut username = use_signal(|| initial_username.clone());
    let mut current_password = use_signal(String::new);
    let mut new_password = use_signal(String::new);
    let mut confirm_password = use_signal(String::new);
    let mut submitting = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut success = use_signal(|| None::<String>);

    let init_user_for_effect = initial_username.clone();
    use_effect(use_reactive!(|(open, init_user_for_effect)| {
        if open {
            username.set(init_user_for_effect);
            current_password.set(String::new());
            new_password.set(String::new());
            confirm_password.set(String::new());
            error.set(None);
            success.set(None);
        }
    }));

    let require_current = password_configured && auth_method == "password";
    let modal_title = if password_configured {
        t("auth.changePasswordTitle")
    } else {
        t("auth.setPasswordTitle")
    };

    let on_submit = move |ev: FormEvent| {
        ev.prevent_default();
        if *submitting.read() {
            return;
        }
        let user_val = username.read().trim().to_string();
        let cur_val = current_password.read().clone();
        let new_val = new_password.read().clone();
        let confirm_val = confirm_password.read().clone();

        if user_val.is_empty() {
            error.set(Some(t("auth.error.usernameRequired")));
            return;
        }
        if require_current && cur_val.is_empty() {
            error.set(Some(t("auth.error.currentRequired")));
            return;
        }
        if new_val.chars().count() < 8 {
            error.set(Some(t("auth.error.tooShort")));
            return;
        }
        if new_val != confirm_val {
            error.set(Some(t("auth.error.mismatch")));
            return;
        }

        error.set(None);
        success.set(None);
        submitting.set(true);

        spawn(async move {
            let mut payload = json!({
                "username": user_val,
                "newPassword": new_val,
            });
            if !cur_val.is_empty() {
                payload["currentPassword"] = json!(cur_val);
            }
            match api_fetch_json::<serde_json::Value>(
                HttpMethod::Put,
                "/api/v1/auth/password",
                &[],
                Some(&payload),
            )
            .await
            {
                Ok(resp) => {
                    current_password.set(String::new());
                    new_password.set(String::new());
                    confirm_password.set(String::new());
                    if let Some(sess) = resp.get("session").cloned() {
                        on_updated.call(sess);
                    }
                    success.set(Some(t("auth.saved")));
                }
                Err(err) => {
                    error.set(Some(err.message));
                }
            }
            submitting.set(false);
        });
    };

    rsx! {
        Modal {
            open,
            title: modal_title,
            on_close,
            div { class: "stack",
                if !password_configured {
                    Alert {
                        kind: "info".to_string(),
                        message: t("auth.initHint"),
                    }
                } else if auth_method == "token" {
                    Alert {
                        kind: "info".to_string(),
                        message: t("auth.tokenResetHint"),
                    }
                }
                if let Some(err_msg) = error.read().clone() {
                    Alert { kind: "error".to_string(), message: err_msg }
                }
                if let Some(ok_msg) = success.read().clone() {
                    Alert { kind: "success".to_string(), message: ok_msg }
                }
                form { class: "form", onsubmit: on_submit,
                    div { class: "form-item",
                        label { class: "form-label form-required", r#for: "kurin-auth-user", "{t(\"login.usernameLabel\")}" }
                        input {
                            id: "kurin-auth-user",
                            class: "input",
                            r#type: "text",
                            autocomplete: "username",
                            value: "{username.read()}",
                            oninput: move |ev| username.set(ev.value()),
                        }
                    }
                    if require_current {
                        div { class: "form-item",
                            label { class: "form-label form-required", r#for: "kurin-auth-current", "{t(\"auth.currentPassword\")}" }
                            input {
                                id: "kurin-auth-current",
                                class: "input",
                                r#type: "password",
                                autocomplete: "current-password",
                                value: "{current_password.read()}",
                                oninput: move |ev| current_password.set(ev.value()),
                            }
                        }
                    }
                    div { class: "form-item",
                        label { class: "form-label form-required", r#for: "kurin-auth-new", "{t(\"auth.newPassword\")}" }
                        input {
                            id: "kurin-auth-new",
                            class: "input",
                            r#type: "password",
                            autocomplete: "new-password",
                            value: "{new_password.read()}",
                            oninput: move |ev| new_password.set(ev.value()),
                        }
                        span { class: "form-extra", "{t(\"auth.passwordHint\")}" }
                    }
                    div { class: "form-item",
                        label { class: "form-label form-required", r#for: "kurin-auth-confirm", "{t(\"auth.confirmPassword\")}" }
                        input {
                            id: "kurin-auth-confirm",
                            class: "input",
                            r#type: "password",
                            autocomplete: "new-password",
                            value: "{confirm_password.read()}",
                            oninput: move |ev| confirm_password.set(ev.value()),
                        }
                    }
                    div { class: "modal-footer",
                        button {
                            class: "btn",
                            r#type: "button",
                            onclick: move |_| on_close.call(()),
                            "{t(\"common.cancel\")}"
                        }
                        button {
                            class: "btn btn-primary",
                            r#type: "submit",
                            disabled: *submitting.read(),
                            if *submitting.read() {
                                "{t(\"auth.saving\")}"
                            } else {
                                "{t(\"auth.save\")}"
                            }
                        }
                    }
                }
            }
        }
    }
}
