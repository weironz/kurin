use dioxus::prelude::*;

use crate::i18n::t;

#[component]
pub fn PackagesPage() -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-header", "{t(\"page.packages.title\")}" }
            div { class: "card-body text-muted", "{t(\"page.packages.description\")}" }
        }
    }
}
