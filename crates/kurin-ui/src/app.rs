use dioxus::prelude::*;
use serde_json::json;

use crate::components::login::LoginPage;
use crate::components::primitives::{Alert, Spinner};
use crate::i18n::{init_locale_context, t, use_locale};
use crate::platform::{
    api_fetch_json, read_hash_token, set_document_title, strip_url_hash, HttpMethod,
};
use crate::router::Route;

pub const APP_CSS: &str = include_str!("../assets/app.css");

#[derive(Clone, Copy)]
pub struct SessionContext {
    pub info: Signal<Option<serde_json::Value>>,
}

#[derive(Clone, Debug, PartialEq)]
enum SessionBootState {
    Checking,
    Ready,
    Error(String),
}

async fn establish_session() -> Result<Option<serde_json::Value>, String> {
    if let Some(token) = read_hash_token() {
        let body = json!({ "token": token });
        match api_fetch_json::<serde_json::Value>(
            HttpMethod::Post,
            "/api/v1/session",
            &[],
            Some(&body),
        )
        .await
        {
            Ok(info) => {
                strip_url_hash();
                return Ok(Some(info));
            }
            Err(err) => {
                strip_url_hash();
                if err.is_unauthorized() {
                    return Ok(None);
                }
                return Err(err.message);
            }
        }
    }

    match api_fetch_json::<serde_json::Value>(HttpMethod::Get, "/api/v1/session", &[], None).await {
        Ok(info) => Ok(Some(info)),
        Err(err) if err.is_unauthorized() => Ok(None),
        Err(err) => Err(err.message),
    }
}

#[component]
pub fn App() -> Element {
    init_locale_context();
    let locale = use_locale();

    let mut session_info = use_signal(|| None::<serde_json::Value>);
    let mut boot_state = use_signal(|| SessionBootState::Checking);
    let mut attempt = use_signal(|| 0u32);

    use_context_provider(|| SessionContext { info: session_info });

    use_effect(move || {
        let _ = locale;
        set_document_title(&t("app.title"));
    });

    use_effect(move || {
        let _ = *attempt.read();
        boot_state.set(SessionBootState::Checking);
        spawn(async move {
            match establish_session().await {
                Ok(info) => {
                    session_info.set(info);
                    boot_state.set(SessionBootState::Ready);
                }
                Err(msg) => {
                    boot_state.set(SessionBootState::Error(msg));
                }
            }
        });
    });

    let current_boot = boot_state.read().clone();
    let authenticated = session_info.read().is_some();

    rsx! {
        style { "{APP_CSS}" }
        match current_boot {
            SessionBootState::Checking => rsx! {
                div { class: "center-screen",
                    Spinner { size: "lg".to_string() }
                }
            },
            SessionBootState::Error(msg) => rsx! {
                div { class: "login-page",
                    div { class: "login-card",
                        Alert {
                            kind: "error".to_string(),
                            message: t("common.error"),
                            description: Some(msg),
                        }
                        div { class: "flex gap-sm",
                            button {
                                class: "btn btn-primary",
                                r#type: "button",
                                onclick: move |_| {
                                    let next = *attempt.read() + 1;
                                    attempt.set(next);
                                },
                                "{t(\"common.retry\")}"
                            }
                            button {
                                class: "btn",
                                r#type: "button",
                                onclick: move |_| boot_state.set(SessionBootState::Ready),
                                "{t(\"login.submit\")}"
                            }
                        }
                    }
                }
            },
            SessionBootState::Ready if authenticated => rsx! {
                Router::<Route> {}
            },
            SessionBootState::Ready => rsx! {
                LoginPage {
                    on_logged_in: move |info| {
                        session_info.set(Some(info));
                    }
                }
            },
        }
    }
}
