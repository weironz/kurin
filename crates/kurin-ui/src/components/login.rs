use dioxus::prelude::*;
use serde_json::json;

use crate::components::primitives::Alert;
use crate::i18n::{t, use_locale};
use crate::platform::{
    api_fetch_json, is_desktop, parse_token_input, server_url, set_server_url, strip_url_hash,
    HttpMethod,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoginMode {
    Password,
    Token,
}

#[component]
pub fn LoginPage(on_logged_in: EventHandler<serde_json::Value>) -> Element {
    let _locale = use_locale();
    let desktop = is_desktop();

    let mut url_input = use_signal(server_url);
    let mut username_input = use_signal(String::new);
    let mut password_input = use_signal(String::new);
    let mut token_input = use_signal(String::new);
    let mut password_enabled = use_signal(|| false);
    let mut token_enabled = use_signal(|| true);
    let mut mode = use_signal(|| LoginMode::Token);
    let mut user_picked_mode = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut submitting = use_signal(|| false);

    use_effect(move || {
        spawn(async move {
            if let Ok(methods) = api_fetch_json::<serde_json::Value>(
                HttpMethod::Get,
                "/api/v1/auth/methods",
                &[],
                None,
            )
            .await
            {
                let pw = methods
                    .get("password")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let tk = methods
                    .get("token")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                password_enabled.set(pw);
                token_enabled.set(tk);
                if !*user_picked_mode.peek() {
                    if pw {
                        mode.set(LoginMode::Password);
                    } else {
                        mode.set(LoginMode::Token);
                    }
                } else if *mode.peek() == LoginMode::Token && !tk && pw {
                    mode.set(LoginMode::Password);
                } else if *mode.peek() == LoginMode::Password && !pw && tk {
                    mode.set(LoginMode::Token);
                }
            }
        });
    });

    let on_submit = move |ev: FormEvent| {
        ev.prevent_default();
        if *submitting.read() {
            return;
        }
        let active_mode = *mode.read();
        let payload = match active_mode {
            LoginMode::Password => {
                let username = username_input.read().trim().to_string();
                let password = password_input.read().clone();
                if username.is_empty() || password.is_empty() {
                    error.set(Some(t("login.passwordRequired")));
                    return;
                }
                if desktop {
                    let target_url = url_input.read().trim().to_string();
                    if !target_url.is_empty() {
                        set_server_url(&target_url);
                        url_input.set(server_url());
                    }
                }
                json!({ "username": username, "password": password })
            }
            LoginMode::Token => {
                let raw_token = token_input.read().clone();
                let (parsed_url, token) = parse_token_input(&raw_token);
                if token.is_empty() {
                    error.set(Some(t("login.tokenLabel")));
                    return;
                }
                if desktop {
                    let target_url = parsed_url
                        .clone()
                        .unwrap_or_else(|| url_input.read().trim().to_string());
                    if !target_url.is_empty() {
                        set_server_url(&target_url);
                        url_input.set(server_url());
                    }
                }
                json!({ "token": token })
            }
        };

        error.set(None);
        submitting.set(true);

        spawn(async move {
            match api_fetch_json::<serde_json::Value>(
                HttpMethod::Post,
                "/api/v1/session",
                &[],
                Some(&payload),
            )
            .await
            {
                Ok(info) => {
                    strip_url_hash();
                    on_logged_in.call(info);
                }
                Err(err) => {
                    let msg = if err.status == 429 {
                        err.message
                    } else if err.is_unauthorized() {
                        match active_mode {
                            LoginMode::Password => t("login.passwordFailed"),
                            LoginMode::Token => t("login.failed"),
                        }
                    } else {
                        format!("{}: {}", t("common.error"), err.message)
                    };
                    error.set(Some(msg));
                }
            }
            submitting.set(false);
        });
    };

    let current_mode = *mode.read();
    let show_mode_tabs = *password_enabled.read() && *token_enabled.read();
    let description_text = match current_mode {
        LoginMode::Password => t("login.passwordDescription"),
        LoginMode::Token => t("login.description"),
    };

    rsx! {
        div { class: "login-page",
            div { class: "login-card",
                div {
                    h1 { class: "login-title", "{t(\"login.title\")}" }
                    p { class: "login-description", "{description_text}" }
                }
                if show_mode_tabs {
                    div { class: "tab-list login-tabs", role: "tablist",
                        button {
                            class: if current_mode == LoginMode::Password { "tab-btn tab-active" } else { "tab-btn" },
                            r#type: "button",
                            role: "tab",
                            onclick: move |_| {
                                user_picked_mode.set(true);
                                error.set(None);
                                mode.set(LoginMode::Password);
                            },
                            "{t(\"login.tab.password\")}"
                        }
                        button {
                            class: if current_mode == LoginMode::Token { "tab-btn tab-active" } else { "tab-btn" },
                            r#type: "button",
                            role: "tab",
                            onclick: move |_| {
                                user_picked_mode.set(true);
                                error.set(None);
                                mode.set(LoginMode::Token);
                            },
                            "{t(\"login.tab.token\")}"
                        }
                    }
                }
                if let Some(err_msg) = error.read().clone() {
                    Alert { kind: "error".to_string(), message: err_msg }
                }
                form { class: "form", onsubmit: on_submit,
                    if desktop {
                        div { class: "form-item",
                            label { class: "form-label", r#for: "kurin-server-url", "{t(\"login.serverUrl\")}" }
                            input {
                                id: "kurin-server-url",
                                class: "input",
                                r#type: "text",
                                placeholder: "{t(\"login.serverUrlPlaceholder\")}",
                                value: "{url_input.read()}",
                                oninput: move |ev| url_input.set(ev.value()),
                            }
                        }
                    }
                    if current_mode == LoginMode::Password {
                        div { class: "form-item",
                            label { class: "form-label form-required", r#for: "kurin-username", "{t(\"login.usernameLabel\")}" }
                            input {
                                id: "kurin-username",
                                class: "input",
                                r#type: "text",
                                autocomplete: "username",
                                placeholder: "admin",
                                value: "{username_input.read()}",
                                oninput: move |ev| username_input.set(ev.value()),
                            }
                        }
                        div { class: "form-item",
                            label { class: "form-label form-required", r#for: "kurin-password", "{t(\"login.passwordLabel\")}" }
                            input {
                                id: "kurin-password",
                                class: "input",
                                r#type: "password",
                                autocomplete: "current-password",
                                value: "{password_input.read()}",
                                oninput: move |ev| password_input.set(ev.value()),
                            }
                        }
                    } else {
                        div { class: "form-item",
                            label { class: "form-label form-required", r#for: "kurin-token", "{t(\"login.tokenLabel\")}" }
                            input {
                                id: "kurin-token",
                                class: "input",
                                r#type: "password",
                                autocomplete: "off",
                                value: "{token_input.read()}",
                                oninput: move |ev| {
                                    let next = ev.value();
                                    if desktop {
                                        if let (Some(origin), _) = parse_token_input(&next) {
                                            url_input.set(origin);
                                        }
                                    }
                                    token_input.set(next);
                                },
                            }
                            if desktop {
                                span { class: "form-extra", "{t(\"login.tokenHintDesktop\")}" }
                            }
                        }
                    }
                    button {
                        class: "btn btn-primary btn-block",
                        r#type: "submit",
                        disabled: *submitting.read(),
                        if *submitting.read() {
                            "{t(\"login.generating\")}"
                        } else {
                            "{t(\"login.submit\")}"
                        }
                    }
                }
            }
        }
    }
}
