use dioxus::prelude::*;

/// Stub JSON Schema values form component to be implemented in Wave 2.
#[component]
pub fn AddonValuesForm(
    schema: serde_json::Value,
    values: serde_json::Value,
    on_change: EventHandler<serde_json::Value>,
) -> Element {
    let _ = (schema, values, on_change);
    rsx! {
        div { class: "text-muted", "Values form placeholder" }
    }
}
