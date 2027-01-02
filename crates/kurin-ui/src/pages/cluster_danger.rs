use dioxus::prelude::*;

use crate::i18n::t;

#[component]
pub fn ClusterDangerTab(cluster: String) -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-header", "{t(\"danger.title\")} — {cluster}" }
            div { class: "card-body text-muted", "{t(\"danger.description\")}" }
        }
    }
}
