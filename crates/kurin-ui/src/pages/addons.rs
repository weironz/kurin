use dioxus::prelude::*;

use crate::i18n::t;

#[component]
pub fn AddonsPage(name: String) -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-header", "{t(\"page.addons.title\")} — {name}" }
            div { class: "card-body text-muted", "{t(\"page.addons.description\")}" }
        }
    }
}
