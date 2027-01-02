use dioxus::prelude::*;

use crate::i18n::t;

#[component]
pub fn NewClusterPage() -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-header", "{t(\"page.clusters.newTitle\")}" }
            div { class: "card-body text-muted", "{t(\"wizard.description\")}" }
        }
    }
}
