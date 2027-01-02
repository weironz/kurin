use dioxus::prelude::*;

use crate::i18n::t;

#[component]
pub fn OperationDetailPage(id: String) -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-header", "{t(\"page.operationDetail.title\")} — {id}" }
            div { class: "card-body text-muted", "{t(\"page.operationDetail.description\")}" }
        }
    }
}
