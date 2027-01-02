//! Stage × node progress matrix with severity coloring and cell-click log filtering.

use dioxus::prelude::*;

use crate::i18n::{t, t_vars};
use crate::operation::grid::{TaskCellState, CLUSTER_COLUMN};
use crate::operation::TimelineHandle;

/// Selected `(stage, node)` cell used to filter the log console.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridSelection {
    pub stage: String,
    pub node: String,
}

#[component]
pub fn ProgressGrid(
    timeline: TimelineHandle,
    grid_version: u64,
    selection: Option<GridSelection>,
    on_select: EventHandler<Option<GridSelection>>,
) -> Element {
    let _ = grid_version;
    let (stages, nodes, cells_snapshot) = {
        let tl = timeline.0.borrow();
        let g = &tl.grid;
        let stages = g.stages.clone();
        let nodes = g.nodes.clone();
        let mut cells = Vec::with_capacity(stages.len() * nodes.len());
        for stage in &stages {
            let mut row = Vec::with_capacity(nodes.len());
            for node in &nodes {
                if let Some(cell) = g.cell(stage, node) {
                    if !cell.tasks.is_empty() {
                        let task_lines: Vec<String> = cell
                            .tasks
                            .iter()
                            .map(|task| {
                                let mut s = format!("{} · {}", task.key, task.state.label());
                                if let Some(ms) = task.ms {
                                    s.push_str(&format!(" · {:.1}s", ms as f64 / 1000.0));
                                }
                                if let Some(reason) = task.reason.as_deref() {
                                    if !reason.is_empty() {
                                        s.push_str(&format!(" · {reason}"));
                                    }
                                }
                                s
                            })
                            .collect();
                        let count_str = cell.tasks.len().to_string();
                        let header = t_vars(
                            "operationDetail.grid.cellTitle",
                            &[
                                ("stage", stage.as_str()),
                                ("node", node.as_str()),
                                ("n", count_str.as_str()),
                                ("state", cell.worst.label().as_str()),
                            ],
                        );
                        let tooltip = format!("{header}\n{}", task_lines.join("\n"));
                        row.push(Some((cell.worst, cell.tasks.len(), tooltip)));
                        continue;
                    }
                }
                row.push(None);
            }
            cells.push(row);
        }
        (stages, nodes, cells)
    };

    if stages.is_empty() {
        return rsx! {
            div { "data-testid": "progress-grid", class: "text-muted",
                "{t(\"operationDetail.grid.empty\")}"
            }
        };
    }

    rsx! {
        div { "data-testid": "progress-grid", class: "progress-grid",
            table { class: "progress-grid-table",
                thead {
                    tr {
                        th { "{t(\"operationDetail.grid.stage\")}" }
                        for node in nodes.iter() {
                            {
                                let col_title = if node == CLUSTER_COLUMN {
                                    t("operationDetail.grid.cluster")
                                } else {
                                    node.clone()
                                };
                                rsx! {
                                    th { key: "{node}", title: "{col_title}", "{node}" }
                                }
                            }
                        }
                    }
                }
                tbody {
                    for (sidx, stage) in stages.iter().enumerate() {
                        tr { key: "{stage}",
                            th { "{stage}" }
                            for (nidx, node) in nodes.iter().enumerate() {
                                {
                                    let cell_opt = cells_snapshot
                                        .get(sidx)
                                        .and_then(|r| r.get(nidx))
                                        .and_then(|c| c.as_ref());
                                    if let Some((worst, count, tooltip)) = cell_opt {
                                        let selected = selection.as_ref().is_some_and(|sel| {
                                            sel.stage == *stage && sel.node == *node
                                        });
                                        let active_cls = if selected { "progress-cell-active" } else { "" };
                                        let btn_class = format!("progress-cell {} {active_cls}", worst.css_class());
                                        let stage_click = stage.clone();
                                        let node_click = node.clone();
                                        let aria_label = format!(
                                            "{stage} {node} {} {count}",
                                            worst.label()
                                        );
                                        rsx! {
                                            td { key: "{node}",
                                                button {
                                                    r#type: "button",
                                                    class: "{btn_class}",
                                                    "data-grid-stage": "{stage}",
                                                    "data-grid-node": "{node}",
                                                    "data-grid-state": "{worst.as_str()}",
                                                    "data-grid-count": "{count}",
                                                    "aria-label": "{aria_label}",
                                                    "aria-pressed": "{selected}",
                                                    title: "{tooltip}",
                                                    onclick: move |_| {
                                                        if selected {
                                                            on_select.call(None);
                                                        } else {
                                                            on_select.call(Some(GridSelection {
                                                                stage: stage_click.clone(),
                                                                node: node_click.clone(),
                                                            }));
                                                        }
                                                    },
                                                    "{count}"
                                                }
                                            }
                                        }
                                    } else {
                                        rsx! {
                                            td { key: "{node}",
                                                span { "data-empty-cell": "" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "flex flex-wrap items-center gap-sm mt-sm",
                style: "font-size: 12px; color: var(--k-text-muted);",
                for st in TaskCellState::all() {
                    span {
                        key: "{st.as_str()}",
                        class: "flex items-center gap-xs",
                        span {
                            class: "progress-cell {st.css_class()}",
                            style: "min-width: 12px; width: 12px; height: 12px; padding: 0; cursor: default;",
                        }
                        "{st.label()}"
                    }
                }
            }
        }
    }
}
