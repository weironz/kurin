//! `/operations/:id` page: operation metadata, stage×node progress grid,
//! resource readiness table, live SSE stream, paginated log history, cancel/retry
//! confirmation modals, and virtualized log console.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use dioxus::prelude::*;
use kurin_api::events::Envelope;
use kurin_api::operations::{LogPageView, OperationView};

use crate::components::primitives::{Alert, Modal, Skeleton, Tag};
use crate::i18n::{t, t_vars, use_locale};
use crate::operation::log_console::LogConsole;
use crate::operation::progress_grid::{GridSelection, ProgressGrid};
use crate::operation::resource_table::ResourceTable;
use crate::operation::timeline::OperationTimeline;
use crate::operation::{
    is_operation_active, operation_kind_label, operation_state_color, operation_state_label,
    TimelineHandle,
};
use crate::platform::{
    api_fetch_json, now_epoch_ms, percent_encode, set_document_title, subscribe_operation_events,
    HttpMethod, SseHandle, SseStatus,
};
use crate::router::Route;
use crate::utils::format::{
    format_absolute, format_duration_between, format_duration_since, parse_rfc3339_ms,
};

const HISTORY_PAGE_LIMIT: usize = 500;

fn bump(mut sig: Signal<u64>) {
    let next = *sig.peek() + 1;
    sig.set(next);
}

#[component]
pub fn OperationDetailPage(id: String) -> Element {
    rsx! {
        OperationDetailBody { key: "{id}", id }
    }
}

#[component]
fn OperationDetailBody(id: String) -> Element {
    let locale = use_locale();
    let nav = use_navigator();

    let timeline = use_hook(|| TimelineHandle::new(OperationTimeline::new()));
    let sse_slot: Rc<RefCell<Option<SseHandle>>> = use_hook(|| Rc::new(RefCell::new(None)));
    let alive = use_hook(|| Rc::new(Cell::new(true)));

    let mut detail: Signal<Option<OperationView>> = use_signal(|| None);
    let mut loading = use_signal(|| true);
    let mut not_found = use_signal(|| false);
    let mut load_error: Signal<Option<String>> = use_signal(|| None);
    let version = use_signal(|| 0u64);
    let grid_version = use_signal(|| 0u64);
    let resource_version = use_signal(|| 0u64);
    let sse_status = use_signal(|| SseStatus::Connecting);
    let mut grid_selection: Signal<Option<GridSelection>> = use_signal(|| None);
    let mut loading_earlier = use_signal(|| false);
    let mut earlier_exhausted = use_signal(|| false);
    let mut loading_more = use_signal(|| false);
    let mut has_more_tail = use_signal(|| false);
    let mut next_tail_after: Signal<Option<u64>> = use_signal(|| None);

    let mut cancel_modal_open = use_signal(|| false);
    let mut cancel_pending = use_signal(|| false);
    let mut retry_modal_open = use_signal(|| false);
    let mut retry_pending = use_signal(|| false);
    let mut action_notice: Signal<Option<(String, String)>> = use_signal(|| None);
    let refetch_tick = use_signal(|| 0u64);

    {
        let sse_slot = Rc::clone(&sse_slot);
        let alive = Rc::clone(&alive);
        use_drop(move || {
            alive.set(false);
            if let Some(mut handle) = sse_slot.borrow_mut().take() {
                handle.close();
            }
        });
    }

    use_effect(use_reactive!(|(locale,)| {
        let _ = locale;
        set_document_title(&format!("{} · kurin", t("page.operationDetail.title")));
    }));

    // Initial load: fetch OperationView, initial history page (?after=0&limit=500),
    // and subscribe to live SSE while active.
    {
        let id = id.clone();
        let timeline = timeline.clone();
        let sse_slot = Rc::clone(&sse_slot);
        let alive = Rc::clone(&alive);
        use_hook(move || {
            let encoded = percent_encode(&id);
            let op_id_for_sse = id.clone();
            let detail_path = format!("/operations/{encoded}");
            let logs_path = format!("/operations/{encoded}/logs");
            spawn(async move {
                loading.set(true);
                not_found.set(false);
                load_error.set(None);

                let op = match api_fetch_json::<OperationView>(
                    HttpMethod::Get,
                    &detail_path,
                    &[],
                    None,
                )
                .await
                {
                    Ok(view) => view,
                    Err(err) => {
                        if !alive.get() {
                            return;
                        }
                        if err.status == 404 {
                            not_found.set(true);
                        } else {
                            load_error.set(Some(err.message));
                        }
                        loading.set(false);
                        return;
                    }
                };
                if !alive.get() {
                    return;
                }
                let is_active = is_operation_active(&op.state);
                detail.set(Some(op));
                loading.set(false);

                // Initial history page.
                let limit_str = HISTORY_PAGE_LIMIT.to_string();
                let mut initial_last_seq = 0u64;
                if let Ok(page) = api_fetch_json::<LogPageView>(
                    HttpMethod::Get,
                    &logs_path,
                    &[("after", "0"), ("limit", limit_str.as_str())],
                    None,
                )
                .await
                {
                    if !alive.get() {
                        return;
                    }
                    let update = timeline.0.borrow_mut().insert(page.items);
                    if update.added > 0 {
                        bump(version);
                        if update.grid_changed {
                            bump(grid_version);
                        }
                        if update.resources_changed {
                            bump(resource_version);
                        }
                    }
                    let min_seq = timeline.0.borrow().store.min_seq();
                    if min_seq <= 1 {
                        earlier_exhausted.set(true);
                    }
                    initial_last_seq = timeline.0.borrow().store.max_seq();
                    has_more_tail.set(page.has_more);
                    next_tail_after.set(page.next_after);
                }

                if is_active && alive.get() {
                    let tl_cb = timeline.clone();
                    let alive_cb = Rc::clone(&alive);
                    let alive_status = Rc::clone(&alive);
                    let handle = subscribe_operation_events(
                        op_id_for_sse,
                        initial_last_seq,
                        move |payload| {
                            if !alive_cb.get() {
                                return;
                            }
                            let Ok(ev) = serde_json::from_value::<Envelope>(payload) else {
                                return;
                            };
                            let update = tl_cb.0.borrow_mut().insert_one(ev);
                            if update.added > 0 {
                                bump(version);
                                if update.grid_changed {
                                    bump(grid_version);
                                }
                                if update.resources_changed {
                                    bump(resource_version);
                                }
                            }
                            if update.op_finished {
                                bump(refetch_tick);
                            }
                        },
                        move |status| {
                            if alive_status.get() {
                                let mut s = sse_status;
                                s.set(status);
                            }
                        },
                    );
                    if let Some(mut old) = sse_slot.borrow_mut().replace(handle) {
                        old.close();
                    }
                }
            });
        });
    }

    // Refetch OperationView when triggered (e.g. Body::OpFinished, cancel, retry button).
    {
        let id = id.clone();
        let sse_slot = Rc::clone(&sse_slot);
        let alive = Rc::clone(&alive);
        use_effect(move || {
            let tick = *refetch_tick.read();
            if tick == 0 {
                return;
            }
            let encoded = percent_encode(&id);
            let detail_path = format!("/operations/{encoded}");
            let sse_slot = Rc::clone(&sse_slot);
            let alive = Rc::clone(&alive);
            spawn(async move {
                if let Ok(view) = api_fetch_json::<OperationView>(
                    HttpMethod::Get,
                    &detail_path,
                    &[],
                    None,
                )
                .await
                {
                    if !alive.get() {
                        return;
                    }
                    let terminal = !is_operation_active(&view.state);
                    detail.set(Some(view));
                    if terminal {
                        if let Some(mut handle) = sse_slot.borrow_mut().take() {
                            handle.close();
                        }
                    }
                }
            });
        });
    }

    let load_earlier = {
        let id = id.clone();
        let timeline = timeline.clone();
        let alive = Rc::clone(&alive);
        move |_| {
            if *loading_earlier.peek() {
                return;
            }
            let min_seq = timeline.0.borrow().store.min_seq();
            if min_seq <= 1 {
                earlier_exhausted.set(true);
                return;
            }
            let after = min_seq.saturating_sub(1).saturating_sub(HISTORY_PAGE_LIMIT as u64);
            let limit = (min_seq - 1 - after).max(1) as usize;
            let encoded = percent_encode(&id);
            let logs_path = format!("/operations/{encoded}/logs");
            let timeline = timeline.clone();
            let alive = Rc::clone(&alive);
            loading_earlier.set(true);
            spawn(async move {
                let after_str = after.to_string();
                let limit_str = limit.to_string();
                if let Ok(page) = api_fetch_json::<LogPageView>(
                    HttpMethod::Get,
                    &logs_path,
                    &[("after", after_str.as_str()), ("limit", limit_str.as_str())],
                    None,
                )
                .await
                {
                    if !alive.get() {
                        return;
                    }
                    let empty = page.items.is_empty();
                    let update = timeline.0.borrow_mut().insert(page.items);
                    if update.added > 0 {
                        bump(version);
                        if update.grid_changed {
                            bump(grid_version);
                        }
                        if update.resources_changed {
                            bump(resource_version);
                        }
                    }
                    if empty || timeline.0.borrow().store.min_seq() <= 1 {
                        earlier_exhausted.set(true);
                    }
                }
                if alive.get() {
                    loading_earlier.set(false);
                }
            });
        }
    };

    let load_more_tail = {
        let id = id.clone();
        let timeline = timeline.clone();
        let alive = Rc::clone(&alive);
        move |_| {
            if *loading_more.peek() {
                return;
            }
            let after = next_tail_after
                .peek()
                .unwrap_or_else(|| timeline.0.borrow().store.max_seq());
            let encoded = percent_encode(&id);
            let logs_path = format!("/operations/{encoded}/logs");
            let timeline = timeline.clone();
            let alive = Rc::clone(&alive);
            loading_more.set(true);
            spawn(async move {
                let after_str = after.to_string();
                let limit_str = HISTORY_PAGE_LIMIT.to_string();
                if let Ok(page) = api_fetch_json::<LogPageView>(
                    HttpMethod::Get,
                    &logs_path,
                    &[("after", after_str.as_str()), ("limit", limit_str.as_str())],
                    None,
                )
                .await
                {
                    if !alive.get() {
                        return;
                    }
                    let update = timeline.0.borrow_mut().insert(page.items);
                    if update.added > 0 {
                        bump(version);
                        if update.grid_changed {
                            bump(grid_version);
                        }
                        if update.resources_changed {
                            bump(resource_version);
                        }
                    }
                    has_more_tail.set(page.has_more);
                    next_tail_after.set(page.next_after);
                }
                if alive.get() {
                    loading_more.set(false);
                }
            });
        }
    };

    let confirm_cancel = {
        let id = id.clone();
        let alive = Rc::clone(&alive);
        move |_| {
            if *cancel_pending.peek() {
                return;
            }
            cancel_pending.set(true);
            let encoded = percent_encode(&id);
            let path = format!("/operations/{encoded}/cancel");
            let alive = Rc::clone(&alive);
            spawn(async move {
                match api_fetch_json::<OperationView>(HttpMethod::Post, &path, &[], None).await {
                    Ok(view) => {
                        if !alive.get() {
                            return;
                        }
                        detail.set(Some(view));
                        action_notice.set(Some((
                            "success".to_string(),
                            t("operation.cancel.success"),
                        )));
                        cancel_modal_open.set(false);
                        bump(refetch_tick);
                    }
                    Err(err) => {
                        if !alive.get() {
                            return;
                        }
                        action_notice.set(Some((
                            "error".to_string(),
                            t_vars("operation.actionFailed", &[("message", &err.message)]),
                        )));
                        cancel_modal_open.set(false);
                    }
                }
                if alive.get() {
                    cancel_pending.set(false);
                }
            });
        }
    };

    let confirm_retry = {
        let id = id.clone();
        let alive = Rc::clone(&alive);
        move |_| {
            if *retry_pending.peek() {
                return;
            }
            retry_pending.set(true);
            let encoded = percent_encode(&id);
            let path = format!("/operations/{encoded}/retry");
            let alive = Rc::clone(&alive);
            spawn(async move {
                match api_fetch_json::<OperationView>(HttpMethod::Post, &path, &[], None).await {
                    Ok(created) => {
                        if !alive.get() {
                            return;
                        }
                        retry_modal_open.set(false);
                        nav.push(Route::OperationDetailPage { id: created.id });
                    }
                    Err(err) => {
                        if !alive.get() {
                            return;
                        }
                        action_notice.set(Some((
                            "error".to_string(),
                            t_vars("operation.actionFailed", &[("message", &err.message)]),
                        )));
                        retry_modal_open.set(false);
                    }
                }
                if alive.get() {
                    retry_pending.set(false);
                }
            });
        }
    };

    if *loading.read() {
        return rsx! {
            div { class: "card",
                div { class: "card-body",
                    Skeleton { rows: 8 }
                }
            }
        };
    }

    if *not_found.read() {
        return rsx! {
            div { class: "card",
                div { class: "card-body flex-col gap-md",
                    Alert { kind: "warning".to_string(), message: t("operationDetail.notFound") }
                    Link { class: "btn", to: Route::OperationsPage {}, "{t(\"operationDetail.back\")}" }
                }
            }
        };
    }

    if let Some(err) = load_error.read().clone() {
        return rsx! {
            div { class: "card",
                div { class: "card-body flex-col gap-md",
                    Alert {
                        kind: "error".to_string(),
                        message: t("operationDetail.loadFailed"),
                        description: Some(err),
                    }
                    div { class: "flex gap-sm",
                        Link { class: "btn", to: Route::OperationsPage {}, "{t(\"operationDetail.back\")}" }
                    }
                }
            }
        };
    }

    let Some(op) = detail.read().clone() else {
        return rsx! {};
    };

    let running = is_operation_active(&op.state);
    let now_ms = now_epoch_ms() as i64;
    let duration = if running {
        format_duration_since(op.started_at.as_deref(), now_ms)
    } else {
        format_duration_between(op.started_at.as_deref(), op.finished_at.as_deref())
    }
    .unwrap_or_else(|| "—".to_string());
    let op_start_ms = op
        .started_at
        .as_deref()
        .or(Some(op.created_at.as_str()))
        .and_then(parse_rfc3339_ms)
        .and_then(|v| u64::try_from(v).ok());

    let (min_seq, resource_count) = {
        let _ = *version.read();
        let tl = timeline.0.borrow();
        (tl.store.min_seq(), tl.resources.len())
    };
    let show_load_earlier = min_seq > 1 && !*earlier_exhausted.read();
    let show_load_more = !running && *has_more_tail.read();

    let sse_banner = match *sse_status.read() {
        SseStatus::Open => ("success", t("operation.sseConnected")),
        SseStatus::Reconnecting => ("warning", t("operation.sseReconnecting")),
        SseStatus::Connecting => ("info", t("logs.connecting")),
    };

    rsx! {
        div { "data-testid": "operation-detail",
            div { class: "page-header",
                div {
                    h2 { class: "page-title", "{t(\"page.operationDetail.title\")}" }
                    div { class: "flex flex-wrap items-center gap-sm mt-sm",
                        span { class: "text-mono", "{op.id}" }
                        Tag {
                            color: operation_state_color(&op.state).to_string(),
                            "{operation_state_label(&op.state)}"
                        }
                        span { class: "text-secondary",
                            "{operation_kind_label(&op.kind)}"
                            if let Some(cluster_name) = op.cluster.as_deref() {
                                " · {cluster_name}"
                            }
                        }
                        if running {
                            span { class: "text-muted", "⏱ {duration}" }
                        }
                    }
                }
                div { class: "flex items-center gap-sm",
                    Link { class: "btn", to: Route::OperationsPage {}, "{t(\"operationDetail.back\")}" }
                    if running {
                        button {
                            r#type: "button",
                            class: "btn btn-danger-outline",
                            disabled: *cancel_pending.read(),
                            onclick: move |_| cancel_modal_open.set(true),
                            "{t(\"operation.cancel\")}"
                        }
                    } else {
                        button {
                            r#type: "button",
                            class: "btn btn-primary",
                            disabled: *retry_pending.read(),
                            onclick: move |_| retry_modal_open.set(true),
                            "{t(\"operation.retry\")}"
                        }
                    }
                }
            }

            if let Some((kind, msg)) = action_notice.read().clone() {
                div { class: "mb-md",
                    Alert { kind, message: msg }
                }
            }

            if let Some(err) = op.error.as_deref().filter(|s| !s.is_empty()) {
                div { class: "mb-md",
                    Alert {
                        kind: "error".to_string(),
                        message: t("operationDetail.error"),
                        description: Some(err.to_string()),
                    }
                }
            }

            if running {
                div { class: "mb-md",
                    Alert {
                        kind: sse_banner.0.to_string(),
                        message: sse_banner.1,
                    }
                }
            }

            div { class: "card card-sm mb-md",
                div { class: "card-header", "{t(\"operationDetail.progress\")}" }
                div { class: "card-body flex-col gap-md",
                    div { class: "descriptions descriptions-cols-4",
                        div { class: "descriptions-item",
                            div { class: "descriptions-label", "{t(\"operations.column.cluster\")}" }
                            div { class: "descriptions-value",
                                if let Some(cluster_name) = op.cluster.clone() {
                                    Link {
                                        to: Route::ClusterDetailPage { name: cluster_name.clone() },
                                        "{cluster_name}"
                                    }
                                } else {
                                    "—"
                                }
                            }
                        }
                        div { class: "descriptions-item",
                            div { class: "descriptions-label", "{t(\"operations.column.kind\")}" }
                            div { class: "descriptions-value", "{operation_kind_label(&op.kind)}" }
                        }
                        div { class: "descriptions-item",
                            div { class: "descriptions-label", "{t(\"operationDetail.createdAt\")}" }
                            div { class: "descriptions-value", "{format_absolute(&op.created_at)}" }
                        }
                        div { class: "descriptions-item",
                            div { class: "descriptions-label", "{t(\"operationDetail.duration\")}" }
                            div { class: "descriptions-value", "{duration}" }
                        }
                        if let Some(started) = op.started_at.as_deref() {
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"operationDetail.startedAt\")}" }
                                div { class: "descriptions-value", "{format_absolute(started)}" }
                            }
                        }
                        if let Some(finished) = op.finished_at.as_deref() {
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"operationDetail.finishedAt\")}" }
                                div { class: "descriptions-value", "{format_absolute(finished)}" }
                            }
                        }
                        if let Some(retry_of) = op.retry_of.clone() {
                            div { class: "descriptions-item",
                                div { class: "descriptions-label", "{t(\"operationDetail.retryOf\")}" }
                                div { class: "descriptions-value text-mono",
                                    Link {
                                        to: Route::OperationDetailPage { id: retry_of.clone() },
                                        "{retry_of}"
                                    }
                                }
                            }
                        }
                        div { class: "descriptions-item",
                            div { class: "descriptions-label", "{t(\"operationDetail.actor\")}" }
                            div { class: "descriptions-value", "{op.actor}" }
                        }
                    }

                    ProgressGrid {
                        timeline: timeline.clone(),
                        grid_version: *grid_version.read(),
                        selection: grid_selection.read().clone(),
                        on_select: move |sel| grid_selection.set(sel),
                    }
                }
            }

            if resource_count > 0 {
                div { class: "card card-sm mb-md",
                    div { class: "card-body",
                        ResourceTable {
                            timeline: timeline.clone(),
                            resource_version: *resource_version.read(),
                        }
                    }
                }
            }

            div { class: "card card-sm",
                div { class: "card-body flex-col gap-sm",
                    if show_load_earlier || show_load_more {
                        div { class: "flex items-center gap-sm",
                            if show_load_earlier {
                                button {
                                    r#type: "button",
                                    class: "btn btn-sm",
                                    disabled: *loading_earlier.read(),
                                    onclick: load_earlier,
                                    "{t(\"logs.loadHistory\")}"
                                }
                            }
                            if show_load_more {
                                button {
                                    r#type: "button",
                                    class: "btn btn-sm",
                                    disabled: *loading_more.read(),
                                    onclick: load_more_tail,
                                    "{t(\"common.loading\")}"
                                }
                            }
                        }
                    }

                    LogConsole {
                        timeline: timeline.clone(),
                        version: *version.read(),
                        running,
                        op_start_ms,
                        cell_filter: grid_selection.read().clone(),
                        on_clear_cell_filter: move |_| grid_selection.set(None),
                    }
                }
            }

            // Cancel confirmation modal
            Modal {
                open: *cancel_modal_open.read(),
                title: t("operation.cancel.title"),
                on_close: move |_| cancel_modal_open.set(false),
                footer: Some(rsx! {
                    button {
                        r#type: "button",
                        class: "btn",
                        onclick: move |_| cancel_modal_open.set(false),
                        "{t(\"common.cancel\")}"
                    }
                    button {
                        r#type: "button",
                        class: "btn btn-danger",
                        disabled: *cancel_pending.read(),
                        onclick: confirm_cancel,
                        "{t(\"operation.cancel.confirm\")}"
                    }
                }),
                p { "{t(\"operation.cancel.content\")}" }
            }

            // Retry confirmation modal
            Modal {
                open: *retry_modal_open.read(),
                title: t("operation.retry.title"),
                on_close: move |_| retry_modal_open.set(false),
                footer: Some(rsx! {
                    button {
                        r#type: "button",
                        class: "btn",
                        onclick: move |_| retry_modal_open.set(false),
                        "{t(\"common.cancel\")}"
                    }
                    button {
                        r#type: "button",
                        class: "btn btn-primary",
                        disabled: *retry_pending.read(),
                        onclick: confirm_retry,
                        "{t(\"operation.retry.confirm\")}"
                    }
                }),
                p { "{t(\"operation.retry.content\")}" }
            }
        }
    }
}
