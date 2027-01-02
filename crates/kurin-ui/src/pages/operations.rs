use dioxus::prelude::*;

use crate::i18n::t;

#[component]
pub fn OperationsPage() -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-header", "{t(\"page.operations.title\")}" }
            div { class: "card-body text-muted", "{t(\"page.operations.description\")}" }
        }
    }
}
