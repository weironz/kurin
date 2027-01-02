use dioxus::prelude::*;

use crate::i18n::t;

#[component]
pub fn ClusterDetailPage(name: String) -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-header", "{t(\"page.clusterDetail.title\")} — {name}" }
            div { class: "card-body text-muted", "{t(\"page.clusterDetail.description\")}" }
        }
    }
}
