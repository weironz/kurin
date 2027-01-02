//! Virtualized dark log console capable of rendering 100,000+ rows with only
//! the visible slice (~36-48 DOM nodes) mounted at any time.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use dioxus::html::geometry::PixelsVector2D;
use dioxus::html::ScrollBehavior;
use dioxus::prelude::*;
use kurin_api::events::{Level, Stream, Timestamp};

use crate::components::primitives::{Alert, Tag};
use crate::i18n::{t, t_vars};
use crate::operation::grid::{TaskCellState, CLUSTER_COLUMN};
use crate::operation::logmodel::{
    is_group_open, serialize_events_jsonl, serialize_events_log_text, split_highlight, LogFilter,
    LogMatch, LogRowKind, RowRef, RowState, RowView,
};
use crate::operation::progress_grid::GridSelection;
use crate::operation::TimelineHandle;
use crate::platform::{download_text, sleep_ms};
use crate::utils::format::format_precise_ms;

const ROW_HEIGHT: f64 = 20.0;
const VIEWPORT_HEIGHT: f64 = 480.0;
const VISIBLE_ROWS: usize = 24; // 480px / 20px
const OVERSCAN: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimeMode {
    Absolute,
    Relative,
}

#[derive(Clone, Debug)]
struct RenderedRow {
    key: String,
    seq: u64,
    row_kind: LogRowKind,
    ts_display: String,
    ts_utc: String,
    text: String,
    level: Level,
    stream: Option<Stream>,
    grouped: bool,
    is_error: bool,
    is_header: bool,
    group_id: Option<String>,
    group_open: bool,
    group_state: Option<TaskCellState>,
    group_reason: Option<String>,
    group_line_count: usize,
    terminal_label: Option<String>,
}

fn format_relative_ms(ts: Timestamp, start_ms: u64) -> String {
    let total_ms = ts.millis().saturating_sub(start_ms);
    let ms_part = total_ms % 1000;
    let total_sec = total_ms / 1000;
    let sec = total_sec % 60;
    let min = (total_sec / 60) % 60;
    let hr = total_sec / 3600;
    if hr > 0 {
        format!("+{hr}:{min:02}:{sec:02}.{ms_part:03}")
    } else {
        format!("+{min:02}:{sec:02}.{ms_part:03}")
    }
}

fn level_color(level: Level) -> &'static str {
    match level {
        Level::Trace => "#6e7681",
        Level::Debug => "#8b949e",
        Level::Info => "#c9d1d9",
        Level::Warn => "#e3b341",
        Level::Error => "#ff7b72",
    }
}

fn stream_color(stream: Stream) -> &'static str {
    match stream {
        Stream::Kurin => "#a5d6ff",
        Stream::Stdout => "#7ee787",
        Stream::Stderr => "#ff7b72",
    }
}

#[component]
pub fn LogConsole(
    timeline: TimelineHandle,
    version: u64,
    running: bool,
    op_start_ms: Option<u64>,
    cell_filter: Option<GridSelection>,
    on_clear_cell_filter: EventHandler<()>,
) -> Element {
    let mut node_filter = use_signal(String::new);
    let mut stage_filter = use_signal(String::new);
    let mut task_filter = use_signal(String::new);
    let mut level_filter = use_signal(String::new);
    let mut stream_filter = use_signal(String::new);
    let mut errors_only = use_signal(|| false);
    let mut query = use_signal(String::new);
    let mut match_index = use_signal(|| 0usize);
    let mut time_mode = use_signal(|| TimeMode::Absolute);
    let mut follow = use_signal(|| true);
    let mut auto_paused_by_error = use_signal(|| false);
    let mut seen_error_pause = use_signal(|| false);
    let mut open_groups: Signal<HashMap<String, bool>> = use_signal(HashMap::new);
    let mut scroll_top = use_signal(|| 0.0f64);
    let mut viewport_el: Signal<Option<Rc<MountedData>>> = use_signal(|| None);
    let mut download_open = use_signal(|| false);
    let mut notice: Signal<Option<String>> = use_signal(|| None);
    let latest_row_count = use_hook(|| Rc::new(Cell::new(0usize)));

    let effective_filter = {
        let cf = cell_filter.clone();
        let node = match cf.as_ref().map(|c| c.node.as_str()) {
            Some(n) if !n.is_empty() => Some(n.to_string()),
            Some(_) => Some(CLUSTER_COLUMN.to_string()),
            None => {
                let s = node_filter.read();
                if s.is_empty() {
                    None
                } else {
                    Some(s.clone())
                }
            }
        };
        let stage = match cf.as_ref().map(|c| c.stage.as_str()) {
            Some(st) if !st.is_empty() => Some(st.to_string()),
            _ => {
                let s = stage_filter.read();
                if s.is_empty() {
                    None
                } else {
                    Some(s.clone())
                }
            }
        };
        let task = {
            let s = task_filter.read();
            if s.is_empty() {
                None
            } else {
                Some(s.clone())
            }
        };
        let min_level = {
            let s = level_filter.read();
            Level::parse(&s)
        };
        let stream = match stream_filter.read().as_str() {
            "kurin" => Some(Stream::Kurin),
            "stdout" => Some(Stream::Stdout),
            "stderr" => Some(Stream::Stderr),
            _ => None,
        };
        LogFilter {
            node,
            stage,
            task,
            min_level,
            stream,
            errors_only: *errors_only.read(),
            query: query.read().clone(),
        }
    };

    let (nodes, stages, tasks, total_events, first_event_ms, has_error) = {
        let _ = version;
        let tl = timeline.0.borrow();
        (
            tl.log_model.sorted_nodes(),
            tl.log_model.sorted_stages(),
            tl.log_model.sorted_tasks(),
            tl.store.len(),
            tl.store.events().first().map(|e| e.ts.millis()),
            tl.log_model.has_error() || tl.grid.has_warning_or_error(),
        )
    };

    let flattened: Vec<RowRef> = {
        let _ = version;
        let tl = timeline.0.borrow();
        let og = open_groups.read();
        tl.log_model.flatten_log(&effective_filter, &og, false)
    };
    let row_count = flattened.len();
    latest_row_count.set(row_count);

    let matches: Vec<LogMatch> = {
        let _ = version;
        if effective_filter.query.trim().is_empty() {
            Vec::new()
        } else {
            timeline.0.borrow().log_model.search_rows(&effective_filter)
        }
    };
    let match_seq_set: HashSet<u64> = matches.iter().map(|m| m.seq).collect();
    let current_match_seq = if matches.is_empty() {
        None
    } else {
        Some(matches[*match_index.read() % matches.len()].seq)
    };

    // Auto-pause follow once on the first error while running.
    use_effect(use_reactive!(|(running, has_error)| {
        if !running {
            if *seen_error_pause.peek() {
                seen_error_pause.set(false);
            }
            return;
        }
        if has_error && !*seen_error_pause.peek() {
            seen_error_pause.set(true);
            if *follow.peek() {
                follow.set(false);
                auto_paused_by_error.set(true);
            }
        }
    }));

    // Auto-scroll to bottom when follow mode is active and row count updates.
    use_effect(use_reactive!(|(row_count,)| {
        if !*follow.peek() || row_count == 0 {
            return;
        }
        let max_scroll = (row_count as f64 * ROW_HEIGHT - VIEWPORT_HEIGHT).max(0.0);
        scroll_top.set(max_scroll);
        if let Some(el) = viewport_el.peek().clone() {
            spawn(async move {
                let _ = el
                    .scroll(
                        PixelsVector2D::new(0.0, max_scroll),
                        ScrollBehavior::Instant,
                    )
                    .await;
            });
        }
    }));

    let scroll_to_seq = {
        let timeline = timeline.clone();
        let filter_snapshot = effective_filter.clone();
        move |seq: u64, group_id: Option<String>| {
            let mut next_open = open_groups.peek().clone();
            if let Some(gid) = group_id {
                if next_open.get(&gid) != Some(&true) {
                    next_open.insert(gid, true);
                    open_groups.set(next_open.clone());
                    notice.set(Some(t("logs.search.openGroup")));
                }
            }
            let (idx_opt, expanded_len) = {
                let tl = timeline.0.borrow();
                let flat = tl
                    .log_model
                    .flatten_log(&filter_snapshot, &next_open, false);
                let idx = flat
                    .iter()
                    .position(|&rref| tl.log_model.resolve(rref).seq() == seq);
                (idx, flat.len())
            };
            if let Some(row_idx) = idx_opt {
                follow.set(false);
                auto_paused_by_error.set(false);
                let max_scroll = (expanded_len as f64 * ROW_HEIGHT - VIEWPORT_HEIGHT).max(0.0);
                let target_y = (row_idx as f64 * ROW_HEIGHT).clamp(0.0, max_scroll);
                scroll_top.set(target_y);
                if let Some(el) = viewport_el.peek().clone() {
                    spawn(async move {
                        let _ = el
                            .scroll(PixelsVector2D::new(0.0, target_y), ScrollBehavior::Instant)
                            .await;
                        sleep_ms(16).await;
                        let _ = el
                            .scroll(PixelsVector2D::new(0.0, target_y), ScrollBehavior::Instant)
                            .await;
                    });
                }
            }
        }
    };

    let jump_match = {
        let matches = matches.clone();
        let mut scroll_to_seq = scroll_to_seq.clone();
        move |dir: isize| {
            if matches.is_empty() {
                return;
            }
            let len = matches.len() as isize;
            let cur = (*match_index.peek() % matches.len()) as isize;
            let next = ((cur + dir).rem_euclid(len)) as usize;
            match_index.set(next);
            let m = &matches[next];
            scroll_to_seq(m.seq, m.group_id.clone());
        }
    };

    let jump_first_error = {
        let timeline = timeline.clone();
        let filter_snapshot = effective_filter.clone();
        let mut scroll_to_seq = scroll_to_seq.clone();
        move |_| {
            let found = timeline
                .0
                .borrow()
                .log_model
                .find_first_error(&filter_snapshot);
            if let Some(m) = found {
                notice.set(None);
                scroll_to_seq(m.seq, m.group_id);
            } else {
                notice.set(Some(t("logs.search.noError")));
            }
        }
    };

    let back_to_latest = {
        let latest_row_count = Rc::clone(&latest_row_count);
        move || {
            auto_paused_by_error.set(false);
            follow.set(true);
            let rc = latest_row_count.get();
            let max_scroll = (rc as f64 * ROW_HEIGHT - VIEWPORT_HEIGHT).max(0.0);
            scroll_top.set(max_scroll);
            if let Some(el) = viewport_el.peek().clone() {
                spawn(async move {
                    let _ = el
                        .scroll(
                            PixelsVector2D::new(0.0, max_scroll),
                            ScrollBehavior::Instant,
                        )
                        .await;
                });
            }
        }
    };

    // Compute visible virtual window (only ~36-48 DOM nodes mounted even at 100k lines).
    let cur_scroll = *scroll_top.read();
    let total_height = row_count as f64 * ROW_HEIGHT;
    let first = (cur_scroll / ROW_HEIGHT).floor().max(0.0) as usize;
    let start = first.saturating_sub(OVERSCAN);
    let end = (first + VISIBLE_ROWS + OVERSCAN).min(row_count);
    let mode = *time_mode.read();
    let start_ms = op_start_ms.or(first_event_ms).unwrap_or(0);
    let active_query = query.read().clone();

    let visible_rows: Vec<(usize, RenderedRow)> = {
        let tl = timeline.0.borrow();
        let og = open_groups.read();
        let mut out = Vec::with_capacity(end.saturating_sub(start));
        for (idx, &rref) in flattened[start..end].iter().enumerate() {
            let row_idx = start + idx;
            let view = tl.log_model.resolve(rref);
            let ts = view.ts();
            let ts_utc = ts.format_rfc3339();
            let ts_display = match mode {
                TimeMode::Absolute => ts.format_hms_ms(),
                TimeMode::Relative => format_relative_ms(ts, start_ms),
            };
            let rendered = match view {
                RowView::Header(g) => RenderedRow {
                    key: format!("g-{}-{}", g.start_seq, g.task_id),
                    seq: g.start_seq,
                    row_kind: LogRowKind::Task,
                    ts_display,
                    ts_utc,
                    text: g.task_id.clone(),
                    level: g.header_level(),
                    stream: None,
                    grouped: false,
                    is_error: g.state == TaskCellState::Failed,
                    is_header: true,
                    group_id: Some(g.task_id.clone()),
                    group_open: is_group_open(g, &og, false),
                    group_state: Some(g.state),
                    group_reason: g.reason.clone(),
                    group_line_count: g.children.len(),
                    terminal_label: None,
                },
                RowView::Row(row) => {
                    let terminal_label = if row.row_kind == LogRowKind::Terminal {
                        Some(match row.state {
                            Some(RowState::Task(TaskCellState::Failed)) => t_vars(
                                "logs.task.failed",
                                &[("reason", row.reason.as_deref().unwrap_or(""))],
                            ),
                            Some(st) => {
                                let ms_str = row.ms.map_or_else(
                                    || "—".to_string(),
                                    |m| format_precise_ms(m as f64),
                                );
                                t_vars(
                                    "logs.task.ended",
                                    &[("state", st.as_str()), ("ms", ms_str.as_str())],
                                )
                            }
                            None => String::new(),
                        })
                    } else if row.row_kind == LogRowKind::OpState {
                        let st_str = row.state.map_or("", RowState::as_str);
                        Some(match row.reason.as_deref().filter(|s| !s.is_empty()) {
                            Some(err) => {
                                t_vars("logs.opstate.error", &[("state", st_str), ("error", err)])
                            }
                            None => t_vars("logs.opstate", &[("state", st_str)]),
                        })
                    } else {
                        None
                    };
                    RenderedRow {
                        key: format!("r-{}-{row_idx}", row.seq),
                        seq: row.seq,
                        row_kind: row.row_kind,
                        ts_display,
                        ts_utc,
                        text: tl.log_model.row_search_text(rref),
                        level: row.level,
                        stream: row.stream,
                        grouped: row.grouped,
                        is_error: row.is_error(),
                        is_header: false,
                        group_id: row
                            .group_idx
                            .and_then(|gi| tl.log_model.group_by_idx(gi))
                            .map(|g| g.task_id.clone()),
                        group_open: false,
                        group_state: None,
                        group_reason: row.reason.clone(),
                        group_line_count: 0,
                        terminal_label,
                    }
                }
            };
            out.push((row_idx, rendered));
        }
        out
    };

    let do_download = {
        let timeline = timeline.clone();
        let flattened = flattened.clone();
        move |is_jsonl: bool, visible_only: bool| {
            download_open.set(false);
            let tl = timeline.0.borrow();
            let (filename, mime, content) = if is_jsonl {
                let c = if visible_only {
                    tl.log_model.serialize_rows_jsonl(&flattened)
                } else {
                    serialize_events_jsonl(tl.store.events())
                };
                ("kurin-log.jsonl", "application/x-ndjson;charset=utf-8", c)
            } else {
                let c = if visible_only {
                    tl.log_model.serialize_rows_log_text(&flattened)
                } else {
                    serialize_events_log_text(tl.store.events())
                };
                ("kurin.log", "text/plain;charset=utf-8", c)
            };
            download_text(filename, &content, mime);
        }
    };

    let match_status_text = if matches.is_empty() {
        t("logs.search.noMatch")
    } else {
        let i_str = ((*match_index.read() % matches.len()) + 1).to_string();
        let n_str = matches.len().to_string();
        t_vars("logs.search.match", &[("i", &i_str), ("n", &n_str)])
    };

    rsx! {
        div { "data-testid": "log-console", class: "log-console",
            // Toolbar
            div { class: "log-toolbar",
                select {
                    class: "select select-sm",
                    "data-filter": "node",
                    value: "{node_filter}",
                    onchange: move |ev| node_filter.set(ev.value()),
                    option { value: "", "{t(\"logs.filter.node\")}" }
                    for n in nodes.iter() {
                        option { key: "{n}", value: "{n}", "{n}" }
                    }
                }
                select {
                    class: "select select-sm",
                    "data-filter": "stage",
                    value: "{stage_filter}",
                    onchange: move |ev| stage_filter.set(ev.value()),
                    option { value: "", "{t(\"logs.filter.stage\")}" }
                    for s in stages.iter() {
                        option { key: "{s}", value: "{s}", "{s}" }
                    }
                }
                select {
                    class: "select select-sm",
                    "data-filter": "task",
                    style: "min-width: 150px;",
                    value: "{task_filter}",
                    onchange: move |ev| task_filter.set(ev.value()),
                    option { value: "", "{t(\"logs.filter.task\")}" }
                    for tk in tasks.iter() {
                        option { key: "{tk}", value: "{tk}", "{tk}" }
                    }
                }
                select {
                    class: "select select-sm",
                    "data-filter": "level",
                    value: "{level_filter}",
                    onchange: move |ev| level_filter.set(ev.value()),
                    option { value: "", "{t(\"logs.filter.level\")}" }
                    option { value: "debug", "{t(\"logs.level.debug\")}" }
                    option { value: "info", "{t(\"logs.level.info\")}" }
                    option { value: "warn", "{t(\"logs.level.warn\")}" }
                    option { value: "error", "{t(\"logs.level.error\")}" }
                }
                select {
                    class: "select select-sm",
                    "data-filter": "stream",
                    value: "{stream_filter}",
                    onchange: move |ev| stream_filter.set(ev.value()),
                    option { value: "", "{t(\"logs.filter.streamAll\")}" }
                    option { value: "kurin", "{t(\"logs.stream.kurin\")}" }
                    option { value: "stdout", "{t(\"logs.stream.stdout\")}" }
                    option { value: "stderr", "{t(\"logs.stream.stderr\")}" }
                }
                label {
                    class: "checkbox",
                    style: "color: #c9d1d9; font-size: 12px;",
                    input {
                        r#type: "checkbox",
                        "data-filter": "errorsOnly",
                        checked: *errors_only.read(),
                        onchange: move |ev| errors_only.set(ev.checked()),
                    }
                    "{t(\"logs.filter.errorsOnly\")}"
                }
                input {
                    r#type: "search",
                    class: "input input-sm",
                    "data-filter": "search",
                    style: "min-width: 190px;",
                    placeholder: "{t(\"logs.search.placeholder\")}",
                    value: "{query}",
                    oninput: move |ev| {
                        query.set(ev.value());
                        match_index.set(0);
                    },
                    onkeydown: {
                        let mut jump_match = jump_match.clone();
                        move |ev: KeyboardEvent| {
                            if ev.key() == Key::Enter {
                                jump_match(1);
                            }
                        }
                    },
                }
                if !active_query.trim().is_empty() {
                    div { class: "flex items-center gap-xs",
                        button {
                            r#type: "button",
                            class: "btn btn-sm",
                            aria_label: "{t(\"logs.search.prev\")}",
                            onclick: {
                                let mut jump_match = jump_match.clone();
                                move |_| jump_match(-1)
                            },
                            "↑"
                        }
                        button {
                            r#type: "button",
                            class: "btn btn-sm",
                            aria_label: "{t(\"logs.search.next\")}",
                            onclick: {
                                let mut jump_match = jump_match.clone();
                                move |_| jump_match(1)
                            },
                            "↓"
                        }
                        span { style: "font-size: 12px; color: #8b949e;", "{match_status_text}" }
                    }
                }
                button {
                    r#type: "button",
                    class: "btn btn-sm",
                    onclick: jump_first_error,
                    "{t(\"logs.search.jumpError\")}"
                }
                button {
                    r#type: "button",
                    class: if *follow.read() { "btn btn-sm btn-primary" } else { "btn btn-sm" },
                    style: if *follow.read() { "background: #1677ff; border-color: #1677ff; color: #fff;" } else { "" },
                    "data-testid": "follow-button",
                    onclick: {
                        let mut back_to_latest = back_to_latest.clone();
                        move |_| {
                            if *follow.peek() {
                                follow.set(false);
                            } else {
                                back_to_latest();
                            }
                        }
                    },
                    if *follow.read() {
                        "{t(\"logs.follow\")}"
                    } else {
                        "{t(\"logs.backToLatest\")}"
                    }
                }
                button {
                    r#type: "button",
                    class: if mode == TimeMode::Relative { "btn btn-sm btn-primary" } else { "btn btn-sm" },
                    style: if mode == TimeMode::Relative { "background: #1677ff; border-color: #1677ff; color: #fff;" } else { "" },
                    "data-testid": "time-mode-button",
                    onclick: move |_| {
                        let next = match *time_mode.peek() {
                            TimeMode::Absolute => TimeMode::Relative,
                            TimeMode::Relative => TimeMode::Absolute,
                        };
                        time_mode.set(next);
                    },
                    "{t(\"logs.timeMode\")}"
                }
                // Download dropdown
                div { style: "position: relative;",
                    button {
                        r#type: "button",
                        class: "btn btn-sm",
                        "data-testid": "download-menu-button",
                        onclick: move |_| {
                            let cur = *download_open.peek();
                            download_open.set(!cur);
                        },
                        "{t(\"logs.download\")} ▾"
                    }
                    if *download_open.read() {
                        div {
                            style: "position: absolute; right: 0; top: 32px; z-index: 40; min-width: 210px; background: #161b22; border: 1px solid #30363d; border-radius: 6px; padding: 6px; display: flex; flex-direction: column; gap: 4px; box-shadow: 0 8px 24px rgba(0,0,0,0.4);",
                            if running {
                                div {
                                    style: "font-size: 11px; color: #8b949e; padding: 2px 6px 4px; border-bottom: 1px solid #30363d;",
                                    "{t(\"operation.download.runningHint\")}"
                                }
                            }
                            button {
                                r#type: "button",
                                class: "btn btn-sm",
                                style: "justify-content: flex-start;",
                                onclick: {
                                    let mut dl = do_download.clone();
                                    move |_| dl(false, true)
                                },
                                {
                                    let n = row_count.to_string();
                                    format!(".log · {}", t_vars("logs.download.visible", &[("n", &n)]))
                                }
                            }
                            button {
                                r#type: "button",
                                class: "btn btn-sm",
                                style: "justify-content: flex-start;",
                                onclick: {
                                    let mut dl = do_download.clone();
                                    move |_| dl(false, false)
                                },
                                {
                                    let n = total_events.to_string();
                                    format!(".log · {}", t_vars("logs.download.all", &[("n", &n)]))
                                }
                            }
                            button {
                                r#type: "button",
                                class: "btn btn-sm",
                                style: "justify-content: flex-start;",
                                onclick: {
                                    let mut dl = do_download.clone();
                                    move |_| dl(true, true)
                                },
                                {
                                    let n = row_count.to_string();
                                    format!(".jsonl · {}", t_vars("logs.download.visible", &[("n", &n)]))
                                }
                            }
                            button {
                                r#type: "button",
                                class: "btn btn-sm",
                                style: "justify-content: flex-start;",
                                onclick: {
                                    let mut dl = do_download.clone();
                                    move |_| dl(true, false)
                                },
                                {
                                    let n = total_events.to_string();
                                    format!(".jsonl · {}", t_vars("logs.download.all", &[("n", &n)]))
                                }
                            }
                        }
                    }
                }
            }

            // Banners
            if let Some(cf) = cell_filter.as_ref() {
                {
                    let node_lbl = if cf.node.is_empty() || cf.node == CLUSTER_COLUMN {
                        t("operationDetail.grid.cluster")
                    } else {
                        cf.node.clone()
                    };
                    let msg = t_vars(
                        "operationDetail.gridFilter.active",
                        &[("stage", cf.stage.as_str()), ("node", node_lbl.as_str())],
                    );
                    rsx! {
                        div {
                            class: "flex-between gap-sm",
                            style: "padding: 6px 12px; background: #1c2d42; border-bottom: 1px solid #30363d; font-size: 12px; color: #c9d1d9;",
                            span { "{msg}" }
                            button {
                                r#type: "button",
                                class: "btn btn-sm",
                                onclick: move |_| on_clear_cell_filter.call(()),
                                "{t(\"operationDetail.gridFilter.clear\")}"
                            }
                        }
                    }
                }
            }

            if !*follow.read() {
                div {
                    class: "flex-between gap-sm",
                    style: if *auto_paused_by_error.read() {
                        "padding: 6px 12px; background: #3b2e13; border-bottom: 1px solid #6e5418; font-size: 12px; color: #f2cc60;"
                    } else {
                        "padding: 6px 12px; background: #161b22; border-bottom: 1px solid #30363d; font-size: 12px; color: #c9d1d9;"
                    },
                    span { "{t(\"logs.followPaused\")}" }
                    button {
                        r#type: "button",
                        class: "btn btn-sm btn-primary",
                        onclick: {
                            let mut back_to_latest = back_to_latest.clone();
                            move |_| back_to_latest()
                        },
                        "{t(\"logs.backToLatest\")}"
                    }
                }
            }

            if let Some(msg) = notice.read().clone() {
                div { style: "padding: 4px 12px; border-bottom: 1px solid #30363d;",
                    Alert { kind: "info".to_string(), message: msg }
                }
            }

            // Virtualized viewport: fixed 480px height, 20px rows, overscan 12
            div {
                "data-testid": "log-viewport",
                class: "log-viewport",
                style: "height: 480px; max-height: 480px; overflow-y: auto; position: relative; padding: 0; background: #0d1117;",
                onmounted: move |ev| {
                    viewport_el.set(Some(ev.data()));
                },
                onscroll: {
                    let latest_row_count = Rc::clone(&latest_row_count);
                    move |_| {
                        if let Some(el) = viewport_el.read().clone() {
                            let latest_row_count = Rc::clone(&latest_row_count);
                            spawn(async move {
                                if let Ok(offset) = el.get_scroll_offset().await {
                                    let y = offset.y.max(0.0);
                                    let rc = latest_row_count.get();
                                    let max_scroll = (rc as f64 * ROW_HEIGHT - VIEWPORT_HEIGHT).max(0.0);
                                    if (y - *scroll_top.peek()).abs() >= 1.0 {
                                        scroll_top.set(y);
                                    }
                                    let at_bottom = max_scroll - y < 4.0;
                                    if !at_bottom && *follow.peek() {
                                        follow.set(false);
                                        auto_paused_by_error.set(false);
                                    }
                                }
                            });
                        }
                    }
                },
                if row_count == 0 {
                    div { style: "padding: 16px 12px; color: #8b949e; font-size: 12px;",
                        "{t(\"logs.empty\")}"
                    }
                } else {
                    div {
                        style: "position: relative; height: {total_height}px; width: 100%;",
                        for (row_idx, row) in visible_rows {
                            {
                                let top_px = row_idx as f64 * ROW_HEIGHT;
                                let is_cur_match = current_match_seq == Some(row.seq);
                                let is_match = !active_query.trim().is_empty() && match_seq_set.contains(&row.seq);
                                let bg = if is_cur_match {
                                    "#613617"
                                } else if row.is_error {
                                    "#2d1117"
                                } else if row.row_kind == LogRowKind::Stage {
                                    "#161b22"
                                } else {
                                    "transparent"
                                };
                                let row_style = format!(
                                    "position: absolute; top: 0; left: 0; right: 0; height: 20px; line-height: 20px; transform: translateY({top_px}px); white-space: pre; overflow: hidden; text-overflow: ellipsis; background: {bg}; font-family: var(--k-font-mono); font-size: 12px;"
                                );
                                if row.is_header {
                                    let gid = row.group_id.clone().unwrap_or_default();
                                    let gid_toggle = gid.clone();
                                    let open = row.group_open;
                                    let caret = if open { "▾" } else { "▸" };
                                    let hdr_color = match row.group_state {
                                        Some(TaskCellState::Failed) => "#ff7b72",
                                        Some(TaskCellState::Warn) => "#e3b341",
                                        Some(TaskCellState::Running) => "#79c0ff",
                                        _ => "#c9d1d9",
                                    };
                                    let n_lines = row.group_line_count.to_string();
                                    let lines_lbl = t_vars("logs.task.lines", &[("n", &n_lines)]);
                                    rsx! {
                                        div {
                                            key: "{row.key}",
                                            "data-seq": "{row.seq}",
                                            "data-row-kind": "task",
                                            "data-task-header": "{gid}",
                                            role: "button",
                                            "aria-expanded": "{open}",
                                            title: "{row.ts_utc}",
                                            style: "{row_style} display: flex; align-items: center; gap: 6px; padding: 0 12px; color: {hdr_color}; cursor: pointer;",
                                            onclick: move |_| {
                                                let mut next = open_groups.peek().clone();
                                                next.insert(gid_toggle.clone(), !open);
                                                open_groups.set(next);
                                            },
                                            span { style: "color: #8b949e; width: 10px;", "{caret}" }
                                            span { class: "log-ts", "{row.ts_display}" }
                                            span { "{row.text}" }
                                            if row.group_state == Some(TaskCellState::Running) {
                                                Tag { color: "processing".to_string(), "{t(\"logs.task.running\")}" }
                                            }
                                            if row.group_line_count > 0 {
                                                span { style: "color: #8b949e; font-size: 11px;", "({lines_lbl})" }
                                            }
                                            if let Some(reason) = row.group_reason.as_deref().filter(|s| !s.is_empty()) {
                                                if row.group_state == Some(TaskCellState::Failed) {
                                                    span { style: "color: #ff7b72;", "{reason}" }
                                                }
                                            }
                                        }
                                    }
                                } else {
                                    let indent = if row.grouped { 28 } else { 12 };
                                    let fg = match row.stream {
                                        Some(st) if row.row_kind == LogRowKind::Line => stream_color(st),
                                        _ => level_color(row.level),
                                    };
                                    let display_text = row
                                        .terminal_label
                                        .clone()
                                        .unwrap_or_else(|| row.text.clone());
                                    let parts: Vec<(String, bool)> = split_highlight(&display_text, &active_query)
                                        .into_iter()
                                        .map(|(s, hit)| (s.to_string(), hit))
                                        .collect();
                                    rsx! {
                                        div {
                                            key: "{row.key}",
                                            "data-seq": "{row.seq}",
                                            "data-log-line": "{row.seq}",
                                            title: "{row.ts_utc}",
                                            style: "{row_style} display: flex; align-items: center; gap: 8px; padding: 0 12px 0 {indent}px; color: {fg};",
                                            span {
                                                "data-log-time": "",
                                                class: "log-ts",
                                                title: "{row.ts_utc}",
                                                style: "flex-shrink: 0;",
                                                "{row.ts_display}"
                                            }
                                            if let Some(st) = row.stream {
                                                if row.row_kind == LogRowKind::Line && st != Stream::Kurin {
                                                    span {
                                                        style: format!("flex-shrink: 0; font-size: 10px; color: {};", stream_color(st)),
                                                        if st == Stream::Stdout { "OUT" } else { "ERR" }
                                                    }
                                                }
                                            }
                                            span {
                                                style: "overflow: hidden; text-overflow: ellipsis; white-space: pre;",
                                                for (pidx, (seg, hit)) in parts.into_iter().enumerate() {
                                                    if hit {
                                                        mark {
                                                            key: "{pidx}",
                                                            class: "log-highlight",
                                                            "data-highlight": "true",
                                                            style: if is_cur_match {
                                                                "background: #f2cc60; color: #0d1117; border-radius: 2px;"
                                                            } else {
                                                                "background: rgba(242,204,96,0.35); color: #f0f6fc; border-radius: 2px;"
                                                            },
                                                            "{seg}"
                                                        }
                                                    } else {
                                                        span {
                                                            key: "{pidx}",
                                                            style: if is_match { "border-bottom: 1px dotted #f2cc60;" } else { "" },
                                                            "{seg}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
