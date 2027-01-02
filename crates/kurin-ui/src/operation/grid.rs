//! Stage × node progress grid aggregation with monotonic state ranking.

use std::collections::HashMap;

use kurin_api::events::{Body, Envelope, Timestamp};

use crate::i18n::t;

/// Column identifier used for cluster-level tasks (keys without `@<node>`).
pub const CLUSTER_COLUMN: &str = "—";

/// Task/cell state ordered strictly by severity rank:
/// `Pending < Running < Skipped < Reconciled < Done < Warn < Failed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TaskCellState {
    Pending = 0,
    Running = 1,
    Skipped = 2,
    Reconciled = 3,
    Done = 4,
    Warn = 5,
    Failed = 6,
}

impl TaskCellState {
    pub fn rank(self) -> u8 {
        self as u8
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TaskCellState::Pending => "pending",
            TaskCellState::Running => "running",
            TaskCellState::Skipped => "skipped",
            TaskCellState::Reconciled => "reconciled",
            TaskCellState::Done => "done",
            TaskCellState::Warn => "warn",
            TaskCellState::Failed => "failed",
        }
    }

    pub fn css_class(self) -> &'static str {
        match self {
            TaskCellState::Pending => "progress-cell-pending",
            TaskCellState::Running => "progress-cell-running",
            TaskCellState::Skipped => "progress-cell-skipped",
            TaskCellState::Reconciled => "progress-cell-reconciled",
            TaskCellState::Done => "progress-cell-done",
            TaskCellState::Warn => "progress-cell-warn",
            TaskCellState::Failed => "progress-cell-failed",
        }
    }

    pub fn label(self) -> String {
        let key = match self {
            TaskCellState::Pending => "operationDetail.cellState.pending",
            TaskCellState::Running => "operationDetail.cellState.running",
            TaskCellState::Skipped => "operationDetail.cellState.skipped",
            TaskCellState::Reconciled => "operationDetail.cellState.reconciled",
            TaskCellState::Done => "operationDetail.cellState.done",
            TaskCellState::Warn => "operationDetail.cellState.warn",
            TaskCellState::Failed => "operationDetail.cellState.failed",
        };
        t(key)
    }

    pub fn all() -> [TaskCellState; 7] {
        [
            TaskCellState::Pending,
            TaskCellState::Running,
            TaskCellState::Skipped,
            TaskCellState::Reconciled,
            TaskCellState::Done,
            TaskCellState::Warn,
            TaskCellState::Failed,
        ]
    }
}

/// Components parsed from a task key `<stage>/<kind>@<node>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedTaskKey {
    pub stage: String,
    pub kind: String,
    pub node: Option<String>,
}

/// Parse `<stage>/<kind>@<node>` (no `@` yields `node: None`, mapped to [`CLUSTER_COLUMN`]).
pub fn parse_task_key(key: &str) -> ParsedTaskKey {
    let (head, node) = match key.rsplit_once('@') {
        Some((h, n)) if !n.is_empty() => (h, Some(n.to_string())),
        Some((h, _)) => (h, None),
        None => (key, None),
    };
    let (stage, kind) = match head.split_once('/') {
        Some((s, k)) => (s.to_string(), k.to_string()),
        None => (head.to_string(), head.to_string()),
    };
    ParsedTaskKey { stage, kind, node }
}

/// One task tracked inside a `(stage, node)` grid cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRun {
    pub key: String,
    pub kind: String,
    pub stage: String,
    pub node: Option<String>,
    pub state: TaskCellState,
    pub ms: Option<u64>,
    pub reason: Option<String>,
    pub started_ts: Option<Timestamp>,
}

/// One `(stage, node)` matrix cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridCell {
    pub stage: String,
    pub node: String,
    pub tasks: Vec<TaskRun>,
    pub worst: TaskCellState,
}

/// Aggregated stage × node progress matrix.
#[derive(Clone, Debug, Default)]
pub struct GridModel {
    pub stages: Vec<String>,
    pub nodes: Vec<String>,
    pub cells: Vec<GridCell>,
    index: HashMap<(String, String), usize>,
    tasks: HashMap<String, (usize, usize)>,
}

impl GridModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.stages.clear();
        self.nodes.clear();
        self.cells.clear();
        self.index.clear();
        self.tasks.clear();
    }

    /// Look up the cell for `(stage, node)`. Pass [`CLUSTER_COLUMN`] for cluster-level tasks.
    pub fn cell(&self, stage: &str, node: &str) -> Option<&GridCell> {
        let idx = *self.index.get(&(stage.to_string(), node.to_string()))?;
        self.cells.get(idx)
    }

    /// Look up a tracked task by its key.
    pub fn task(&self, key: &str) -> Option<&TaskRun> {
        let &(cell_idx, task_idx) = self.tasks.get(key)?;
        self.cells.get(cell_idx)?.tasks.get(task_idx)
    }

    /// Whether any task in the grid is currently in `Warn` or `Failed` state.
    pub fn has_warning_or_error(&self) -> bool {
        self.cells.iter().any(|c| c.worst >= TaskCellState::Warn)
    }

    /// Apply an event envelope to the grid. Returns `true` if a task lifecycle event touched the grid.
    pub fn apply_event(&mut self, ev: &Envelope) -> bool {
        let (key, event_node, event_phase, state, ms, reason, started_ts) = match &ev.body {
            Body::TaskStart { key, node, phase } => (
                key.as_str(),
                node.as_str(),
                Some(phase.as_str()),
                TaskCellState::Running,
                None,
                None,
                Some(ev.ts),
            ),
            Body::TaskSkipped {
                key,
                node,
                phase,
                reason,
            } => (
                key.as_str(),
                node.as_str(),
                Some(phase.as_str()),
                TaskCellState::Skipped,
                None,
                reason.as_deref(),
                None,
            ),
            Body::TaskDone {
                key,
                node,
                phase,
                ms,
            } => (
                key.as_str(),
                node.as_str(),
                Some(phase.as_str()),
                TaskCellState::Done,
                Some(*ms),
                None,
                None,
            ),
            Body::TaskReconciled { key, node, phase } => (
                key.as_str(),
                node.as_str(),
                Some(phase.as_str()),
                TaskCellState::Reconciled,
                None,
                None,
                None,
            ),
            Body::TaskFailed {
                key,
                node,
                phase,
                reason,
            } => (
                key.as_str(),
                node.as_str(),
                Some(phase.as_str()),
                TaskCellState::Failed,
                None,
                Some(reason.as_str()),
                None,
            ),
            Body::TaskWarn { key, node, message } => (
                key.as_str(),
                node.as_str(),
                None,
                TaskCellState::Warn,
                None,
                Some(message.as_str()),
                None,
            ),
            _ => return false,
        };

        // Fast path for existing tasks: monotonic rank protection (never downgrade).
        if let Some(&(cell_idx, task_idx)) = self.tasks.get(key) {
            let cell = &mut self.cells[cell_idx];
            let existing = &mut cell.tasks[task_idx];
            if state.rank() < existing.state.rank() {
                return false;
            }
            let changed_state = state != existing.state;
            existing.state = state;
            if let Some(m) = ms {
                existing.ms = Some(m);
            }
            if let Some(r) = reason {
                existing.reason = Some(r.to_string());
            }
            if let Some(ts) = started_ts {
                existing.started_ts = Some(ts);
            }
            if state.rank() > cell.worst.rank() {
                cell.worst = state;
            }
            return changed_state || ms.is_some() || reason.is_some();
        }

        let parsed = parse_task_key(key);
        let stage = match event_phase {
            Some(phase) if !phase.is_empty() && !key.contains('/') => phase.to_string(),
            Some(phase) if !phase.is_empty() && parsed.stage.is_empty() => phase.to_string(),
            _ => parsed.stage,
        };
        let node_opt = if !event_node.is_empty() && event_node != CLUSTER_COLUMN {
            Some(event_node.to_string())
        } else {
            parsed.node
        };
        let col = node_opt.as_deref().unwrap_or(CLUSTER_COLUMN).to_string();

        if !self.stages.iter().any(|s| s == &stage) {
            self.stages.push(stage.clone());
        }
        if !self.nodes.iter().any(|n| n == &col) {
            self.nodes.push(col.clone());
        }

        let cell_idx = match self.index.get(&(stage.clone(), col.clone())) {
            Some(&idx) => idx,
            None => {
                let idx = self.cells.len();
                self.cells.push(GridCell {
                    stage: stage.clone(),
                    node: col.clone(),
                    tasks: Vec::new(),
                    worst: TaskCellState::Pending,
                });
                self.index.insert((stage.clone(), col), idx);
                idx
            }
        };

        let cell = &mut self.cells[cell_idx];
        let task_idx = cell.tasks.len();
        cell.tasks.push(TaskRun {
            key: key.to_string(),
            kind: parsed.kind,
            stage,
            node: node_opt,
            state,
            ms,
            reason: reason.map(ToString::to_string),
            started_ts,
        });
        if state.rank() > cell.worst.rank() {
            cell.worst = state;
        }
        self.tasks.insert(key.to_string(), (cell_idx, task_idx));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurin_api::events::ENVELOPE_VERSION;

    fn env(seq: u64, body: Body) -> Envelope {
        Envelope {
            v: ENVELOPE_VERSION,
            seq,
            ts: Timestamp::from_millis(1_700_000_000_000 + seq * 100),
            op: "op-1".to_string(),
            body,
        }
    }

    #[test]
    fn parses_node_and_cluster_task_keys() {
        let node_key = parse_task_key("bootstrap/containerd@cp-1");
        assert_eq!(node_key.stage, "bootstrap");
        assert_eq!(node_key.kind, "containerd");
        assert_eq!(node_key.node.as_deref(), Some("cp-1"));

        let cluster_key = parse_task_key("addons/cilium");
        assert_eq!(cluster_key.stage, "addons");
        assert_eq!(cluster_key.kind, "cilium");
        assert_eq!(cluster_key.node, None);

        let bare = parse_task_key("finalize");
        assert_eq!(bare.stage, "finalize");
        assert_eq!(bare.kind, "finalize");
        assert_eq!(bare.node, None);

        let multi_at = parse_task_key("os/ssh@user@10.0.0.1");
        assert_eq!(multi_at.stage, "os");
        assert_eq!(multi_at.kind, "ssh@user");
        assert_eq!(multi_at.node.as_deref(), Some("10.0.0.1"));
    }

    #[test]
    fn monotonic_rank_blocks_out_of_order_downgrades() {
        assert!(TaskCellState::Pending < TaskCellState::Running);
        assert!(TaskCellState::Running < TaskCellState::Skipped);
        assert!(TaskCellState::Skipped < TaskCellState::Reconciled);
        assert!(TaskCellState::Reconciled < TaskCellState::Done);
        assert!(TaskCellState::Done < TaskCellState::Warn);
        assert!(TaskCellState::Warn < TaskCellState::Failed);

        let mut grid = GridModel::new();
        grid.apply_event(&env(
            1,
            Body::TaskDone {
                key: "bootstrap/pkg@cp-1".to_string(),
                node: "cp-1".to_string(),
                phase: "bootstrap".to_string(),
                ms: 1200,
            },
        ));
        // Late TaskStart and TaskReconciled must not downgrade Done.
        assert!(!grid.apply_event(&env(
            2,
            Body::TaskStart {
                key: "bootstrap/pkg@cp-1".to_string(),
                node: "cp-1".to_string(),
                phase: "bootstrap".to_string(),
            },
        )));
        assert!(!grid.apply_event(&env(
            3,
            Body::TaskReconciled {
                key: "bootstrap/pkg@cp-1".to_string(),
                node: "cp-1".to_string(),
                phase: "bootstrap".to_string(),
            },
        )));
        let task = grid.task("bootstrap/pkg@cp-1").unwrap();
        assert_eq!(task.state, TaskCellState::Done);
        assert_eq!(task.ms, Some(1200));

        // Warn upgrades Done; Failed upgrades Warn; late Done cannot downgrade Failed.
        assert!(grid.apply_event(&env(
            4,
            Body::TaskWarn {
                key: "bootstrap/pkg@cp-1".to_string(),
                node: "cp-1".to_string(),
                message: "retrying mirror".to_string(),
            },
        )));
        assert_eq!(
            grid.task("bootstrap/pkg@cp-1").unwrap().state,
            TaskCellState::Warn
        );

        assert!(grid.apply_event(&env(
            5,
            Body::TaskFailed {
                key: "bootstrap/pkg@cp-1".to_string(),
                node: "cp-1".to_string(),
                phase: "bootstrap".to_string(),
                reason: "boom".to_string(),
            },
        )));
        assert!(!grid.apply_event(&env(
            6,
            Body::TaskDone {
                key: "bootstrap/pkg@cp-1".to_string(),
                node: "cp-1".to_string(),
                phase: "bootstrap".to_string(),
                ms: 5000,
            },
        )));
        let failed = grid.task("bootstrap/pkg@cp-1").unwrap();
        assert_eq!(failed.state, TaskCellState::Failed);
        assert_eq!(failed.reason.as_deref(), Some("boom"));
        assert_eq!(
            grid.cell("bootstrap", "cp-1").unwrap().worst,
            TaskCellState::Failed
        );
    }

    #[test]
    fn worst_state_aggregation_and_cluster_column() {
        let mut grid = GridModel::new();
        grid.apply_event(&env(
            1,
            Body::TaskSkipped {
                key: "bootstrap/sysctl@w-1".to_string(),
                node: "w-1".to_string(),
                phase: "bootstrap".to_string(),
                reason: Some("unchanged".to_string()),
            },
        ));
        grid.apply_event(&env(
            2,
            Body::TaskReconciled {
                key: "bootstrap/swap@w-1".to_string(),
                node: "w-1".to_string(),
                phase: "bootstrap".to_string(),
            },
        ));
        assert_eq!(
            grid.cell("bootstrap", "w-1").unwrap().worst,
            TaskCellState::Reconciled
        );

        grid.apply_event(&env(
            3,
            Body::TaskDone {
                key: "bootstrap/kernel@w-1".to_string(),
                node: "w-1".to_string(),
                phase: "bootstrap".to_string(),
                ms: 400,
            },
        ));
        assert_eq!(
            grid.cell("bootstrap", "w-1").unwrap().worst,
            TaskCellState::Done
        );
        assert_eq!(grid.cell("bootstrap", "w-1").unwrap().tasks.len(), 3);

        // Cluster-level task (no `@`, empty node) lands in CLUSTER_COLUMN ("—").
        grid.apply_event(&env(
            4,
            Body::TaskWarn {
                key: "addons/coredns".to_string(),
                node: "".to_string(),
                message: "slow rollout".to_string(),
            },
        ));
        let cluster_cell = grid.cell("addons", CLUSTER_COLUMN).unwrap();
        assert_eq!(cluster_cell.worst, TaskCellState::Warn);
        assert_eq!(cluster_cell.tasks.len(), 1);
        assert_eq!(
            grid.nodes,
            vec!["w-1".to_string(), CLUSTER_COLUMN.to_string()]
        );
    }
}
