use dioxus::prelude::*;

use crate::i18n::t;

#[component]
pub fn AboutPage() -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-header", "{t(\"page.about.title\")}" }
            div { class: "card-body text-muted", "{t(\"page.about.description\")}" }
        }
    }
}
