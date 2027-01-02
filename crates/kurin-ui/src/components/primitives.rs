use dioxus::prelude::*;

#[component]
pub fn Tag(
    #[props(default = "default".to_string())] color: String,
    children: Element,
) -> Element {
    let class = match color.as_str() {
        "green" => "tag tag-green",
        "red" => "tag tag-red",
        "orange" => "tag tag-orange",
        "gold" => "tag tag-gold",
        "blue" => "tag tag-blue",
        "geekblue" => "tag tag-geekblue",
        "processing" => "tag tag-processing",
        _ => "tag tag-default",
    };
    rsx! {
        span { class: "{class}", {children} }
    }
}

#[component]
pub fn Alert(
    #[props(default = "info".to_string())] kind: String,
    message: String,
    #[props(default)] description: Option<String>,
) -> Element {
    let class = match kind.as_str() {
        "success" => "alert alert-success",
        "warning" => "alert alert-warning",
        "error" => "alert alert-error",
        _ => "alert alert-info",
    };
    rsx! {
        div { class: "{class}", role: "alert",
            div { class: "alert-body",
                div { class: "alert-message", "{message}" }
                if let Some(desc) = description {
                    div { class: "alert-description", "{desc}" }
                }
            }
        }
    }
}

#[component]
pub fn Modal(
    open: bool,
    title: String,
    on_close: EventHandler<()>,
    #[props(default)] large: bool,
    #[props(default)] footer: Option<Element>,
    children: Element,
) -> Element {
    if !open {
        return rsx! {};
    }
    let modal_class = if large { "modal modal-lg" } else { "modal" };
    rsx! {
        div {
            class: "modal-backdrop",
            onclick: move |_| on_close.call(()),
            div {
                class: "{modal_class}",
                onclick: move |ev| ev.stop_propagation(),
                div { class: "modal-header",
                    h3 { class: "modal-title", "{title}" }
                    button {
                        class: "modal-close",
                        r#type: "button",
                        aria_label: "Close",
                        onclick: move |_| on_close.call(()),
                        "×"
                    }
                }
                div { class: "modal-body", {children} }
                if let Some(foot) = footer {
                    div { class: "modal-footer", {foot} }
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabItem {
    pub key: String,
    pub label: String,
}

impl TabItem {
    pub fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
        }
    }
}

#[component]
pub fn Tabs(items: Vec<TabItem>, active: String, on_change: EventHandler<String>) -> Element {
    rsx! {
        div { class: "tab-list", role: "tablist",
            for item in items {
                {
                    let key_for_click = item.key.clone();
                    let is_active = item.key == active;
                    let class = if is_active { "tab-btn tab-active" } else { "tab-btn" };
                    rsx! {
                        button {
                            key: "{item.key}",
                            class: "{class}",
                            r#type: "button",
                            role: "tab",
                            aria_selected: "{is_active}",
                            onclick: move |_| on_change.call(key_for_click.clone()),
                            "{item.label}"
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn Steps(
    labels: Vec<String>,
    current: usize,
    #[props(default)] on_select: Option<EventHandler<usize>>,
) -> Element {
    rsx! {
        div { class: "steps",
            for (idx, label) in labels.into_iter().enumerate() {
                {
                    let class = if idx == current {
                        "step-item step-active"
                    } else if idx < current {
                        "step-item step-done"
                    } else {
                        "step-item"
                    };
                    let display_num = idx + 1;
                    let handler = on_select;
                    rsx! {
                        div {
                            key: "{idx}",
                            class: "{class}",
                            onclick: move |_| {
                                if let Some(cb) = handler {
                                    cb.call(idx);
                                }
                            },
                            span { class: "step-badge", "{display_num}" }
                            span { class: "step-title", "{label}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn EmptyState(
    title: String,
    #[props(default)] description: Option<String>,
    #[props(default)] action: Option<Element>,
) -> Element {
    rsx! {
        div { class: "empty",
            p { class: "empty-title", "{title}" }
            if let Some(desc) = description {
                p { class: "empty-description", "{desc}" }
            }
            if let Some(act) = action {
                div { class: "empty-actions", {act} }
            }
        }
    }
}

#[component]
pub fn Skeleton(#[props(default = 3)] rows: usize) -> Element {
    rsx! {
        div { class: "flex-col gap-sm",
            for idx in 0..rows {
                div { key: "{idx}", class: "skeleton skeleton-line" }
            }
        }
    }
}

#[component]
pub fn Spinner(#[props(default = "md".to_string())] size: String) -> Element {
    let class = match size.as_str() {
        "sm" => "spinner spinner-sm",
        "lg" => "spinner spinner-lg",
        _ => "spinner",
    };
    rsx! {
        span { class: "{class}", role: "status", aria_label: "Loading" }
    }
}
