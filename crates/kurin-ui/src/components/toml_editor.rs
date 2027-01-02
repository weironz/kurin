use dioxus::prelude::*;

use crate::i18n::t;

/// Stub TOML editor component to be replaced in Wave 2.
#[component]
pub fn TomlEditor(cluster: String) -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-header", "{t(\"clusterDetail.config.editorTitle\")} — {cluster}" }
            div { class: "card-body text-muted", "{t(\"common.loading\")}" }
        }
    }
}
