use dioxus::prelude::*;

use crate::i18n::t;

#[component]
pub fn ClusterUpgradeModal(
    cluster: String,
    open: bool,
    on_close: EventHandler<()>,
) -> Element {
    let _ = (cluster, on_close);
    if !open {
        return rsx! {};
    }
    rsx! {
        div { class: "text-muted", "{t(\"upgrade.action\")}" }
    }
}
