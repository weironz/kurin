use dioxus::prelude::*;
use kurin_api::EphemeralSshBody;

use crate::components::primitives::Alert;
use crate::i18n::{t, use_locale};

/// Editable form state for one-shot SSH credentials passed only in memory
/// when running host-level operations on a kubeconfig-only cluster.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EphemeralSshDraft {
    pub user: String,
    pub port: String,
    /// `"password"` or `"private_key"`.
    pub method: String,
    pub password: String,
    pub private_key: String,
    pub passphrase: String,
    pub become_password: String,
}

impl Default for EphemeralSshDraft {
    fn default() -> Self {
        Self {
            user: "root".to_string(),
            port: "22".to_string(),
            method: "private_key".to_string(),
            password: String::new(),
            private_key: String::new(),
            passphrase: String::new(),
            become_password: String::new(),
        }
    }
}

impl EphemeralSshDraft {
    /// Validate and convert into the API payload (`EphemeralSshBody`).
    pub fn to_body(&self) -> Result<EphemeralSshBody, &'static str> {
        let user = self.user.trim();
        if user.is_empty() {
            return Err("ephemeralSsh.error.userRequired");
        }
        let port = self
            .port
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or("ephemeralSsh.error.portInvalid")?;

        let (password, private_key, passphrase) = match self.method.as_str() {
            "password" => {
                if self.password.is_empty() {
                    return Err("ephemeralSsh.error.passwordRequired");
                }
                (Some(self.password.clone()), None, None)
            }
            _ => {
                if self.private_key.trim().is_empty() {
                    return Err("ephemeralSsh.error.keyRequired");
                }
                let pass = (!self.passphrase.is_empty()).then(|| self.passphrase.clone());
                (None, Some(self.private_key.trim().to_string()), pass)
            }
        };

        let become_password =
            (!self.become_password.is_empty()).then(|| self.become_password.clone());

        Ok(EphemeralSshBody {
            user: user.to_string(),
            port,
            method: if self.method == "password" {
                "password".to_string()
            } else {
                "private_key".to_string()
            },
            password,
            private_key,
            passphrase,
            become_password,
        })
    }
}

#[component]
pub fn EphemeralSshFields(draft: Signal<EphemeralSshDraft>, disabled: bool) -> Element {
    let _locale = use_locale();
    let cur = draft.read().clone();
    let is_password = cur.method == "password";

    rsx! {
        div { class: "card card-sm", "data-testid": "ephemeral-ssh-fields",
            div { class: "card-header", "{t(\"ephemeralSsh.title\")}" }
            div { class: "card-body flex-col gap-sm",
                Alert {
                    kind: "info".to_string(),
                    message: t("ephemeralSsh.notice"),
                }

                div { class: "flex items-center gap-sm flex-wrap",
                    div { class: "form-item", style: "flex: 1; min-width: 140px;",
                        label { class: "form-label form-required", "{t(\"ephemeralSsh.user\")}" }
                        input {
                            class: "input",
                            r#type: "text",
                            disabled,
                            value: "{cur.user}",
                            oninput: move |ev| draft.write().user = ev.value(),
                        }
                    }
                    div { class: "form-item", style: "width: 110px;",
                        label { class: "form-label form-required", "{t(\"ephemeralSsh.port\")}" }
                        input {
                            class: "input",
                            r#type: "number",
                            disabled,
                            value: "{cur.port}",
                            oninput: move |ev| draft.write().port = ev.value(),
                        }
                    }
                    div { class: "form-item", style: "flex: 1; min-width: 160px;",
                        label { class: "form-label", "{t(\"ephemeralSsh.method\")}" }
                        select {
                            class: "select",
                            disabled,
                            value: "{cur.method}",
                            onchange: move |ev| draft.write().method = ev.value(),
                            option { value: "private_key", "{t(\"ephemeralSsh.method.key\")}" }
                            option { value: "password", "{t(\"ephemeralSsh.method.password\")}" }
                        }
                    }
                }

                if is_password {
                    div { class: "form-item",
                        label { class: "form-label form-required", "{t(\"ephemeralSsh.password\")}" }
                        input {
                            class: "input",
                            r#type: "password",
                            disabled,
                            autocomplete: "off",
                            value: "{cur.password}",
                            oninput: move |ev| draft.write().password = ev.value(),
                        }
                    }
                } else {
                    div { class: "form-item",
                        label { class: "form-label form-required", "{t(\"ephemeralSsh.privateKey\")}" }
                        textarea {
                            class: "textarea",
                            rows: "4",
                            disabled,
                            placeholder: "{t(\"ephemeralSsh.privateKeyPlaceholder\")}",
                            value: "{cur.private_key}",
                            oninput: move |ev| draft.write().private_key = ev.value(),
                        }
                    }
                    div { class: "form-item",
                        label { class: "form-label", "{t(\"ephemeralSsh.passphrase\")}" }
                        input {
                            class: "input",
                            r#type: "password",
                            disabled,
                            autocomplete: "off",
                            value: "{cur.passphrase}",
                            oninput: move |ev| draft.write().passphrase = ev.value(),
                        }
                    }
                }

                div { class: "form-item",
                    label { class: "form-label", "{t(\"ephemeralSsh.becomePassword\")}" }
                    input {
                        class: "input",
                        r#type: "password",
                        disabled,
                        autocomplete: "off",
                        value: "{cur.become_password}",
                        oninput: move |ev| draft.write().become_password = ev.value(),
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
    fn ephemeral_ssh_draft_validates_password_and_key() {
        let mut d = EphemeralSshDraft::default();
        assert_eq!(d.to_body(), Err("ephemeralSsh.error.keyRequired"));
        d.private_key =
            "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----".into();
        let body = d.to_body().expect("valid key");
        assert_eq!(body.method, "private_key");
        assert!(body.private_key.is_some());

        d.method = "password".into();
        assert_eq!(d.to_body(), Err("ephemeralSsh.error.passwordRequired"));
        d.password = "pw".into();
        let body = d.to_body().expect("valid password");
        assert_eq!(body.method, "password");
        assert_eq!(body.password.as_deref(), Some("pw"));
    }
}
