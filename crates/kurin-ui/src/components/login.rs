use dioxus::prelude::*;
use serde_json::json;

use crate::components::primitives::Alert;
use crate::i18n::{t, use_locale};
use crate::platform::{
    api_fetch_json, is_desktop, parse_token_input, server_url, set_server_url, strip_url_hash,
    HttpMethod,
};

#[component]
pub fn LoginPage(on_logged_in: EventHandler<serde_json::Value>) -> Element {
    let _locale = use_locale();
    let desktop = is_desktop();

    let mut url_input = use_signal(server_url);
    let mut token_input = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut submitting = use_signal(|| false);

    let on_submit = move |ev: FormEvent| {
        ev.prevent_default();
        if *submitting.read() {
            return;
        }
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
        error.set(None);
        submitting.set(true);

        spawn(async move {
            let payload = json!({ "token": token });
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
                    let msg = if err.is_unauthorized() {
                        t("login.failed")
                    } else {
                        format!("{}: {}", t("common.error"), err.message)
                    };
                    error.set(Some(msg));
                }
            }
            submitting.set(false);
        });
    };

    rsx! {
        div { class: "login-page",
            div { class: "login-card",
                div {
                    h1 { class: "login-title", "{t(\"login.title\")}" }
                    p { class: "login-description", "{t(\"login.description\")}" }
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
