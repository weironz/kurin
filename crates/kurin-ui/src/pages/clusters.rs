use dioxus::prelude::*;

use crate::i18n::t;

#[component]
pub fn ClustersPage() -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-header", "{t(\"page.clusters.title\")}" }
            div { class: "card-body text-muted", "{t(\"page.clusters.description\")}" }
        }
    }
}
